import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowUpRight, Ban, ChevronDown, ChevronRight, Check, CheckSquare, Copy, Loader2, Square, Bot, Cpu, X, XCircle, FileText, Image, File, ExternalLink, FolderOpen, AlertCircle } from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import type { WorkflowState, AgentStatus, TodoItem, WorkspaceArtifact } from '../../services/bridge';
import { TASK_PAGE_SIZE, taskFocus, taskPage, todoProgress, visibleActivity } from '../../utils/workflowState';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { useResponsiveDialog } from '../../utils/useResponsiveDialog';

interface WorkflowPanelProps {
  workflow: WorkflowState;
  onClose: () => void;
  onPrepareRecovery: (prompt: string) => void;
  artifacts: WorkspaceArtifact[];
  artifactStorageUnavailable: boolean;
  onOpenArtifact: (path: string, workingDir: string) => void;
  onRevealArtifact: (path: string, workingDir: string) => void;
}

type Tab = 'todos' | 'plan' | 'agents' | 'artifacts';
const TABS: Tab[] = ['todos', 'plan', 'agents', 'artifacts'];

function activityStatusLabel(status: string, isAr: boolean): string {
  const labels: Record<string, [string, string]> = {
    pending: ['Pending', 'في الانتظار'],
    running: ['Running', 'قيد التنفيذ'],
    done: ['Done', 'مكتمل'],
    error: ['Failed', 'فشل'],
  };
  const label = labels[status.toLowerCase()];
  return label ? (isAr ? label[1] : label[0]) : status;
}

export function WorkflowPanel({ workflow, artifacts, artifactStorageUnavailable, onOpenArtifact, onRevealArtifact, onClose, onPrepareRecovery }: WorkflowPanelProps) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const drawer = useResponsiveDialog('(max-width: 1280px)', onClose);
  const [tab, setTab] = useState<Tab>('todos');
  const [collapsed, setCollapsed] = useState(false);
  const tabGroupId = useId();
  const panelId = `${tabGroupId}-panel`;

  const { done: doneTodos, total: totalTodos } = useMemo(
    () => todoProgress(workflow.todos),
    [workflow.todos],
  );
  const prepareRecovery = useCallback((todo: TodoItem | string) => {
    if (typeof todo === 'string') {
      onPrepareRecovery(todo);
      return;
    }
    const status = todo.status === 'failed' ? 'failed' : 'blocked';
    const waiting = todo.waitingFor
      ? isAr
        ? ` وهي بانتظار ${todo.waitingFor}${todo.waitingForId ? ` (المهمة ${todo.waitingForId})` : ''}.`
        : ` It is waiting for ${todo.waitingFor}${todo.waitingForId ? ` (task ${todo.waitingForId})` : ''}.`
      : '';
    const prompt = isAr
      ? `ساعدني في استعادة المهمة «${todo.title}» (المعرّف: ${todo.id})، وحالتها ${status === 'failed' ? 'فاشلة' : 'متعطلة'}.${waiting} افحص مساحة العمل والخطة والاعتماديات، واشرح سبب التعطل ثم اقترح الخطوة التالية الآمنة.`
      : `Help me recover task "${todo.title}" (ID: ${todo.id}), which is ${status}.${waiting} Inspect the workspace, plan, and dependencies, explain the blocker, then suggest the safest next step.`;
    onPrepareRecovery(prompt);
  }, [isAr, onPrepareRecovery]);

  return (
    <aside ref={drawer.ref} role={drawer.compact ? 'dialog' : undefined} aria-modal={drawer.compact || undefined} tabIndex={drawer.compact ? -1 : undefined} id="workflow-panel" className="ac-workflow-panel min-h-0 shrink-0 flex flex-col" aria-label={t('workflowPanel')}>
      <div className="flex shrink-0 items-center border-b border-[var(--ac-border)]">
      <button
        type="button"
        aria-expanded={!collapsed}
        aria-controls={!collapsed ? panelId : undefined}
        onClick={() => setCollapsed(v => !v)}
        className="flex items-center gap-2 px-3 py-2.5 w-full"
      >
        {collapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
        <span className="text-xs font-semibold uppercase tracking-wider" style={{ color: 'var(--ac-text-dim)' }}>
          {t('workflowPanel')}
        </span>
        {totalTodos > 0 && (
          <span
            className="ms-auto text-xs px-1.5 py-0.5 rounded-full"
            style={{ background: 'var(--ac-gold-soft)', color: 'var(--ac-gold)' }}
          >
            {doneTodos}/{totalTodos}
          </span>
        )}
      </button>
      <button type="button" onClick={onClose} aria-label={t('close')} className="p-2 me-1 rounded hover:bg-[var(--ac-control-hover)]">
        <X size={15} />
      </button>
      </div>

      {!collapsed && (
        <>
          {/* Tabs */}
          <div
            role="tablist"
            aria-label={t('workflowPanel')}
            className="grid grid-cols-4 px-2 pt-2 gap-0.5"
            style={{ borderBottom: '1px solid var(--ac-border)' }}
          >
            {TABS.map((tabId, index) => (
              <button
                key={tabId}
                type="button"
                id={`${tabGroupId}-${tabId}`}
                data-workflow-tab={tabId}
                role="tab"
                aria-selected={tab === tabId}
                aria-controls={panelId}
                tabIndex={tab === tabId ? 0 : -1}
                onClick={() => setTab(tabId)}
                onKeyDown={event => {
                  if (event.defaultPrevented || event.nativeEvent.isComposing) return;
                  let next: number;
                  if (event.key === 'Home') next = 0;
                  else if (event.key === 'End') next = TABS.length - 1;
                  else if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
                    const forward = (event.key === 'ArrowRight') !== isAr;
                    next = (index + (forward ? 1 : -1) + TABS.length) % TABS.length;
                  } else return;
                  event.preventDefault();
                  setTab(TABS[next]);
                  event.currentTarget.parentElement?.querySelector<HTMLButtonElement>(`[data-workflow-tab="${TABS[next]}"]`)?.focus();
                }}
                className={cn(
                  'min-w-0 px-1.5 py-1.5 text-[11px] font-medium rounded-t-lg transition-all whitespace-nowrap',
                  tab === tabId
                    ? 'text-[var(--ac-text)]'
                    : 'text-[var(--ac-text-dim)] hover:text-[var(--ac-text-muted)]',
                )}
                style={tab === tabId ? { background: 'var(--ac-gold-soft)' } : undefined}
              >
                {tabId === 'artifacts' ? (isAr ? 'الملفات' : 'Artifacts') : t(tabId)}
              </button>
            ))}
          </div>

          {/* Content */}
          <div id={panelId} role="tabpanel" aria-labelledby={`${tabGroupId}-${tab}`} tabIndex={0} className="min-h-0 flex-1 overflow-y-auto p-3">
            {tab === 'artifacts' ? (
              <ArtifactsTab artifacts={artifacts} storageUnavailable={artifactStorageUnavailable} onOpen={onOpenArtifact} onReveal={onRevealArtifact} />
            ) : workflow.available !== true ? (
              <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                {workflow.detail || (workflow.available === false
                  ? isAr ? 'حالة سير العمل غير متاحة حالياً.' : 'Workflow status is currently unavailable.'
                  : isAr ? 'جارٍ تحميل حالة العمل…' : 'Loading workflow…')}
              </p>
            ) : (
              <>
                {tab === 'todos' && <>
                  <TodosTab todos={workflow.todos} onPrepareRecovery={prepareRecovery} />
                  {!!workflow.activity?.length && (() => {
                    const activityWindow = visibleActivity(workflow.activity);
                    const latest = activityWindow.visible[activityWindow.visible.length - 1];
                    const latestAnnouncement = latest
                      ? [latest.name, activityStatusLabel(latest.status, isAr), latest.detail].filter(Boolean).join('. ')
                      : '';
                    return <>
                      <div className="mt-3 space-y-2">
                        <h3 className="text-xs font-semibold">{isAr ? 'النشاط الفعلي' : 'Live activity'}</h3>
                        {activityWindow.hiddenCount > 0 && (
                          <div className="text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
                            {isAr ? `+${activityWindow.hiddenCount} أقدم` : `+${activityWindow.hiddenCount} earlier`}
                          </div>
                        )}
                        {activityWindow.visible.map(item => <div key={item.id} className="text-xs flex justify-between gap-2">
                          <span className="min-w-0">
                            <span>{item.name}</span>
                            {item.detail && (
                              <span className="block [overflow-wrap:anywhere]" style={{ color: 'var(--ac-text-dim)' }}>{item.detail}</span>
                            )}
                          </span><span>{activityStatusLabel(item.status, isAr)}</span>
                        </div>)}
                      </div>
                      <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
                        {latestAnnouncement}
                      </span>
                    </>;
                  })()}
                </>}
                {tab === 'plan' && <PlanTab plan={workflow.plan} onStartPlan={() => onPrepareRecovery(isAr
                  ? 'أريد خطة لمهمة جديدة. اسألني عمّا أريد إنجازه، ثم أنشئ خطة خطوات واضحة.'
                  : 'I need a plan for a new task. Ask what I want to accomplish, then create a clear step-by-step plan.')} />}
                {tab === 'agents' && <AgentsTab agents={workflow.agents} streams={workflow.streams ?? []} />}
              </>
            )}
          </div>
        </>
      )}
    </aside>
  );
}

const TodosTab = memo(function TodosTab({ todos, onPrepareRecovery }: {
  todos: WorkflowState['todos']; onPrepareRecovery: (todo: TodoItem | string) => void;
}) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const [filter, setFilter] = useState<'all' | 'open' | 'waiting'>('all');
  const [query, setQuery] = useState('');
  const [requested, setRequested] = useState(0);
  const [origin, setOrigin] = useState<{
    query: string; filter: typeof filter; page: number; id?: string;
  } | null>(null);
  const [target, setTarget] = useState<{ id: string } | null>(null);
  const targetRow = useRef<HTMLDivElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const allFilterButton = useRef<HTMLButtonElement>(null);
  const restoreFilterFocus = useRef<'search' | 'all' | null>(null);
  useLayoutEffect(() => {
    if (!target) return;
    targetRow.current?.focus({ preventScroll: true });
    targetRow.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    setTarget(null);
  }, [target]);
  useLayoutEffect(() => {
    const restore = restoreFilterFocus.current;
    if (!restore) return;
    restoreFilterFocus.current = null;
    (restore === 'search' ? searchInput.current : allFilterButton.current)?.focus({ preventScroll: true });
  }, [query, filter]);
  const { progress, open, waiting, focus } = useMemo(() => {
    const open = todos.filter(todo => !todo.done && todo.status !== 'cancelled');
    const waiting = open.filter(todo => todo.status === 'blocked' || todo.status === 'failed');
    const focus = taskFocus(open);
    return { progress: todoProgress(todos), open, waiting, focus };
  }, [todos]);
  const planAnotherTask = () => onPrepareRecovery(isAr
    ? 'أريد البدء بمهمة جديدة. اسألني عمّا أريد إنجازه، ثم أنشئ خطة خطوات جديدة.'
    : 'I want to start a new task. Ask what I want to accomplish, then create a fresh step-by-step plan.');
  const matchingTasks = useCallback((scope: typeof filter, needle: string) => {
    const filtered = scope === 'all' ? todos : scope === 'open' ? open : waiting;
    return needle ? filtered.filter(todo =>
      todo.title.toLowerCase().includes(needle) || todo.id.toLowerCase().includes(needle) ||
      todo.waitingFor?.toLowerCase().includes(needle) || todo.waitingForId?.toLowerCase().includes(needle)
    ) : filtered;
  }, [todos, open, waiting]);
  const needle = query.trim().toLowerCase();
  const matches = useMemo(() => matchingTasks(filter, needle), [filter, needle, matchingTasks]);
  if (!todos.length) return (
    <div className="flex flex-col items-center gap-2 py-8 text-center text-xs" style={{ color: 'var(--ac-text-dim)' }}>
      <p>{t('noTodos')}</p>
      <button type="button" className="ac-task-recovery" onClick={planAnotherTask}>
        <ArrowUpRight size={13} aria-hidden="true" />
        {isAr ? 'خطط لمهمة أخرى' : 'Plan another task'}
      </button>
    </div>
  );
  const { page, pages, start, visible } = taskPage(matches, requested);
  const jumpTo = (id: string, from?: string) => {
    const index = todos.findIndex(todo => todo.id === id);
    if (index < 0) return;
    setOrigin(previous => previous ?? { query, filter, page, id: from ?? visible[0]?.id });
    setQuery('');
    setFilter('all');
    setRequested(Math.floor(index / TASK_PAGE_SIZE));
    setTarget({ id });
  };
  const changePage = (next: number) => {
    const first = matches[next * TASK_PAGE_SIZE];
    if (!first) return;
    setRequested(next);
    setTarget({ id: first.id });
  };
  const pager = pages > 1 && (
    <div className="ac-task-pager">
      <button type="button" disabled={page === 0} onClick={() => changePage(page - 1)}>
        {isAr ? '\u0627\u0644\u0633\u0627\u0628\u0642' : 'Previous'}
      </button>
      <span role="status" dir="ltr">{start + 1}{'\u2013'}{start + visible.length} / {matches.length}</span>
      <button type="button" disabled={page + 1 === pages} onClick={() => changePage(page + 1)}>
        {isAr ? '\u0627\u0644\u062a\u0627\u0644\u064a' : 'Next'}
      </button>
    </div>
  );
  const labels = isAr
    ? { completed: 'مكتمل', in_progress: 'قيد التنفيذ', blocked: 'متعطل', failed: 'فشل', cancelled: 'ملغى', pending: 'في الانتظار' }
    : { completed: 'Completed', in_progress: 'In progress', blocked: 'Blocked', failed: 'Failed', cancelled: 'Cancelled', pending: 'Pending' };
  return (
    <div className="space-y-2">
      {progress.total > 0 ? (
        <div
          className="px-2.5 py-2 rounded-lg"
          style={{ background: 'var(--ac-bg-surface)', border: '1px solid var(--ac-border)' }}
          aria-label={isAr ? `اكتمل ${progress.percent} بالمئة من المهام` : `${progress.percent}% of todos complete`}
        >
          <div className="flex items-center justify-between gap-2 text-xs">
            <span style={{ color: 'var(--ac-text-muted)' }}>
              {isAr ? 'المهام' : 'Todos'} {progress.done}/{progress.total}
            </span>
            <span className="font-semibold" style={{ color: 'var(--ac-text)' }}>{progress.percent}%</span>
          </div>
          <div
            className="mt-2 h-1.5 overflow-hidden rounded-full"
            style={{ background: 'var(--ac-bg-elevated)' }}
            role="progressbar"
            aria-label={isAr ? 'تقدم المهام' : 'Task progress'}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={progress.percent}
            aria-valuetext={isAr
              ? `${progress.done} من ${progress.total} مهمة، ${progress.percent}٪`
              : `${progress.done} of ${progress.total} tasks, ${progress.percent}%`}
          >
            <div
              className="h-full rounded-full transition-[width] duration-300"
              style={{ width: `${progress.percent}%`, background: 'var(--ac-success)' }}
            />
          </div>
          {focus && (
            <button type="button" className="ac-task-focus" onClick={() => jumpTo(focus.id)}
              title={isAr ? '\u0627\u0646\u062a\u0642\u0644 \u0625\u0644\u0649 \u0627\u0644\u0645\u0647\u0645\u0629' : 'Jump to task'}>
              <span>{focus.status === 'in_progress' ? labels.in_progress : isAr ? 'التالي' : 'Up next'}</span>
              <bdi>{focus.title}</bdi>
            </button>
          )}
          {progress.percent === 100 && !focus && (
            <button type="button" className="ac-task-recovery" onClick={planAnotherTask}>
              <ArrowUpRight size={13} aria-hidden="true" />
              {isAr ? 'خطط لمهمة أخرى' : 'Plan another task'}
            </button>
          )}
        </div>
      ) : (
        <div className="flex flex-col items-start gap-2 text-xs text-[var(--ac-text-muted)]">
          <p>{isAr ? 'أُلغيت جميع المهام' : 'All tasks cancelled'}</p>
          <button type="button" className="ac-task-recovery" onClick={planAnotherTask}>
            <ArrowUpRight size={13} aria-hidden="true" />
            {isAr ? 'خطط لمهمة أخرى' : 'Plan another task'}
          </button>
        </div>
      )}
      <div className="ac-task-filters" role="group" aria-label={isAr ? 'تصفية المهام' : 'Filter tasks'}>
        {([
          ['all', isAr ? 'الكل' : 'All', todos.length],
          ['open', isAr ? 'مفتوحة' : 'Open', open.length],
          ['waiting', isAr ? 'تحتاج انتباهك' : 'Needs attention', waiting.length],
        ] as const).map(([value, label, count]) => (
          <button ref={value === 'all' ? allFilterButton : undefined} type="button" key={value} aria-pressed={filter === value} onClick={() => { setFilter(value); setRequested(0); }}>
            {label} <span>{count}</span>
          </button>
        ))}
      </div>
      {(todos.length > 12 || query) && (
        <input ref={searchInput} type="search" dir="auto" value={query}
          aria-label={isAr ? 'بحث في المهام' : 'Search tasks'}
          placeholder={isAr ? 'بحث في المهام' : 'Search tasks or dependencies'}
          onChange={event => { setQuery(event.target.value); setRequested(0); }}
          className="ac-task-search w-full rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-3 py-2 text-xs focus-visible:outline-[var(--ac-gold)]"
        />
      )}
      {origin && (
        <button type="button" className="ac-task-return" onClick={() => {
          setQuery(origin.query);
          setFilter(origin.filter);
          const restored = matchingTasks(origin.filter, origin.query.trim().toLowerCase());
          const index = restored.findIndex(todo => todo.id === origin.id);
          const destination = index < 0 ? origin.page : Math.floor(index / TASK_PAGE_SIZE);
          setRequested(destination);
          const row = restored[index] ?? taskPage(restored, destination).visible[0];
          if (row) setTarget({ id: row.id });
          setOrigin(null);
        }}>
          {isAr ? '\u0627\u0644\u0639\u0648\u062f\u0629 \u0644\u0644\u0642\u0627\u0626\u0645\u0629' : 'Back to previous list'}
        </button>
      )}
      {visible.length === 0 && <div className="p-2 text-xs text-[var(--ac-text-muted)]">
        <p role="status">{needle ? (isAr ? 'لا توجد نتائج' : 'No matching tasks.') : filter === 'waiting' ? (isAr ? 'لا توجد مهام متعطلة أو فاشلة' : 'No blocked or failed tasks.') :
          (isAr ? 'لا توجد مهام مفتوحة' : 'No open tasks.')}</p>
        {needle && <button type="button" className="ac-mbtn mt-2" onClick={() => {
          restoreFilterFocus.current = todos.length > 12 ? 'search' : 'all';
          setQuery('');
          setRequested(0);
        }}>
          {isAr ? 'مسح البحث' : 'Clear search'}
        </button>}
        {!needle && filter !== 'all' && <button type="button" className="ac-mbtn mt-2" onClick={() => {
          restoreFilterFocus.current = 'all';
          setFilter('all');
          setRequested(0);
        }}>
          {isAr ? 'عرض كل المهام' : 'Show all tasks'}
        </button>}
      </div>}
      <div className="space-y-1.5">
        {visible.map(todo => {
          const inProgress = todo.status === 'in_progress';
          const failed = todo.status === 'failed';
          const blocked = todo.status === 'blocked';
          return (
            <div
              key={todo.id}
              ref={target?.id === todo.id ? targetRow : undefined}
              tabIndex={-1}
              className="ac-task-row flex items-start gap-2 px-2 py-1.5 rounded-lg text-xs"
              style={{
                background: inProgress ? 'var(--ac-gold-soft)' : 'var(--ac-bg-surface)',
                border: `1px solid ${inProgress ? 'var(--ac-gold)' : 'var(--ac-border)'}`,
              }}
            >
              {todo.done ? (
                <CheckSquare size={13} style={{ color: 'var(--ac-success)', marginTop: 1 }} />
              ) : inProgress ? (
                <Loader2 size={13} className="spin" style={{ color: 'var(--ac-gold)', marginTop: 1 }} />
              ) : failed ? (
                <XCircle size={13} style={{ color: 'var(--ac-danger)', marginTop: 1 }} />
              ) : blocked ? (
                <Ban size={13} style={{ color: 'var(--ac-warning)', marginTop: 1 }} />
              ) : (
                <Square size={13} style={{ color: 'var(--ac-text-dim)', marginTop: 1 }} />
              )}
              <span
                className={`min-w-0 flex-1 ${todo.done ? 'line-through' : ''}`}
                style={{ color: todo.done ? 'var(--ac-text-dim)' : 'var(--ac-text)' }}
              >
                <span dir="auto" className="[overflow-wrap:anywhere]">{todo.title}</span>
                <span className={blocked || failed || todo.status === 'cancelled' ? 'block mt-1 text-[11px] font-medium' : 'sr-only'}>
                  {labels[todo.status]}
                  {blocked && todo.waitingFor && (
                    <span className="block font-normal text-[var(--ac-text-muted)]">
                      {isAr ? 'بانتظار ' : 'Waiting for '}{todo.waitingForId ? (
                        <button type="button" className="ac-task-dependency" onClick={() => jumpTo(todo.waitingForId!, todo.id)}>
                          <bdi>{todo.waitingFor}</bdi>
                        </button>
                      ) : <bdi>{todo.waitingFor}</bdi>}
                    </span>
                  )}
                </span>
              </span>
              {(blocked || failed) && (
                <button type="button" className="ac-task-recovery" onClick={() => onPrepareRecovery(todo)}
                  aria-label={isAr ? `تحضير طلب لاستعادة المهمة: ${todo.title}` : `Prepare a recovery prompt for: ${todo.title}`}>
                  <ArrowUpRight size={12} aria-hidden="true" />
                  {isAr ? 'استعادة' : 'Recover'}
                </button>
              )}
              {typeof todo.confidence === 'number' && (
                <span
                  className="shrink-0 tabular-nums"
                  style={{ color: 'var(--ac-text-dim)' }}
                  title={isAr ? 'الثقة' : 'Confidence'}
                  aria-label={isAr ? `الثقة ${todo.confidence}٪` : `Confidence ${todo.confidence}%`}
                >
                  {todo.confidence}%
                </span>
              )}
            </div>
          );
        })}
      </div>
      {pager}
    </div>
  );
});

const PlanTab = memo(function PlanTab({ plan, onStartPlan }: { plan: string; onStartPlan: () => void }) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  if (!plan) return (
    <div className="flex flex-col items-center gap-2 py-8 text-center text-xs" style={{ color: 'var(--ac-text-dim)' }}>
      <p>{t('noPlan')}</p>
      <button type="button" className="ac-task-recovery" onClick={onStartPlan}>
        <ArrowUpRight size={13} aria-hidden="true" />
        {isAr ? 'أنشئ خطة' : 'Create a plan'}
      </button>
    </div>
  );
  const lines = plan.split('\n').filter(Boolean);
  return (
    <div className="space-y-1.5">
      {lines.map((line, i) => (
        <div
          key={i}
          className="flex items-start gap-2 px-2 py-1.5 rounded-lg text-xs"
          style={{ background: 'var(--ac-bg-surface)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
        >
          <span
            className="shrink-0 w-5 h-5 rounded-full flex items-center justify-center text-xs font-bold"
            style={{ background: 'var(--ac-gold-soft)', color: 'var(--ac-gold)' }}
          >
            {i + 1}
          </span>
          {line.replace(/^\d+\.\s*/, '')}
        </div>
      ))}
    </div>
  );
});

function AgentsTab({ agents, streams }: { agents: AgentStatus[]; streams: NonNullable<WorkflowState['streams']> }) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const statusColors: Record<AgentStatus['status'], string> = {
    idle: 'var(--ac-text-dim)',
    working: 'var(--ac-warning)',
    done: 'var(--ac-success)',
    error: 'var(--ac-danger)',
    waiting: 'var(--ac-text-muted)',
    stale: 'var(--ac-warning)',
    blocked: 'var(--ac-warning)',
    crashed: 'var(--ac-danger)',
    stopped: 'var(--ac-text-dim)',
  };

  if (agents.length === 0 && streams.length === 0) return <EmptyState label={t('noAgents')} />;

  return (
    <div className="space-y-3">
      {streams.length > 0 && (
        <section className="space-y-2" aria-label={isAr ? 'العمل المتوازي الآن' : 'Working in parallel now'}>
          <h3 className="text-xs font-semibold" style={{ color: 'var(--ac-text-muted)' }}>
            {isAr ? 'يعمل الآن بالتوازي' : 'Working now'} ({streams.length})
          </h3>
          {streams.map(stream => (
            <div
              key={stream.id}
              className="flex items-center gap-2.5 px-3 py-2.5 rounded-xl text-xs"
              style={{ background: 'var(--ac-bg-surface)', border: '1px solid var(--ac-border)' }}
            >
              <div className="w-7 h-7 rounded-full flex items-center justify-center shrink-0" style={{ background: 'var(--ac-gold-soft)' }}>
                <Cpu size={13} className="spin" style={{ color: 'var(--ac-warning)' }} />
              </div>
              <div className="flex-1 min-w-0">
                <div className="font-semibold truncate" style={{ color: 'var(--ac-text)' }}>{stream.name}</div>
                {stream.detail && (
                  <div className="truncate" style={{ color: 'var(--ac-text-dim)' }}>{stream.detail}</div>
                )}
              </div>
              <span
                className="px-1.5 py-0.5 rounded-full text-xs font-medium"
                style={{ color: 'var(--ac-warning)', background: 'var(--ac-gold-soft)' }}
              >
                {isAr ? 'قيد التنفيذ' : 'Running'}
              </span>
            </div>
          ))}
        </section>
      )}
      <div className="space-y-2">
      {agents.map(agent => (
        <div
          key={agent.id}
          className="flex items-center gap-2.5 px-3 py-2.5 rounded-xl text-xs"
          style={{ background: 'var(--ac-bg-surface)', border: '1px solid var(--ac-border)' }}
        >
          <div
            className="w-7 h-7 rounded-full flex items-center justify-center shrink-0"
            style={{
              background:
                agent.status === 'working'
                  ? 'var(--ac-warning-bg)'
                  : 'var(--ac-bg-elevated)',
            }}
          >
            {agent.status === 'working' ? (
              <Cpu size={13} className="spin" style={{ color: 'var(--ac-warning)' }} />
            ) : (
              <Bot size={13} style={{ color: statusColors[agent.status] }} />
            )}
          </div>
          <div className="flex-1 min-w-0">
            <div className="font-semibold truncate" style={{ color: 'var(--ac-text)' }}>
              {agent.name}
            </div>
            {agent.model && (
              <div className="truncate" style={{ color: 'var(--ac-text-dim)' }}>{agent.model}</div>
            )}
          </div>
          <span
            className="px-1.5 py-0.5 rounded-full text-xs font-medium"
            style={{
              color: statusColors[agent.status],
              background: `color-mix(in srgb, ${statusColors[agent.status]} 14%, transparent)`,
            }}
          >
            {t(('agent' + agent.status.charAt(0).toUpperCase() + agent.status.slice(1)) as any)}
          </span>
        </div>
      ))}
      </div>
    </div>
  );
}

function ArtifactsTab({ artifacts, storageUnavailable, onOpen, onReveal }: {
  artifacts: WorkspaceArtifact[];
  storageUnavailable: boolean;
  onOpen: (path: string, workingDir: string) => void;
  onReveal: (path: string, workingDir: string) => void;
}) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const [copyStatus, setCopyStatus] = useState<{ key: string; status: 'copied' | 'failed' } | null>(null);
  const copyTimer = useRef<number | undefined>(undefined);
  const copyRequest = useRef(0);
  useEffect(() => () => {
    copyRequest.current++;
    window.clearTimeout(copyTimer.current);
  }, []);
  const copyArtifactPath = async (path: string, workingDir: string, key: string) => {
    const request = ++copyRequest.current;
    window.clearTimeout(copyTimer.current);
    const absolute = /^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path) || path.startsWith('/')
      ? path
      : `${workingDir.replace(/[\\/]+$/, '')}${workingDir.includes('\\') ? '\\' : '/'}${path}`;
    const copied = await copyTextToClipboard(absolute).catch(() => false);
    if (copyRequest.current !== request) return;
    setCopyStatus({ key, status: copied ? 'copied' : 'failed' });
    copyTimer.current = window.setTimeout(() => {
      if (copyRequest.current === request) setCopyStatus(null);
    }, copied ? 1600 : 2400);
  };
  const persistenceNotice = storageUnavailable ? (
    <p role="status" className="mb-3 rounded-lg border border-[var(--ac-warning-border)] bg-[var(--ac-warning-bg)] px-3 py-2 text-xs text-[var(--ac-text)]">
      {isAr
        ? 'يمكنك الوصول إلى هذه الملفات خلال الجلسة، لكن تعذر حفظ القائمة لاستخدامها لاحقًا.'
        : 'These files remain available this session, but the list could not be saved for next time.'}
    </p>
  ) : null;
  if (!artifacts.length) return <>{persistenceNotice}<EmptyState label={isAr
    ? 'ستظهر هنا الملفات التي ينشئها المساعد في مساحة العمل أو يشاركها معك في المحادثة. لا تُرفق الملفات تلقائيًا برسائل المحادثة.'
    : 'Files the assistant creates in the workspace or shares in chat will appear here. Workspace files are not attached to chat messages automatically.'} /></>;
  return <div className="space-y-2">
    {persistenceNotice}
    {artifacts.map(item => {
      const name = item.path.split(/[\\/]/).pop() || item.path;
      const workspaceName = item.workingDir.split(/[\\/]/).filter(Boolean).pop() || item.workingDir;
      const artifactKey = `${item.chatId ?? 'legacy'}\n${item.workingDir}\n${item.path}`;
      const isCopied = copyStatus?.key === artifactKey && copyStatus.status === 'copied';
      const copyFailed = copyStatus?.key === artifactKey && copyStatus.status === 'failed';
      const Icon = item.kind === 'report' ? FileText : item.kind === 'image' ? Image : File;
      return <article key={artifactKey} className="ac-artifact-card">
        <div className="flex min-w-0 items-start gap-2">
          <Icon size={15} className="mt-0.5 shrink-0" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <div className="break-all text-xs font-semibold">{name}</div>
            <div className="mt-1 break-all text-[11px] text-[var(--ac-text-dim)]">{item.path}</div>
            <div className="mt-1 text-[11px] text-[var(--ac-text-dim)]">{item.kind === 'report' ? (isAr ? 'تقرير' : 'Report') : item.kind === 'image' ? (isAr ? 'صورة' : 'Image') : (isAr ? 'ملف' : 'File')}</div>
            <div className="mt-1 text-[11px] text-[var(--ac-info)]">{item.source === 'assistant-deliverable' ? (isAr ? 'تمت مشاركته في المحادثة' : 'Shared in chat') : (isAr ? 'محفوظ من مخرجات الأداة' : 'Saved from tool output')}</div>
            <div className="mt-1 break-all text-[11px] text-[var(--ac-text-dim)]" dir="auto" title={item.workingDir}>
              {isAr ? `مساحة العمل: ${workspaceName}` : `Workspace: ${workspaceName}`}
            </div>
          </div>
        </div>
        <div className="mt-2 flex justify-end gap-1">
          <button type="button" className="ac-artifact-action" onClick={() => void copyArtifactPath(item.path, item.workingDir, artifactKey)} aria-label={copyFailed ? (isAr ? `تعذر نسخ مسار ${name}` : `Could not copy ${name} path`) : isCopied ? (isAr ? `تم نسخ مسار ${name}` : `Copied ${name} path`) : (isAr ? `نسخ مسار ${name}` : `Copy path for ${name}`)} title={copyFailed ? (isAr ? 'تعذر النسخ' : 'Copy failed') : isCopied ? (isAr ? 'تم نسخ المسار' : 'Path copied') : (isAr ? 'نسخ المسار' : 'Copy path')}>
            {copyFailed ? <AlertCircle size={13} aria-hidden="true" /> : isCopied ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
          </button>
          <button type="button" className="ac-artifact-action" onClick={() => onReveal(item.path, item.workingDir)} aria-label={isAr ? `إظهار ${name} في المجلد` : `Show ${name} in folder`} title={isAr ? `إظهار ${name} في المجلد` : `Show ${name} in folder`}><FolderOpen size={13} aria-hidden="true" /></button>
          <button type="button" className="ac-artifact-action" onClick={() => onOpen(item.path, item.workingDir)} aria-label={isAr ? `فتح ${name}` : `Open ${name}`} title={isAr ? `فتح ${name}` : `Open ${name}`}>{isAr ? 'فتح' : 'Open'} <ExternalLink size={12} aria-hidden="true" /></button>
        </div>
        {copyStatus?.key === artifactKey && <span className="sr-only" role={copyFailed ? 'alert' : 'status'} aria-live={copyFailed ? 'assertive' : 'polite'}>{copyFailed ? (isAr ? `تعذر نسخ مسار ${name}` : `Could not copy ${name} path`) : (isAr ? `تم نسخ مسار ${name}` : `Copied ${name} path`)}</span>}
      </article>;
    })}
  </div>;
}

function EmptyState({ label }: { label: string }) {
  return (
    <div className="text-center py-8 text-xs" style={{ color: 'var(--ac-text-dim)' }}>
      {label}
    </div>
  );
}
