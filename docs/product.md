# DayJot — product overview

DayJot is a daily notebook for Mac built on a folder of plain
markdown files. It descends from an open-source fork of Reflect, stripped to
a deliberately small core: writing, linking, finding, and syncing your own
notes — nothing else.

## What DayJot is

- **Daily notes first.** The app opens to today's note; capture defaults
  there. `⌘D` always lands on today. `⌘⇧T` (configurable) drops a `- HH:mm`
  timestamp at the cursor — the interstitial-journaling gesture.
- **Association over hierarchy.** `[[Wiki Links]]` connect notes; backlinks
  make the connections navigable. There are no folders to file into.
- **Keepsakes.** `⌘⇧B` keeps the line at the caret by writing a reserved
  `#keep` tag at its start; with several lines selected it keeps them as one
  section, `#keep` on the first and `#keep-end` after the last. The
  Keepsakes view collects every keepsake across the graph, newest first,
  rendered as the Markdown it was written in — divided by month, or by the
  subject a keepsake's first line links (`#keep [[SD]] …`). Clicking one opens
  its note with the caret on it. A box of fragments worth more than the day
  they were written on — never a to-do list: nothing there completes,
  expires, or carries a count. Unkeeping removes the markers and nothing
  else, so the words stay in their day.
- **Tasks, where you wrote them.** A checkbox in any note also shows in the
  Tasks view, where it can be ticked, edited, or turned back into a bullet.
  The line in the note is the task; there is no second copy.
- **How the days went.** A daily note can carry a mood and a period day in its
  frontmatter, and a weight on a `weight::` line. Stats charts them beside
  writing activity: a log to look back on, not a tracker that predicts or
  prompts.
- **Drawings.** A sketch made in the note is saved under `assets/` like any
  other attachment.
- **Markdown is the source of truth.** Notes are `.md` files
  (`daily/YYYY-MM-DD.md`, `notes/<title>.md`, attachments under `assets/`).
  The SQLite index in `.dayjot/` is a rebuildable projection — deleting it
  loses nothing.
- **Fast, local, lexical search.** `⌘K` searches titles, content, backlinks,
  and tags entirely on-device.
- **Your sync, your keys.** GitHub (or any SSH git remote) is the default
  sync path: versioned, private, yours. iCloud Drive is the zero-config
  Apple alternative. A graph syncs through one or the other, never both.
- **Keyboard-native.** Every core workflow is reachable from the keyboard;
  `⌘/` lists everything. This is product identity, not polish.
- **Capture from anywhere.** The Chrome extension spools into the graph's
  local inbox; captures are enriched from the page's own metadata.

## What DayJot is not

- **No AI.** No chat, no model providers, no API keys, no embeddings, no
  transcription. Removed by design, not omitted by accident.
- **No accounts, no server.** There is no DayJot backend in any code path
  and no product analytics.
- **No audio recording.** Notes are written, not dictated.
- **No plugin API, no other platforms.** DayJot is macOS-only; Windows,
  Linux, and mobile are out of scope for now.

## Privacy invariants

- `private: true` frontmatter is a hard block: that note's content never
  reaches any external service (gist publishing refuses it). Enforced in
  `packages/core/src/privacy.ts`, re-read from disk at call time.
- Every network call the app can make is enumerated in
  [privacy.md](privacy.md).

## Lineage

DayJot forked from [Reflect](https://github.com/team-reflect/reflect-open)
(MIT) in July 2026 and diverged: GitHub-first sync, the AI surface, audio
memos, and the Reflect V1 importer removed, new branding. The pre-fork
design notes and implementation plans live in git history rather than in
the tree.
