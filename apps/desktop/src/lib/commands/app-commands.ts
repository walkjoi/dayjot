import {
  dateFromDailyPath,
  errorMessage,
  getNote,
  getPinnedNotes,
  hasBridge,
  isDaily,
  randomNotePath,
  toggleDevtools,
  untitledNotePath,
} from '@dayjot/core'
import { attachFilesToNote } from '@/lib/attach-files'
import { addDaysIso, todayIso } from '@/lib/dates'
import { runCopyDeepLink } from '@/lib/note-deep-link'
import { insertTimestamp } from '@/lib/note-timestamp'
import { commandKeybindingOverride } from './keybinding-overrides'
import { offerGistUnpublish, runGistPublish, runGistUnpublish } from '@/lib/note-gist'
import { toggleNotePinned } from '@/lib/note-pin'
import { toggleNotePrivate } from '@/lib/note-private'
import { startOperation } from '@/lib/operations'
import { rebuildIndexVisibly } from '@/lib/rebuild-index'
import { openRouteInNewWindow } from '@/lib/windows/open-in-new-window'
import { routeForPath, type Route } from '@/routing/route'
import { registerCommands } from './registry'
import type { AppCommand, CommandContext } from './types'

/**
 * The first-wave commands (Plan 08). Keybindings here replace the hardcoded
 * switch that used to live in `app-shortcuts.ts` — the binding and the
 * behavior are one definition now.
 */

/**
 * A fresh note route; the file itself is created lazily on the first keystroke
 * (the same contract as daily notes). Shared by ⌘N and the All Notes screen's
 * New note button so "what a new note is" stays one definition.
 */
export function newNoteRoute(): Route {
  return { kind: 'note', path: untitledNotePath() }
}

/**
 * ⌘N from a daily view leaves its saved scroll offsets behind as stale
 * state: the fresh note is where attention moves, so a later return to the
 * day — ⌘[ back or the Daily nav tab — should re-anchor to its target, not
 * restore the pre-note position. Other routes keep their offsets; only the
 * daily surface re-anchors around note creation.
 */
function openNewNote(context: CommandContext): void {
  const route = context.route()
  if (route.kind === 'today' || route.kind === 'daily') {
    context.clearScrollState()
  }
  context.navigate(newNoteRoute())
}

/**
 * Step the daily canvas to a neighbor day. Anchored on `notePath` — the day
 * the canvas *shows* (which the `today` route pins at arrival) — so the step
 * is always relative to what's on screen, and a no-op off the daily views.
 * Landing on the live day routes `today`, keeping the canvas rolling over.
 */
function navigateDay(context: CommandContext, delta: 1 | -1): void {
  const path = context.notePath()
  const date = path !== null && isDaily(path) ? dateFromDailyPath(path) : null
  if (date === null) {
    return
  }
  const target = addDaysIso(date, delta)
  context.navigate(target === todayIso() ? { kind: 'today' } : { kind: 'daily', date: target })
}

const GRAPH_SWITCH_COMMANDS: AppCommand[] = Array.from({ length: 9 }, (_, index) => {
  const position = index + 1
  return {
    id: `graph.switch${position}`,
    title: `Switch to notebook ${position}`,
    keywords: ['graph', 'notebook', 'workspace', 'switch', 'recent'],
    keybinding: `Meta-${position}`,
    run: (context) => context.switchGraph(index),
  }
})

const APP_COMMANDS: AppCommand[] = [
  ...GRAPH_SWITCH_COMMANDS,
  {
    id: 'nav.today',
    title: 'Go to today',
    keywords: ['daily', 'now'],
    keybinding: 'Mod-d',
    // ⌘D is a capture gesture, not just navigation: the arrival asks the
    // stream to focus today's editor with the caret at the end of its
    // content, ready to append — a one-shot `focusEditor`
    // intent. Ordinary daily links and history
    // moves stay on the calm default (focus at the note start, or none).
    run: (context) => context.navigate({ kind: 'today' }, { focusEditor: true }),
  },
  {
    id: 'nav.allNotes',
    title: 'All notes',
    keywords: ['notes', 'list', 'browse', 'library'],
    keybinding: 'Mod-Shift-a',
    run: (context) => context.navigate({ kind: 'allNotes', tag: null }),
  },
  {
    id: 'nav.tasks',
    title: 'Tasks',
    keywords: ['todo', 'todos', 'checklist', 'checkbox', 'open'],
    keybinding: 'Mod-t',
    run: (context) => context.navigate({ kind: 'tasks' }),
  },
  {
    id: 'nav.keepsakes',
    title: 'Keepsakes',
    keywords: ['keep', 'kept', 'fragments', 'collection', 'box', 'bookmarks'],
    // No keybinding: the box is a place you open when you want to, and a
    // shortcut for it would imply it wants regular attention. ⌘K reaches it.
    run: (context) => context.navigate({ kind: 'keepsakes' }),
  },
  {
    id: 'nav.stats',
    title: 'Stats',
    keywords: ['statistics', 'streak', 'weight', 'chart', 'words'],
    run: (context) => context.navigate({ kind: 'stats' }),
  },
  {
    id: 'note.new',
    title: 'New note',
    keywords: ['create'],
    keybinding: 'Mod-n',
    run: openNewNote,
  },
  {
    id: 'note.openInNewWindow',
    title: 'Open note in new window',
    keywords: ['window', 'duplicate', 'pop out'],
    keybinding: 'Mod-Shift-o',
    // `notePath` follows the day the daily canvas shows. Converting that
    // path back to a route also canonicalizes Today to a dated daily link,
    // so every way of opening the day dedupes to the same window.
    run: async (context) => {
      const path = context.notePath()
      if (path === null) {
        return
      }
      await openRouteInNewWindow(routeForPath(path))
    },
  },
  {
    id: 'day.previous',
    title: 'Previous day',
    keywords: ['yesterday', 'daily', 'earlier'],
    keybinding: 'Alt-Mod-arrowleft',
    run: (context) => navigateDay(context, -1),
  },
  {
    id: 'day.next',
    title: 'Next day',
    keywords: ['tomorrow', 'daily', 'later'],
    keybinding: 'Alt-Mod-arrowright',
    run: (context) => navigateDay(context, 1),
  },
  {
    id: 'history.back',
    title: 'Back',
    keybinding: 'Mod-[',
    run: (context) => context.back(),
  },
  {
    id: 'history.forward',
    title: 'Forward',
    keybinding: 'Mod-]',
    run: (context) => context.forward(),
  },
  {
    id: 'palette.open',
    title: 'Search…',
    keywords: ['find', 'open'],
    keybinding: 'Mod-k',
    run: (context) => context.openPalette(),
  },
  {
    id: 'note.togglePin',
    title: 'Pin or unpin note',
    keywords: ['pinned', 'favorite', 'bookmark', 'sidebar'],
    // The original app's pin shortcut. Flips the `pinned` frontmatter flag of
    // the note the current route edits; on search/settings there is no such
    // note and the command is a no-op.
    keybinding: 'Mod-o',
    run: async (context) => {
      const generation = context.generation()
      const path = context.notePath()
      if (generation === null || path === null) {
        return
      }
      // Read the current state first so a failure is surfaced with the toggle's
      // actual direction — the sidebar's pin/unpin wording — not a fixed label.
      let wasPinned = false
      try {
        wasPinned = (await getPinnedNotes()).some((note) => note.path === path)
        await toggleNotePinned(path, generation)
      } catch (cause) {
        // runCommand has no error channel of its own — an unreported failure
        // here would be a silent ⌘O. Surface it like other background work.
        startOperation(wasPinned ? 'Unpinning note' : 'Pinning note').fail(errorMessage(cause))
      }
    },
  },
  {
    id: 'note.togglePrivate',
    title: 'Mark or un-mark note as private',
    keywords: ['privacy', 'lock', 'secret', 'hide', 'ai'],
    // Flips the `private` frontmatter flag — the hard block on sending the
    // note's content to AI or any other external service — of the note the
    // current route edits. No default keybinding: the palette keeps it
    // keyboard-reachable without spending a shortcut.
    run: async (context) => {
      const generation = context.generation()
      const path = context.notePath()
      if (generation === null || path === null) {
        return
      }
      // Read the current flag first so a failure is surfaced with the toggle's
      // actual direction — the sidebar's Lock/Unlock wording — instead of a
      // fixed "private" label that misreads when the user is unlocking.
      let wasPrivate = false
      try {
        wasPrivate = (await getNote(path))?.isPrivate ?? false
        if (await toggleNotePrivate(path, generation)) {
          await offerGistUnpublish(path, generation)
        }
      } catch (cause) {
        startOperation(wasPrivate ? 'Unlocking note' : 'Locking note').fail(errorMessage(cause))
      }
    },
  },
  {
    id: 'note.publishGist',
    title: 'Share with private link',
    keywords: ['gist', 'github', 'share', 'publish', 'private link', 'export'],
    // Publishes the body of the note the current route edits to a secret
    // GitHub gist (republishing to the same gist thereafter) and copies the
    // link. No default keybinding: the palette keeps it keyboard-reachable
    // without spending a shortcut. `runGistPublish` owns all feedback — the
    // progress line, the failure surface, and the "link copied" confirmation.
    run: async (context) => {
      const generation = context.generation()
      const path = context.notePath()
      if (generation === null || path === null) {
        return
      }
      await runGistPublish(path, generation)
    },
  },
  {
    id: 'note.unpublishGist',
    title: 'Stop sharing private link',
    keywords: ['gist', 'github', 'unshare', 'unpublish', 'private link', 'delete'],
    // Deletes the gist behind the link, so the address stops working for good.
    // `runGistUnpublish` owns all feedback, a never-shared note included.
    run: async (context) => {
      const generation = context.generation()
      const path = context.notePath()
      if (generation === null || path === null) {
        return
      }
      await runGistUnpublish(path, generation)
    },
  },
  {
    id: 'note.attachFile',
    title: 'Attach file…',
    keywords: ['upload', 'attachment', 'import', 'pdf', 'document', 'insert'],
    // Native file picker → copies into the graph's `assets/` → a markdown
    // link per file at the caret (the keyboard-native twin of dropping a
    // file on the note). No default keybinding: the palette keeps it
    // keyboard-reachable without spending a shortcut.
    run: (context) => attachFilesToNote(context),
  },
  {
    id: 'note.insertTimestamp',
    title: 'Insert timestamp',
    keywords: ['time', 'clock', 'now', 'journal', 'log'],
    // Interstitial journaling: a `- HH:mm` list line at the caret, ready to
    // type after.
    keybinding: 'Mod-Shift-t',
    run: (context) => insertTimestamp(context),
  },
  {
    id: 'note.copyDeepLink',
    title: 'Copy deep link',
    keywords: ['url', 'share', 'clipboard', 'dayjot://', 'address'],
    // The original app's copy-link shortcut. Copies a `dayjot://` address for
    // the note the current route edits — id-shaped so it survives renames,
    // minting the frontmatter id on first copy. `runCopyDeepLink` owns all
    // feedback (the "Deep link copied" status line and failure surfaces).
    keybinding: 'Alt-Mod-l',
    run: async (context) => {
      const generation = context.generation()
      const path = context.notePath()
      if (generation === null || path === null) {
        return
      }
      await runCopyDeepLink(path, generation)
    },
  },
  {
    id: 'note.random',
    title: 'Open random note',
    keywords: ['shuffle', 'serendipity'],
    run: async (context) => {
      const path = await randomNotePath()
      if (path !== null) {
        context.navigate({ kind: 'note', path })
      }
    },
  },
  {
    id: 'template.insert',
    title: 'Insert template…',
    keywords: ['snippet', 'boilerplate', 'stamp'],
    // Inserts into the note the current route edits (the focused stream day on
    // daily views); on screens with no note there is nothing to insert into.
    // The picker itself carries the empty state — a "New template" row — so
    // the command stays discoverable before any template exists.
    run: (context) => {
      if (context.notePath() === null) {
        return
      }
      context.openTemplatePicker()
    },
  },
  {
    id: 'template.new',
    title: 'New template',
    keywords: ['template', 'snippet', 'boilerplate', 'create'],
    run: (context) => context.openTemplateCreate(),
  },
  {
    id: 'theme.toggle',
    title: 'Toggle theme',
    keywords: ['dark', 'light', 'appearance'],
    run: (context) => context.toggleTheme(),
  },
  {
    id: 'sidebar.toggle',
    title: 'Toggle sidebar',
    keywords: ['collapse', 'expand', 'navigation', 'focus', 'left', 'panel'],
    keybinding: 'Mod-\\',
    run: (context) => context.toggleSidebar(),
  },
  {
    id: 'contextPanel.toggle',
    title: 'Toggle context panel',
    keywords: ['collapse', 'expand', 'backlinks', 'calendar', 'focus', 'right', 'panel'],
    keybinding: 'Mod-Shift-\\',
    run: (context) => context.toggleContextPanel(),
  },
  {
    id: 'view.focusMode',
    title: 'Toggle focus mode',
    keywords: ['zen', 'distraction', 'free', 'writing', 'hide', 'panels', 'bare'],
    keybinding: 'Mod-Shift-f',
    run: (context) => context.toggleFocusMode(),
  },
  {
    id: 'view.toggleOutline',
    title: 'Toggle note outline',
    keywords: ['headings', 'toc', 'table of contents', 'structure', 'sections', 'map', 'jump'],
    // ⌘⇧O is taken by open-in-new-window, so the outline gets the alt chord.
    keybinding: 'Alt-Mod-o',
    run: (context) => context.toggleNoteOutline(),
  },
  {
    id: 'settings.open',
    title: 'Open settings',
    keywords: ['preferences', 'config', 'options'],
    keybinding: 'Mod-,',
    run: (context) => context.navigate({ kind: 'settings' }),
  },
  {
    id: 'shortcuts.show',
    title: 'Keyboard shortcuts',
    keywords: ['cheat', 'sheet', 'keys', 'bindings', 'hotkeys', 'help'],
    keybinding: 'Mod-/',
    run: (context) => context.openShortcuts(),
  },
  {
    id: 'index.rebuild',
    title: 'Rebuild search index',
    keywords: ['reindex', 'refresh'],
    run: async (context) => {
      const generation = context.generation()
      if (generation === null) {
        return
      }
      await rebuildIndexVisibly(generation)
    },
  },
  {
    id: 'dev.toggleDevtools',
    title: 'Developer tools',
    keywords: ['devtools', 'inspector', 'debug', 'console', 'inspect', 'web inspector'],
    // The web inspector ships in every build (see `src-tauri/src/devtools.rs`),
    // so users can always debug. Plain-browser dev has no native shell — and its
    // own DevTools — so this no-ops there rather than throwing through the
    // bridge. Errors are swallowed: a debug affordance never interrupts the user.
    keybinding: 'Mod-Shift-i',
    run: async () => {
      if (!hasBridge()) {
        return
      }
      try {
        await toggleDevtools()
      } catch {
        // Best effort — opening the inspector is never worth a surfaced failure.
      }
    },
  },
]

/**
 * The registered keybinding for `commandId`, or `null` when the command has
 * none (or the id is unknown). UI hints — sidebar keycaps, "go to today"
 * affordances — derive bindings through this so they can never drift from the
 * command definition, and disappear if the binding ever does.
 */
export function keybindingFor(commandId: string): string | null {
  return commandKeybindingOverride(commandId) ?? defaultKeybindingFor(commandId)
}

/** The command's built-in binding, ignoring any user override. */
export function defaultKeybindingFor(commandId: string): string | null {
  return APP_COMMANDS.find((command) => command.id === commandId)?.keybinding ?? null
}

let registered = false

/**
 * Register the first-wave commands. Called explicitly from `main.tsx` (and by
 * tests) — registration as an import side effect couples behavior to module
 * graph order, which is exactly the kind of spooky action a registry invites.
 * Idempotent: hosts and tests can call it without coordinating.
 */
export function registerAppCommands(): void {
  if (registered) {
    return
  }
  registered = true
  registerCommands(APP_COMMANDS)
}

export { APP_COMMANDS }
