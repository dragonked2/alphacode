import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/providerAuth.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const {
  needsManualAuthInput,
  parseProviderConnectionBanner,
  connectionMatchesProvider,
} = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('the manual callback paste prompt is recognised as waiting for input', () => {
  const detail =
    'Complete sign-in in your browser.\nAfter approving in the browser, paste the full callback URL (or just the code) here:\n> ';
  assert.equal(needsManualAuthInput(detail, 'connecting'), true);
});

test('the Google client-credential and numbered menus are recognised', () => {
  assert.equal(needsManualAuthInput('Paste your Google OAuth Client ID:', 'connecting'), true);
  assert.equal(needsManualAuthInput('Choose [1/2/3]: ', 'connecting'), true);
  assert.equal(needsManualAuthInput('   Press Enter when your project is created...', 'connecting'), true);
});

test('a device-flow code line is informational, not an input prompt', () => {
  // The device flow prints "Enter code: XXXX" but polls the provider and never
  // reads stdin, so offering an input box would show the user a field with
  // nothing to type.
  assert.equal(needsManualAuthInput('  Enter code: WXYZ-1234\n  Waiting for authorization...', 'connecting'), false);
});

test('the phase wins when the backend already knows input is required', () => {
  assert.equal(needsManualAuthInput('', 'waiting_input'), true);
  assert.equal(needsManualAuthInput(undefined, 'waiting_input'), true);
});

test('ordinary connecting output is not treated as waiting for input', () => {
  assert.equal(needsManualAuthInput('Connecting using the CLI credential store…', 'connecting'), false);
  assert.equal(needsManualAuthInput('', 'connecting'), false);
  assert.equal(needsManualAuthInput(undefined, undefined), false);
});

test('finished sign-ins never ask for input from an old prompt', () => {
  for (const phase of ['completed', 'succeeded', 'cancelled', 'failed', 'idle']) {
    assert.equal(needsManualAuthInput('Paste the full callback URL:', phase), false);
  }
});

test('the banner summary drops the raw URL and launcher noise', () => {
  const detail = [
    'Opening https://provider.example/oauth/authorize?client_id=abc',
    'The alphacode desktop app is not required for this step.',
    'Waiting for approval…',
  ].join('\n');
  const { authUrl, summary } = parseProviderConnectionBanner(detail);
  assert.equal(authUrl, 'https://provider.example/oauth/authorize?client_id=abc');
  assert.equal(summary, 'Waiting for approval…');
});

test('the banner falls back when only a URL is present', () => {
  const { authUrl, summary } = parseProviderConnectionBanner('https://provider.example/login');
  assert.equal(authUrl, 'https://provider.example/login');
  assert.equal(summary, 'Complete sign-in in your browser…');
});

test('a connection notice only renders for the provider it belongs to', () => {
  const connection = { provider: 'openai', phase: 'failed' };
  assert.equal(connectionMatchesProvider(connection, 'openai'), true);
  assert.equal(connectionMatchesProvider(connection, 'claude'), false);
  // An idle slot has no owner and must not paint under any provider.
  assert.equal(connectionMatchesProvider({ provider: '' }, 'openai'), false);
  assert.equal(connectionMatchesProvider(null, 'openai'), false);
  assert.equal(connectionMatchesProvider(connection, ''), false);
});
