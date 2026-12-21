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
- Chat accepts ZIP, plain TAR, single-file GZIP, and gzip-compressed TAR archives
  (`.zip`, `.tar`, `.gz`, `.tar.gz`, `.tgz`) with up to 64 MiB per compressed
  archive, a 64 MiB plain TAR input cap, and 16 MiB aggregate expanded-size cap per selection,
  24 files per archive, 128 records
  per archive, and two nested ZIP/TAR/GZIP levels (up to 128 extracted records
  across a selection). Declared
  ZIP sizes are checked before entries are read, while gzip TAR output is
  capped as it decompresses and plain TAR file contents are capped while reading entries. Safe
  PAX and GNU long paths are honored; sparse and size-overriding TAR metadata is rejected. Unsafe paths are rejected,
  and safe folder context remains in attachment labels. Supported text files
  from each archive are bundled with explicit file boundaries, so a code archive does
  not consume one composer slot per source file. Common extensionless project
  files such as README, LICENSE, Makefile, .gitignore, and common environment
  or formatter dotfiles join the readable bundle; normal prompt-size and
  per-kind limits still apply. Archive validation and extraction failures
  provide Arabic summaries when the interface is localized to Arabic. Large
  sent text attachments render a short preview first, with an explicit control
  to load the full contents.
- 7z, RAR, BZIP2, XZ, and Zstandard archives can be attached byte-for-byte
  under the existing 64 MiB upload cap. Since the composer has no extractor
  for those formats, it keeps
  them intact and tells users before sending that inspection or extraction
  depends on suitable system tools. The agent is told to check for an extractor,
  use a dedicated folder to avoid overwriting workspace files, and report when
  extraction is unavailable. Other uploaded documents now direct the agent to
  use Alphacode's `read` tool for text and modern Office/OpenDocument formats,
  try it for PDFs while explaining when this build lacks PDF extraction, follow
  continuations, and avoid reading binary bytes as plain text.
  Draft and sent-message chips label preserved archive uploads as
  archives with a dedicated archive icon, show their size, and let users
  reopen the saved upload; sent-history labels specify that reopening uses the
  default app. Copied draft backups and prompt references now also identify
  preserved files as archive attachments.
- The composer attachment button now says "Attach files" at every viewport
  width, rather than hiding its only visible text on narrow screens or implying
  that it only accepts archives. A mobile helper names the archive formats that
  unpack and those that stay intact. Its accessible label and tooltip explain the
  six-file cap, the 64 MiB/16 MiB limits for unpacked formats, and which archive
  formats stay intact. If no project is open, the disabled control now explains
  the workspace requirement in its tooltip and screen-reader description.
- Removing an attachment now restores keyboard focus to the next remaining
  attachment, the previous one when removing the last chip, or the attachment
  control when the list becomes empty. Failed upload cleanup keeps focus on the
  still-present chip so the user can retry.
- The window-level drop overlay now reports the six-attachment limit before a
  drop, matching the attach button instead of inviting a batch that must be
  rejected after processing.
- Binary uploads now capture their owning chat session as soon as attachment
  processing starts. Switching chats during archive expansion can no longer
  save a file under one session and attach its path to another draft.
- Attachment processing has a per-draft Cancel action. It stops before the next
  archive, file, or binary chunk, attempts to clean up incomplete binary
  uploads, and keeps attachments that completed before cancellation. The
  current batch stays locked until cancellation cleanup finishes, so a second
  batch cannot overlap it. The completion notice reflects that cleanup is best
  effort if the connection drops during cancellation, distinguishes whether
  any new files were added, and has a keyboard
  accessible 44px dismiss action that returns focus to the attachment control.
  If cancellation cleanup fails, the notice retains temporary upload IDs and
  offers a reconnect-aware retry; it cannot be dismissed until cleanup
  succeeds, and retries never target files already attached to the draft.
- Assistant-delivered workspace files appear as bilingual, keyboard-operable
  cards under the response that mentions them, with open and reveal-in-folder
  actions, plus a path-copy control with success and failure feedback. Path
  discovery and card matching understand English and Arabic
  handoff cues while respecting workspace boundaries and encoded filenames.
  Files discovered from a tool result are associated with their originating
  assistant message, so a concise response can still expose the generated file
  even when it does not repeat the path. On narrow screens the filename now
  wraps onto its own line and the three file actions retain 44px touch targets.
  Downloads show progress with cancel and retry controls; the confirmation can
  be dismissed without accidentally starting a second download.
- Chat images open into a full-size modal preview with an accessible close
  control, Escape handling, focus trapping, and focus return to the image.
- Screen-reader completion feedback is announced only for newly finished
  assistant replies, not while opening old history, with wording that identifies
  the assistant response. Transient
  markdown-render placeholders remain visual-only during streamed updates so
  assistive technology is not interrupted on each token.
- Composer text attachments, including ZIP bundles, can be inspected before
  sending. The preview renders at most 48 Ki characters and clearly states
  that the complete file will be included.
- Empty project chats offer localized starter prompts for project overview,
  bug finding, and local setup. Selecting one fills the composer for review;
  it does not send automatically.
- Ctrl/Command+K opens the sidebar and focuses chat search, including when the
  sidebar is closed. The field advertises the shortcut to assistive technology.
- Command-palette inputs for goals, plans, bookmarks, and renames use a
  localized in-app form instead of browser-native prompts.
- Attachment results remain attached to the draft that started them, and late
  ZIP or file errors no longer surface in a different conversation after a
  switch. Generated ZIP text bundles are included in draft persistence and
  restored into the same conversation after a reload when session storage has
  room.

Archive text bundles now show their archive origin and the number of included
files in the composer attachment chip, alongside the original bundle filename
and size. This makes it clearer what an archive upload contributes before the
user sends it. The count is read from the generated bundle filename, so text
inside the archive cannot affect it and sent message content and draft
persistence keep their current format.

Delivered file cards now use distinct image, report, and general-file icons,
making mixed handoffs easier to scan while retaining the existing open, copy
path, and reveal-in-folder actions.

Generated OpenDocument outputs (ODT, ODS, and ODP) now join the same chat
handoff detection as Office files, so assistant replies can show their file
cards. When the composer reaches its six-attachment limit, the disabled attach
control now explains that removing an attachment makes room for another.

The diff review path subheader now shows the source path before the rename
arrow and the destination path after it, instead of repeating the destination.

Discard confirmation now names the affected path and presents explicit
"Discard changes" and "Cancel" actions in an accessible labeled group.

The workflow panel's collapse, close, and tab buttons now have 44px minimum
touch targets on coarse-pointer devices, matching the existing task filter and
recovery controls.

The diff workbench buttons also receive a 44px minimum touch target on
coarse-pointer devices, covering file selection, view mode, refresh, staging,
commit, copy, and discard actions while preserving compact pointer-precise UI.

Recon findings now distinguish an empty collected-results set from filters that
hide existing findings. When filters produce no matches, a clear-filters action
restores the full findings list in one step.

Recon JSON exports now list the unique targets represented by accumulated scan
history and use a single-target or multiple-targets filename, instead of
labeling all accumulated results with only the currently edited target field.
The timestamp is labeled as the export time; individual scan times remain in
the run history. Export links are attached to the document for activation and
their object URLs are revoked after the browser has time to start the download.

Recon buttons, text inputs, and selects now have 44px minimum touch targets on
coarse-pointer devices, including the scan controls, tool list, metric cards,
result tabs, and finding filters.

Provider setup only says an API key is saved when a configured key connection
actually exists, avoiding a false saved-key hint for providers connected by
OAuth.
Changing provider or authentication method now immediately masks API-key input;
switching providers also clears the previous form values before showing the
new provider's setup fields.

Settings buttons, selects, text fields, textareas, and search inputs now have
44px minimum touch height on coarse-pointer devices across sections, while
keeping desktop controls compact.
The Usage and Health switch now uses labeled toggle-button group semantics,
matching its `aria-pressed` interaction instead of exposing incomplete tab
semantics without tab-panel or arrow-key behavior.
Settings search now offers a focused Clear search action when there are no
matches, so users can recover the full section list without relying on the
search field's browser-specific clear affordance.
The composer model picker provides the same no-results recovery for a loaded
model catalog and returns focus to its search field after clearing.

The file explorer's no-selection state now includes a direct Create a new file
action, using the same connection and workspace guards as the tree toolbar.
An empty workspace also presents this action inline with its empty-state
message, so the next step is visible without discovering the toolbar icon.
When no workspace is selected, the explorer now offers a direct project-folder
picker and reports picker errors through the existing session alert.
Starting a new picker attempt clears the prior session alert; cancelling the
picker leaves the selected workspace and chat unchanged. The action stays
disabled until the local engine connects, matching the chat welcome screen.
When file filtering returns no matches, the empty state now has a direct Clear
filter action, and clearing from either control returns focus to the search
field for continued keyboard use. When the workspace listing is capped, the
no-match state also warns that more matches may exist outside the loaded files.
If an archive or Office file cannot be rendered by the in-app reader, its
preview error now offers Open with default app alongside Retry. Both recovery
actions have 44px minimum height for comfortable pointer and touch use.
Connector probe progress and success, plus save/update notices, are now exposed
as live status messages; connector action failures remain assertive alerts.
Transcript search now has a dedicated Clear search control that keeps the
search open and returns focus to its input, separate from closing the search.
Quick Open's clear-search action now also returns focus to the filename field,
so keyboard users can continue searching immediately.
The workflow task list now offers Clear search in its no-match state, restoring
the current task filter without requiring manual query selection.
Its search field now also meets the 44px minimum touch height already used by
the task filter buttons.
Empty, all-cancelled, and fully completed workflow task lists now offer a Plan
another task action that opens a reviewable chat prompt without sending it.
The empty workflow Plan tab now also offers Create a plan and opens a fresh
reviewable planning prompt in chat.
File explorer search and inline path inputs now meet the same 44px touch
height as their actions; the action bar's cancel and confirm controls also
have consistent minimum width on coarse-pointer devices.
Changing workspaces now clears the explorer's old file filter along with its
file list and selection, so a new project does not inherit a stale no-results
state.
Composer attachment error summaries now preserve their line breaks, keeping
archive-specific and upload-specific recovery details readable as separate
items.

The composer model picker's search field now matches the 44px touch target
already used by its model options and trigger on coarse-pointer devices.

The tools catalog's buttons, search fields, and selects now use 44px minimum
touch targets on coarse-pointer devices, including category/risk filters and
tool detail actions.

The tool detail form now exposes requiredness to assistive technology, blocks
execution while required parameters are blank, and names the missing fields.
It renders booleans as choices, numbers as numeric inputs, and arrays/objects
as JSON editors; invalid numbers and JSON shapes block execution. Existing
schema defaults and first enum choices continue to prefill through the current
parameter initialization.

Delivered file actions (open, copy path, reveal in folder) now meet 44px touch
targets on coarse-pointer devices, matching the transcript's other primary
actions. Composer attachment preview and remove controls use the same target
size so users can manage archive contents on touch screens.

Code block actions for copy, line wrapping, expand/collapse, and HTML preview now use 44px
touch targets on coarse-pointer devices, matching the rest of the conversation
controls while keeping their desktop sizing unchanged. Code block headers can
wrap at narrow widths so the language label and actions stay within the code
surface.

The queued-guidance “Clear all” control now also meets the 44px touch target
on coarse-pointer devices without increasing its desktop height.

Draft-replacement and prompt-history recovery actions now use the same 44px
minimum target on coarse-pointer devices, keeping touch recovery controls easy
to hit without changing their desktop sizing.

Binary upload errors for CAD and document attachments now localize common size,
unsupported-type, invalid-name, and retry cases in Arabic; unusual daemon
details remain visible for diagnosis.

Composer progress now describes the current attachment stage and file count
while it reads files, expands archives, or uploads CAD and documents. The
polite live status tells screen reader users why sending is paused and advances
through the selected files without mixing progress between chats.

The chat transcript is now a named, keyboard-focusable region. Screen readers
can identify it as the conversation messages, and keyboard users can focus the
scroll container to read older or newer turns with standard scrolling keys.
The clickable conversation title now announces that it renames the chat and
includes the current title in its accessible name.

The empty-chat shortcut row now calls out file and archive attachments, making
the upload affordance easier to discover alongside the existing `@` and `/`
composer shortcuts.

Archive and direct-file handling now preserves PDF and modern ZIP-based Office
and OpenDocument formats as byte-exact uploads. The daemon enforces an explicit
extension allowlist and existing 64 MiB upload cap; the composer references the saved
path in the prompt, and sent chat messages show a document attachment card.
Saved document and CAD path references now restore with drafts after a webview
reload, alongside persisted text bundles. Browser image handles remain
memory-only. Removing an unsent saved binary attachment now discards its
completed upload from the owning session; cleanup failures are surfaced in the
composer while keeping the attachment available for retry. Sending and adding
files pause while cleanup is in progress. Text and image handling continue
through their existing paths.

Before sending, uploaded document and CAD attachment chips now show the file
extension and provide an action to open the saved upload with its operating
system default app. This gives users a way to inspect binary files extracted
from archives, which do not have a safe inline text preview. Open failures are
reported in the composer and leave the draft attachment intact.
Sent CAD and document attachment chips also retain their saved path in message
history and can reopen the uploaded file from the conversation.
Sent attachment chips now receive the same 44px minimum touch height as draft
attachment controls, so text previews and binary-file open actions stay usable
on touch screens. Eye and external-link icons make those actions visible in the
transcript without relying on hover tooltips.

The agent reader extracts text from PDF, modern Word, Excel, and PowerPoint
documents and templates (including macro-enabled OOXML), plus ODT, ODS, and ODP
files. Office ZIPs are capped at 64 MiB compressed, 16 MiB across extracted XML,
and 4096 entries; extracted text fits within one read page. Spreadsheet output
is built into that cap to prevent repeated shared strings from multiplying
memory use. Legacy binary
DOC/XLS/PPT files remain outside the upload allowlist because this reader has
no parser for them.

Delivered Office documents now open with the operating system's default app;
text, image, and PDF outputs continue to open in the workspace preview. A
failed native open reports an inline session error, and the reveal-in-folder
action remains available on the same card. Delivered ZIP, TAR, GZIP, 7z, and
RAR archives also use their default app from the chat card instead of opening
as editor content. Delivered archive cards now also use an archive icon so
their visual type matches the default-app action.

Corrected the ZIP ingestion comment to describe the actual sequence: JSZip loads
the directory, then unpacking checks record count and declared sizes before
streaming entries under a second expanded-byte limit. The previous warning
incorrectly described eager CRC verification that this path does not request.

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

## Additional chat and recovery polish

The transcript scroll region had duplicate `role` and `tabIndex` JSX props with
conflicting accessible labels. It now exposes one focusable region, reports the
chat title in its localized name, and retains the loading state. The composer’s
"Keep draft" and "Replace draft" recovery actions now have 44px minimum touch
height and visible keyboard focus styling.

These edits were reviewed from source only. Builds and checks remain deferred
at the user’s request.

Sent CAD attachment chips now open DXF, IFC, STL, and OBJ uploads through the
operating system's default app, matching their action label. They previously
went through the text workspace editor route even though CAD files have no safe
inline editor preview. The uploaded file remains available at its saved path.

Assistant-delivered CAD cards now show the CAD icon and describe their Open
action as launching the default app, consistent with the sent-attachment chips
and the application routing for DXF, IFC, STL, and OBJ files.

SVG belongs to the CAD upload family and is parsed by `cad_inspect`. Its
attachment action now routes to the operating system's default app, like the
other CAD formats, and assistant-delivered SVG cards use the CAD icon and
matching action label. This closes the prior mismatch where the chip promised a
native open but selected the workspace editor.

The message action toolbar remains visible on touch devices and now uses the
same 44px minimum target as the adjacent delivered-file and sent-attachment
controls. Copy and related message actions are easier to hit on touch screens.

Long-message `Show more` and `Show less` controls now have a 44px minimum height,
with padding and hover feedback that make the disclosure action easier to find
and activate on touch and pointer devices.

## Responsive and modal source review

The current compact layout keeps destinations available as icon tabs with
explicit accessible labels, adapts the composer send row under 540px, and uses
reduced-motion overrides for animation, transitions, and scrolling. Dialogs use
a shared focus trap with Escape handling and opener restoration; compact sidebar
and workflow drawers inert sibling content while open. This was reviewed from
source only. No live GUI surface was available for visual confirmation, and no
build or test commands were run at the user's request.

Failed non-cancelled binary uploads now retain their session/upload IDs when
best-effort cleanup also fails. The composer surfaces a per-draft cleanup retry
when the engine reconnects, instead of silently abandoning partial upload files.
Cleanup success copy is shared by canceled and failed uploads.

Pending binary-upload cleanup IDs now persist in session storage with their
owning draft key, so a webview reload does not erase the retry action while the
daemon still has a partial upload. Restored cleanup records show a retry notice
even though transient notice text is not persisted. New attachment batches are
paused while a cleanup retry is running; records added concurrently are retained.

Selecting a different tool in the catalog now resets its parameter defaults and
stale execution result before paint, preventing the previous tool's form from
flashing beneath the new tool heading.

Tool parameter empty-state options and scalar placeholders now localize their
required-choice, omit, default-value, and enter-value prompts in Arabic, in
line with the already localized parameter validation messages.


Welcome onboarding starter prompt chips and the folder-path action now have a 44px minimum height, bringing the first-run chat actions in line with touch target sizing used elsewhere.

Settings and Quick Open dialogs now take their accessible names from heading elements. Settings points to its visible heading; Quick Open exposes a localized screen-reader-only heading while preserving its compact search-first layout.

Delivered-file Open and Show in folder actions now return their async outcomes to the card. Each card disables duplicate actions while one is pending and announces progress, success, or failure in a live region; the app-level failure notice remains available.

Archive picker guidance now matches implementation: ZIP, TAR, GZIP, and TAR.GZ expand automatically within the compressed and expanded-size limits; 7z, RAR, BZIP2, XZ, and Zstandard remain intact and are not automatically unpacked. When a preserved archive is attached, a visible note explains this behavior and both size limits. The source assertion was updated to include standalone GZIP support.

Delivered-file actions now have visible state on the controls: Open becomes Opening, Opened, or Retry open, and Show in folder shows progress, success, or failure. Success and failure receive distinct token colors; screen-reader announcements remain. Added source assertions for action states. No tests or builds were run.

Preserved archive uploads now include BZIP2, XZ, and Zstandard alongside 7z and RAR. These formats are labeled as intact uploads for agent inspection, share the existing 64 MiB limit, are allowed by the daemon's binary-upload backstop, and receive the same extractor, dedicated-folder, and password-safety instructions. Added UI and daemon regression cases; no tests or builds were run.

Archive chips and delivered-file cards now show the full compound format for TAR.GZ, TAR.BZ2, TAR.XZ, and TAR.ZST attachments instead of only the final compression suffix. Added source assertions; no tests or builds were run.

The disconnected welcome screen now points users to its visible Enter folder path action instead of sending them to Settings for the same task. Updated the English and Arabic copy and added a focused source assertion; no tests or builds were run.

Conversation search now presents “No matches” as neutral feedback rather than an error state; the clear-search recovery remains beside the query. Added a source assertion; no tests or builds were run.

Composer effort choices now expand to 44px targets on coarse pointers. Composer and panel error recovery controls also retain 44px targets on narrow screens: the inline Dismiss button and expandable error details summary. Added source assertions; no tests or builds were run.

Partial-upload and cleanup notices now wrap long filenames and take the available row width, keeping Retry cleanup and Dismiss visible. Added source assertions; no tests or builds were run.

Message-action accessible names now distinguish editing/copying the user's message from copying the assistant response, while keeping the visible toolbar labels compact. Added source assertions; no tests or builds were run.

Message actions now have balanced 44px width and height on touch pointers, even when the visible Copy or Edit label is short. Added a source assertion; no tests or builds were run.

The compact sidebar workspace-error dismiss button now has a full 44×44px target instead of a narrow icon target with height-only touch sizing. Added a source assertion; no tests or builds were run.

The archive size notes now distinguish the 64 MiB input cap from the 16 MiB aggregate expanded-content cap. Plain TAR headers and padding are not counted as expanded file contents. No checks were run.

Readable text extracted from archives now shares the remaining prompt budget across the selected archives after accounting for the current draft and plain-text files in the same batch. A small allowance remains for attachment references. Files that do not fit or cannot be decoded are counted in a localized chip notice. In that case the original ZIP, TAR, GZIP, or TAR.GZ is also uploaded byte-for-byte through the existing document path, so the agent can inspect content omitted from the readable bundle. These archive formats are now accepted by the daemon upload backstop and shown as archives in sent messages. No tests or builds were run.

Archive text bundling now checks each extracted file's byte size against the remaining preview budget before reading it into an ArrayBuffer or decoding it. Oversized entries are skipped without the extra allocation, and smaller later entries remain eligible for the bundle. Added a focused regression case; no tests or builds were run.

Archive text bundling now checks the attachment cancellation signal before each file and after each asynchronous read. Cancelling during this stage stops before the next entry is allocated and returns through the composer’s existing cancellation cleanup flow. Added a focused regression case; no tests or builds were run.

Partial archive text bundles now include a compact note naming how many text files could not be shown and directing the agent to inspect the original archive when available. The note is included in bundle byte accounting, with space reserved before selecting file contents so the generated attachment stays within its prompt budget. Added a focused content assertion; no tests or builds were run.

When an archive fallback is sent, its omitted-file count now travels in the prompt reference and is parsed back into chat history. The sent archive card keeps the localized count beside its file name, so the user can see why the original archive is present after the composer closes. No tests or builds were run.

Plain TAR archives now charge only extracted file contents against the expanded-size budget; TAR headers and padding no longer cause false size-limit failures. The separate compressed-upload cap and declared/streamed expanded-content checks remain in force. Added a regression case using an archive whose raw TAR size exceeds its file-content budget. No tests or builds were run.

Mixed attachment batches now keep successful files sendable when another archive or file fails. Rejection details use a non-blocking attachment status; batches with no successful files still show the blocking error. A later successful attachment clears the previous partial-result notice, and a later partial result replaces it with current details. Added source assertions for these branches. No tests or builds were run.

Expanded archive attachments now retain their source archive name in draft metadata. Text bundles and extracted binary files show a compact localized “From [archive]” label in the composer, and the source survives chat switching and webview restoration without renaming files. Added source assertions; no tests or builds were run.

File Explorer's inline create/rename confirmation and failed-file retry buttons now have 44px minimum height, matching the touch sizing already used by the main composer and delivered-file actions. Loading, empty, and error states were reviewed from source; list and file-read errors already provide retry controls. Added source assertions; no tests or builds were run.

The header sidebar toggle was missing from the coarse-pointer 44px target rule even though tabs and header actions were included. Added it to the existing touch-target group and a source assertion. No tests or builds were run.

The composer Attach control now gives a specific disabled reason for missing workspace, chat loading/streaming, attachment processing, temporary-upload cleanup, and the attachment cap. The same localized reason appears in its tooltip and via aria-describedby, instead of describing only the missing-workspace state. Updated the related source assertions. No tests or builds were run.

On first launch, the welcome screen now exposes Connect a provider when the engine is connected and the model catalog reports no configured model, even before the user opens a workspace. Model selection remains tied to a workspace. Added a source assertion; no tests or builds were run.

The Models settings empty state now pairs the “connect a provider” explanation with a direct localized action to open Providers, in English and Arabic. Added a source assertion for that recovery path. No tests or builds were run.

The Recon Run button now exposes a localized disabled reason for an empty authorized target, disconnected engine, missing selected binary, or an active scan. The reason is available to assistive technology through aria-describedby and to pointer users through the tooltip. Added a source assertion; no tests or builds were run.

The Command Palette now uses a polite status region when a search has no matches, and listbox semantics only when command options exist. This keeps the empty message out of a listbox and announces changes to assistive technology. Added source assertions; no tests or builds were run.

Artifact shelf Open and Show in folder actions now include the artifact filename in localized accessible names and tooltips, so repeated controls are distinguishable. The existing coarse-pointer styling already gives these actions 44px minimum targets. Added source assertions; no tests or builds were run.

The workflow Artifacts tab now offers Copy path for each generated file. Relative paths are resolved against the artifact workspace; the control shows copied or failed state and announces the result. Added a source assertion. No tests or builds were run.

Workflow task dependency links and the return-to-task control now receive 44px minimum height on coarse-pointer devices. The dependency link keeps natural inline width so long dependency names can still wrap within task text. Added source assertions; no tests or builds were run.

The mid-turn composer button now says “Queue” (localized as “أضف للانتظار”) instead of the internal term “Steer”. Its accessible label and pending state explain that the message is added to the running turn's queue. Added a source assertion; no tests or builds were run.

Queued chat messages now show a total count and a visible sequence number on each item, so users can see the order before the running turn consumes them. Clear all has a 44px minimum touch target. Added source assertions; no tests or builds were run.
Attachment preview disclosure — the text preview header now says when the on-screen content is shortened and confirms the full attachment will still be sent. The existing preview cap remains unchanged.
Chat error recovery — retry, context compaction, workspace, and provider actions in failed-request cards now use 44px minimum-height touch targets for easier activation on touch screens.
Attachment chip controls — open, preview, and remove actions now have consistent 44px targets across pointer types, with visible keyboard focus. This complements the existing attachment-removal focus return and keeps touch behavior predictable.
Delivered-file actions — open, copy path, and reveal controls now use 44px minimum targets on desktop and touch devices, matching the chat’s other primary actions.
Delivered-file names — generated filenames and relative paths now wrap at natural word breaks or separators (and inside unusually long segments) instead of being ellipsized, so users can distinguish files without opening them first.
Unsupported image recovery — when the active chat cannot accept image attachments (a session ownership restriction), the send-block message explains the chat limitation and includes one action to remove all image attachments while retaining text, documents, and the rest of the draft. Focus returns to the next attachment control after removal.
Attachment chip labels — long filenames and extracted-from archive names now wrap within the chip instead of being truncated, keeping the archive source and bundle identity visible in crowded multi-file drafts.
Chat reading width — assistant prose now stops at 78 characters on wide windows to keep paragraphs readable; it remains responsive in narrow chat panes, with code blocks retaining their own overflow behavior and delivered-file cards unchanged.

Image availability wording — the blocked-send explanation now clarifies that image attachments are unavailable in this conversation, reflecting the session ownership rule rather than implying a model limitation.
Welcome actions — project picker and model/provider actions now share a 44px minimum height on all devices, matching the folder-path action and making the first-run screen easier to operate.
Attachment capacity — the composer now shows the six-file counter from the empty state (0/6), and its accessible label always announces the current count so users know the limit before opening the picker.
Message action semantics — copy and edit controls are now grouped with a localized accessible name that identifies whether they belong to a user prompt or an assistant reply.
Archive bundle recognition — extracted archive bundles now use the archive icon as well as the existing archive file-count label, distinguishing them from ordinary text attachments at a glance.
Archive preview context — the expanded text preview now names its source archive in both the visible header and accessible section label, so users can distinguish extracted content while inspecting it.
Archive preview source labels — long source archive names now wrap in the preview header while the full-file send notice keeps a reserved width, preserving both pieces of context in narrow composers.
Image rejection wording — attachment rejection summaries now describe image incompatibility as a limitation of the current conversation, matching the ownership-based rule used by the composer.
Listed generated-file delivery — the artifact path parser now carries an explicit “generated/created/delivered files” heading into subsequent Markdown list items, including inline-code paths and linked files. Ordinary “Files changed” lists remain excluded. Added focused source assertions; no tests or builds were run.
Delivered file types — generated file cards now show a localized format label below each name (for example, ZIP archive, TAR.GZ archive, PDF report, or PNG image) so users can identify outputs before opening them.
Oversized attachment recovery — file rejection messages now suggest choosing a smaller file or splitting the content, rather than only saying it is too large. Added a focused source assertion; no tests or builds were run.
Unsupported archive contents — rejected file types now list the accepted categories and supported unpacked archive formats, helping users replace or repackage unsupported entries. Added a focused source assertion; no tests or builds were run.
Sent archive-origin context — binary attachment references now carry the originating archive name into the sent prompt, and sent chat chips parse and display that source in history. Prompt-size accounting includes the added line. Added focused source assertions; no tests or builds were run.
Sent attachment chip readability — long archive entry paths and source archive names now wrap in sent chat history instead of truncating, preserving which binary file came from which archive.
Sent attachment accessible context — openable chat-history chips now include the source archive in their accessible names and tooltips, so repeated nested filenames remain distinguishable with assistive technology. Added a source assertion; no tests or builds were run.
Draft backup disclosure — copied composer backups now include image name and size references and explicitly say image pixels are not embedded. The warning tells users to save image files separately before reload; English and Arabic copy are provided. Added a source assertion; no tests or builds were run.
Sent text-preview disclosure — large sent attachments now state that the visible preview is shortened while the complete attachment was sent, in English and Arabic. Added a source assertion; no tests or builds were run.
Attachment format guidance — the unsupported-file summary now includes intact 7z/RAR archives alongside formats that the composer unpacks, matching the picker and upload behavior. Updated the focused source assertion; no tests or builds were run.
Attachment UI assertion alignment — updated stale source assertions to match the current “Attach files” label, always-visible attachment count, and complete archive-format guidance. Tests were not run.
Sidebar conversation descriptions — chat rows now expose their latest-message preview to assistive technology in addition to the visible title, while announcing active work or attention state separately. English and Arabic descriptions are localized. Added a source assertion; no tests or builds were run.
Chat file downloads — delivered-file cards now offer a direct download action for any regular workspace file, including archives. The GUI uses a dedicated binary-safe bridge action instead of the media preview path; the backend resolves the path within the selected workspace and enforces a 128 MiB cap. Downloads expose loading, retryable failure, and screen-reader status, and cancel if the card unmounts. Added source assertions; no builds or checks were run.
Chat download failure details — delivered-file cards now show the backend’s actionable download error inline and announce it to assistive technology. This makes workspace permission, missing-file, and size-limit failures understandable without guessing from a retry icon. Source assertions were updated; no builds or checks were run.
Bounded chat file downloads — the workspace download action now returns validated 1 MiB byte ranges instead of one base64 response for the whole file. The GUI assembles the binary Blob incrementally, checks offsets and stable file size, and retains the 128 MiB overall ceiling. This reduces transient copies and bridge message size for large archives. Updated source assertions; no builds or checks were run.
Chunked download regression coverage — added a focused backend test for byte-range clamping, first/middle/final chunks, out-of-range offsets, and workspace traversal rejection. The test is added but intentionally not run per the request to skip checks.
Download cancellation — delivered-file cards now let users cancel an active chunked download without leaving the conversation. Cancellation resets the card immediately, aborts the in-flight bridge request, and allows a fresh download attempt while the cancelled request settles. Updated source assertions; checks were not run.
Chat download progress — the delivery card now shows percentage progress as bounded file chunks arrive, then clears it on completion, cancellation, or failure. Progress is visual only so assistive technology does not receive a noisy live announcement for every chunk. Source assertions updated; no builds or checks were run.
Archive selection limits — composer help now says the 64 MiB compressed ceiling applies per archive while the 16 MiB expanded ceiling is shared across all selected ZIP/TAR/GZIP/TAR.GZ files. Updated the 7z/RAR contextual note and focused source assertions to match the actual selection budget. No checks were run.
Combined archive limit recovery — Arabic users now get a distinct explanation when several selected archives exceed the shared 16 MiB expanded-content budget, with a direct suggestion to remove an archive or choose smaller files. Per-archive oversize errors keep their separate message. Added a focused source regression assertion; no checks were run.
Download cancellation race — the GUI now checks the abort signal again immediately after each chunk response, before decoding or reporting progress. This prevents a late in-flight response from updating a card after the user has cancelled. Added a source assertion; no checks were run.
Download progress visualization — chat file cards now pair their percentage with a compact determinate bar. The bar exposes localized progressbar semantics and a bounded 0–100 value for assistive technology. Updated source assertions; no checks were run.
Text archive origin in sent history — text bundles extracted from archives now carry a JSON-quoted origin line in the sent prompt, draft backup, and prompt byte accounting. The history parser restores that origin to the text attachment chip and strips only the metadata line from the in-chat file preview, so extracted source content remains clean. Added source regressions; no checks were run.
Quoted archive-origin metadata — text, CAD, and document attachment references now encode archive names as JSON strings, so unusual filenames cannot break the following prompt metadata lines. Sent-history parsing decodes quoted origins and remains compatible with previously saved unquoted references. Updated focused accounting and parser assertions; no checks were run.
Archive-origin edge-case coverage — the sent text-attachment regression now uses an archive name containing both quotes and a newline, confirming the metadata stays on one physical prompt line and the original filename is recoverable. Added a source assertion for archive metadata in draft-backup copies. Tests were not run.
Archive chat-history integration assertion — the existing archive-bundling regression now includes the composer’s origin metadata line and verifies the history parser returns both the bundle contents and `project.zip` origin. The assertion was added without running the test.
Reuse sent archive text — sent text-attachment previews now offer “Attach this file again.” The composer restores the exact text and archive origin as a persisted attachment, so editing/replacing the current draft remains protected by its existing replacement confirmation. Added source assertions; no checks were run.
Reuse sent binary attachments — CAD and document chips with saved workspace paths now expose an accessible “attach again” action. The composer restores the existing path, size, and archive origin without creating another upload; text bundles use the same reusable-attachment event. Existing drafts still go through the replacement confirmation. Updated source assertions; no checks were run.
Reusable attachment validation — the composer now accepts path-backed sent files for reattachment only when their saved byte count is a positive safe integer within the 64 MiB limit. The chat card hides the reuse action for malformed or oversized historical references. Added source assertions; no checks were run.
Reused-file clarity — composer chips now label files reattached from sent history as “Reused from sent message,” with localized tooltip text that no new copy is uploaded. The marker survives draft persistence/restoration alongside the path and archive origin. Updated source assertions; no checks were run.
Archive cancellation regression coverage — source assertions now capture the cancellation fences after archive extraction, between binary upload chunks, and before cancelled results enter composer state; successfully completed attachments remain eligible for preservation. No checks were run.
7z and RAR handling clarity — attachment guidance now says these formats are uploaded intact for the agent to inspect, in English and Arabic. ZIP, TAR, GZIP, and TAR.GZ retain bounded automatic extraction. Updated focused source assertions; no checks were run.
Attachment processing visibility — archive extraction and multi-file uploads now show a compact indeterminate progress bar with a localized accessible label and current stage text; cancel remains alongside it. The animation respects reduced-motion preferences. Added source assertions; no checks were run.
Conversation title validation — saving a blank or whitespace-only title now keeps the rename field open and announces a localized error instead of silently closing without a rename. The field exposes its invalid state and clears the message when corrected. Added source assertions; no checks were run.
Delivered-file download confirmation — successful file downloads now briefly show a localized “Download started” message and check state, then return to the download action. The confirmation timer is cleared on retry, cancellation, or card unmount. Added source assertions; no checks were run.
Delivered-file action discoverability — the primary download control now has a visible localized label, changing to Cancel, Retry, or Done as its state changes. Other file actions remain compact icon buttons. Updated source assertions; no checks were run.
Partial attachment recovery — mixed-success batches now report the exact number of attached and skipped items. If the user cancels mid-batch, the notice distinguishes files preserved before cancellation from failed/skipped items instead of replacing the cancellation context. Updated source assertions; no checks were run.
Archive bundle count wording — a bundle containing one extracted text file is now named and labeled with singular “file”; plural bundles retain “files.” Composer recognition handles both filename forms. Added focused source assertions; no checks were run.
Full attachment-list guidance — when the six-item composer limit is reached, the attachment list now shows a localized instruction to remove an item before adding another. This makes the recovery path visible without relying on the disabled button tooltip. Added a source assertion; no checks were run.
Download failure announcement — removed the second generic screen-reader alert after a failed delivered-file download. The detailed inline error remains the sole alert; progress and success announcements remain available. Added a source assertion; no checks were run.
Attachment limit announcement — the attach button’s accessible name now gives its purpose and current count; the remove-a-file instruction is provided once through its description. This avoids repeating the same limit hint when assistive technology focuses the disabled control. Updated source assertions; no checks were run.
Narrow composer upload progress — at narrow composer widths the attachment stage message now gets its own row, with the progress indicator and Cancel action below it. The message can wrap without squeezing the cancel control. Added a source assertion; no checks were run.
Unsupported ZIP recovery guidance — encrypted and multi-volume ZIP errors now explain the limitation and give a concrete repackage/extract step in English and Arabic instead of generic corruption wording. Added focused source assertions; no checks were run.
Prompt-limit recovery detail — when the composed prompt exceeds its cap, the composer now shows the calculated size and the limit in English and Arabic, alongside the existing trim/remove suggestions. Updated source assertions; no checks were run.
Preserved archive password handling — agent instructions for intact 7z/RAR files now say to ask the user when a password is required and never guess. Existing dedicated-folder and unsupported-extractor guidance remains. Added a focused source assertion; no checks were run.
Unified send-block feedback — prompt size and unsupported-image errors now use one visible status shared by the send button and message field, avoiding duplicate live announcements while retaining danger styling and exact size guidance. Updated source assertions; no checks were run.
Message field blocker descriptions — the composer textarea now references the same shared send-block status as the send/queue action for connection, readiness, size, and attachment blockers. Removed separate duplicated size/image status nodes. Updated source assertions; no checks were run.

## Follow-up source review

Archive fallback — supported ZIP/TAR/GZIP files that cannot be unpacked locally, plus nested archives beyond the depth limit, now remain eligible for intact upload under the existing size and attachment limits. The composer explains the local preview failure while keeping the archive available to the agent. Added focused source assertions; no checks were run.
Archive guidance visibility — the persistent archive help note now appears for unpackable formats retained intact after a local extraction failure as well as for formats that are always uploaded intact. Its copy explains both paths and the original archive fallback. Added source assertions; no checks were run.
Attachment limit wording — the Attach button’s accessible description now says an original archive is prioritized when bundle text is omitted, subject to the six-file and upload-size limits. It no longer promises attachment when the limits can prevent it. Updated source assertion; no checks were run.
Compound archive chip labels — draft chips now identify preserved archives from the filename suffix, so compound extensions such as `.tar.bz2`, `.tar.xz`, and `.tar.zst` retain the archive icon and type label. Added a source assertion; no checks were run.
Archive lifecycle audit — confirmed compound archive suffixes are preserved byte-for-byte, identified as archives in sent chat history, and sent to agent file tools with archive-specific handling instructions. No lifecycle mismatch found in those paths.
Sidebar empty-state actions — “Open folder” and “Clear filters” now meet the 44px touch target, and the folder action has a visible keyboard focus outline. Added source assertions; no checks were run.
Workspace collapse touch target — on coarse pointers, project expand/collapse buttons now receive the same 44px minimum target as adjacent workspace actions. Added a source assertion; no checks were run.
Compact sidebar close — the mobile drawer close control now has a 44px square hit area and an explicit keyboard focus outline. Added a source assertion; no checks were run.
Compact archive hint — the narrow composer’s visible format hint now matches archive fallback and prioritization behavior without promising an upload that file limits may block. Updated the source assertion; no checks were run.
Conversation toolbar touch targets — bookmark, find, title, and actions controls now receive 44px minimum targets on coarse-pointer devices while retaining their desktop sizing. Added a source assertion; no checks were run.
Conversation search touch targets — previous, next, and close controls now use 44px targets on coarse-pointer devices. The search bar can wrap its input and controls when needed. Updated source assertion; no checks were run.
Disconnected welcome guidance — the reconnect notice now only mentions entering a folder path when that action is actually visible. With an open workspace, it explains that switching becomes available after reconnect. Updated source assertions; no checks were run.
Unavailable model-service recovery — when the backend reports the model catalog unavailable, the welcome screen now offers a direct provider-settings action instead of leaving users without a model setup path. Added source assertions; no checks were run.
Rejected archive contents recovery — when local extraction succeeds but attachment planning rejects one or more extracted files, the composer prioritizes the source archive for intact upload if the normal size and count limits permit it. The attachment notice explains the fallback. Added source assertions; no checks were run.

A production UI build was started before the user instructed us not to run checks or compiles. TypeScript reported a malformed Arabic handoff regex, duplicate click handlers, and type errors in attachment restoration, Blob inputs, transcript search refs, and workflow recovery. Source fixes were made by inspection. The build was not rerun, and no tests were run; these fixes remain unverified.
Arabic slash-command descriptions now avoid showing English backend help as Arabic copy, and command names and all five category labels are localized. Static command help retains its existing translations.
The slash-command option title rows now wrap at narrow menu widths, keeping command names, localized labels, and category chips readable instead of allowing one long label to crowd out the others.
Centered TUI transcript search now computes the caret offset from the complete rendered line, including the result counter and separator. This keeps the insertion point aligned with the query while centered mode is enabled.
Quick Open now bypasses the workspace listing cache only for the explicit retry after a load failure. Reopening the dialog after that retry uses the normal cached listing again.
Quick Open now clamps its active option to the current result count during deferred filtering. Enter and arrow navigation use that clamped selection, so a shrinking result set cannot leave keyboard selection beyond the visible options.
File Explorer now uses a localized, focus-managed discard dialog that names the affected path and offers Keep editing / Discard changes. Switching files, closing a dirty file, creating a replacement file, or deleting the open file or its parent folder resumes only after explicit confirmation; cancelling preserves the edits and the pending action.
Sidebar arrow, Home, and End navigation now pauses while deferred search results are updating. ArrowDown from the search field no longer focuses a chat row from the previous query during that brief transition.
Sidebar row keyboard navigation now ignores both the browser composition flag and the IME keyCode 229 sentinel, matching the search field guard and preventing navigation from consuming composition input.
Swarm submission failures now appear beside the corresponding task or message field instead of sharing a distant banner. Editing that field clears its stale failure while retaining the input for retry. Not checked or compiled, per user instruction.
The active swarm view now keeps the new-task launcher available after workflow activity arrives, so users can start another task and retry a rejected launch without losing the retained input. The task launch error sits below its input row in both empty and active layouts. Not checked or compiled, per user instruction.
Command Palette now clamps its active result to the current filtered list during render. Enter, the highlighted option, and `aria-activedescendant` stay aligned immediately when a query or category reduces the results. Not checked or compiled, per user instruction.
Settings provider search now offers a single Clear filters action when the combined text and connected-only filters hide every provider. This restores the full list and resets both controls together. Not checked or compiled, per user instruction.
Settings provider result counts now announce filtered count changes politely to assistive technology, including transitions between nonempty result sets; the existing no-results state remains announced. Not checked or compiled, per user instruction.
Diff Viewer now clamps its active file selection to the filtered list during render. If a search removes the previously selected tab, the first visible file is both previewed and highlighted immediately. Not checked or compiled, per user instruction.
Diff Viewer now shows a localized no-results state when its file filter matches nothing, with a Clear filter action to restore the list. Not checked or compiled, per user instruction.
Diff Viewer clears an open discard confirmation when the selected file or filter changes, preventing a stale destructive prompt from reappearing after the user moves on. Not checked or compiled, per user instruction.
Diff Viewer discard confirmation now receives keyboard focus when opened; Escape and Cancel close it and return focus to the Discard trigger. Not checked or compiled, per user instruction.
Diff Viewer no longer mounts an empty diff pane when the active file filter has no matches, allowing the no-results recovery state to use the full content area. Not checked or compiled, per user instruction.
Diff Viewer’s file search icon and input inset now use logical start/end spacing, keeping the filter control aligned correctly in Arabic RTL layouts. Not checked or compiled, per user instruction.
Diff Viewer file tabs now identify the compact staged marker to assistive technology, and the active file header displays explicit Staged and Unstaged badges for the current Git state. Not checked or compiled, per user instruction.
Quick Open now offers an explicit retry after full-workspace search fails, without requiring the user to alter the query. The retry clears the stale error and re-runs the current search. Not checked or compiled, per user instruction.
Quick Open now includes the full-workspace search error detail beside its indexed-results fallback and retry, instead of silently discarding the reason search failed. Not checked or compiled, per user instruction.
Workflow Tasks now offers a localized Show all tasks action when the Open or Needs attention filter has no items, giving users a direct way back from the empty state. Not checked or compiled, per user instruction.
Slash Commands Menu now shows the selected command’s usage syntax when it adds detail beyond the command name. The hint wraps in narrow layouts and stays left-to-right in Arabic. Not checked or compiled, per user instruction.
Conversation action and message menus now ignore React key events already handled by the shared native popup-menu handler, preventing Up/Down from skipping an item as focus advances twice. Not checked or compiled, per user instruction.
Shared popup menus now restore focus to their invoker after mouse or keyboard activation of a menu item. Outside-click dismissal still leaves focus with the clicked target. Not checked or compiled, per user instruction.
The TUI session picker uses its dedicated empty Active message when the trimmed query is empty, and returns to the search-specific no-match message for real queries. Whitespace-only queries follow the same trimmed semantics as filtering. Added a source regression case; not run, per user instruction.
Quick Open now offers Clear search in its no-results state and restores focus to the search field after clearing. Not checked or compiled, per user instruction.
The empty TUI composer now labels Enter with its actual action (send, run, add guidance, or new chat), matching the nonempty draft and preserving that primary hint at narrow widths. Added a buffer-level assertion; not run, per user instruction.
Quick Open hides Clear search while full-workspace lookup is pending or has failed, keeping the relevant search status and retry action visible. Not checked or compiled, per user instruction.
Tools Catalog now offers a localized Reset filters action when search, category, or risk filters hide otherwise available tools. The backend-empty state retains its refresh guidance. Not checked or compiled, per user instruction.
Tools Catalog returns focus to its search field after Reset filters, so keyboard users can continue refining immediately. Not checked or compiled, per user instruction.
Composer slash-command suggestions now remain visible with a localized no-match status when the query matches no commands, instead of disappearing while the slash menu is open. Escape dismissal stays handled by the composer. Not checked or compiled, per user instruction.
TUI composer guidance now identifies the Enter action for an empty draft as well as a nonempty one, including “add guidance” during streaming. The renderer keeps its existing very-narrow fallback that prioritizes the Esc stop control when both actions cannot fit. Added a source assertion at a normal width; not run, per user instruction.
When the GUI slash-command search has no matches, the composer textarea now retains its expanded combobox relationship to the visible status popup while exposing no active descendant. Not checked or compiled, per user instruction.
GUI welcome starter-prompt chips now expose the full prompt in their tooltip while keeping concise visible labels. Not checked or compiled, per user instruction.
Tools Catalog’s Skills tab now distinguishes an empty backend from a search with no matching skills and offers Clear search with focus returned to the shared catalog input. Not checked or compiled, per user instruction.
Tools Catalog’s empty Skills and tool results now announce their updated state politely to assistive technology; decorative empty-state icons are hidden from the accessibility tree. Not checked or compiled, per user instruction.
Tools Catalog’s MCP tab now distinguishes an empty server list from a search with no matching servers and offers a focused Clear search recovery. Its empty state is announced politely, with the decorative server icon hidden. Not checked or compiled, per user instruction.
Workflow Tasks now restores focus after Clear search or Show all tasks removes the recovery button, returning to the search field when available or the persistent All filter otherwise. Not checked or compiled, per user instruction.
Settings provider Clear filters now returns focus to the provider search input after restoring the provider list. Not checked or compiled, per user instruction.
Settings provider’s inline Clear filter control and Diff Viewer’s no-results Clear filter action now return focus to their persistent search inputs. Not checked or compiled, per user instruction.
Recon Dashboard’s findings Clear filters action now restores focus to the findings search field after resetting severity and text filters. Not checked or compiled, per user instruction.
Recon Dashboard now announces when a JSON report download is initiated without claiming the browser saved it. Not checked or compiled, per user instruction.
The TUI session picker’s empty Active hint now reflects search-mode controls accurately: Esc exits search and typing filters, while outside search `s` cycles filters and Esc closes the picker. Added a buffer-level assertion; not run, per user instruction.

Mobile composer guidance — send, steering, reconnect, and workspace hints now wrap below the editor on narrow screens instead of disappearing below the small breakpoint. Updated a focused source assertion. Not checked or compiled, per user instruction.

Delivered file count — assistant file handoffs now include the number of files in the response heading, making multi-file outputs easier to scan. Updated a focused source assertion; not checked or compiled, per user instruction.

Workflow artifact origin — the saved-files shelf now labels each item as shared in chat or saved from tool output, giving the file list useful context at a glance. Added a source assertion; not checked or compiled, per user instruction.

Archive upload guidance accessibility — when an archive is attached, the upload button now references the visible handling note through aria-describedby, so keyboard and screen-reader users can revisit unpacking and intact-upload behavior from the control. Added a source assertion; not checked or compiled, per user instruction.

Localized delivered-file count — the response file count now uses locale-specific digits in English and Arabic, matching the active chat direction and improving consistency for Arabic readers. Updated a source assertion; not checked or compiled, per user instruction.

Chunk-level upload feedback — large binary attachments now announce completed upload chunks in the composer status, so progress text advances while a file is in flight instead of appearing stuck until completion. English and Arabic are covered. Added a focused source assertion; not checked or compiled, per user instruction.

Parallel upload progress refinement — binary upload chunks are now aggregated across all files in the batch, so concurrent uploads cannot make the visible count jump between files. The status now reports total completed chunks against the batch total in both languages. Updated the source assertion; not checked or compiled, per user instruction.

Attachment list status — the composer attachment list now announces its current count against the six-file limit in English and Arabic, complementing the upload button count when users navigate into the list. Updated focused source assertions, including the archive-help description. Not checked or compiled, per user instruction.

Identity-safe archive recovery notice — the composer now associates upload outcomes with the original File object before saying an archive fallback was attached. Duplicate filenames and sizes can no longer produce a false recovery notice. Added source assertions; not checked or compiled, per user instruction.

Localized attachment progress and recovery counts — preparation, upload chunk totals, completion stages, and partial-success counts now use locale-specific digits. Arabic attachment status is consistent with the localized response file count. Updated focused source assertions; not checked or compiled, per user instruction.

Archive-first onboarding — the empty-chat starter prompts now include a bilingual archive-review task. It helps new users discover that ZIP/TAR uploads can be explored and summarized through the chat flow. Added a source assertion; not checked or compiled, per user instruction.

Archive starter prompt sequence — the first-chat archive suggestion now explicitly says the user can attach an archive first, then asks for structure and key-file summary. The chip only prefills the draft, and the wording makes the next step clear in English and Arabic. Updated source assertions; not checked or compiled, per user instruction.

Localized archive detail counts — archive-bundle file totals and omitted text-file counts now use locale-specific digits in draft chips and sent-message chips. Updated focused source assertions; not checked or compiled, per user instruction.

Localized delivered-file progress — download percentages now use locale-specific digits, and the progressbar exposes matching localized value text while retaining its numeric aria value. Added source assertions; not checked or compiled, per user instruction.

Download destination guidance — after a delivered file download starts, the chat card now tells users to check their device downloads in both the visible confirmation and screen-reader status. Updated a focused source assertion; not checked or compiled, per user instruction.

Arabic download percentage punctuation — the visible progress status now uses Arabic percent punctuation to match its localized digits and accessibility value text. Added a focused source assertion; not checked or compiled, per user instruction.

Extensionless GZIP text recovery — standalone GZIP archives that decompress to known text basenames such as README now keep a text/plain MIME type. This prevents the attachment planner from rejecting the restored file for having no extension. Updated focused archive source coverage; not checked or compiled, per user instruction.

Shared extensionless text classification — the composer now uses one shared known-basename set for standalone uploads, extracted files, and GZIP-restored files. Extensionless Makefile and dotfiles with no browser MIME type are accepted as text instead of being rejected as unsupported. Added focused classifier and archive source coverage; not checked or compiled, per user instruction.

### GUI streaming composer shortcut cue
- Added Enter to the streaming Queue button's accessible name. The textarea routes Enter to queue steering while a turn is active, so keyboard and screen reader users hear the shortcut on the button itself; busy and clearing states retain their progress names.
- Source inspected: GUI Composer keyboard handler and streaming Queue/Stop actions. No checks or compiles run per request.


Picker support for extensionless dotfiles — the native file picker now includes the known dotfile suffixes in its accept filter, matching the shared classifier for .env and project config files. Added a source assertion; name-only files such as Makefile remain available through text MIME matching or drag and drop because the native filter syntax only supports MIME types and extensions. Not checked or compiled, per user instruction.

Standalone GZIP prompt-budget accounting — readable text restored from a .gz file now consumes the same remaining prompt budget as text bundles from ZIP/TAR archives. When it does not fit, the composer keeps the original GZIP attached intact and reports why. Added focused source assertions; not checked or compiled, per user instruction.

### TUI onboarding action clarity
- Changed the onboarding status notice to distinguish the numbered suggestion shortcut, which sends immediately, from typing a custom prompt. The GUI starter buttons intentionally prefill instead of sending, so no cross-interface behavior change was made.
- Inspected TUI suggestion dispatch and GUI prefill handler/test. No checks or compiles run per request.


Archive preview omission clarity — when a readable archive bundle omits entries, the pre-send preview now says how many archive files are not shown instead of implying that the preview contains the full file. It avoids claiming the original archive is attached when attachment limits may prevent that. Added English and Arabic source assertions; not checked or compiled, per user instruction.

### GUI model picker announcements
- The closed composer model trigger now exposes ria-busy while the catalog loads and a polite status announcement for loading or an empty/unavailable model list. The open picker already announced loading internally; this covers state changes before it is opened.
- Source inspected: composer model state derivation, trigger and picker empty/loading branches, plus the TUI model browser's loading/error/empty recovery copy. No checks or compiles run per request.


Sent archive omission guidance — sent-message chips now distinguish an attached original archive from a readable text bundle with missing entries. The bundle chip tells users to check whether the original archive is among the sent attachments, avoiding an assumption that omitted contents remain available. Added English and Arabic source assertions; not checked or compiled, per user instruction.

### GUI model picker recovery
- The empty model picker now offers a keyboard-focus-visible route to provider settings when the model service is unavailable as well as when the catalog is reachable but has no models. Its label distinguishes opening settings from checking them.
- Source inspected: catalog availability state and the existing provider-settings action. No checks or compiles run per request.


Archive omission source naming — sent text-bundle warnings now refer to the full archive source label displayed above the warning. This avoids splitting on a separator that can also occur in a valid filename, while keeping availability conditional. Updated focused source assertions; not checked or compiled, per user instruction.

### GUI history search clear control
- Increased the icon-only Clear search target to the shared 44px size and added a visible keyboard focus outline. Activating it still clears the query and returns focus to the search field.
- No checks or compiles run per request.


- Matched the neighboring Favorites-only history filter to the same 44px hit target and visible keyboard focus outline as Clear search.


- Added a focused source regression assertion for both sidebar history filter controls' target size and keyboard focus styling; left it unrun per request.

### Archive fallback guidance
- Clarified that unsupported password-protected and multi-part ZIP archives may need local preparation before upload, and that intact fallback depends on attachment limits.
- Aligned the compact composer hint and detailed archive note in English and Arabic; added source assertions without running checks per request.

### Sent attachment actions
- Increased the sent text attachment's full-preview toggle and “attach again” action to 44px minimum height, with comfortable horizontal padding and visible keyboard focus.
- Added source assertions; checks and compiles remain unrun per request.

### Archive guidance coverage
- Updated the existing composer help assertion to match the current English and Arabic archive fallback guidance, including password-protected and multipart ZIP recovery steps and upload-limit wording.
- No checks or compiles run per request.

### Archive cancellation recovery wording
- Removed an unconditional “attached intact” success claim from the partial attachment notice. If a user cancels during upload, a fallback archive may not have completed; the notice now describes the conditional fallback and points to per-file handling details.
- Updated focused source assertions; no checks or compiles run per request.

### Upload cleanup retry status
- Changed the cleanup retry confirmation to say the attempt finished, avoiding a false claim that the pending queue is empty when another cleanup failure arrives during the retry.
- Added English and Arabic source assertions; checks and compiles remain unrun per request.

### Sent text attachment download
- Added a direct Download file action to expanded sent text attachments. It saves the full text payload with the original basename, alongside the existing preview and reattach actions.
- Added English and Arabic source assertions; no checks or compiles run per request.
- Added visible and screen-reader confirmation after the browser download starts, consistent with generated-file cards.
- Added a localized retry state and screen-reader error announcement if the browser cannot start the download.
- Cleans up the temporary anchor and object URL when download startup throws.
- Added Copy contents for full sent-text payloads, including readable archive bundles, with localized success and error feedback.

### Sent binary attachment recovery
- Added a download/retry action to sent binary document and CAD chips, including preserved archive attachments. The action supports cancellation and reports localized progress state, completion and errors.
- Connected the workspace transfer callback to the chip's localized percentage progress bar and accessible progress value.
- Allowed the chip and its open/download/reattach controls to wrap in narrow transcript widths, preserving usable targets on small screens and in RTL.
- Cleans up the temporary anchor and object URL if the browser fails while starting a binary download.
- Added focused source assertions; no checks or compiles run per request.

### Archive fallback assertion alignment
- Replaced an outdated archive test assertion that still expected the canceled-upload false-success wording with assertions for the current conditional fallback notice in both locales.
- No test or compile was run.

### Expandable pre-send attachment preview
- Added an accessible full-content toggle for draft text and readable archive-bundle previews that exceed 48 KiB. It only changes the visible preview; the complete attachment remains what gets sent.
- Expanded previews receive a taller, viewport-bounded scroll area so users can inspect more content at once.
- Added English and Arabic source assertions without running checks or compiles.

### Sent archive bundle identification
- Sent readable archive bundles now retain an archive icon and localized extracted-file count in the message chip, matching the draft chip and making the bundle distinct from ordinary text attachments.
- Added English and Arabic source assertions; no tests or compiles run per request.

### Attachment limit recovery
- Updated skipped-file summaries to tell users to remove an existing attachment and retry after a batch or archive expansion hits the six-file limit.
- Added English and Arabic source assertions; no checks or compiles run.

### Partial upload and cleanup notices
- Kept the batch's attached/skipped summary visible alongside a temporary-upload cleanup failure, and preserved it after cleanup retry succeeds.
- Marked cleanup failure as an alert while leaving the batch result as a polite status; updated source assertions without running checks.


### GUI slash command no-match guidance
- Reworded the empty slash-command menu to offer the actions that actually work: keep typing to refine or press Esc to dismiss. Added a focused source assertion; no checks or compiles run per request.

### GUI Arabic slash command search
- Arabic command names shown in the slash-command picker now participate in search, so users can find commands using the translated labels as well as command names and descriptions. Updated focused regression assertions; no checks or compiles run per request.
- Arabic search also ignores common diacritics and tatweel, so labels such as `تفكير معمّق` match when typed without the shadda. Added a focused regression assertion; not run per request.

### GUI Quick Open full-workspace search status
- When Quick Open has initial indexed matches but is still searching a larger workspace, it now keeps a polite status visible below the results so users know the list may still change. The result-limit notice waits until the broader search settles to avoid competing status messages. Added focused source assertions; no checks or compiles run per request.
- Quick Open result rows expose the complete normalized path on hover when the filename or directory text is visually truncated, helping distinguish similarly named files. Added a source assertion; not run per request.

### GUI scheduled job recovery
- Settings now offers an inline Retry action beside schedule loading errors, so users can recover directly from the affected panel without scrolling back to the section refresh control. Not checked or compiled, per user instruction.
- Empty memory and schedule status regions are now omitted while their load errors are visible, avoiding blank status placeholders beside the error message.
- Account switch controls now include the destination identity in their accessible names, so multiple “Switch” buttons can be distinguished without relying on adjacent row text.
- The accounts section explains when reconnecting is required before provider connection or account actions are available, and when a running response must finish before switching accounts.
- Account switching now announces its in-progress state in the accounts section while the request runs.
- The account being switched now shows its own spinner and busy state, making progress visible in the corresponding row.
- Logout controls now announce a row-specific busy state while signing out, matching the existing row spinner for screen-reader users.
- Truncated account identities and provider metadata now expose their full text on hover, preserving compact rows without hiding the details.
- Provider and account header actions wrap when the Settings panel is narrow, preventing the refresh and model shortcuts from crowding the section title.
- Provider authentication choices and active connection actions can wrap within their panel on narrow screens, keeping controls usable without horizontal overflow.
- The manual provider sign-in submit button stays disabled until a code or callback URL is entered, preventing a visible no-op action.
- Pending manual sign-in input is cleared when the user changes providers, preventing a stale callback code from carrying into another provider’s flow.
- Logout failures now surface in the account section even when the affected provider is not the currently selected provider.
- Successful account switches and sign-outs now report their result in the account section even when the provider detail panel is not selected.
- Account action success messages name the account or provider that was switched or signed out, clarifying outcomes in multi-account lists.
- Generated account success messages isolate account names bidirectionally in Arabic and other mixed-direction text.
- Refreshing the signed-in account list clears stale switch/logout errors before presenting the updated account state.

### TUI composer newline discoverability
- The draft footer now advertises both supported modified Enter chords as `Shift/Alt+Enter` for newline insertion, matching the input handler and the detailed keyboard reference. Updated the buffer assertion; not run per user instruction.


### GUI sidebar primary action sizing
- Raised the New Chat action to the shared 44px minimum height and added a visible keyboard focus outline. Added a source assertion alongside the history filter sizing assertions; not run per request.


### TUI session search footer action
- The session picker footer now says Esc exits search when the query is empty and Esc clears a nonempty query. Added a render assertion for the empty-query footer. No checks or compiles run per request.
- The search bar hint now follows the same distinction: Esc exits search when the query is empty and clears a nonempty query. Added a buffer assertion for the empty-query hint; no checks or compiles run per request.


### GUI conversation copy error recovery
- Added a touch-sized, keyboard-focus-visible dismiss control to the conversation copy error alert so users can clear feedback after reading it. Added a source assertion; no checks or compiles run per request.


### TUI live-session picker footer
- The live Claude session footer now retains Space select and the configured alternate Enter action alongside takeover. Added a buffer-level regression assertion for both hints. No checks or compiles run per request.


### GUI recon findings keyboard focus
- Added explicit focus-visible outlines to the findings search field, severity selector, and Clear filters action. No filter behavior changed; no checks or compiles run per request.


- Extended recon toolbar focus visibility to the tool selector, target and argument fields, Run, Refresh, and Export controls. Refresh and Export are explicitly non-submit buttons.


### GUI diff file filter focus
- Added an explicit keyboard focus outline to the diff viewer's file filter, which previously suppressed its outline while only changing the border color. No checks or compiles run per request.

- Applied the same outline to the commit-message field in the diff viewer.


### GUI file explorer focus visibility
- Restored keyboard-only focus outlines for the file action path field and editable file textarea, both of which suppress the browser's default outline. The search field keeps its existing wrapper-owned focus ring. No checks or compiles run per request.


### GUI file explorer touch toolbar
- Added 44px minimum hit targets for the New File, New Folder, and Refresh icon buttons on coarse-pointer devices. Desktop spacing remains compact.


- Also sized the File Explorer's Clear search control to 44px on coarse-pointer devices; it keeps clearing the query and returning focus to the search input.


- Raised the file tree's Show more action from 32px to 44px and added an explicit keyboard focus outline.

- Strengthened the File Explorer search wrapper's focus state with a visible ring around the field.


### GUI command palette focus visibility
- Restored a visible gold focus outline on the command palette search input, which suppresses the default outline and receives focus when the palette opens.


### GUI workflow filter sizing
- Raised workflow task filter chips from 32px to a 40px baseline on desktop; coarse-pointer devices retain the existing 44px targets.


### GUI provider connection announcements
- Scoped the provider connection live status to the changing phase label instead of the whole notice, which contains Open login page and Cancel buttons. The interactive controls remain ordinary buttons outside the status region.


### GUI provider connection touch targets
- Added coarse-pointer 44px sizing for Open login page, Cancel, and verification-code submission buttons inside the provider connection notice.


### GUI provider controls touch sizing
- Scoped 44px minimum touch targets across Settings provider controls, including Connected only, account actions, and the clear-filter button. The clear button keeps its compact visual size on desktop.


### TUI narrow help footer
- Made the help overlay close hint fit the narrowest interior widths: it uses “Close” at five columns, “Esc” at three or four, and a close glyph below that, avoiding clipped text while retaining the actual key where it fits.


### GUI starter prompt accessible names
- Starter prompt buttons now announce that they insert the selected prompt into the message box, in English and Arabic.

### GUI dictation status clarity
- The live dictation status now labels interim recognized speech as a draft and explains that audio processing depends on the recognition service in use, in English and Arabic. This distinguishes text appearing in the composer from a submitted prompt.

### GUI reconnect state continuity
- Kept the engine connection notice in one banner across disconnected and connecting states. Starting a retry now visibly changes the banner to “Reconnecting” and announces the draft remains available, while removing the retry button until another attempt is possible.

### GUI archive filename portability
- Archive expansion now skips entries with Windows-reserved device names, invalid filename characters, trailing dots or spaces, or an overlong path component. The 255-character bound applies to each filename component, not the whole nested path, so valid deep archive paths remain usable. Added focused source assertions; not run per request.

### GUI compressed archive capability guidance
- Clarified that ZIP, TAR, and GZIP unpack locally, while 7z, RAR, BZIP2, XZ, and Zstandard are uploaded intact and may need local extraction before the agent can read their contents. Updated the corresponding source assertions; not run per request.
- The agent read tool now returns a bounded text preview directly from uploaded ZIP, TAR, TAR.GZ/TGZ, and standalone GZIP files. It skips binary entries and caps compressed size, entry count, expanded bytes, and output size. Capped previews now recommend a smaller archive or a specific extracted file instead of implying extraction happened on disk. Added focused source regression cases; no checks run per request.
- Replaced the repeated inline archive notes with one expandable, accessible “Archive handling and limits” disclosure after an archive or archive-derived attachment is present. The compact mobile hint stays available before attachment and is hidden while the full disclosure is present.

### GUI model picker keyboard guidance
- Added a visible, screen-reader-readable footer to the model picker with Arrow-key navigation, Home/End, Enter to select, and Esc to close. The TUI browser already exposes its corresponding search and hotkey hints.


### TUI onboarding keyboard guidance
- Onboarding choice screens now advertise arrow and Tab navigation with Enter confirmation. Import review uses a separate hint for moving through login rows, setting each inclusion choice, and toggling it with Space.

### GUI file preview retry guidance
- File-content errors now explain that the engine must reconnect before the disabled retry action can work, in English and Arabic.

### GUI Git diff retry guidance
- When Git diff loading fails while the engine is disconnected, the error state now explains why Retry is disabled and that reconnecting is required, in English and Arabic.

### GUI upload cleanup retry guidance
- When temporary upload cleanup is pending while the engine is disconnected, the composer now says to reconnect before retrying cleanup, in English and Arabic.

### GUI delivered file follow-up
- The composer’s keep-or-replace notice now says how many current attachments will be removed by replacing the draft, in English and Arabic, so a delivered-file handoff cannot hide that consequence.
- Delivered file card controls now share a labeled action group. On narrow screens they move together onto a dedicated row, keeping file details readable and touch targets intact.

### GUI delivered file action labels
- Delivered-file hover titles identify the affected path for attach, download, and show-in-folder actions, including progress, success, and retry states. No checks or compiles run per user instruction.

### TUI model detail readability
- The selected model detail column now wraps long provider, capability, and route-detail text inside the available terminal width instead of clipping it horizontally. No checks or compiles run per user instruction.

### GUI file explorer disconnected state
- When the workspace file list is empty and the engine is disconnected, the explorer now says it is waiting to load files instead of reporting that the workspace has no browsable files. Search no-match and explicit listing-error states retain their existing messages. Invalidated list requests also clear the loading state when the explorer deactivates or the engine disconnects, keeping refresh available after reconnection. No checks or compiles run per user instruction.

### GUI diff file identification
- Diff file tabs expose the full path on hover and in their accessible name, alongside localized addition and deletion counts, so truncated or duplicate basenames remain distinguishable. No checks or compiles run per user instruction.

### GUI diff file navigation
- The file strip now reports the selected file's position among the current matches in English and Arabic, making large change sets and active filters easier to navigate. Refreshes preserve the selected path within the active filtered results when it remains present, even if Git changes the result order. No checks or compiles run per user instruction.

### GUI file tree action targets
- File and folder rename, delete, and new-file controls now have 32px minimum hit areas, larger icons, and explicit focus-visible outlines. The compact row actions remain discoverable on hover and keyboard focus. No checks or compiles run per user instruction.

### TUI session picker live selection
- Session-list rebuilds still preserve the selected session by ID. If that session disappears from the active view, selection now moves to the nearest remaining session row around its prior position instead of jumping to the first result. No checks or compiles run per user instruction.

### TUI model browser live selection
- Filtered model-list rebuilds now retain the selected model/provider/API route by identity across catalog insertions, removals, and resorting. If that route no longer matches, the prior row position is clamped to the remaining results. No checks or compiles run per user instruction.

### GUI telemetry technical labels
- Long provider and Git branch labels are bounded and truncated in the telemetry bar, with full hover titles retained. Provider and branch strings render inside left-to-right isolates so punctuation and path-like text remain readable in Arabic layouts. No checks or compiles run per user instruction.

### TUI model browser keyboard hint
- The model browser now labels Escape as resetting filters, matching its actual key mapping, instead of promising to close the browser. The top hint selects whole shortcuts that fit the available width and retains Enter/select and Esc/reset before secondary navigation hints. No checks or compiles run per user instruction.

### GUI swarm filter recovery target
- The roster-level clear-agent-filter action now uses a 44px minimum touch target and visible keyboard focus, matching the clear action in the empty message state. No checks or compiles run per user instruction.

### GUI swarm filtered activity
- When an agent filter hides every swarm board message, the empty state now names the selected agent and offers an inline, keyboard-visible clear-filter action. Agent names are direction-isolated in Arabic and English layouts. No checks or compiles run per user instruction.

### GUI workflow availability wording
- Workflow tabs now distinguish an explicitly unavailable workflow state from an unknown state that is still loading. Specific backend details remain visible; unavailable states without detail get a localized explanation instead of a perpetual loading message. No checks or compiles run per user instruction.

### GUI recon scan error dismissal
- The recon scan error banner now has a localized, keyboard-focusable 44px dismiss action, allowing users to clear a stale error without editing their target. No checks or compiles run per user instruction.

### GUI terminal suggestion sizing
- Terminal suggestion details now shrink and truncate within a bounded portion of each row, keeping the command or path label visible in narrow panes. The row tooltip retains the complete suggestion detail. No checks or compiles run per user instruction.

### GUI terminal long error output
- Long stderr output now collapses to a bounded preview with its own expand/collapse action, matching stdout's protection against noisy commands burying terminal history. Both stdout and stderr toggles identify their controlled output region for assistive technology. Copy still includes the full stderr. No checks or compiles run per user instruction.

### GUI chat attachment handoff and archive recovery
- Delivered-file replacement prompts now preview how many incoming attachments and their first filenames, alongside the count of current attachments that replacement removes. Handoffs exceeding the composer attachment limit are rejected with a localized explanation instead of being silently truncated.
- The drag overlay reports remaining attachment slots for the current draft. Empty compressed archives remain attachable intact and explain that they contained no extractable files.
- If attachment processing is cancelled after some files finish, the final status preserves the completed count and confirms those files and existing attachments remain. The conversation toolbar title can shrink and truncate in narrow windows while preserving room for its action controls. No checks or compiles run per user instruction.
- The attachment button's accessible name now announces its action and current capacity without repeating the full archive-limit paragraph on every focus; detailed archive handling remains available in the composer help. No checks or compiles run per user instruction.
- Collapsed archive handling guidance is now available as soon as a workspace is open, before users choose an archive. The upload button has a short assistive-technology hint directing users to expand it above the message box. No checks or compiles run per user instruction.
- Delivered-file reattach tooltips and accessible names now explain that an existing composer draft can be kept or replaced, matching the confirmation shown on activation. No checks or compiles run per user instruction.
- A failed delivered-file reattach action now says “Retry attachment” in the button and accessible name; the neighboring alert retains the specific failure reason. No checks or compiles run per user instruction.
- Composer text previews now derive text direction from file contents, so Arabic documents display naturally while code styling and bounded scrolling remain intact. No checks or compiles run per user instruction.
