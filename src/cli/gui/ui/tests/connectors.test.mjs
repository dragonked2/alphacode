import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/connectors.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const mod = await import(
  'data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')
);
const {
  mcpStatusPresentation,
  envRowsFromKeys,
  envRowProblems,
  splitArgs,
  joinArgs,
  commandLinePreview,
  isValidServerName,
  draftProblems,
  toServerDraft,
  consentSummary,
} = mod;

test('status presentation maps every recorded state', () => {
  assert.deepEqual(mcpStatusPresentation('connected', false), { key: 'connected', tone: 'success' });
  assert.deepEqual(mcpStatusPresentation('failed', false), { key: 'failed', tone: 'danger' });
  assert.deepEqual(mcpStatusPresentation('disabled', false), { key: 'disabled', tone: 'muted' });
  assert.deepEqual(mcpStatusPresentation('blocked_project', false), {
    key: 'blocked_project',
    tone: 'warning',
  });
  assert.deepEqual(mcpStatusPresentation('connecting', false), { key: 'connecting', tone: 'muted' });
});

test('status presentation falls back to the legacy connected boolean', () => {
  assert.equal(mcpStatusPresentation(undefined, true).key, 'connected');
  assert.equal(mcpStatusPresentation(undefined, false).key, 'connecting');
  assert.equal(mcpStatusPresentation(undefined, undefined).key, 'connecting');
});

test('splitArgs handles quotes and escapes', () => {
  assert.deepEqual(splitArgs('-y pkg /some/path'), ['-y', 'pkg', '/some/path']);
  assert.deepEqual(splitArgs('run "two words" \'three words here\''), [
    'run',
    'two words',
    'three words here',
  ]);
  assert.deepEqual(splitArgs('a "b \\"c\\" d" e\\ f'), ['a', 'b "c" d', 'e f']);
  assert.deepEqual(splitArgs(''), []);
  assert.deepEqual(splitArgs('   '), []);
  assert.deepEqual(splitArgs('x "" y'), ['x', '', 'y']);
});

test('joinArgs quotes only what needs it and round-trips', () => {
  assert.equal(joinArgs(['-y', 'pkg']), '-y pkg');
  assert.equal(joinArgs(['a b', 'c"d']), '"a b" "c\\"d"');
  for (const line of ['-y pkg /path', 'run "two words" plain', 'a "b \\"c\\" d"']) {
    assert.deepEqual(splitArgs(joinArgs(splitArgs(line))), splitArgs(line));
  }
  assert.equal(commandLinePreview('npx', ['-y', 'pkg']), 'npx -y pkg');
  assert.equal(commandLinePreview('srv', []), 'srv');
});

test('env rows: keep rows carry keys only; problems are detected', () => {
  const rows = envRowsFromKeys(['API_KEY', 'REGION']);
  assert.deepEqual(rows, [
    { key: 'API_KEY', mode: 'keep', value: '' },
    { key: 'REGION', mode: 'keep', value: '' },
  ]);
  assert.deepEqual(envRowProblems(rows), []);
  assert.deepEqual(
    envRowProblems([
      { key: '', mode: 'literal', value: 'x' },
      { key: 'A', mode: 'literal', value: '1' },
      { key: 'a', mode: 'literal', value: '2' },
      { key: 'B', mode: 'reference', value: 'not a var!' },
      { key: 'C', mode: 'reference', value: 'GOOD_NAME_1' },
    ]),
    [
      { index: 0, problem: 'empty_key' },
      { index: 2, problem: 'duplicate_key' },
      { index: 3, problem: 'bad_reference_name' },
    ],
  );
});

test('server name rules mirror the backend', () => {
  assert.equal(isValidServerName('files'), true);
  assert.equal(isValidServerName('my-server_2'), true);
  assert.equal(isValidServerName(''), false);
  assert.equal(isValidServerName('two words'), false);
  assert.equal(isValidServerName('a__b'), false);
});

test('draft problems and conversion', () => {
  const base = {
    name: 'files',
    command: 'npx',
    argsText: '-y pkg',
    env: [{ key: 'API_KEY', mode: 'keep', value: '' }],
    shared: true,
    enabled: true,
  };
  assert.deepEqual(draftProblems(base, true), []);
  assert.deepEqual(draftProblems({ ...base, name: '' }, true), ['name_required']);
  assert.deepEqual(draftProblems({ ...base, name: 'a__b' }, true), ['name_invalid']);
  assert.deepEqual(draftProblems({ ...base, command: ' ' }, true), ['command_required']);
  // Editing skips name validation (the name is fixed).
  assert.deepEqual(draftProblems({ ...base, name: '' }, false), []);

  const draft = toServerDraft(base);
  assert.deepEqual(draft, {
    command: 'npx',
    args: ['-y', 'pkg'],
    env: [{ key: 'API_KEY', mode: 'keep', value: undefined }],
    shared: true,
    enabled: true,
  });
});

test('consent summary shows the command line and keys only', () => {
  const summary = consentSummary({
    name: 'files',
    command: 'npx',
    argsText: '-y pkg "/my folder"',
    env: [
      { key: 'API_KEY', mode: 'literal', value: 'super-secret' },
      { key: 'REGION', mode: 'reference', value: 'AWS_REGION' },
    ],
    shared: true,
    enabled: true,
  });
  assert.equal(summary.commandLine, 'npx -y pkg "/my folder"');
  assert.deepEqual(summary.envKeys, ['API_KEY', 'REGION']);
  assert.ok(!JSON.stringify(summary).includes('super-secret'));
});
