import { errorMessage, isAppError, upsertFrontmatter, type UnsavedMerge } from '@dayjot/core'
import { createBodyEdits } from './note-session-body-edits'
import { splitDoc } from './note-session-doc'
import { frontmatterPatchToYaml, type FrontmatterPatch } from './note-session-frontmatter'
import type {
  NoteSession,
  NoteSessionIo,
  NoteSessionOptions,
  NoteSessionSnapshot,
  NoteSessionStatus,
} from './note-session-types'

type WriteNote = NonNullable<NoteSessionIo['write']>

const DEFAULT_SAVE_DEBOUNCE_MS = 800

/** Create the document session for one note. See note-session.ts for semantics. */
export function createNoteSession(options: NoteSessionOptions): NoteSession {
  const { io, classify, onSnapshot, applyContent, onContent, reconcilePendingEditorInput } = options
  /** Mutable: a rename retargets the session in place (Plan 17). */
  let path = options.path
  const createIfMissing = options.createIfMissing ?? false
  const missingSeed = options.missingSeed
  const saveDebounceMs = options.saveDebounceMs ?? DEFAULT_SAVE_DEBOUNCE_MS

  // Snapshot state (surfaces via onSnapshot).
  let status: NoteSessionStatus = 'loading'
  let initialContent = ''
  let isProtected = false
  let dirty = false
  let missing = false
  let error: string | null = null

  // Pipeline state (never surfaces).
  /** The **body** as of the last editor change (the editor never sees frontmatter). */
  let buffer = ''
  /** The exact frontmatter bytes (with delimiters), `''` when none. */
  let header = ''
  /** The full content most recently read from or written to disk. */
  let disk = ''
  let saveTimer: ReturnType<typeof setTimeout> | null = null
  /** Serializes writes so a flush can't interleave with a debounced save. */
  let saveChain: Promise<void> = Promise.resolve()
  /**
   * External content that landed on disk while the buffer held unsaved edits,
   * not yet merged into the buffer. While set, the buffer is never written —
   * a save would overwrite that change — and the save chain merges instead.
   */
  let unmerged: string | null = null
  /**
   * Content of the write currently in flight (set when dispatched, before the
   * write resolves). The watcher event for our own save can arrive before the
   * write settles and `disk` updates — matching against this keeps our own save
   * from being mistaken for an external change when the user kept typing
   * during it.
   */
  let inFlightWrite: string | null = null
  /** True while we push external content into the editor via `applyContent`. */
  let applyingContent = false
  /** True while the initial `load()` read is in flight. */
  let loading = false
  /** A watcher event arrived during the load; replay reconciliation after it. */
  let missedChange = false
  let disposed = false
  // Set by `discard` — tells `dispose` to skip its flush (the file is being
  // deleted, so rewriting it would recreate it).
  let discarded = false

  let lastEmitted: NoteSessionSnapshot | null = null

  function emit(): void {
    if (disposed) {
      return
    }
    const next: NoteSessionSnapshot = {
      status,
      initialContent,
      protected: isProtected,
      dirty,
      missing,
      error,
    }
    if (
      lastEmitted !== null &&
      lastEmitted.status === next.status &&
      lastEmitted.initialContent === next.initialContent &&
      lastEmitted.protected === next.protected &&
      lastEmitted.dirty === next.dirty &&
      lastEmitted.missing === next.missing &&
      lastEmitted.error === next.error
    ) {
      return
    }
    lastEmitted = next
    onSnapshot(next)
  }

  function save(): void {
    // A discarded session never writes: its file is being deleted, so any
    // save — including a teardown `flush()` (the pane unmounts via flush →
    // dispose) or an already-queued step — would recreate it.
    if (discarded || io.write === null || !dirty || isProtected) {
      return
    }
    if (unmerged !== null) {
      // An external change is still unmerged: writing the buffer now would
      // overwrite it. Merging lands both.
      integrate()
      return
    }
    const write = io.write
    saveChain = saveChain
      .then(async () => {
        // Re-check at execution time and take the freshest buffer — a queued
        // step can run behind a slow prior write, during which the user may
        // have reverted or kept typing, an external change may have arrived,
        // or the session may have been discarded for a delete. (After dispose
        // the buffer is frozen, so this same step doubles as the final flush.)
        if (discarded || !dirty || isProtected || unmerged !== null) {
          return
        }
        await writeBuffer(write)
        await mergePending(write)
      })
      .catch((cause) => {
        console.error('failed to save note:', cause)
        error = errorMessage(cause)
        emit()
      })
  }

  /**
   * Write `content` if the file still holds what we last knew. Otherwise an
   * external change got there before its watcher event did: nothing is written
   * and the change becomes `unmerged` for {@link mergePending} to fold in.
   */
  async function writeOver(
    write: WriteNote,
    content: string,
    expected: string | null,
  ): Promise<boolean> {
    const outcome = await write(path, content, expected)
    if (outcome.kind === 'changed' && outcome.content !== content) {
      unmerged = outcome.content
      return false
    }
    return true
  }

  /** Write the current document and record it as the on-disk state. */
  async function writeBuffer(write: WriteNote): Promise<void> {
    const content = header + buffer
    inFlightWrite = content
    try {
      if (!(await writeOver(write, content, missing ? null : disk))) {
        return
      }
      disk = content
      dirty = header + buffer !== content
      missing = false // the landed write created the file if it was missing
      error = null // a previous save failure is resolved by this success
      emit()
      onContent?.(content, 'saved')
    } finally {
      inFlightWrite = null
    }
  }

  /**
   * Merge the pending external change into the buffer and land the result, on
   * the save chain so no write interleaves. If the user typed (or another
   * change landed) while the merge was out, it re-runs on the newer state. A
   * failure keeps the change pending: nothing writes, the next save retries.
   */
  function integrate(): void {
    const write = io.write
    if (write === null) {
      return // no write channel: nothing can overwrite the change; it stays pending
    }
    cancelScheduledSave()
    saveChain = saveChain
      .then(() => mergePending(write))
      .catch((cause) => {
        console.error('failed to merge an external change into unsaved edits:', cause)
        error = errorMessage(cause)
        emit()
      })
  }

  /** The merge loop itself; runs only as a step of the save chain. */
  async function mergePending(write: WriteNote): Promise<void> {
    while (unmerged !== null && !discarded) {
      const theirs = unmerged
      const base = disk
      const ours = header + buffer
      const result = await io.merge(base, ours, theirs)
      if (discarded) {
        return
      }
      if (header + buffer !== ours || unmerged !== theirs || disk !== base) {
        continue
      }
      await landMerge(write, result, theirs)
    }
  }

  /**
   * Land a merge result. Content the editor can hold goes into the editor and
   * is saved straight away (until then the file holds only the other side).
   * Conflict markers, or content the editor can't round-trip, are written
   * as-is and adopted, which opens the review / read-only view.
   */
  async function landMerge(
    write: WriteNote,
    result: UnsavedMerge,
    theirs: string,
  ): Promise<void> {
    const doc = splitDoc(result.content)
    if (result.kind === 'conflicted' || classify(doc.body) === 'lossy') {
      inFlightWrite = result.content
      try {
        if (!(await writeOver(write, result.content, theirs))) {
          return // changed again: the loop merges the newer content
        }
      } finally {
        inFlightWrite = null
      }
      unmerged = null
      error = null
      adoptCleanContent(result.content)
      return
    }
    unmerged = null
    // The other side is on disk now: the rename tracker baselines on it, so a
    // title it changed isn't mistaken for the user's own rename.
    onContent?.(theirs, 'external')
    header = doc.header
    buffer = doc.body
    disk = theirs
    missing = false
    initialContent = doc.body
    dirty = header + buffer !== disk
    emit()
    applyToEditor(doc.body)
    if (dirty) {
      await writeBuffer(write)
    }
  }

  function scheduleSave(): void {
    if (saveTimer !== null) {
      clearTimeout(saveTimer)
    }
    saveTimer = setTimeout(() => {
      saveTimer = null
      save()
    }, saveDebounceMs)
  }

  function cancelScheduledSave(): void {
    if (saveTimer !== null) {
      clearTimeout(saveTimer)
      saveTimer = null
    }
  }

  function flush(): Promise<void> {
    reconcilePendingEditorInput?.()
    cancelScheduledSave()
    save()
    // save() extended the chain synchronously (or left it settled when there
    // was nothing to do) — the chain as of now is exactly this flush's write.
    return saveChain
  }

  function editorChanged(markdown: string): void {
    if (applyingContent) {
      // This change is our own applyContent pushing disk content, not a user
      // edit. The editor's serialization may normalize (trailing newline, loose
      // lists) and differ from the disk bytes — that must not dirty the buffer
      // or schedule a save, or a reload would rewrite a file the user never
      // touched. Track the serialized form; dirtiness resumes with the next
      // real edit.
      buffer = markdown
      return
    }
    buffer = markdown
    dirty = header + markdown !== disk
    if (missing && markdown.trim() === '') {
      // A still-unwritten note cleared back to nothing (e.g. the seeded
      // empty-title template deleted wholesale) stays unwritten: creating an
      // empty file would break the lazy no-litter contract. Dirtiness — and
      // the file's birth — resume with the next real content.
      dirty = false
    }
    emit()
    if (dirty) {
      scheduleSave()
    }
  }

  /** Apply external content to the live editor without entering the save path. */
  function applyToEditor(content: string): void {
    if (disposed) {
      return // a merge finishing after teardown: the pane may show another note
    }
    applyingContent = true
    try {
      // The editor dispatches synchronously, so its change handler runs (and is
      // suppressed) within this call.
      applyContent(content)
    } finally {
      applyingContent = false
    }
  }

  /** Adopt `content` as the new clean document state, re-gating protection. */
  function adoptCleanContent(content: string): void {
    const doc = splitDoc(content)
    header = doc.header
    buffer = doc.body
    disk = content
    dirty = false
    missing = false // external content means the file exists on disk now
    // Re-gate: the content may have introduced (or removed) syntax the editor
    // can't round-trip. When protection flips the pane remounts via
    // initialContent; otherwise reload the live editor in place.
    const lossy = classify(doc.body) === 'lossy'
    const flipped = lossy !== isProtected
    isProtected = lossy
    initialContent = lossy ? content : doc.body
    emit()
    // While protected there is no live editor mounted (the pane shows the
    // read-only view), and lossy content must never enter one regardless.
    if (!flipped && !lossy) {
      applyToEditor(doc.body)
    }
    onContent?.(content, 'external')
  }

  /**
   * Re-read the note and reconcile the buffer with what's on disk (the
   * external-change path).
   */
  async function reconcileFromDisk(): Promise<void> {
    let content: string
    try {
      content = await io.read(path)
    } catch {
      return // deleted/unreadable between event and read; nothing to reconcile
    }
    if (disposed) {
      return
    }
    if (content === inFlightWrite || (content === disk && unmerged === null)) {
      // Nothing to reconcile (stale, or an echo of our own possibly
      // still-settling save; a pending merge always takes the newest disk
      // content, even one equal to what we last knew) — but a successful read of a previously-missing
      // note means the file exists now (e.g. another device wrote the seed
      // verbatim), so record that transition before skipping.
      if (missing) {
        missing = false
        emit()
      }
      return
    }
    if (dirty || unmerged !== null) {
      // Never clobber unsaved edits, and never drop the external change:
      // merge the two (a save landing first would overwrite the change).
      unmerged = content
      integrate()
      return
    }
    adoptCleanContent(content)
  }

  /** The initial read; with `createIfMissing`, a missing file is an empty note. */
  async function readInitial(): Promise<{ content: string; fileMissing: boolean }> {
    try {
      return { content: await io.read(path), fileMissing: false }
    } catch (cause) {
      if (createIfMissing && isAppError(cause) && cause.kind === 'notFound') {
        return { content: '', fileMissing: true } // lazy note: created by the first save
      }
      throw cause
    }
  }

  function load(): void {
    loading = true
    missedChange = false
    status = 'loading'
    unmerged = null
    error = null
    emit()
    void (async () => {
      try {
        const { content, fileMissing } = await readInitial()
        if (disposed) {
          return
        }
        // A missing note adopts the seed as its clean baseline: the editor
        // shows the template, but disk-comparison sees no difference, so
        // nothing is written until a real edit (the lazy no-litter contract).
        const adopted = fileMissing && missingSeed !== undefined ? missingSeed : content
        const doc = splitDoc(adopted)
        header = doc.header
        buffer = doc.body
        disk = adopted
        dirty = false
        missing = fileMissing
        // The data-loss gate: a note the editor can't reproduce opens read-only.
        isProtected = classify(doc.body) === 'lossy'
        initialContent = isProtected ? adopted : doc.body
        status = 'ready'
        emit()
        // The real disk content, not the seed: the rename tracker must
        // baseline untitled so the first authored title is a birth.
        onContent?.(content, 'load')
      } catch (cause) {
        if (!disposed) {
          error = errorMessage(cause)
          status = 'error'
          emit()
        }
      } finally {
        if (!disposed) {
          loading = false
          // A change event during the load was deferred (reconciling mid-load
          // could be overwritten by this load's older read committing later);
          // replay it now against the committed state.
          if (missedChange) {
            missedChange = false
            void reconcileFromDisk()
          }
        }
      }
    })()
  }

  function externalChanged(): void {
    if (disposed) {
      return
    }
    if (loading) {
      missedChange = true // deferred; replayed when the load commits
      return
    }
    void reconcileFromDisk()
  }

  function updateFrontmatter(patch: FrontmatterPatch): boolean {
    if (disposed || isProtected || status !== 'ready') {
      return false
    }
    header = splitDoc(upsertFrontmatter(header + buffer, frontmatterPatchToYaml(patch))).header
    dirty = header + buffer !== disk
    emit()
    if (dirty) {
      scheduleSave()
    }
    return true
  }

  async function commitFrontmatter(patch: FrontmatterPatch): Promise<boolean> {
    // No write channel (no graph generation yet) means the patch can't land —
    // say so, rather than riding `updateFrontmatter`'s in-memory success while
    // `save()` silently no-ops. A `true` here would let publish/pin/private
    // skip their disk fallback and treat an unwritten flag as persisted.
    if (io.write === null) {
      return false
    }
    const previousHeader = header
    if (!updateFrontmatter(patch)) {
      return false
    }
    const patchedHeader = header
    await flush()
    // A patch that changed nothing had nothing to land, so a failure to save
    // other edits isn't this caller's.
    if (error === null || patchedHeader === previousHeader) {
      return true
    }
    // All-or-nothing, like the body edits: a flag the caller reports as failed
    // must not land with a later save. Body edits typed meanwhile stay unsaved,
    // and so keep showing the error.
    const failure = error
    if (header === patchedHeader) {
      header = previousHeader
      dirty = header + buffer !== disk
      if (!dirty) {
        error = null
      }
      emit()
    }
    throw new Error(failure)
  }

  const bodyEdits = createBodyEdits({
    canEdit: () =>
      io.write !== null && !disposed && !isProtected && status === 'ready' && unmerged === null,
    document: () => ({ header, body: buffer }),
    replace: (next, replaceOptions) => {
      header = next.header
      buffer = next.body
      applyToEditor(next.body) // the open editor shows the edited line
      dirty = header + buffer !== disk
      if (replaceOptions?.clearError === true) {
        error = null
      }
      emit()
      return dirty
    },
    flush,
    error: () => error,
  })

  function dispose(): void {
    // A discarded session must not write: its file is being deleted, and a
    // flush would recreate it. Otherwise flush first — the queued save step
    // reads the (now frozen) buffer, so pending edits persist to this
    // session's path even after the UI moves on.
    if (!discarded) {
      void flush()
    }
    disposed = true
  }

  function discard(): void {
    cancelScheduledSave()
    discarded = true
    disposed = true
  }

  return {
    get path() {
      return path
    },
    retarget: (to: string) => {
      path = to
    },
    load,
    editorChanged,
    externalChanged,
    flush,
    content: () => header + buffer,
    liveContent: () => (status === 'ready' ? header + buffer : null),
    isDirty: () => dirty,
    hasUnmergedChange: () => unmerged !== null,
    updateFrontmatter,
    commitFrontmatter,
    ...bodyEdits,
    dispose,
    discard,
  }
}
