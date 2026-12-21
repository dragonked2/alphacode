import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

async function loadUtil(path) {
  const source = await readFile(new URL(path, import.meta.url), 'utf8');
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  });
  return import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64'));
}

const workflow = await loadUtil('../src/utils/workflowState.ts');
const timing = await loadUtil('../src/utils/turnTiming.ts');
const { hasAgentWorkflow, normalizeTodoStatus, shouldAutoOpenWorkflow, todoProgress, visibleActivity } = workflow;
const { elapsedLabel, formatElapsed, turnPhase } = timing;

test('workflow auto-open waits for agent work, even when it appears after the turn starts', () => {
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: true, agentHasWork: false, closedForTurnStart: null, turnStartedAt: 100,
  }), false);
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: true, agentHasWork: true, closedForTurnStart: null, turnStartedAt: 100,
  }), true);
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: true, agentHasWork: true, closedForTurnStart: null, turnStartedAt: 100,
  }), true);
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: false, agentHasWork: true, closedForTurnStart: null, turnStartedAt: null,
  }), false);
});

test('a manual close is respected for that turn and not the next', () => {
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: true, agentHasWork: true, closedForTurnStart: 100, turnStartedAt: 100,
  }), false);
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: true, agentHasWork: true, closedForTurnStart: 100, turnStartedAt: 200,
  }), true);
  assert.equal(shouldAutoOpenWorkflow({
    isStreaming: true, agentHasWork: true, closedForTurnStart: -1, turnStartedAt: 200,
  }), false);
});

test('workflow auto-open eligibility requires agent-set work', () => {
  assert.equal(hasAgentWorkflow({ todos: [], plan: '' }), false);
  assert.equal(hasAgentWorkflow({ todos: [], plan: '  ' }), false);
  assert.equal(hasAgentWorkflow({ todos: [{ title: 'Task' }], plan: '' }), true);
  assert.equal(hasAgentWorkflow({ todos: [], plan: 'Goal' }), true);
});

test('live activity presents only the newest three', () => {
  const result = visibleActivity(['a', 'b', 'c', 'd', 'e']);
  assert.deepEqual(result.visible, ['c', 'd', 'e']);
  assert.equal(result.hiddenCount, 2);
  assert.equal(result.total, 5);
  assert.deepEqual(visibleActivity(['a']).visible, ['a']);
});

test('todo progress is completed over total, with real in-progress state', () => {
  assert.deepEqual(todoProgress([
    { status: 'completed' },
    { status: 'in_progress' },
    { status: 'pending' },
    { done: true },
  ]), { total: 4, done: 2, inProgress: 1, percent: 50 });
  assert.deepEqual(todoProgress([]), { total: 0, done: 0, inProgress: 0, percent: 0 });
  assert.equal(normalizeTodoStatus({ status: 'working' }), 'in_progress');
  assert.equal(normalizeTodoStatus({ status: 'blocked' }), 'blocked');
});

test('turn timing formats and settles into terminal phases', () => {
  assert.equal(formatElapsed(0), '00:00');
  assert.equal(formatElapsed(65_000), '01:05');
  assert.equal(formatElapsed(3_661_000), '1:01:01');
  assert.equal(turnPhase(true, { startedAt: 10, durationMs: null, outcome: null }), 'working');
  assert.equal(turnPhase(false, { startedAt: null, durationMs: 155_000, outcome: 'finished' }), 'finished');
  assert.equal(turnPhase(false, { startedAt: null, durationMs: 5_000, outcome: 'cancelled' }), 'cancelled');
  assert.equal(turnPhase(false, { startedAt: null, durationMs: 5_000, outcome: 'failed' }), 'failed');
  assert.equal(turnPhase(false, { startedAt: null, durationMs: null, outcome: null }), 'idle');
  assert.equal(elapsedLabel('finished', 155_000, false), 'Finished in 02:35');
  assert.equal(elapsedLabel('working', 155_000, false), 'Working… 02:35');
});

test('cancelled tasks stay distinct from pending and failed work', () => {
  for (const status of ['cancelled', 'canceled', 'CANCELLED']) {
    assert.equal(normalizeTodoStatus({ status }), 'cancelled');
  }
  assert.equal(normalizeTodoStatus({ status: 'blocked' }), 'blocked');
  assert.equal(normalizeTodoStatus({ status: 'failed' }), 'failed');
});

test('task focus prefers active work, then highest ready priority in plan order', () => {
  const tasks = [
    { status: 'blocked', priority: 'high' },
    { status: 'pending', priority: 'low' },
    { status: 'pending', priority: 'high' },
    { status: 'pending', priority: 'high' },
  ];
  assert.equal(workflow.taskFocus(tasks), tasks[2]);
  tasks[1].status = 'in_progress';
  assert.equal(workflow.taskFocus(tasks), tasks[1]);
  assert.equal(workflow.taskFocus(tasks.slice(0, 1)), undefined);
});

test('deep task jumps render a bounded page and clamp after live updates', () => {
  const tasks = Array.from({ length: 10001 }, (_, id) => ({ id }));
  const index = 9999;
  const page = workflow.taskPage(tasks, Math.floor(index / workflow.TASK_PAGE_SIZE));
  assert.ok(page.visible.includes(tasks[index]));
  assert.ok(page.visible.length <= workflow.TASK_PAGE_SIZE);
  assert.equal(workflow.taskPage(tasks.slice(0, 61), page.page).start, 60);
  assert.deepEqual(workflow.taskPage([], page.page), { page: 0, pages: 1, start: 0, visible: [] });
});

test('cancelled tasks do not dilute completion or count as pending', () => {
  assert.deepEqual(todoProgress([{ status: 'completed' }, { status: 'cancelled' }]),
    { total: 1, done: 1, inProgress: 0, percent: 100 });
  assert.deepEqual(todoProgress([{ status: 'canceled' }]),
    { total: 0, done: 0, inProgress: 0, percent: 0 });
});

test('composer timing yields to the matching completed reply and resumes on the next turn', () => {
  for (const outcome of ['finished', 'failed', 'cancelled']) {
    for (const durationMs of [0, 12000]) {
      const settled = { startedAt: null, durationMs, outcome };
      assert.equal(turnPhase(false, settled, durationMs), 'idle');
      assert.equal(turnPhase(false, settled, durationMs + 1), outcome);
      assert.equal(turnPhase(false, settled), outcome);
      assert.equal(turnPhase(true, settled, durationMs), 'working');
    }
  }
});
