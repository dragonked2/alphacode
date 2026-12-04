import { useId, useState } from 'react';
import { ChevronDown, ChevronRight, CheckSquare, Square, Bot, Cpu, X } from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import type { WorkflowState, AgentStatus } from '../../services/bridge';
import { cn } from '../../utils/helpers';
import { useResponsiveDialog } from '../../utils/useResponsiveDialog';

interface WorkflowPanelProps {
  workflow: WorkflowState;
  onClose: () => void;
}

type Tab = 'todos' | 'plan' | 'agents';
const TABS: Tab[] = ['todos', 'plan', 'agents'];

export function WorkflowPanel({ workflow, onClose }: WorkflowPanelProps) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const drawer = useResponsiveDialog('(max-width: 920px)', onClose);
  const [tab, setTab] = useState<Tab>('todos');
  const [collapsed, setCollapsed] = useState(false);
  const tabGroupId = useId();
  const panelId = `${tabGroupId}-panel`;

  const doneTodos = workflow.todos.filter(t => t.done).length;
  const totalTodos = workflow.todos.length;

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
            className="grid grid-cols-3 px-2 pt-2 gap-0.5"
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
                  'px-3 py-1.5 text-xs font-medium rounded-t-lg transition-all',
                  tab === tabId
                    ? 'text-[var(--ac-text)]'
                    : 'text-[var(--ac-text-dim)] hover:text-[var(--ac-text-muted)]',
                )}
                style={tab === tabId ? { background: 'var(--ac-gold-soft)' } : undefined}
              >
                {t(tabId as 'todos' | 'plan' | 'agents')}
              </button>
            ))}
          </div>

          {/* Content */}
          <div id={panelId} role="tabpanel" aria-labelledby={`${tabGroupId}-${tab}`} tabIndex={0} className="min-h-0 flex-1 overflow-y-auto p-3">
            {workflow.available !== true ? (
              <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                {workflow.detail || (isAr ? 'جارٍ تحميل حالة العمل…' : 'Loading workflow…')}
              </p>
            ) : (
              <>
                {tab === 'todos' && <>
                  <TodosTab todos={workflow.todos} />
                  {!!workflow.activity?.length && <div className="mt-3 space-y-2" aria-live="polite">
                    <h3 className="text-xs font-semibold">{isAr ? 'النشاط الفعلي' : 'Live activity'}</h3>
                    {workflow.activity.map(item => <div key={item.id} className="text-xs flex justify-between gap-2">
                      <span>{item.name}</span><span>{item.status}</span>
                    </div>)}
                  </div>}
                </>}
                {tab === 'plan' && <PlanTab plan={workflow.plan} />}
                {tab === 'agents' && <AgentsTab agents={workflow.agents} />}
              </>
            )}
          </div>
        </>
      )}
    </aside>
  );
}

function TodosTab({ todos }: { todos: WorkflowState['todos'] }) {
  const { t } = useTranslation();
  if (todos.length === 0) {
    return <EmptyState label={t('noTodos')} />;
  }
  return (
    <div className="space-y-1.5">
      {todos.map(todo => (
        <div
          key={todo.id}
          className="flex items-start gap-2 px-2 py-2 rounded-lg text-xs"
          style={{ background: 'var(--ac-bg-surface)', border: '1px solid var(--ac-border)' }}
        >
          {todo.done ? (
            <CheckSquare size={13} style={{ color: 'var(--ac-success)', marginTop: 1 }} />
          ) : (
            <Square size={13} style={{ color: 'var(--ac-text-dim)', marginTop: 1 }} />
          )}
          <span
            className={todo.done ? 'line-through' : ''}
            style={{ color: todo.done ? 'var(--ac-text-dim)' : 'var(--ac-text)' }}
          >
            {todo.title}
          </span>
        </div>
      ))}
    </div>
  );
}

function PlanTab({ plan }: { plan: string }) {
  const { t } = useTranslation();
  if (!plan) return <EmptyState label={t('noPlan')} />;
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
}

function AgentsTab({ agents }: { agents: AgentStatus[] }) {
  const { t } = useTranslation();
  const statusColors: Record<AgentStatus['status'], string> = {
    idle: 'var(--ac-text-dim)',
    working: 'var(--ac-warning)',
    done: 'var(--ac-success)',
    error: 'var(--ac-danger)',
  };

  if (agents.length === 0) return <EmptyState label={t('noAgents')} />;

  return (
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
                  ? 'rgba(245,204,132,0.15)'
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
  );
}

function EmptyState({ label }: { label: string }) {
  return (
    <div className="text-center py-8 text-xs" style={{ color: 'var(--ac-text-dim)' }}>
      {label}
    </div>
  );
}
