import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/utils/errorRecovery.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
});
const recovery = await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));

test('classifyErrorRecovery identifies build-feature, provider, context-limit, and workspace errors', () => {
  assert.deepEqual(
    recovery.classifyErrorRecovery("alphacode was built without AWS Bedrock support (feature `bedrock` disabled)"),
    { isProviderIssue: true, isContextLimit: false, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('Provider request retry limit reached after 4 attempts: Failed to send OpenAI-compatible chat request'),
    { isProviderIssue: true, isContextLimit: false, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('Error 400: maximum context length exceeded (205000 tokens)'),
    { isProviderIssue: false, isContextLimit: true, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('The context size exceeded the model limit.'),
    { isProviderIssue: false, isContextLimit: true, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('Input exceeds maximum context window.'),
    { isProviderIssue: false, isContextLimit: true, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('Maximum prompt size is 128000 tokens.'),
    { isProviderIssue: false, isContextLimit: true, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('Context capacity exceeded for this model.'),
    { isProviderIssue: false, isContextLimit: true, isWorkspaceIssue: false },
  );
  assert.deepEqual(
    recovery.classifyErrorRecovery('Open a project folder first before sending a message'),
    { isProviderIssue: false, isContextLimit: false, isWorkspaceIssue: true },
  );
});

test('ErrorDismissCache tracks per-scope dismissals with bounded eviction', () => {
  const cache = new recovery.ErrorDismissCache(2);
  cache.dismiss('chat-1', 'Network failed');
  assert.equal(cache.isDismissed('chat-1', 'Network failed'), true);
  assert.equal(cache.isDismissed('chat-2', 'Network failed'), false);
  assert.equal(cache.isDismissed('chat-1', 'Different error'), false);

  cache.dismiss('chat-2', 'Err B');
  cache.dismiss('chat-3', 'Err C');
  // Bound of 2 evicts the oldest entry.
  assert.equal(cache.isDismissed('chat-1', 'Network failed'), false);
  assert.equal(cache.isDismissed('chat-3', 'Err C'), true);
});
