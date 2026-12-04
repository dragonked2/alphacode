# Interface modernization work record

The requested end state is a cohesive, professional GUI and TUI, with usable
keyboard and pointer interaction, clear recovery states, and improved speed and
stability. This work remains in progress. Changes below are implemented, not
verified. Builds and checks are deferred at the user's request until the
implementation phase is finished.

## Implemented areas

- Shared GUI focus, selection, touch target, keyboard hint, motion, and status
  color treatment across dark and light themes.
- Composer draft persistence moved out of React state updaters and immediate
  typing events, with debounced saves and lifecycle flushing.
- Terminal history preserves an unsent command; output follows only while the
  user is at the bottom, with an explicit return-to-latest action.
- Terminal ANSI formatting handles independent resets, ignores unsupported
  extended color sequences as units, removes terminal metadata, and renders
  literal text with theme-aware colors.
- Quick Open bounds result collection and normalizes Windows search paths.
- Slash suggestions expose selection and scroll the current command into view.
- Sidebar and transcript action menus receive measured viewport fitting and
  keyboard navigation through a shared hook.
- Dialog focus excludes hidden and disabled controls and preserves IME input.
- Clipboard fallback cleans up temporary controls and restores focus/selection.
- Tool output provides copy failure feedback and expansion semantics.
- App and panel render failures have a recoverable visual state.
- Bridge subscribers are isolated so a failing view cannot interrupt other
  subscribers or transport lifecycle work.
- File actions and Git operations guard against duplicate submissions. Failed
  commits retain their message, and a newly edited message survives completion
  of a previous commit.
- Rewind state resets when its session changes and guards duplicate actions.
- TUI gradient separators use a bounded span ramp, retain exact display width,
  and preserve named/indexed color endpoints. Tiny status rows fit their width.
- Account action lists share a bounded row map between rendering and mouse
  selection, keep the selected action visible despite provider headings, avoid
  wrapped hit targets, and prioritize actions over details in short windows.
  Page navigation uses the visible list capacity; text clipping keeps graphemes.
- Standalone permissions viewing uses scope-based terminal restoration on early
  errors and unwinding, applies theme/palette adaptation, and supports grapheme
  deletion and cell-width description clipping.
- Smart model selection scrolls its highlight into view and snapshots metadata
  once per frame. Ranking scores remain finite for metadata-only entries and
  usage metrics avoid arithmetic overflow.
- Native desktop sizing fits small/high-DPI displays and permits compact
  windows. The browser profile uses the platform's persistent local data path,
  and profile creation failures report the affected path.
- Native title-bar and OS close requests share a frontend handshake that
  protects unsaved file edits and flushes composer state before confirming.
  The Windows launcher retains a bounded tail of stderr rather than all logs.
- Settings reads ignore stale/unmounted responses; mutation guards cover
  accounts, configuration, models, memory/schedules, and workspace selection.
  New memory text or workspace input survives completion of an older request.
- Media previews are keyed to their exact resource/retry so old content cannot
  flash during navigation. Abandoned previews skip base64 decoding and retain
  object-URL cleanup.
- Composer file suggestions expose loading/empty/error states, selection
  semantics, and keyboard scrolling. Caret restoration is tied to the current
  draft; filenames containing replacement metacharacters remain literal.
- Compact sidebar/workflow drawers manage focus and close on Escape, while
  desktop panels remain docked. Opening either compact drawer closes the other.
  Workflow tabs support arrow keys, Home/End, RTL direction, and panel semantics.
- Remaining diff surfaces and status text use theme-aware colors. Chat titles
  retain their complete text with CSS clipping, and sidebar empty states
  distinguish filtering from a workspace with no chats. Context menus are
  available with Shift+F10 or the menu key.
- Swarm inputs survive rejected submissions. File mention searches normalize
  Windows separators and stop scanning after reaching their result limit.

## Remaining implementation review

- Complete the screen-by-screen GUI review, including settings, provider/model
  onboarding, catalogs, previews, file tree, diff review, swarm, recon, workflow,
  and all empty/loading/error states.
- Complete TUI review across onboarding, composer, transcript, overlays,
  pickers, workspace and side panels, help, theme/capability fallbacks, Unicode,
  resize behavior, terminal restoration, and streaming performance.
- Review shared application and native GUI host behavior that affects startup,
  recovery, connection handling, resource use, and responsiveness.
- Inspect all resulting diffs and update affected assertions and documentation.
  Avoid cosmetic edits to unrelated domain files merely to increase file count.

## Deferred evidence required before completion

- GUI test suite and production TypeScript/Vite build.
- Repository gates from `AGENTS.md`: formatting, workspace and test compilation,
  library tests, and strict library Clippy using the prescribed target directory
  and MSVC environment. Keep strict and ordinary Cargo fingerprints separate.
- Render affected TUI fixtures and exercise narrow and wide layouts, focus,
  Unicode, keyboard navigation, resize, and terminal restoration.
- Visually exercise GUI dark/light themes, Arabic/English, compact and desktop
  windows, keyboard-only navigation, recovery, and streaming behavior.
- Measure Windows Terminal console-reader-to-frame-flush input latency while
  idle, after model selection, and during streaming, including median and tail
  latency. Preserve the bounded input queue and event ordering.
- Verify CI on the exact tagged revision before any publishing. No publishing
  or tagging has been performed as part of this work.

Passing a narrow regression test does not establish completion of the overall
modernization goal. Every remaining area needs implementation review and the
final end-to-end evidence above.
