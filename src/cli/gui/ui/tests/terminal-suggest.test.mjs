import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/terminalSuggest.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

const ctx = {
  history: ['git status', 'cargo test', 'git stash'],
  slash: [{ name: 'doctor', help: 'Diagnostics' }, { name: '/diff' }],
};

test('history comes first, most recent first, without echoing the typed text', () => {
  const out = m.commandSuggestions('git st', ctx);
  assert.deepEqual(out.slice(0, 2).map(s => s.insert), ['git stash', 'git status']);
  assert.equal(m.commandSuggestions('git status', ctx).some(s => s.insert === 'git status'), false);
});

test('built-ins and slash commands', () => {
  assert.ok(m.commandSuggestions('c', ctx).some(s => s.insert === 'cd '));
  const slash = m.commandSuggestions('/d', ctx).map(s => s.label);
  assert.deepEqual(slash, ['/doctor', '/diff']);
  assert.deepEqual(m.commandSuggestions('', ctx), []);
});

test('path context for cd and open', () => {
  assert.deepEqual(m.pathContext('cd src/co'), { head: 'cd', quote: '', dirPart: 'src/', partial: 'co' });
  assert.deepEqual(m.pathContext('cd '), { head: 'cd', quote: '', dirPart: '', partial: '' });
  assert.deepEqual(m.pathContext('open "my dir\\su'), { head: 'open', quote: '"', dirPart: 'my dir\\', partial: 'su' });
  assert.equal(m.pathContext('cd "closed"'), null);
  assert.equal(m.pathContext('git status'), null);
});

test('folder suggestions filter, hide dotfolders, and quote spaces', () => {
  const c = m.pathContext('cd s');
  const out = m.folderSuggestions(c, ['src', 'scripts', '.git', 'target', 'my stuff'], false);
  assert.deepEqual(out.map(s => s.insert), ['cd scripts/', 'cd src/']);
  const spaced = m.folderSuggestions(m.pathContext('cd m'), ['my stuff'], false);
  assert.equal(spaced[0].insert, 'cd "my stuff/');
  const dot = m.folderSuggestions(m.pathContext('cd .'), ['.git', 'src'], false);
  assert.deepEqual(dot.map(s => s.label), ['.git/']);
});

test('separator follows the user, else the platform', () => {
  assert.equal(m.folderSuggestions(m.pathContext('cd a\\b'), ['bar'], false)[0].insert, 'cd a\\bar\\');
  assert.equal(m.folderSuggestions(m.pathContext('cd b'), ['bar'], true)[0].insert, 'cd bar\\');
  assert.equal(m.folderSuggestions(m.pathContext('cd b'), ['bar'], false)[0].insert, 'cd bar/');
});

test('listing scripts quote safely', () => {
  assert.ok(m.listDirScript("a'b", true).includes("'a''b'"));
  assert.ok(m.listDirScript("a'b", false).includes("'a'\\''b'"));
});
