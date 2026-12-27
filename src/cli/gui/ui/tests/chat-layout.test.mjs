import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

let [app, sidebar, conversation, composer, workflowPanel, css, scroll, headerBar, commandPalette, fileExplorer] = await Promise.all([
  readFile(new URL('../src/App.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/layout/Sidebar.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/views/ConversationView.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/workflow/WorkflowPanel.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/index.css', import.meta.url), 'utf8'),
  readFile(new URL('../src/utils/scrollFollow.ts', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/layout/HeaderBar.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/modals/CommandPalette.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/workbench/FileExplorer.tsx', import.meta.url), 'utf8'),
]);
// UI labels live in the en/ar catalog (tx migration); source-scan label
// assertions check component + catalog together.
const catalog = (await Promise.all([
  readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8'),
  readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8'),
])).join('\n');
app += catalog; sidebar += catalog; conversation += catalog; composer += catalog;
workflowPanel += catalog; headerBar += catalog; commandPalette += catalog; fileExplorer += catalog;

test('chat and sidebar keep independent scroll containers', () => {
  assert.match(sidebar, /role=\{hasAnyContent \? 'region' : undefined\}[\s\S]*?tabIndex=\{hasAnyContent \? 0 : undefined\}[\s\S]*?className="ac-history-list flex-1 overflow-y-auto/);
  assert.match(css, /\.ac-history-list\s*\{[^}]*min-block-size:\s*0;[^}]*overscroll-behavior:\s*contain;/s);
  assert.match(css, /\.ac-history-list:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--ac-info\)/s);
  assert.match(conversation, /className="ac-transcript flex-1 min-h-0 overflow-y-auto/);
  assert.doesNotMatch(conversation, /className="ac-transcript[^\"]*\bpx-4\b/);
  assert.match(css, /\.ac-composer\s*\{[^}]*border:\s*0;/s);
  assert.match(css, /\.ac-composer-editor\s*\{[^}]*border:\s*1px solid var\(--ac-border\);/s);
  assert.doesNotMatch(css, /\.ac-composer-editor\s*\{[^}]*border-block-end:\s*1px/s);
  assert.match(css, /\.ac-composer-editor:focus-within\s*\{[^}]*border-color:\s*var\(--ac-border-glow\);/s);
  assert.match(css, /\.ac-composer-editor:has\(textarea:focus-visible\)\s*\{[^}]*outline:\s*2px solid[^}]*var\(--ac-info\)/s);
  assert.match(composer, /ac-composer-send-row flex items-center justify-between gap-2 px-3 pb-2\.5 pt-2/);
  assert.doesNotMatch(composer, /ac-composer-send-row[\s\S]{0,120}borderTop:/);
  assert.match(composer, /className="ac-composer shrink-0/);
});

test('chat completion announcement is reserved for finished assistant replies', () => {
  assert.match(conversation, /message\.completed && !isUser && entering && <span className="sr-only" role="status">\{tx\(isAr, 'conversationViewAssistantResponseComplete_7b0f2a'\)\}<\/span>/);
});

test('transient markdown rendering does not repeatedly announce streaming updates', () => {
  assert.match(conversation, /<p data-markdown-pending aria-hidden="true" className="my-2 text-xs text-\[var\(--ac-text-dim\)\]">\{tx\(isAr, 'conversationViewRenderingFormattedMessage_1bb446'/);
  assert.doesNotMatch(conversation, /<p data-markdown-pending role="status"/);
});

test('conversation rows expose recent message previews to assistive technology', () => {
  assert.match(sidebar, /chat\.preview && chat\.preview !== chat\.title[\s\S]*?sidebarLatestMessageV0_1ad533', \{ v0: chat\.preview \}/);
  assert.match(sidebar, /aria-description=\{chatDescription \|\| undefined\}/);
});

test('message actions name the user or assistant content they copy', () => {
  assert.match(conversation, /aria-label=\{tx\(isAr, 'conversationViewEditYourMessage_724101'\)\}/);
  assert.match(conversation, /isUser \? tx\(isAr, 'conversationViewCopyYourMessage_15373a'\) : tx\(isAr, 'conversationViewCopyAssistantResponse_afe5e9'\)/);
});

test('message action buttons have balanced touch targets', () => {
  assert.match(css, /@media \(hover: none\), \(pointer: coarse\) \{\s*\.ac-message-actions \{[^}]*opacity: 1 !important;\s*\}\s*\.ac-message-actions button \{\s*min-inline-size: 2\.75rem;\s*min-block-size: 2\.75rem;/);
});

test('conversation title editing explains and retains an empty title instead of silently closing', () => {
  assert.match(conversation, /if \(save && !next\) \{\s*setTitleError\(true\);\s*return;\s*\}/);
  assert.match(conversation, /aria-invalid=\{titleError \|\| undefined\}/);
  assert.match(conversation, /aria-describedby=\{titleError \? titleErrorId : undefined\}/);
  assert.match(conversation, /role="alert"[^>]*>\{tx\(isAr, 'conversationViewTitleCannotBeEmpty_8765bc'/);
  assert.match(conversation, /setDraft\(title \|\| ''\); setTitleError\(false\); setEditing\(true\)/);
});

test('delivered file download confirms when the browser download starts', () => {
  assert.match(conversation, /'idle' \| 'loading' \| 'complete' \| 'failed'/);
  assert.match(conversation, /setDownloadStatus\('complete'\);\s*downloadTimer\.current = window\.setTimeout\(\(\) => setDownloadStatus\('idle'\), 2400\)/);
  assert.match(conversation, /Download started\. Check your downloads\./);
  assert.match(conversation, /downloadStatus === 'complete' \? 'download-complete'/);
  assert.match(conversation, /downloadStatus === 'complete' \? <Check/);
  assert.match(conversation, /else if \(downloadStatus === 'complete'\) \{\s*window\.clearTimeout\(downloadTimer\.current\);\s*setDownloadStatus\('idle'\);/);
  assert.match(conversation, /downloadStatus === 'complete' \? tx\(isAr, 'conversationViewDismissDownloadStatus_257999'/);
  assert.match(conversation, /className="ac-delivered-download"[\s\S]*?<span>\{downloadStatus === 'loading' \? tx\(isAr, 'cancel'\)/);
  assert.match(conversation, /tx\(isAr, 'workspacePreviewDownload_adecfa'\)/);
  assert.match(css, /button\[data-action-state="download-complete"\][^{]*\{ color: var\(--ac-success\)/);
  assert.match(css, /button\.ac-delivered-download \{ flex: 0 0 auto;[^}]*white-space: nowrap/);
});

test('Ctrl or Command K opens and focuses sidebar conversation search', () => {
  assert.match(app, /key\.toLowerCase\(\) === 'k'[\s\S]*?setSidebarOpen\(true\)[\s\S]*?setSidebarSearchRequest\(request => request \+ 1\)/);
  assert.match(app, /focusSearchRequest=\{sidebarSearchRequest\}/);
  assert.match(sidebar, /if \(focusSearchRequest > 0\)[\s\S]*?searchRef\.current\?\.focus\(\{ preventScroll: true \}\)[\s\S]*?searchRef\.current\?\.select\(\)/);
  assert.match(sidebar, /aria-keyshortcuts="Control\+K Meta\+K"/);
  assert.match(sidebar, /aria-describedby="sidebar-search-shortcut"/);
  assert.match(sidebar, /<kbd aria-hidden="true"[^>]*>Ctrl\/⌘ K<\/kbd>/);
});

test('transcript and composer share a centered reading band', async () => {
  const layoutCss = await readFile(new URL('../src/index.css', import.meta.url), 'utf8');
  assert.match(layoutCss, /\.ac-transcript-content\s*\{[^}]*padding-inline:\s*max\(1rem,\s*calc\(\(100%\s*-\s*var\(--ac-measure\)\)\s*\/\s*2\)\)/s);
  assert.match(layoutCss, /\.ac-composer\s*\{[^}]*padding-inline:\s*max\(1rem,\s*calc\(\(100%\s*-\s*var\(--ac-measure\)\)\s*\/\s*2\)\)/s);
  assert.match(layoutCss, /\.ac-transcript-content\s*>\s*\.ac-message-slot\s*\{[^}]*inline-size:\s*100%;/s);
  assert.doesNotMatch(layoutCss, /\.ac-transcript-content\s*>\s*\.ac-message-slot\s*\{[^}]*margin-inline:\s*auto/s);
  assert.doesNotMatch(layoutCss, /\.ac-transcript-content\s*>\s*\.ac-message-slot\s*\{[^}]*max-inline-size:/s);
});

test('keyboard navigation enters the workspace and chat rows from the history region', () => {
  assert.match(sidebar, /index < 0 && event\.target !== event\.currentTarget/);
  assert.match(sidebar, /index < 0 \? \(event\.key === 'ArrowDown' \? 0 : items\.length - 1\)/);
});

test('conversation recency is exposed to screen readers while staying visually compact', async () => {
  assert.match(sidebar, /if \(!isValidChatTimestamp\(ts\)\) return ''/);
  assert.match(sidebar, /const age = Math\.max\(0, Date\.now\(\) - ts\)/);
  assert.match(sidebar, /const timeLabel = compactTime\(chat\.timestamp, t, isAr\)/);
  assert.match(sidebar, /sidebarChatTimeDescription', \{ time: timeLabel \}/);
  assert.match(sidebar, /className="ac-conv-time" aria-hidden="true"/);
  const [en, ar] = await Promise.all([
    readFile(new URL('../src/i18n/en.ts', import.meta.url), 'utf8'),
    readFile(new URL('../src/i18n/ar.ts', import.meta.url), 'utf8'),
  ]);
  assert.match(en, /sidebarChatTimeDescription: 'Last activity \{time\}'/);
  assert.match(ar, /sidebarChatTimeDescription: 'آخر نشاط \{time\}'/);
  assert.match(css, /\.ac-conv-time\s*\{[^}]*font-size:\s*var\(--ac-text-caption\)/s);
});

test('context telemetry keeps over-limit percentages visible while clamping the progress bar', async () => {
  const telemetry = await readFile(new URL('../src/components/workbench/TelemetryBar.tsx', import.meta.url), 'utf8');
  const settings = (await readFile(new URL('../src/components/modals/SettingsModal.tsx', import.meta.url), 'utf8')) + catalog;
  assert.match(telemetry, /contextUsagePercent\(effectiveUsed, effectiveMax\)/);
  assert.match(telemetry, /contextProgressPercent\(tokenPercent\)/);
  assert.match(telemetry, /aria-valuenow=\{progressPercent\}/);
  assert.match(telemetry, /\(\{tokenPercent\}%\)/);
  assert.match(settings, /contextUsagePercent\(usageData\.session\.context_size, usageData\.session\.context_max\)/);
  assert.match(settings, /contextProgressPercent\(pct\)/);
  assert.match(settings, /aria-valuenow=\{progressPct\}/);
});

test('scrolling up while a reply streams pauses follow-to-latest', () => {
  assert.match(conversation, /isUpwardReadingGesture\(event\.deltaY, event\.ctrlKey, follower\.isFollowing\)/);
  assert.match(conversation, /isUpwardReadingKey\(event\.key, event\.shiftKey\)/);
  assert.match(conversation, /pauseFollow\(true\)/);
  assert.match(conversation, /onPointerDown=\{event => \{[\s\S]*?isScrollbarPointer\(event\.clientX, bounds\.left, bounds\.right, gutter\)/);
  assert.match(scroll, /pause\(reading\s*=\s*false\)/);
  assert.match(scroll, /this\.reading\s*=\s*reading/);
});

test('chat region keeps a visible non-gold keyboard focus indicator', () => {
  assert.match(css, /\.ac-transcript:focus-visible,\s*\[role="log"\]:focus-visible\s*\{[^}]*outline:\s*none;[^}]*box-shadow:\s*inset 3px 0 var\(--ac-info\);/s);
  assert.match(css, /\.ac-transcript:focus:not\(:focus-visible\)\s*\{\s*outline:\s*none;/);
});

test('narrow windows preserve reachable navigation and usable drawers', async () => {
  assert.match(css, /\.ac-header-nav\s*\{[^}]*overflow-x:\s*auto;/s);
  assert.match(css, /@media\s*\(max-width:\s*820px\)\s*\{[^}]*\.ac-header\s*\{[^}]*grid-template-areas:\s*"brand actions" "views views";/s);
  assert.match(css, /@media\s*\(max-width:\s*1280px\)\s*\{[^}]*\.ac-workflow-panel\s*\{[^}]*position:\s*absolute;[^}]*max-inline-size:\s*calc\(100% - 36px\);/s);
  assert.match(workflowPanel, /useResponsiveDialog\('\(max-width: 1280px\)'/);
  assert.match(css, /@media\s*\(max-width:\s*1280px\)/);
  assert.match(css, /@media\s*\(max-width:\s*960px\)\s*\{[^}]*\.ac-sidebar\s*\{[^}]*position:\s*absolute;[^}]*max-width:\s*calc\(100% - 36px\);/s);
  assert.match(css, /@media\s*\(max-width:\s*540px\)\s*\{[^}]*\.ac-composer-send-row\s*\{[^}]*flex-wrap:\s*wrap;/s);
  assert.match(css, /@container\s+composer\s+\(max-width:\s*540px\)[\s\S]*?\.ac-composer-send-row\s*\{[^}]*min-inline-size:\s*0;[^}]*max-inline-size:\s*100%;/s);
  assert.match(css, /@container\s+composer\s+\(max-width:\s*540px\)[\s\S]*?\.ac-composer-send-row\s*>\s*span:not\(\[role="status"\]\)\s*\{[^}]*overflow-wrap:\s*anywhere;/s);
  const context = await readFile(new URL('../src/context/AppContext.tsx', import.meta.url), 'utf8');
  assert.match(context, /matchMedia\('\(max-width: 960px\)'\)/);
  assert.match(sidebar, /useResponsiveDialog\('\(max-width: 960px\)'/);
  assert.match(context, /setWorkflowOpen[\s\S]*?matchMedia\('\(max-width: 1280px\)'\)/);
  assert.match(context, /setSidebarOpen[\s\S]*?if \(v && window\.matchMedia\('\(max-width: 1280px\)'\)\.matches\) setWorkflowOpenState\(false\)/);
});

test('artifacts remain reachable while workflow data is loading', () => {
  assert.match(workflowPanel, /tab === 'artifacts'\s*\?\s*\(\s*<ArtifactsTab[\s\S]*?\)\s*:\s*workflow\.available !== true/);
  assert.match(css, /\.ac-workflow-panel\s*\{[^}]*inline-size:\s*19rem;/s);
  assert.match(workflowPanel, /min-w-0 px-1\.5 py-1\.5 text-\[11px\][^']*whitespace-nowrap/);
  assert.match(workflowPanel, /Files the assistant creates in the workspace or shares in chat will appear here\./);
  assert.match(workflowPanel, /storageUnavailable \? \([\s\S]*?These files remain available this session, but the list could not be saved for next time\./);
  assert.match(app, /artifactStorageUnavailable, setArtifactStorageUnavailable/);
  assert.match(app, /loadWorkspaceArtifacts, saveWorkspaceArtifacts/);
  assert.match(app, /setArtifactStorageUnavailable\(!saveWorkspaceArtifacts\(artifacts\)\)/);
});

test('saved handoffs are discoverable from the workflow control without auto-opening it', () => {
  assert.match(app, /artifactCount=\{activeChatArtifacts\.length\}/);
  assert.match(headerBar, /artifactCount\?: number/);
  assert.match(headerBar, /const artifactCountLabel = isAr[\s\S]*?saved/);
  assert.match(headerBar, /aria-label=\{artifactCount > 0 \? `\$\{t\('workflowPanel'\)\}, \$\{artifactCountLabel\}`/);
  assert.match(headerBar, /const visibleArtifactCount = artifactCount > 99 \? '99\+' : artifactCount/);
  assert.match(headerBar, /artifactCount > 0 && <span className="ac-hbtn-count"[^>]*>\{visibleArtifactCount\}<\/span>/);
  assert.match(workflowPanel, /item\.source === 'assistant-deliverable' \? \(tx\(isAr, 'workflowPanelSharedInChat_9e3b6b'\)\) : \(tx\(isAr, 'workflowPanelSavedFromToolOutput_836e4b'\)\)/);
});

test('delivered file cards follow the interface direction while chat row alignment stays stable', async () => {
  const bridge = await readFile(new URL('../src/services/bridge.ts', import.meta.url), 'utf8');
  assert.match(conversation, /<section dir=\{isAr \? 'rtl' : 'ltr'\} className="ac-delivered-files"/);
  assert.match(conversation, /Files from this response \(\$\{deliveredFiles\.length\.toLocaleString\('en'\)\}\)/);
  assert.match(css, /\.ac-delivered-file\s*\{[^}]*padding-inline:\s*\.6rem \.35rem;/s);
  assert.match(conversation, /bridge\.downloadWorkspaceFile\(file\.path, workingDir, controller\.signal,\s*\(received, total\)/);
  const workspaceFiles = await readFile(new URL('../../workspace_files.rs', import.meta.url), 'utf8');
  const requests = await readFile(new URL('../../requests.rs', import.meta.url), 'utf8');
  assert.match(workspaceFiles, /const MAX_DOWNLOAD_BYTES: usize = 128 \* 1024 \* 1024/);
  assert.match(workspaceFiles, /download_workspace_file[\s\S]*?resolve_existing_in_workspace\(&workspace, requested\)/);
  assert.match(workspaceFiles, /MAX_CHUNK_BYTES: usize = 1024 \* 1024[\s\S]*?file\.seek\(std::io::SeekFrom::Start\(offset\)\)/);
  const bridgeSource = await readFile(new URL('../src/services/bridge.ts', import.meta.url), 'utf8');
  assert.match(bridgeSource, /while \(expectedSize === undefined \|\| offset < expectedSize\)/);
  assert.match(bridgeSource, /new Blob\(chunks\.map\(chunk => chunk\.buffer as ArrayBuffer\), \{ type: 'application\/octet-stream' \}\)/);
  assert.match(bridgeSource, /onProgress\?\.\(offset, expectedSize\)/);
  assert.match(bridgeSource, /\}, 30000, signal\);\s*if \(signal\?\.aborted\) throw new DOMException\('Download cancelled', 'AbortError'\)/);
  assert.match(conversation, /Math\.floor\(downloadProgress\.received \/ downloadProgress\.total \* 100\)/);
  assert.match(conversation, /role="progressbar" aria-label=\{tx\(isAr, 'conversationViewDownloadProgressForV0_b757f4', \{ v0: displayPath \}\)/);
  assert.match(conversation, /aria-valuenow=\{downloadPercent\}/);
  assert.match(conversation, /localizedDownloadPercent = downloadPercent\.toLocaleString\(isAr \? 'ar' : 'en'\)/);
  assert.match(conversation, /tx\(isAr, 'conversationViewDownloading_534cc0'\)\} · \{tx\(isAr, 'settingsModalV0_df7e11', \{ v0: localizedDownloadPercent \}\)\}/);
  assert.match(conversation, /aria-valuetext=\{tx\(isAr, 'settingsModalV0_df7e11', \{ v0: localizedDownloadPercent \}\)\}/);
  assert.match(requests, /"download_workspace_file" => self\.download_workspace_file\(&request\)\.await/);
  assert.match(conversation, /anchor\.download = file\.path\.split\(\/\[\\\\\/\]\/\)\.pop\(\) \|\| 'download'/);
  assert.match(conversation, /downloadRequest\.current\?\.abort\(\)/);
  assert.match(conversation, /download-failed/);
  assert.match(conversation, /errorMessage\(error, tx\(isAr, 'conversationViewCouldNotDownloadThisFile_39d6d4'/);
  assert.match(conversation, /downloadStatus === 'failed' && <span[^>]*role="alert"[^>]*>\{downloadError\}<\/span>/);
  assert.match(conversation, /role=\{actionStatus\.endsWith\('failed'\) \? 'alert' : 'status'\}>\{downloadStatus === 'loading'[\s\S]*?downloadStatus === 'failed' \? '' : actionMessage\}/);
  assert.match(conversation, /const cancelDownload = \(\) => \{[\s\S]*?controller\.abort\(\)[\s\S]*?setDownloadStatus\('idle'\)/);
  assert.match(conversation, /if \(downloadStatus === 'loading'\) cancelDownload\(\);[\s\S]*?else if \(downloadStatus === 'complete'\)/);
  assert.match(conversation, /conversationViewCancelDownloadOfV0_e31b54', \{ v0: displayPath \}/);
  assert.match(css, /button\[data-action-state="download-failed"\]/);
});

test('binary attachment progress advances within a large file upload', () => {
  assert.match(composer, /onProgress\?\.\(index \+ 1, chunkCount\)/);
  assert.match(composer, /const binaryUploadChunks = new Map<File, \{ completed: number; total: number \}>\(\)/);
  assert.match(composer, /const completedChunks = \[\.\.\.binaryUploadChunks\.values\(\)\]\.reduce/);
  assert.match(composer, /Uploading files · chunk \$\{formatCount\(completedChunks\)\} of \$\{formatCount\(totalBinaryChunks\)\}/);
  assert.match(composer, /جارٍ رفع الملفات · الجزء \$\{formatCount\(completedChunks\)\} من \$\{formatCount\(totalBinaryChunks\)\}/);
  assert.match(composer, /const formatCount = \(value: number\) => value\.toLocaleString\(isAr \? 'ar' : 'en'\)/);
});

test('empty workspaces offer starter prompts that prefill the composer without sending', () => {
  assert.match(conversation, /aria-label=\{tx\(isAr, 'conversationViewStarterPrompts_28e18a'\)\}/);
  assert.match(conversation, /Summarize this project and show me where to start\./);
  assert.match(conversation, /Find likely bugs and explain how to reproduce them\./);
  assert.match(conversation, /Explain how to run this project locally\./);
  assert.match(conversation, /onClick=\{\(\) => dispatchPrefillPrompt\(prompt\)\}/);
  assert.match(conversation, /After I attach an archive, map its structure and summarize the important files\./);
  assert.match(conversation, /بعد أن أرفق الأرشيف، اعرض بنيته ولخّص الملفات المهمة/);
});

test('conversation search treats an empty result as normal feedback and keeps clear search available', () => {
  assert.match(conversation, /<span style=\{\{ color: 'var\(--ac-text-muted\)' \}\}>\{tx\(isAr, 'conversationViewNoMatches_618557'\)\}<\/span>/);
  assert.match(conversation, /aria-label=\{tx\(isAr, 'modelClearSearch'\)\}/);
});

test('narrow composer error recovery keeps its dismiss action touch-sized', () => {
  assert.match(css, /@media \(max-width: 560px\) \{[\s\S]*?\.ac-inline-error button \{ min-block-size: 2\.75rem; \}/);
  assert.match(css, /\.ac-panel-error details summary \{ min-block-size: 2\.75rem;/);
});

test('failed request error details copy control meets touch target sizing', () => {
  assert.match(conversation, /className="inline-flex min-h-11 shrink-0 cursor-pointer[^"]*"[\s\S]*?title=\{tx\(isAr, 'conversationViewCopyErrorDetails_fa329f'/);
});

test('conversation copy errors can be dismissed with a keyboard-visible control', () => {
  assert.match(conversation, /role="alert" className="shrink-0 flex items-center gap-2[\s\S]*?aria-label=\{tx\(isAr, 'conversationViewDismissCopyError_7df051'\)\}[\s\S]*?focus-visible:outline/);
});

test('sidebar workspace error dismissal has a balanced touch target', () => {
  assert.match(sidebar, /aria-label=\{tx\(isAr, 'sidebarDismissWorkspaceError_572970'\)\}[\s\S]*?className="grid size-11 shrink-0 place-items-center/);
});

test('command arguments use a localized in-app form instead of browser prompts', () => {
  assert.doesNotMatch(commandPalette, /window\.prompt\s*\(/);
  assert.match(commandPalette, /interface PaletteArgumentPrompt/);
  assert.match(commandPalette, /aria-labelledby="ac-palette-argument-title"/);
  assert.match(commandPalette, /required=\{argumentPrompt\.required\}/);
  assert.match(commandPalette, /submitLabel: tx\(isAr, 'commandPaletteCreatePlan_acdd60'\)/);
  assert.match(commandPalette, /submit: value => onBookmarkChat\(sessionId, true, value \|\| undefined\)/);
  assert.match(commandPalette, /submit: value => onRenameChat\(sessionId, value\)/);
});

test('artifact cards identify their workspace when paths can repeat', async () => {
  const bridge = await readFile(new URL('../src/services/bridge.ts', import.meta.url), 'utf8');
  assert.match(workflowPanel, /tx\(isAr, 'workflowPanelWorkspaceV0_cf362c', \{ v0: workspaceName \}\)/);
  assert.match(workflowPanel, /const artifactKey = `\$\{item\.chatId \?\? 'legacy'\}\\n\$\{item\.workingDir\}\\n\$\{item\.path\}`;[\s\S]*?<article key=\{artifactKey\}/);
  assert.match(workflowPanel, /title=\{item\.workingDir\}/);
  assert.match(app, /openRequest=\{selectedExplorerFile && normalizeWsKey\(selectedExplorerFile\.workingDir\) === normalizeWsKey\(workingDir\)/);
  assert.match(app, /if \(!observedArtifactCalls\.current\.has\(identity\)\) \{[\s\S]*?assistantImageArtifactPaths\(message\.images\)\.forEach/);
  assert.match(app, /const artifactWorkspace = chat\.workingDir \|\| workingDir;[\s\S]*?savedItemPaths\(call\.result, call\.name\)[\s\S]*?recordArtifact\(path, artifactWorkspace, true, 'saved-output', chat\.id, message\.id\)/);
  assert.match(conversation, /function DeliveredArtifactCard[\s\S]*?conversationViewCopyFilePath_cfd166/);
  assert.match(conversation, /onClick=\{\(\) => void copy\(absolutePath\)\}/);
  assert.match(conversation, /const attachFile = async \(\) => \{/);
  assert.match(conversation, /if \(attachRequest\.current \|\| !canAttach\) return/);
  assert.match(bridge, /async workspaceFileSize\(path: string, workingDir: string, signal\?: AbortSignal\)/);
  assert.match(conversation, /workspaceFileSize\(file\.path, file\.workingDir, controller\.signal\)/);
  assert.match(conversation, /attachRequest\.current\?\.abort\(\)/);
  assert.match(conversation, /\}, \[chatId, file\.path, file\.workingDir\]\);/);
  assert.match(conversation, /\{ chatId: file\.chatId \?\? chatId, workingDir: file\.workingDir \}/);
  assert.match(conversation, /file=\{file\} chatId=\{chatId\}/);
  assert.match(conversation, /if \(!accepted\) throw new Error\(tx\(isAr, 'conversationViewThisChatChangedBeforeThe_3fd31b'\)\);/);
  assert.match(conversation, /conversationViewReviewTheAttachedFileV0_d95e9e', \{ v0: JSON\.stringify\(file\.path\) \}/);
  assert.match(conversation, /tx\(isAr, 'conversationViewAttachInChat_df559c'\)/);
  assert.match(conversation, /attachStatus === 'complete' \? tx\(isAr, 'conversationViewV0AddedToTheComposer_3b3112', \{ v0: displayPath \}\)/);
  assert.match(conversation, /attachStatus === 'failed' \? tx\(isAr, 'conversationViewRetryAttachingV0_db0a04', \{ v0: displayPath \}\)/);
  assert.match(conversation, /attachStatus === 'failed' \? tx\(isAr, 'conversationViewRetryAttachment_7dc90d'\)/);
  assert.match(conversation, /Add \{v0\} and a review request to the composer · up to 4 MiB\. If a draft exists, you can keep or replace it\./);
  assert.match(conversation, /Add \{v0\} and a review request to the composer · up to 64 MiB\. If a draft exists, you can keep or replace it\./);
  assert.match(conversation, /\{hasAttachAction && <button type="button"[\s\S]*?Attach \{v0\} to a chat message\. If a draft exists, you can keep or replace it\./);
  assert.match(conversation, /Images unavailable/);
  assert.match(conversation, /This chat does not support image attachments/);
  assert.match(conversation, /reusableImage && !canAttachImages && <span className="sr-only" role="note"/);
  assert.match(conversation, /Cannot attach \{v0\}: this chat does not support images/);
  assert.match(conversation, /canAttach && attachStatus === 'failed'/);
  assert.match(conversation, /role="alert" dir="auto">\{attachError\}/);
  assert.match(conversation, /classifyReusableBinaryName\(file\.path\)/);
  assert.match(conversation, /isReusableImageName\(file\.path\)/);
  assert.match(conversation, /reusableImage && canAttachImages/);
  assert.match(conversation, /canAttachImages=\{canAttachImages\}/);
  assert.match(app, /canAttachImages=\{!activeChat \|\| activeChat\.id === '__companion__' \|\| activeChat\.id === ownedSessionIdRef\.current\}/);
  assert.match(conversation, /bridge\.previewMedia\(file\.path, file\.workingDir, controller\.signal, file\.chatId \?\? chatId \?\? null\)/);
  assert.match(conversation, /imageNames: \[file\.path\.split\(\/\[\\\\\/\]\/\)\.pop\(\) \|\| 'image'\]/);
  assert.match(conversation, /Images must be 4 MiB or smaller to attach in chat/);
  assert.match(bridge, /async previewMedia\(path: string, workingDir: string, signal\?: AbortSignal, sessionId\?: string \| null\)/);
  assert.match(conversation, /className="ac-delivered-download ac-delivered-ask"/);
  assert.match(conversation, /className="ac-delivered-actions" role="group" aria-label=\{tx\(isAr, 'conversationViewActionsForV0_aa2da0', \{ v0: displayPath \}\)/);
  assert.match(css, /\.ac-delivered-actions \{ display: flex; flex: 0 0 auto/);
  assert.match(css, /\.ac-delivered-actions \{ flex: 1 1 100%; justify-content: flex-end; \}/);
  assert.match(css, /\.ac-delivered-file button\.ac-delivered-ask\s*\{[^}]*color: var\(--ac-gold\)/);
});

test('delivered-file follow-up keeps an existing draft until the user replaces it', () => {
  assert.match(composer, /const onPrefillPrompt = \(event: Event\) => \{[\s\S]*?if \(activeDraftKey\.current !== draftKey\) return;/);
  assert.match(composer, /Object\.prototype\.hasOwnProperty\.call\(detail, 'chatId'\) && detail\.chatId !== chatId/);
  assert.match(composer, /normalizeWorkspaceKey\(detail\.workingDir\) !== normalizeWorkspaceKey\(activeWorkspacePath\)/);
  assert.match(composer, /onAccepted\?: \(\) => void;[\s\S]*?detail\.onAccepted\?\.\(\);/);
  assert.match(composer, /imageNames\?: string\[\];[\s\S]*?name: detail\.imageNames\?\.\[restored\.length\]/);
  assert.match(composer, /else if \(draft \|\| state\.attachments\.length \|\| state\.readingFiles \|\| state\.queuePending\) \{\s*setReplacement\(\{ key: draftKey, text: next, files: restored \}\);/);
  assert.match(composer, /const replacementKeepRef = useRef<HTMLButtonElement>\(null\);[\s\S]*?replacementKeepRef\.current\?\.focus\(\{ preventScroll: true \}\)/);
  assert.match(composer, /Your draft is still here/);
  assert.match(composer, /Replacing will remove \$\{formatCount\(attachments\.length\)\} current attachment/);
  assert.match(composer, /سيؤدي الاستبدال إلى إزالة \$\{formatCount\(attachments\.length\)\} من المرفقات الحالية/);
  assert.match(composer, /The new draft will include \$\{formatCount\(replacement\.files\.length\)\} attachment/);
  assert.match(composer, /ستتضمن المسودة الجديدة \$\{formatCount\(replacement\.files\.length\)\} مرفقات/);
  assert.match(composer, /incomingAttachmentCount > ATTACHMENT_LIMIT[\s\S]*?Nothing was added\. Remove some files and try again\./);
  assert.match(composer, /ref=\{replacementKeepRef\}[^>]*onClick=\{\(\) => \{ setReplacement\(null\); textareaRef\.current\?\.focus\(\{ preventScroll: true \}\); \}\}/);
  assert.match(composer, /Keep draft/);
  assert.match(composer, /Replace draft/);
  assert.match(composer, /import \{ normalizeWorkspaceKey \} from '\.\.\/\.\.\/utils\/workspaceNavigation'/);
});

test('welcome offers provider setup only when needed and stacks in narrow panes', () => {
  const welcome = conversation.slice(conversation.indexOf('export function WelcomeScreen'));
  assert.match(welcome, /p\.connected && \(p\.needsProvider \|\| p\.modelServiceUnavailable\) && \(\s*<button[^>]*onClick=\{p\.onConnectProvider\}/);
  assert.doesNotMatch(welcome, /openSettingsSection\('models'\)/);
  assert.doesNotMatch(welcome, /p\.model\b|p\.provider\b/);
  assert.match(css, /\.ac-workspace-controls\s*\{[^}]*repeat\(auto-fit, minmax\(min\(100%, 14rem\), 1fr\)\)/);
});

test('disconnected welcome points users to the folder path action visible on that screen', () => {
  const welcome = conversation.slice(conversation.indexOf('export function WelcomeScreen'));
  assert.match(welcome, /You can still enter a folder path below\./);
  assert.match(welcome, /يمكنك إدخال مسار المجلد أدناه الآن/);
  assert.match(welcome, /p\.hasWorkspace\s*\?\s*L\([\s\S]*?Workspace switching will be available when it returns\.[\s\S]*?سيتاح تغيير مساحة العمل بعد عودة الاتصال/);
  assert.match(welcome, /Enter folder path/);
});

test('short chat panes preserve transcript space and allow scrolling through to the composer', () => {
  assert.match(conversation, /className="ac-conversation-view /);
  assert.match(css, /\.ac-chat-workspace\s*\{[^}]*overflow-y: auto;[^}]*overscroll-behavior-block: contain;/);
  assert.doesNotMatch(css, /\.ac-transcript\s*\{[^}]*overscroll-behavior-block: contain;/);
  assert.match(css, /\.ac-conversation-view\s*\{\s*min-block-size: 12rem;/);
  assert.match(headerBar, /aria-label=\{tab.label\}/);
});

test('Escape dismisses autocomplete for the current draft and empty slash results clear combobox state', () => {
  assert.match(composer, /setDismissedFileDraft\(\{ key: draftKey, text \}\);[\s\S]{0,100}setFileMenuOpen\(false\)/);
  assert.match(composer, /setDismissedSlashDraft\(\{ key: draftKey, text \}\);[\s\S]{0,100}setSlashMenuOpen\(false\)/);
  assert.match(composer, /dismissedSlashDraft\?\.key === draftKey && dismissedSlashDraft\.text === text/);
  assert.match(composer, /dismissedFileDraft\?\.key === draftKey && dismissedFileDraft\.text === text/);
  assert.match(composer, /setDismissedSlashDraft\(\{ key: draftKey, text \}\)/);
  assert.match(composer, /setDismissedFileDraft\(\{ key: draftKey, text \}\)/);
  assert.match(composer, /role=\{fileMenuOpen \|\| \(slashMenuOpen && commandSelection\?\.expanded\) \? 'combobox' : undefined\}/);
});

test('attachment control keeps its concise label and accessible count without archive help text', () => {
  assert.match(composer, /const attachmentButtonLabel = tx\(isAr, 'composerAttachFiles_d4ef03'\)/);
  assert.match(composer, /<span>\{attachmentButtonLabel\}<\/span>/);
  assert.doesNotMatch(composer, /<span className="hidden sm:inline">\{attachmentButtonLabel\}<\/span>/);
  assert.doesNotMatch(composer, /Archive handling and limits|archiveHelpHintId/);
  assert.match(composer, /aria-label=\{attachmentAccessibleLabel\}[\s\S]*?title=\{attachmentDisabledReason \|\| attachmentLabel\}/);
  assert.match(composer, /<ul aria-label=\{tx\(isAr, 'composerAttachmentsV0OfV1_1f08fd', \{ v0: attachments\.length, v1: ATTACHMENT_LIMIT \}\)\}/);
  assert.match(composer, /const attachmentAccessibleLabel = `\$\{attachmentButtonLabel\} \(\$\{attachmentCountLabel\}\)`/);
  assert.match(composer, /const attachmentLabel = isAr[\s\S]*?Attach up to 6 files/);
  assert.match(composer, /\.\.\.\[\.\.\.TEXT_BASENAMES\]\.filter\(name => name\.startsWith\('\.'\)\)/);
  assert.match(composer, /const attachmentDisabledReason = !hasWorkspace[\s\S]*?attachmentLimitHint[\s\S]*?attachmentDisabledReason \? attachmentDisabledReasonId : undefined/);
  assert.match(composer, /<span aria-hidden="true" className="tabular-nums text-\[10px\]/);
  assert.match(composer, /Images, documents, text, code, CAD, and ZIP\/TAR\/GZIP\/TAR\.GZ\/7z\/RAR\/BZIP2\/XZ\/Zstandard archives|const attachmentLabel = isAr[\s\S]*?Attach up to 6 files/);
  assert.match(composer, /const ARCHIVE_FILE_TYPES = \['\.zip', '\.tar', '\.gz', '\.tgz'\]/);
  assert.ok(conversation.includes("file.kind === 'document' && /\\.(?:zip|tar|gz|tgz|7z|rar|bz2|xz|zst)$/i.test(file.name)"));
  assert.ok(conversation.includes("const isArchive = /\\.(?:zip|gz|tgz|tar|7z|rar|bz2|xz|zst)$/i.test(file.path)"));
  assert.ok(composer.includes("/\\.(tar\\.(?:gz|bz2|xz|zst))$/i.exec(file.name)?.[1].toUpperCase()"));
  assert.ok(conversation.includes("/\\.(tar\\.(?:gz|bz2|xz|zst))$/i.exec(normalizedArtifactPath)?.[1].toUpperCase()"));
});

test('draft chips recognize compound archive suffixes from the full filename', () => {
  assert.match(composer, /const preservedArchive = ARCHIVE_UPLOAD_EXTENSIONS\.some\(archiveExtension => file\.name\.toLowerCase\(\)\.endsWith\(`\.\$\{archiveExtension\}`\)\)/);
  assert.match(composer, /const hasArchiveAttachment = attachments\.some\(file => Boolean\(file\.archiveSource\)[\s\S]*?'documentPath' in file &&/);
  assert.doesNotMatch(composer, /Archive handling and limits|معالجة الأرشيفات وحدودها/);
  assert.doesNotMatch(composer, /archiveHelpHintId/);
  assert.match(composer, /<span hidden=\{hasArchiveAttachment\} aria-hidden="true" className="ac-attachment-format-hint/);
  assert.match(css, /\.ac-attachment-format-hint\[hidden\] \{ display: none; \}/);
});

test('sidebar empty-state recovery actions meet touch sizing and expose keyboard focus', () => {
  assert.match(sidebar, /className="ac-mbtn min-h-11"/);
  assert.match(sidebar, /className="inline-flex min-h-11 items-center gap-1\.5 rounded-lg px-3 py-2[^"]*focus-visible:outline/);
});

test('sidebar history filters have touch-sized targets and visible keyboard focus', () => {
  assert.match(sidebar, /aria-label=\{t\('sidebarClearSearch'\)\}[\s\S]*?className="grid size-11[^\"]*focus-visible:outline/);
  assert.match(sidebar, /aria-label=\{t\('sidebarFavoritesOnly'\)\}[\s\S]*?'grid size-11 shrink-0 place-items-center rounded-md cursor-pointer focus-visible:outline/);
});

test('sidebar New Chat action meets touch sizing and keyboard focus visibility', () => {
  assert.match(sidebar, /onClick=\{\(\) => onNewChat\(workingDir \|\| undefined\)\}[\s\S]*?className="w-full min-h-11[^\"]*focus-visible:outline/);
});

test('compact sidebar close action is a touch-sized, keyboard-visible control', () => {
  assert.match(sidebar, /aria-label=\{t\('sidebarClose'\)\}[\s\S]*?className="m-1 grid size-11[^\"]*focus-visible:outline/);
});

test('workspace expand and collapse toggles meet coarse-pointer touch sizing', () => {
  assert.match(css, /\.ac-history-list > section > \.group > button\[aria-expanded\] \{\s*min-inline-size: 2\.75rem;\s*min-block-size: 2\.75rem;/);
});

test('conversation toolbar controls meet coarse-pointer touch sizing', () => {
  assert.match(css, /@media \(pointer: coarse\) \{\s*\.ac-conversation-actions button \{ min-block-size: 2\.75rem; \}\s*\.ac-conversation-toolbar \.ac-hbtn \{ min-inline-size: 2\.75rem; min-block-size: 2\.75rem; \}\s*\.ac-transcript-find-controls \.ac-hbtn \{ inline-size: 2\.75rem; min-block-size: 2\.75rem; \}/);
});

test('conversation title yields space to toolbar actions in narrow windows', () => {
  assert.match(conversation, /<h2 className="flex min-w-0 max-w-full flex-1 overflow-hidden">/);
  assert.match(conversation, /className="ac-hbtn group min-w-0 max-w-full flex-1 overflow-hidden"/);
  assert.match(conversation, /<div className="flex min-w-0 flex-1 items-center gap-1 overflow-hidden">/);
});

test('file drop overlay shows the current remaining attachment capacity', () => {
  assert.match(composer, /const attachmentSlotsRemaining = Math\.max\(0, ATTACHMENT_LIMIT - attachments\.length\)/);
  assert.match(composer, /\$\{formatCount\(attachmentSlotsRemaining\)\} of 6 attachment slots left/);
  assert.match(composer, /المساحة المتبقية \$\{formatCount\(attachmentSlotsRemaining\)\} من ٦/);
  assert.match(composer, /<div className="ac-drop-overlay"[\s\S]*?formatCount\(attachmentSlotsRemaining\)/);
});

test('empty archives remain attachable and report why nothing was extracted', () => {
  assert.match(composer, /if \(extracted\.length === 0\) \{\s*fallbackArchives\.push\(file\);\s*archiveDetails\.push\(isAr[\s\S]*?contains no extractable files; the original archive was attached intact/);
  assert.match(composer, /لا يحتوي الأرشيف على ملفات قابلة للاستخراج؛ أُرفق الأرشيف الأصلي كما هو/);
});

test('completed files remain visible in the attachment cancellation result', () => {
  assert.match(composer, /if \(wasCancelled && activeDraftKey\.current === draftKey\) \{\s*setAttachmentNotice\(previous => \(\{ \.\.\.previous, \[draftKey\]: isAr[\s\S]*?Cancelled after \$\{formatCount\(selected\.length\)\} files completed\. Those files and existing attachments were kept/);
  assert.match(composer, /تم الإلغاء بعد إرفاق \$\{formatCount\(selected\.length\)\} ملفات مكتملة/);
});

test('archive bundle chip recognizes singular and plural filenames and labels one file correctly', () => {
  assert.ok(composer.includes('const ARCHIVE_BUNDLE_FILE_COUNT = /\\((\\d+) files?\\)\\.txt$/;'));
  assert.match(composer, /Archive · \$\{localizedArchiveFileCount\} \$\{archiveFileCount === '1' \? 'file' : 'files'\}/);
  assert.match(composer, /أرشيف · \$\{localizedArchiveFileCount\} \$\{archiveFileCount === '1' \? 'ملف' : 'ملفات'\}/);
  assert.match(composer, /file\.archiveOmitted\.toLocaleString\(isAr \? 'ar' : 'en'\)/);
  assert.match(conversation, /const omittedCount = file\.archiveOmitted\?\.toLocaleString\(isAr \? 'ar' : 'en'\)/);
  assert.match(conversation, /const archiveBundleCount = file\.kind === 'text' && file\.archiveSource/);
  assert.match(conversation, /Archive · \$\{localizedBundleCount\} \$\{archiveBundleCount === '1' \? 'file' : 'files'\}/);
  assert.match(conversation, /أرشيف · \$\{localizedBundleCount\} \$\{archiveBundleCount === '1' \? 'ملف' : 'ملفات'\}/);
  assert.match(conversation, /preservedArchive \|\| archiveBundleCount \? Archive/);
  assert.match(conversation, /Original archive attached · \{v0\} files not shown in the text preview/);
  assert.match(conversation, /conversationViewV0ArchiveFilesAreNot_b4693a', \{ v0: omittedCount \}/);
  assert.match(conversation, /تحقق من إرفاق مصدر الأرشيف الموضح أعلاه/);
});

test('full attachment list shows a visible localized recovery hint', () => {
  assert.match(composer, /attachments\.length >= ATTACHMENT_LIMIT && \(\s*<li role="status" className="ac-attachment-limit-hint/);
  assert.match(composer, /Attachment limit reached\. Remove a file to attach another\./);
  assert.match(composer, /بلغت الحد الأقصى\. أزل مرفقًا لإضافة ملف آخر\./);
});

test('attachment preview toggle icon reflects whether the preview is open', () => {
  assert.match(composer, /previewAttachmentId === file\.id\s*\? <EyeOff size=\{14\} aria-hidden="true" \/>\s*:\s*<Eye size=\{14\} aria-hidden="true" \/>/);
});

test('disabled attachment control explains its blocking state accessibly', () => {
  assert.match(composer, /const attachmentDisabledReason = !hasWorkspace[\s\S]*?isLoadingChat[\s\S]*?isStreaming[\s\S]*?readingFiles[\s\S]*?uploadCleanupInProgress \|\| cleanupRetryPending\.has\(draftKey\)[\s\S]*?attachmentLimitHint/);
  assert.match(composer, /<span id=\{attachmentDisabledReasonId\} className="sr-only">\s*\{attachmentDisabledReason\}/);
  assert.match(composer, /disabled=\{!hasWorkspace \|\| isLoadingChat \|\| isStreaming \|\| readingFiles \|\| uploadCleanupInProgress \|\| cleanupRetryPending\.has\(draftKey\) \|\| attachments\.length >= ATTACHMENT_LIMIT\}/);
});

test('delivered file actions expose visible progress, success, and retry states', () => {
  assert.match(conversation, /File opened\./);
  assert.match(conversation, /actionStatus === 'opening' \? tx\(isAr, 'sidebarOpening_61677b'/);
  assert.match(conversation, /actionStatus === 'open-failed' \? tx\(isAr, 'conversationViewRetryOpen_a3cdd6'/);
  assert.match(conversation, /actionStatus === 'revealing' \? <Loader2/);
  assert.match(conversation, /actionStatus === 'revealed' \? <Check/);
  assert.match(conversation, /role=\{actionStatus\.endsWith\('failed'\) \? 'alert' : 'status'\}/);
  assert.match(css, /\.ac-delivered-file button\[data-action-state="opened"\]/);
  assert.match(css, /\.ac-delivered-file button\[data-action-state="open-failed"\]/);
});

test('partial attachment success stays sendable and explains rejected files', () => {
  assert.match(composer, /if \(selected\.length > 0\) \{\s*setComposerError\(''\);\s*setAttachmentNotice\(previous => \(\{ \.\.\.previous, \[draftKey\]: isAr/);
  assert.match(composer, /\$\{formatCount\(selected\.length\)\} items \$\{wasCancelled \? 'attached before cancellation' : 'attached'\}; \$\{formatCount\(skipped\.length\)\} skipped/);
  assert.match(composer, /\$\{wasCancelled \? 'قبل الإلغاء، تم إرفاق' : 'تم إرفاق'\} \$\{formatCount\(selected\.length\)\} عناصر؛ تم تخطي \$\{formatCount\(skipped\.length\)\}/);
  assert.match(composer, /<span role="status" aria-live="polite" className="min-w-0 flex-1 break-words text-xs text-\[var\(--ac-text-muted\)\]">/);
  assert.match(composer, /else if \(selected\.length > 0\) \{[\s\S]*?if \(wasCancelled && activeDraftKey\.current === draftKey\) \{\s*setAttachmentNotice\(/);
});

test('mid-turn send uses clear queue language', () => {
  assert.match(composer, /Adding your message to the queue/);
  assert.match(composer, /Queue a message for the running turn/);
  assert.match(composer, /tx\(isAr, 'composerQueue_e320d9'\)/);
  assert.doesNotMatch(composer, /isAr \? 'توجيه' : 'Steer'/);
});

test('queued chat messages show count, order, and a touch-sized clear action', () => {
  assert.match(composer, /tx\(isAr, 'composerV0QueuedMessages_8976c2', \{ v0: queuedSteers\.length \}\)/);
  assert.match(composer, /composerQueuedV0_6e669a', \{ v0: queuedSteers\.length \}/);
  assert.match(composer, /\{index \+ 1\}\./);
  assert.match(composer, /min-h-11 min-w-11 rounded-md px-2 py-1/);
});

test('archive extracted attachments keep their source label across draft restore', () => {
  assert.match(composer, /archiveSources = new WeakMap<File, string>\(\)/);
  assert.match(composer, /extracted\.forEach\(entry => \{[\s\S]*?archiveSources\.set\(entry, archiveSource\)/);
  assert.match(composer, /archiveSource: archiveSources\.get\(file\)/);
  assert.match(composer, /tx\(isAr, 'composerExtractedFromV0_083347', \{ v0: file\.archiveSource \}\)/);
  assert.match(composer, /archiveSource: file\.archiveSource/);
  assert.match(composer, /archiveSource = typeof item\.archiveSource === 'string' \? item\.archiveSource : undefined/);
  assert.match(composer, /Attachment \$\{name\}\\n\$\{file\.archiveSource \? `Extracted from archive: \$\{JSON\.stringify\(file\.archiveSource\)\}\\n` : ''\}/);
  assert.match(composer, /Attachment \$\{JSON\.stringify\(file\.name\)\}\\n\$\{file\.archiveSource \? `Extracted from archive: \$\{JSON\.stringify\(file\.archiveSource\)\}\\n` : ''\}\$\{file\.text\}/);
  assert.match(conversation, /Attach this file again/);
  assert.match(conversation, /dispatchPrefillPrompt\('', undefined, \[\{ kind: 'text', name: opened\.name, text: opened\.text!, archiveSource: opened\.archiveSource \}\]\)/);
  assert.match(conversation, /dispatchPrefillPrompt\('', undefined, \[file\]\)/);
  assert.match(composer, /reusableAttachments\?: SentAttachment\[\]/);
  assert.match(composer, /\.\.\.\(archiveSources\.get\(file\) \? \{ archiveSource: archiveSources\.get\(file\) \} : \{\}\)/);
  assert.match(composer, /if \('documentPath' in file\) return \[\{ id: file\.id,[\s\S]*?documentPath: file\.documentPath,[\s\S]*?archiveSource: file\.archiveSource/);
  assert.match(composer, /Number\.isSafeInteger\(file\.bytes\) && file\.bytes! > 0 && file\.bytes! <= CAD_BYTE_LIMIT/);
  assert.match(conversation, /const reusableBinary = openable[\s\S]*?Number\.isSafeInteger\(file\.bytes\)[\s\S]*?file\.bytes \?\? 0\) <= 64 \* 1024 \* 1024/);
  assert.match(composer, /persisted: true, reused: true, archiveSource/);
  assert.match(composer, /Reused from sent message/);
  assert.match(composer, /reused: file\.reused/);
  assert.match(composer, /reused: true, archiveSource/);
  assert.match(conversation, /conversationViewOpenUploadedFileV0V1_1f5044', \{ v0: file\.name, v1: archiveOrigin \}/);
});

test('archive cancellation keeps completed attachments and drops cancelled work', () => {
  assert.match(composer, /const extracted = await unpackArchive\(file, archiveUnpackedRemaining\);\s*throwIfCancelled\(\)/);
  assert.match(composer, /if \(isCancelled\(\)\) throw new DOMException\('Attachment processing cancelled', 'AbortError'\)/);
  assert.match(composer, /if \(cancelledAttachmentDrafts\.current\.has\(draftKey\)\) break;/);
  assert.match(composer, /if \(selected\.length\) setAttachments\(previous => \[\.\.\.previous, \.\.\.selected\]\)/);
  assert.match(composer, /const wasCancelled = cancelledAttachmentDrafts\.current\.has\(draftKey\)/);
  assert.match(composer, /if \(wasCancelled\) setCancelledNotice\(selected\.length > 0\)/);
  assert.match(composer, /Attachment processing cancelled before any new files were attached\. Existing attachments were kept/);
  assert.match(composer, /Attachment processing cancelled\. Completed attachments were kept/);
  assert.match(composer, /attached before cancellation/);
});

test('attachment processing exposes visible and accessible progress beside cancellation', () => {
  assert.match(composer, /data-attachment-processing[\s\S]*?role="status" aria-live="polite"[\s\S]*?role="progressbar"[\s\S]*?aria-valuetext=\{attachmentProgress\[draftKey\]/);
  assert.match(composer, /role="progressbar"[\s\S]*?composerAttachmentProcessingProgress_f167f4/);
  assert.match(composer, /onClick=\{\(\) => cancelAttachmentProcessing\(draftKey\)\}/);
  assert.match(css, /\.ac-attachment-progress[\s\S]*?@keyframes ac-attachment-indeterminate/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{\s*\.ac-attachment-progress > span \{ animation: none/);
  assert.match(css, /@container composer \(max-width: 540px\) \{[\s\S]*?\[data-attachment-processing\] \{\s*flex: 1 1 100%;\s*flex-wrap: wrap;[\s\S]*?\[data-attachment-processing\] > \[role="status"\] \{\s*flex: 1 1 100%;/);
});

test('attachment notices wrap long filenames without pushing recovery actions away', () => {
  assert.match(composer, /attachmentNotice\[draftKey\] \|\| pendingUploadCleanup\[draftKey\]\?\.length[\s\S]*?attachmentNotice\[draftKey\] && \([\s\S]*?<span role="status" aria-live="polite" className="min-w-0 flex-1 break-words text-xs text-\[var\(--ac-text-muted\)\]">/);
  assert.match(composer, /pendingUploadCleanup\[draftKey\]\?\.length \?\? 0\) > 0 && \([\s\S]*?<span role="alert" className="min-w-0 break-words text-xs text-\[var\(--ac-danger\)\]">/);
  assert.match(composer, /Retry cleanup/);
  assert.match(composer, /Dismiss attachment notice/);
  assert.match(composer, /\[key\]: previous\[key\] \|\| \(isAr/);
  assert.match(composer, /const trackUploadCleanupFailure = \(sessionId: string, uploadId: string\) => \{[\s\S]*?setPendingUploadCleanup\(/);
  assert.doesNotMatch(composer, /const trackUploadCleanupFailure = \(sessionId: string, uploadId: string\) => \{[^}]*setAttachmentNotice/);
});

test('copied draft backups identify images whose pixel data is not included', () => {
  assert.match(composer, /Image data is not included in this text backup/);
  assert.match(composer, /save images separately before reloading/);
});

test('sent large attachment previews say the complete file was sent', () => {
  assert.match(conversation, /Showing a shortened preview; the full attachment was sent/);
  assert.match(conversation, /تُعرض معاينة مختصرة؛ تم إرسال المرفق كاملًا/);
  assert.match(conversation, /aria-expanded=\{showFullText\}[\s\S]*?inline-flex min-h-11 items-center rounded-md px-3/);
  assert.match(conversation, /conversationViewAttachThisFileAgain_1fce1d[\s\S]*?inline-flex min-h-11 items-center rounded-md px-3/);
  assert.match(conversation, /const blob = new Blob\(\[opened\.text!\], \{ type: 'text\/plain;charset=utf-8' \}\)/);
  assert.match(conversation, /anchor\?\.remove\(\);[\s\S]*?if \(url\) URL\.revokeObjectURL\(url\)/);
  assert.match(conversation, /anchor\.download = opened\.name\.split\(\/\[\\\\\/\]\/\)\.pop\(\) \|\| 'attachment\.txt'/);
  assert.match(conversation, /conversationViewDownloadV0_71f09a', \{ v0: opened\.name \}/);
  assert.match(conversation, /تنزيل \{v0\}/);
  assert.match(conversation, /downloadStatus === 'complete'[\s\S]*?Download started\. Check your downloads\./);
  assert.match(conversation, /Download started\. Check your downloads\./);
  assert.match(conversation, /بدأ التنزيل\. تحقق من التنزيلات\./);
  assert.match(conversation, /downloadStatus === 'failed' \? tx\(isAr, 'conversationViewCouldNotDownloadV0Try_019ec1', \{ v0: displayPath \}\)/);
  assert.match(conversation, /conversationViewRetryDownload_[0-9a-f]+/);
  assert.match(conversation, /Could not start the download\. Try again\./);
  assert.match(conversation, /تعذر بدء التنزيل\. حاول مرة أخرى/);
  assert.match(conversation, /Copy contents of \{v0\}/);
  assert.match(conversation, /نسخ محتوى \{v0\}/);
  assert.match(conversation, /void copy\(opened\.text!\)/);
  assert.match(conversation, /Attachment contents copied\./);
  assert.match(conversation, /downloadFailed === open \? 'alert' : 'status'/);
  assert.match(conversation, /role=\{failed \? 'alert' : 'status'\}/);
  assert.match(conversation, /SentBinaryDownloadButton file=\{file\} workingDir=\{workingDir\}/);
  assert.match(conversation, /className="flex min-w-0 flex-wrap items-center justify-end gap-1"/);
  assert.match(conversation, /bridge\.downloadWorkspaceFile\(file\.path, file\.workingDir, controller\.signal,/);
  assert.match(conversation, /anchor\?\.remove\(\);[\s\S]*?if \(url\) URL\.revokeObjectURL\(url\)/);
  assert.match(conversation, /\(received, total\) => setProgress\(\{ received, total \}\)/);
  assert.match(conversation, /aria-label=\{tx\(isAr, 'conversationViewDownloadProgressForV0_b757f4', \{ v0: file\.name \}\)/);
  assert.match(conversation, /localizedDownloadPercent = downloadPercent\.toLocaleString\(isAr \? 'ar' : 'en'\)/);
  assert.match(conversation, /Could not download this attachment\. Try again\./);
  assert.match(conversation, /تعذر تنزيل هذا المرفق\. حاول مرة أخرى/);
});

test('file explorer recovery and confirmation actions meet touch target sizing', () => {
  assert.match(fileExplorer, /fileExplorerRetryLoadingFile_48315f[\s\S]*?min-h-11/);
  assert.match(fileExplorer, /fileExplorerConfirmRenameOrMove_3d197f[\s\S]*?min-h-11/);
  assert.doesNotMatch(fileExplorer, /min-h-9/);
  assert.match(fileExplorer, /const displayedIndexedFiles = useMemo\(\(\) => displayedFiles\.map\(path =>/);
  assert.match(fileExplorer, /displayedIndexedFiles\.forEach\(entry => append\(entry, false\)\)/);
});

test('header sidebar toggle meets the coarse-pointer touch target size', () => {
  assert.match(css, /@media \(pointer: coarse\) \{[\s\S]*?\.ac-header-brand > button, \.ac-header-actions button, \.ac-view-tab[\s\S]*?min-block-size: 44px/s);
});

test('first-run welcome exposes provider setup before a workspace is opened', () => {
  assert.match(conversation, /p\.connected && \(p\.needsProvider \|\| p\.modelServiceUnavailable\)/);
  assert.match(conversation, /onClick=\{p\.onConnectProvider\}/);
  assert.match(conversation, /Connect a provider/);
});

test('welcome offers provider settings when the model service is unavailable', () => {
  assert.match(conversation, /modelServiceUnavailable=\{connection === 'connected' && modelInfo\.catalogAvailable === false\}/);
  assert.match(conversation, /: tx\(isAr, 'conversationViewCheckProviderSettings_7c7189'\)/);
  assert.match(conversation, /p\.connected && \(p\.needsProvider \|\| p\.modelServiceUnavailable\)/);
});

test('empty model catalog offers a direct provider setup action', async () => {
  const settings = (await readFile(new URL('../src/components/modals/SettingsModal.tsx', import.meta.url), 'utf8')) + catalog;
  assert.match(settings, /Connect a provider to enable its models\./);
  assert.match(settings, /onClick=\{\(\) => setSection\('providers'\)\}/);
  assert.match(settings, /Set up a provider/);
  assert.match(settings, /إعداد المزود/);
});

test('recon run control explains each reason it is disabled', async () => {
  const recon = (await readFile(new URL('../src/components/workbench/ReconDashboard.tsx', import.meta.url), 'utf8')) + catalog;
  assert.match(recon, /const runDisabledReason = isScanning[\s\S]*?connection !== 'connected'[\s\S]*?selectedBinInfo\?\.present === false[\s\S]*?!target\.trim\(\)/);
  assert.match(recon, /aria-describedby=\{runDisabledReason \? runDisabledReasonId : undefined\}/);
  assert.match(recon, /title=\{runDisabledReason \|\| undefined\}/);
  assert.match(recon, /Enter an authorized target to run the scan\./);
  assert.match(recon, /أدخل هدفًا مصرحًا به لبدء الفحص/);
});

test('command palette empty results are announced outside listbox semantics', () => {
  assert.match(commandPalette, /role=\{filtered\.length === 0 \? 'status' : 'listbox'\}/);
  assert.match(commandPalette, /aria-live=\{filtered\.length === 0 \? 'polite' : undefined\}/);
  assert.match(commandPalette, /No matching commands found/);
  assert.doesNotMatch(commandPalette, /role="listbox"[^>]*>[\s\S]{0,220}<div className="ac-empty-state/);
});

test('artifact shelf actions identify the file they operate on', () => {
  assert.match(workflowPanel, /aria-label=\{tx\(isAr, 'workflowPanelShowV0InFolder_062c1c', \{ v0: name \}\)\}/);
  assert.match(workflowPanel, /aria-label=\{tx\(isAr, 'composerOpenV0_77894b', \{ v0: name \}\)\}/);
  assert.match(workflowPanel, /copyArtifactPath\(item\.path, item\.workingDir, artifactKey\)/);
  assert.match(workflowPanel, /tx\(isAr, 'workflowPanelCopyPathForV0_ee46f2', \{ v0: name \}\)/);
  assert.match(workflowPanel, /tx\(isAr, 'workflowPanelCopiedV0Path_ae52e9', \{ v0: name \}\)/);
  assert.match(workflowPanel, /tx\(isAr, 'workflowPanelCouldNotCopyV0Path_9542fe', \{ v0: name \}\)/);
});

test('workflow dependency and return controls meet coarse-pointer sizing', () => {
  assert.match(css, /@media \(pointer: coarse\) \{[\s\S]*?\.ac-task-return,[\s\S]*?\.ac-artifact-action \{[^}]*min-block-size: 2\.75rem/s);
  assert.match(css, /\.ac-task-dependency \{ min-block-size: 2\.75rem; \}/);
});

test('over-limit send guidance tells users how to recover', () => {
  assert.match(composer, /const promptBytes = useMemo\([\s\S]*?const isTooLarge = promptBytes > PROMPT_BYTE_LIMIT/);
  assert.match(composer, /Message and attachment prompt size: \$\{formatBytes\(promptBytes\)\}; limit: \$\{formatBytes\(PROMPT_BYTE_LIMIT\)\}/);
  assert.match(composer, /الحجم الإجمالي للرسالة ومرفقاتها \$\{formatBytes\(promptBytes\)\}؛ الحد \$\{formatBytes\(PROMPT_BYTE_LIMIT\)\}/);
  assert.match(composer, /: isTooLarge\s*\? promptLimitMessage/);
  assert.match(composer, /aria-describedby=\{sendBlockReason \? sendBlockReasonId : undefined\}/);
  assert.doesNotMatch(composer, /id="prompt-limit"|id="prompt-image-limit"/);
  assert.match(composer, /\(isTooLarge \|\| hasUnsupportedImages\) && 'text-\[var\(--ac-danger\)\]'/);
});

test('upload cleanup retry status does not claim the queue is empty after a concurrent failure', () => {
  assert.match(composer, /Temporary upload cleanup attempt finished\./);
  assert.match(composer, /انتهت محاولة تنظيف الملفات المؤقتة/);
  assert.doesNotMatch(composer, /Temporary upload cleanup finished\./);
  assert.doesNotMatch(composer, /اكتمل تنظيف الملفات المؤقتة/);
});

test('chat images open in a keyboard-operable full-size preview', () => {
  assert.match(conversation, /onClick=\{\(\) => setSelectedImage\(\{ src, alt \}\)\}/);
  assert.match(conversation, /ref=\{dialogRef\} role="dialog" aria-modal="true" aria-label=\{selectedImage\.alt\}/);
  assert.match(conversation, /Close image preview/);
  assert.match(conversation, /max-h-\[calc\(100dvh-6rem\)\] max-w-full/);
});

test('composer attachments can be previewed before sending without rendering the full payload', () => {
  assert.match(composer, /<pre dir="auto" tabIndex=\{0\} aria-label=\{tx\(isAr, 'composerAttachmentPreviewContent_c1d647'\)\}/);
  assert.match(composer, /aria-expanded=\{previewAttachmentId === file\.id\}/);
  assert.match(composer, /Preview text before sending/);
  assert.match(composer, /previewAttachment\.text\.slice\(0, COMPOSER_ATTACHMENT_PREVIEW_CHARS\)/);
  assert.match(composer, /Full file will be sent/);
  assert.match(composer, /archive files are not shown in this preview/);
  assert.match(composer, /ملفات من الأرشيف غير ظاهرة في هذه المعاينة/);
  assert.match(composer, /showFullAttachmentPreview \? previewAttachment\.text : previewAttachment\.text\.slice\(0, COMPOSER_ATTACHMENT_PREVIEW_CHARS\)/);
  assert.match(composer, /Show full attachment/);
  assert.match(composer, /عرض الملف كاملًا/);
  assert.match(composer, /showFullAttachmentPreview \? 'max-h-\[60vh\]' : 'max-h-48'/);
  assert.match(composer, /aria-controls=\{attachmentPreviewId\} aria-expanded=\{showFullAttachmentPreview\}/);
  assert.doesNotMatch(composer, /Some archives could not be unpacked locally and were attached intact for the agent to inspect/);
});

test('composer exposes the searchable model picker above the message input', () => {
  assert.match(composer, /\/\* Model chooser \*\/[\s\S]*?id="composer-model-picker"[\s\S]*?\/\* Textarea \*\//);
  assert.match(composer, /bridge\.switchModel\(choice\.id, undefined, choice\.route\)/);
  assert.match(composer, /modelSearchInputRef[\s\S]*?modelPickerLabel/);
  assert.doesNotMatch(conversation, /dispatchOpenModelPicker|open-model-picker/);
  assert.doesNotMatch(app, /open-model-picker|dispatchOpenModelPicker/);
});

test('stop controls announce and disable themselves while cancellation is pending', () => {
  assert.match(composer, /const stopLabel = isStopping[\s\S]*?composerStoppingTheAgent_73ab3e/);
  assert.equal((composer.match(/aria-label=\{stopLabel\}/g) ?? []).length, 2);
  assert.equal((composer.match(/disabled=\{isStopping\}/g) ?? []).length, 2);
  // Cancel failure must surface (retry/force-stop), not silently reset.
  assert.match(app, /const handleStop = useCallback\(\(\) => \{\s*setIsStopping\(true\);[\s\S]*?bridge\.cancelTurn\(/);
  assert.match(app, /setStopFailed\(true\)/);
});
