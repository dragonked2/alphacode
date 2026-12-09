import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/terminalSession.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const m = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('cd forms', () => {
  assert.deepEqual(m.parseBuiltin('cd src'), { kind: 'cd', arg: 'src' });
  assert.deepEqual(m.parseBuiltin('cd'), { kind: 'cd', arg: '~' });
  assert.deepEqual(m.parseBuiltin('cd ..'), { kind: 'cd', arg: '..' });
  assert.deepEqual(m.parseBuiltin('cd "my folder"'), { kind: 'cd', arg: 'my folder' });
  assert.deepEqual(m.parseBuiltin('cd /d C:\\Users'), { kind: 'cd', arg: 'C:\\Users' });
  assert.deepEqual(m.parseBuiltin('cd my folder'), { kind: 'cd', arg: 'my folder' });
});

test('an unclosed quote from folder completion still parses', () => {
  assert.deepEqual(m.parseBuiltin('cd "my stuff/'), { kind: 'cd', arg: 'my stuff/' });
});

test('exit, pwd, open, help', () => {
  assert.deepEqual(m.parseBuiltin('exit'), { kind: 'exit' });
  assert.deepEqual(m.parseBuiltin('pwd'), { kind: 'pwd' });
  assert.deepEqual(m.parseBuiltin('open'), { kind: 'open', arg: '.' });
  assert.deepEqual(m.parseBuiltin('open ../other'), { kind: 'open', arg: '../other' });
  assert.deepEqual(m.parseBuiltin('help'), { kind: 'help' });
});

test('everything else goes to the shell', () => {
  assert.equal(m.parseBuiltin('git status'), null);
  assert.equal(m.parseBuiltin('exit 1'), null);
  assert.equal(m.parseBuiltin('pwd -P'), null);
  assert.equal(m.parseBuiltin(''), null);
});

test('resolver scripts quote safely', () => {
  assert.ok(m.resolveDirScript("a'b", true).includes("'a''b'"));
  assert.ok(m.resolveDirScript("a'b", false).includes("'a'\\''b'"));
});

test('helpers', () => {
  assert.equal(m.isWindowsPath('C:\\x'), true);
  assert.equal(m.isWindowsPath('/home/x'), false);
  assert.equal(m.lastLine('noise\r\nC:\\proj\r\n'), 'C:\\proj');
  assert.equal(m.folderName('C:\\a\\b\\'), 'b');
});
