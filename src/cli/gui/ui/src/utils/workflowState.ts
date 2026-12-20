// Workflow-panel behaviour shared by the components and their tests:
// turn-start auto-open, the last-three live-activity window, and todo
// progress computed from the same state the TUI session card presents.

export interface WorkflowAutoOpenInput {
  isStreaming: boolean;
  agentHasWork: boolean;
  /** Start timestamp of the turn the user closed the panel during. */
  closedForTurnStart: number | null;
  /** Start timestamp of the currently starting turn, when known. */
  turnStartedAt: number | null;
}

/** A turn may open the workflow panel only after the agent has set a goal
 *  (plan) or created at least one todo. */
export function hasAgentWorkflow(workflow: { todos: readonly unknown[]; plan: string }): boolean {
  return workflow.todos.length > 0 || Boolean(workflow.plan.trim());
}

/** Open once agent work exists during a turn. A manual close is keyed to that
 *  turn's start timestamp, so later todo/plan updates cannot reopen the panel
 *  against the user's action; the next turn can open it again. */
export function shouldAutoOpenWorkflow(input: WorkflowAutoOpenInput): boolean {
  if (!input.isStreaming || !input.agentHasWork || input.closedForTurnStart === -1) return false;
  return (
    input.turnStartedAt === null ||
    input.closedForTurnStart === null ||
    input.closedForTurnStart !== input.turnStartedAt
  );
}

export interface VisibleActivity<T> {
  visible: T[];
  hiddenCount: number;
  total: number;
}

/** The live feed is a rolling window of the three newest activities. The
 *  underlying list stays complete; only its presentation is capped. */
export function visibleActivity<T>(activity: readonly T[], limit = 3): VisibleActivity<T> {
  const cap = Math.max(0, Math.floor(limit));
  const visible = cap === 0 ? [] : activity.slice(-cap);
  return { visible, hiddenCount: activity.length - visible.length, total: activity.length };
}

export type TodoDisplayStatus =
  | 'pending'
  | 'in_progress'
  | 'completed'
  | 'failed'
  | 'blocked'
  | 'cancelled';

export interface TodoProgressInput {
  status?: string;
  done?: boolean;
}

export function normalizeTodoStatus(todo: TodoProgressInput): TodoDisplayStatus {
  const status = (todo.status || '').toLowerCase();
  if (todo.done || status === 'completed' || status === 'complete' || status === 'done') {
    return 'completed';
  }
  if (status === 'in_progress' || status === 'in-progress' || status === 'running' || status === 'working' || status === 'active') {
    return 'in_progress';
  }
  if (status === 'failed' || status === 'error') return 'failed';
  if (status === 'blocked') return 'blocked';
  if (status === 'cancelled' || status === 'canceled') return 'cancelled';
  return 'pending';
}

/** Pick the next actionable task without rearranging the saved plan. */
export function taskFocus<T extends TodoProgressInput & { priority?: string }>(todos: readonly T[]): T | undefined {
  let best: T | undefined;
  let bestRank = Infinity;
  for (const item of todos) {
    const status = normalizeTodoStatus(item);
    if (status !== 'in_progress' && status !== 'pending') continue;
    const priority = item.priority === 'high' ? 0 : item.priority === 'medium' ? 1 : 2;
    const rank = (status === 'in_progress' ? 0 : 3) + priority;
    if (rank < bestRank) {
      best = item;
      bestRank = rank;
      if (rank === 0) break;
    }
  }
  return best;
}

export interface TodoProgress {
  total: number;
  done: number;
  inProgress: number;
  percent: number;
}

/** Progress excludes cancelled work, matching the TUI
 *  progress bar. The todo model carries confidence separately; it does not
 *  carry per-item completion percentages, so none are invented here. */
export function todoProgress(todos: readonly TodoProgressInput[]): TodoProgress {
  let total = 0;
  let done = 0;
  let inProgress = 0;
  for (const todo of todos) {
    const status = normalizeTodoStatus(todo);
    if (status === 'cancelled') continue;
    total += 1;
    if (status === 'completed') done += 1;
    if (status === 'in_progress') inProgress += 1;
  }
  return {
    total,
    done,
    inProgress,
    percent: total === 0 ? 0 : Math.round((done / total) * 100),
  };
}

export const TASK_PAGE_SIZE = 60;

/** Clamp after a live update removes tasks from the last page. */
export function taskPage<T>(tasks: readonly T[], requested: number) {
  const pages = Math.max(1, Math.ceil(tasks.length / TASK_PAGE_SIZE));
  const page = Math.min(pages - 1, Math.max(0, requested));
  const start = page * TASK_PAGE_SIZE;
  const visible = tasks.slice(start, start + TASK_PAGE_SIZE);
  return { page, pages, start, visible };
}
