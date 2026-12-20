import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

const [app, sidebar, conversation, composer, workflowPanel, css, scroll, headerBar] = await Promise.all([
  readFile(new URL('../src/App.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/layout/Sidebar.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/views/ConversationView.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/workflow/WorkflowPanel.tsx', import.meta.url), 'utf8'),
  readFile(new URL('../src/index.css', import.meta.url), 'utf8'),
  readFile(new URL('../src/utils/scrollFollow.ts', import.meta.url), 'utf8'),
  readFile(new URL('../src/components/layout/HeaderBar.tsx', import.meta.url), 'utf8'),
]);

test('chat and sidebar keep independent scroll containers', () => {
  assert.match(sidebar, /role=\{hasAnyContent \? 'region' : undefined\}[\s\S]*?tabIndex=\{hasAnyContent \? 0 : undefined\}[\s\S]*?className="ac-history-list flex-1 overflow-y-auto/);
  assert.match(css, /\.ac-history-list\s*\{[^}]*min-block-size:\s*0;[^}]*overscroll-behavior:\s*contain;/s);
  assert.match(css, /\.ac-history-list:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--ac-info\)/s);
  assert.match(conversation, /className="ac-transcript flex-1 min-h-0 overflow-y-auto/);
  assert.doesNotMatch(conversation, /className="ac-transcript[^\"]*\bpx-4\b/);
  assert.match(css, /\.ac-composer\s*\{[^}]*border:\s*0;/s);
  assert.match(css, /\.ac-composer-editor\s*\{[^}]*border:\s*0;/s);
  assert.doesNotMatch(css, /\.ac-composer-editor\s*\{[^}]*border-block-end:\s*1px/s);
  assert.match(css, /\.ac-composer-editor:focus-within\s*\{[^}]*outline:\s*none;/s);
  assert.match(css, /\.ac-composer-editor:has\(textarea:focus-visible\)\s*\{[^}]*outline:\s*2px solid[^}]*var\(--ac-info\)/s);
  assert.match(composer, /ac-composer-send-row flex items-center justify-between gap-2 px-3 pb-2\.5 pt-2/);
  assert.doesNotMatch(composer, /ac-composer-send-row[\s\S]{0,120}borderTop:/);
  assert.match(composer, /className="ac-composer shrink-0/);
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
  assert.match(css, /@container\s+composer\s+\(max-width:\s*540px\)\s*\{[^}]*\.ac-composer-send-row\s*\{[^}]*min-inline-size:\s*0;[^}]*max-inline-size:\s*100%;[^}]*\}/s);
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
  assert.match(workflowPanel, /Files the assistant creates for your request or shares in chat will appear here\./);
  assert.match(workflowPanel, /storageUnavailable \? \([\s\S]*?These files remain available this session, but the list could not be saved for next time\./);
  assert.match(app, /artifactStorageUnavailable, setArtifactStorageUnavailable/);
  assert.match(app, /loadWorkspaceArtifacts, saveWorkspaceArtifacts/);
  assert.match(app, /setArtifactStorageUnavailable\(!saveWorkspaceArtifacts\(artifacts\)\)/);
});

test('saved handoffs are discoverable from the workflow control without auto-opening it', () => {
  assert.match(app, /artifactCount=\{artifactsForChat\(artifacts, activeChat\?\.id\)\.length\}/);
  assert.match(headerBar, /artifactCount\?: number/);
  assert.match(headerBar, /const artifactCountLabel = isAr[\s\S]*?saved/);
  assert.match(headerBar, /aria-label=\{artifactCount > 0 \? `\$\{t\('workflowPanel'\)\}, \$\{artifactCountLabel\}`/);
  assert.match(headerBar, /const visibleArtifactCount = artifactCount > 99 \? '99\+' : artifactCount/);
  assert.match(headerBar, /artifactCount > 0 && <span className="ac-hbtn-count"[^>]*>\{visibleArtifactCount\}<\/span>/);
});

test('artifact cards identify their workspace when paths can repeat', () => {
  assert.match(workflowPanel, /Workspace: \$\{workspaceName\}/);
  assert.match(workflowPanel, /key=\{`\$\{item\.chatId \?\? 'legacy'\}\\n\$\{item\.workingDir\}\\n\$\{item\.path\}`\}/);
  assert.match(workflowPanel, /title=\{item\.workingDir\}/);
  assert.match(app, /openRequest=\{selectedExplorerFile && normalizeWsKey\(selectedExplorerFile\.workingDir\) === normalizeWsKey\(workingDir\)/);
  assert.match(app, /if \(!observedArtifactCalls\.current\.has\(identity\)\) \{[\s\S]*?assistantImageArtifactPaths\(message\.images\)\.forEach/);
  assert.match(app, /const artifactWorkspace = chat\.workingDir \|\| workingDir;[\s\S]*?savedItemPaths\(call\.result, call\.name\)[\s\S]*?recordArtifact\(path, artifactWorkspace, true, 'saved-output', chat\.id\)/);
});
