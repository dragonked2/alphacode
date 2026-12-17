import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/chatTitle.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const titles = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('bare workspace folder names are treated as placeholders when a prompt exists', () => {
  assert.equal(
    titles.isPlaceholderChatTitle('alphacode', 'sess-1', 'C:\\Users\\ahmed\\Desktop\\alphacode'),
    true,
  );
  assert.equal(
    titles.resolveReadableChatTitle({
      backendTitle: 'alphacode',
      messages: [{ role: 'user', content: 'Fix workspace switching split brain' }],
      id: 'sess-1',
      workingDir: 'C:\\Users\\ahmed\\Desktop\\alphacode',
    }),
    'Fix workspace switching split brain',
  );
});

test('smartTitleFromPrompt skips code fences, attachments, and polite filler in Arabic and English', () => {
  assert.equal(
    titles.smartTitleFromPrompt('```ts\nconst x = 1;\n```\nPlease help me fix login redirect?'),
    'fix login redirect',
  );
  assert.equal(
    titles.smartTitleFromPrompt('<attached_file name="a.rs">\nممكن تساعدني في إصلاح مشكلة البناء؟'),
    'إصلاح مشكلة البناء',
  );
  assert.equal(
    titles.smartTitleFromPrompt('[Attached file: log.txt]\n---\n## Debug WebSocket reconnect!'),
    'Debug WebSocket reconnect',
  );
});

test('extractTitleFromMessages skips greeting-only first message when a real prompt follows', () => {
  assert.equal(
    titles.extractTitleFromMessages([
      { role: 'user', content: 'مرحبا' },
      { role: 'assistant', content: 'أهلاً بك!' },
      { role: 'user', content: 'عايز أظبط الـ Sidebar بتاع المشاريع' },
    ]),
    'أظبط الـ Sidebar بتاع المشاريع',
  );
});
