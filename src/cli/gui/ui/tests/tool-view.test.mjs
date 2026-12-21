import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/toolView.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('failures keep the cause and recovery hint without bridge wrappers', () => {
  assert.deepEqual(m.toolFailure("Error: [eval-error: runtime] Browser bridge action 'evaluate' failed: Error: TypeError: missing value\n\nHint: Inspect the selected tab."), {
    reason: 'TypeError: missing value', hint: 'Inspect the selected tab.',
  });
  assert.deepEqual(m.toolFailure(undefined), { reason: '', hint: '' });
  assert.deepEqual(m.toolFailure('Missing host permission for the tab'), {
    reason: 'Missing host permission for the tab', hint: '',
  });
  assert.deepEqual(m.toolFailure("Error: Firefox script evaluation failed: Missing host permission\r\n\r\nHint: Check site permissions."), {
    reason: 'Missing host permission', hint: 'Check site permissions.',
  });
});

test('tool output paths identify workspace files for a response handoff', () => {
  assert.deepEqual(m.toolTouchedFilePaths({ path: 'index.html' }, 'Wrote style.css'), [
    'index.html', 'style.css',
  ]);
  assert.deepEqual(m.toolTouchedFilePaths({ path: '../private.html' }, 'Saved ../secret.html'), []);
});

test('browser summaries expose the action and explicit target tab', () => {
  assert.deepEqual(m.toolSummary('browser', { action: 'get_content', tab_id: 14 }, ''), {
    text: 'get content', meta: 'tab 14',
  });
  assert.deepEqual(m.toolSummary('browser', { action: 'open', url: 'https://example.com' }, ''), {
    text: 'open · https://example.com', meta: undefined,
  });
});

test('structured todos are normalised and counted', () => {
  const items = m.todoItems({
    todos: [
      { id: 'a', content: 'Map the API', status: 'completed', priority: 'High', group: 'Recon' },
      { id: 'b', content: 'Test auth', status: 'in-progress' },
      { id: 'c', content: 'Report', status: 'something-else' },
      { id: 'd', content: 'Dropped', status: 'cancelled' },
    ],
  });
  assert.deepEqual(items.map(i => i.status), ['completed', 'in_progress', 'pending', 'cancelled']);
  assert.equal(items[0].priority, 'high');
  assert.equal(items[0].group, 'Recon');
  assert.deepEqual(m.todoProgress(items), { done: 1, total: 3 });
});

test('todos fall back to the result text', () => {
  const items = m.todoItems(undefined, '[✓] first\n[⏳] second\n[ ] third\n');
  assert.deepEqual(items.map(i => [i.content, i.status]), [
    ['first', 'completed'],
    ['second', 'in_progress'],
    ['third', 'pending'],
  ]);
});

test('edit becomes a diff', () => {
  const v = m.editView({ file_path: 'a.rs', old_string: 'let a = 1;\nlet b = 2;', new_string: 'let a = 1;\nlet b = 3;\nlet c = 4;' });
  assert.equal(v.removed, 2);
  assert.equal(v.added, 3);
  assert.deepEqual(v.rows[0], { kind: 'del', text: 'let a = 1;' });
});

test('multiedit separates its edits', () => {
  const v = m.editView({ edits: [{ old_string: 'a', new_string: 'b' }, { old_string: 'c', new_string: 'd' }] });
  assert.deepEqual(v.rows.map(r => r.kind), ['del', 'add', 'sep', 'del', 'add']);
});

test('no edit arguments, no diff', () => {
  assert.equal(m.editView({ file_path: 'a' }), null);
  assert.equal(m.editView(undefined), null);
});

test('file label and action', () => {
  assert.deepEqual(m.fileLabel({ file_path: 'src/a/b.rs' }), { dir: 'src/a/', name: 'b.rs', full: 'src/a/b.rs' });
  assert.equal(m.fileLabel({ path: 'C:\\x\\y.txt' }).name, 'y.txt');
  assert.equal(m.fileLabel({}).name, 'file');
  assert.equal(m.codeAction('MultiEdit'), 'edit');
  assert.equal(m.codeAction('apply_patch'), 'patch');
});

test('artifact paths are saved outputs or explicitly presented deliverables', () => {
  assert.deepEqual(m.savedItemPaths('![Generated image](/workspace/.alphacode/generated-images/generated-123.png)\n\nSaved image: /workspace/.alphacode/generated-images/generated-123.png', 'image_generation'), [
    '/workspace/.alphacode/generated-images/generated-123.png',
  ]);
  assert.deepEqual(m.savedItemPaths('Saved image: C:\\project\\chart.png\nSaved file: /tmp/out.txt\nSaved file: reports/summary.md', 'image_generation'), [
    'C:\\project\\chart.png',
  ]);
  assert.deepEqual(m.savedItemPaths('Saved file: src/app.rs', 'apply_patch'), []);
  assert.deepEqual(m.savedItemPaths('Saved file: /tmp/browser-capture.png', 'browser'), []);
  assert.deepEqual(m.savedItemPaths('Saved file: reports/summary.md', 'write'), []);
  assert.deepEqual(m.savedItemPaths('Saved file: reports/summary.md'), []);
  assert.deepEqual(m.deliverablePathsFromText('Download the [final report](reports/final.pdf) or open `outputs/chart.png`.'), [
    'reports/final.pdf',
  ]);
  assert.deepEqual(m.deliverablePathsFromText('I updated `src/App.tsx` and `src/index.css`.'), []);
  assert.deepEqual(m.deliverablePathsFromText('Created the report `artifacts/summary.md` for you.'), ['artifacts/summary.md']);
  assert.deepEqual(m.deliverablePathsFromText('Created file `artifacts/build-output` for you.'), ['artifacts/build-output']);
  assert.deepEqual(m.deliverablePathsFromText('Created file: `LICENSE` for you.'), ['LICENSE']);
  assert.deepEqual(m.deliverablePathsFromText('Saved to `LICENSE`.'), ['LICENSE']);
  assert.deepEqual(m.deliverablePathsFromText('Here is your file: `LICENSE`.'), ['LICENSE']);
  assert.deepEqual(m.deliverablePathsFromText('I created the file for you.'), []);
  assert.deepEqual(m.deliverablePathsFromText('Download [the guide](Output Files/USER GUIDE).'), ['Output Files/USER GUIDE']);
  assert.deepEqual(m.deliverablePathsFromText('Saved to `Output Files/USER GUIDE`.'), ['Output Files/USER GUIDE']);
  assert.deepEqual(m.deliverablePathsFromText('Created the report `reports/final report.pdf` for you.'), ['reports/final report.pdf']);
  assert.deepEqual(m.deliverablePathsFromText('I opened `reports/internal notes.md` to check the project.'), []);
  assert.deepEqual(m.deliverablePathsFromText('[Open in workspace](#workspace-file:reports%2Ffinal.pdf)'), ['reports/final.pdf']);
  assert.deepEqual(m.deliverablePathsFromText('See [README.md](README.md) and [notes](notes.txt) for the background.'), []);
  assert.deepEqual(m.deliverablePathsFromText('The scan is documented in [scan details](reports/scan-details.md).'), []);
  assert.deepEqual(m.deliverablePathsFromText('I opened `reports/internal-notes.md` to check the project.'), []);
  assert.deepEqual(m.deliverablePathsFromText('Download the report. For details, see [README.md](README.md).'), []);
  assert.deepEqual(m.deliverablePathsFromText('I generated a summary, then updated `reports/internal-notes.md` while checking the project.'), []);
  assert.deepEqual(m.deliverablePathsFromText('Here is the file for you: `deliverables/summary.txt`.'), ['deliverables/summary.txt']);
  assert.deepEqual(m.deliverablePathsFromText('Generated files:\n\n- `reports/summary.csv`\n- [Chart](artifacts/chart.png)'), [
    'reports/summary.csv', 'artifacts/chart.png',
  ]);
  assert.deepEqual(m.deliverablePathsFromText('Files changed:\n- `src/App.tsx`\n- `src/index.css`'), []);
  assert.deepEqual(m.deliverablePathsFromText('![Generated preview](artifacts/preview.png)'), ['artifacts/preview.png']);
  assert.deepEqual(m.deliverablePathsFromText('Download the archives: `deliverables/source.tar.bz2`, `deliverables/source.tar.xz`, and `deliverables/source.tar.zst`.'), [
    'deliverables/source.tar.bz2', 'deliverables/source.tar.xz', 'deliverables/source.tar.zst',
  ]);
});

test('assistant-rendered image paths become artifacts without capturing inline or remote images', () => {
  assert.deepEqual(m.assistantImageArtifactPaths([
    'reports/preview.png',
    'reports\\preview.png',
    'reports/Preview.png',
    'data:image/png;base64,abc',
    'https://example.test/preview.png',
    'blob:http://localhost/preview',
    '../outside.png',
  ]), ['reports/preview.png', 'reports/Preview.png']);
  assert.deepEqual(m.assistantImageArtifactPaths(undefined), []);
});

test('collapsed summaries say what each call did', () => {
  assert.deepEqual(m.toolSummary('edit', { file_path: 'src/a.rs', old_string: 'a', new_string: 'b\nc' }, ''), { text: 'a.rs', meta: '+2 −1' });
  assert.deepEqual(m.toolSummary('write', { file_path: 'x/index.php', content: 'a\nb\nc' }, ''), { text: 'index.php', meta: '3 lines' });
  assert.equal(m.toolSummary('bash', { command: 'git   status\n--short' }, '').text, 'git status --short');
  assert.equal(m.toolSummary('todo', { todos: [{ content: 'a', status: 'completed' }, { content: 'b', status: 'pending' }] }, '').text, '1/2');
  assert.equal(m.toolSummary('ls', { path: 'C:\\x' }, 'Found Matches: 2\n0 files, 0 directories').meta, '0 files, 0 directories');
  assert.equal(m.toolSummary('whatever', { url: 'https://a.b' }, '').text, 'https://a.b');
  assert.equal(m.toolSummary('whatever', {}, '').text, '');
  assert.ok(m.toolSummary('bash', { command: 'x'.repeat(300) }, '').text.length <= 90);
});

test('batch sections preserve call order and identify mixed results', () => {
  const result = m.batchResult('[tool timing: duration=5ms] --- [1] read ---\nhello\n\n--- [2] read ---\nError: missing\nHint: retry\n\nCompleted: 1 succeeded, 1 failed');
  assert.equal(result.succeeded, 1);
  assert.equal(result.failed, 1);
  assert.deepEqual(result.rows, [
    { index: 1, name: 'read', content: 'hello', failed: false },
    { index: 2, name: 'read', content: 'Error: missing\nHint: retry', failed: true },
  ]);
  assert.equal(m.batchRowLabel({ tool_calls: [{ parameters: { file_path: 'notes.txt' } }] }, 1), 'notes.txt');
});

test('partial and ambiguous batches stay in the raw viewer', () => {
  const row = '--- [1] read ---\ncontent\n\n';
  assert.equal(m.batchResult(row), null);
  assert.equal(m.batchResult(row + 'Completed: 0 succeeded, 1 failed'), null);
  assert.equal(m.batchResult(row + row + 'Completed: 2 succeeded, 0 failed'), null);
  const sample = '--- [1] read ---\nError: quoted text\n\nCompleted: 1 succeeded, 0 failed';
  assert.equal(m.batchResult(sample).rows[0].failed, false);
});
