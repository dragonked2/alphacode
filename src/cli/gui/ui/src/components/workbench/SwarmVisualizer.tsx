import { useState, useMemo } from 'react';
import {
  Users,
  Bot,
  Clock,
  CheckCircle2,
  Skull,
  Send,
  MessageSquare,
  Hash,
  Cpu,
  Loader2,
  Play,
  ListChecks,
  Compass,
  AlertCircle,
} from 'lucide-react';
import { cn, formatTime } from '../../utils/helpers';
import { useTranslation } from '../../i18n/useTranslation';
import type { WorkflowState, AgentStatus, TodoItem } from '../../services/bridge';

export type AgentState = 'working' | 'waiting' | 'done' | 'killed' | 'failed' | 'stale' | 'blocked' | 'crashed';

export interface SwarmAgent {
  id: string;
  name: string;
  role: string;
  model: string;
  provider?: string;
  authMethod?: string;
  state: AgentState;
  avatarColor: string;
  brief: string;
  tasksCompleted?: number;
  totalTasks?: number;
  taskLabel?: string;
  statusAgeSecs?: number;
  heartbeatAgeSecs?: number;
  todoProgress?: [number, number];
}

export interface SwarmBoardMessage {
  seq: number;
  agent: string;
  text: string;
  timestamp: number;
  kind?: 'brief' | 'update' | 'handoff' | 'done';
}

interface SwarmVisualizerProps {
  className?: string;
  title?: string;
  workflow?: WorkflowState;
  connected?: boolean;
  agents?: SwarmAgent[];
  messages?: SwarmBoardMessage[];
  onPostMessage?: (text: string) => boolean | void;
  onLaunchSwarm?: (task: string) => boolean | void;
}

const AVATAR_COLORS = [
  'bg-amber-500',
  'bg-emerald-500',
  'bg-sky-500',
  'bg-purple-500',
  'bg-rose-500',
];

function mapAgentStatusToSwarmAgent(a: AgentStatus, idx: number): SwarmAgent {
  const mappedState: AgentState = a.status === 'error'
    ? 'failed'
    : a.status === 'stopped'
      ? 'killed'
      : a.status === 'idle'
        ? 'waiting'
        : a.status;
  return {
    id: a.id || `agent-${idx}`,
    name: a.name || a.id || `agent-${idx}`,
    role: a.role || 'Swarm Agent',
    model: a.model || '',
    provider: a.provider,
    authMethod: a.authMethod,
    state: mappedState,
    avatarColor: AVATAR_COLORS[idx % AVATAR_COLORS.length],
    brief: a.detail || a.brief || '',
    taskLabel: a.taskLabel,
    statusAgeSecs: a.statusAgeSecs,
    heartbeatAgeSecs: a.heartbeatAgeSecs,
    todoProgress: a.todoProgress,
  };
}

/** Parse text to format @mentions and [done] tags */
function renderBoardText(text: string) {
  const regex = /(@[a-zA-Z0-9_\-]+|\[(?:done|brief|handoff|claim)\])/g;
  const parts: { text: string; isMention?: boolean; isTag?: boolean }[] = [];
  let lastIndex = 0;

  let match: RegExpExecArray | null;
  while ((match = regex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parts.push({ text: text.slice(lastIndex, match.index) });
    }
    const token = match[1];
    if (token.startsWith('@')) {
      parts.push({ text: token, isMention: true });
    } else {
      parts.push({ text: token, isTag: true });
    }
    lastIndex = regex.lastIndex;
  }

  if (lastIndex < text.length) {
    parts.push({ text: text.slice(lastIndex) });
  }

  return (
    <>
      {parts.map((p, i) => {
        if (p.isMention) {
          return (
            <span
              key={i}
              className="inline-block px-1.5 py-0.5 rounded bg-ac-gold/20 text-ac-gold font-semibold font-mono text-[11px] mx-0.5 border border-ac-gold/30"
            >
              {p.text}
            </span>
          );
        }
        if (p.isTag) {
          return (
            <span
              key={i}
              className="inline-block px-1.5 py-0.5 rounded bg-[var(--ac-success-bg)] text-[var(--ac-success)] font-bold font-mono text-[10px] uppercase mx-0.5 border border-[var(--ac-success-border)]"
            >
              {p.text}
            </span>
          );
        }
        return <span key={i}>{p.text}</span>;
      })}
    </>
  );
}

export function SwarmVisualizer({
  className,
  title = 'Swarm activity',
  workflow,
  connected = false,
  agents: propAgents,
  messages: propMessages,
  onPostMessage,
  onLaunchSwarm,
}: SwarmVisualizerProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';

  const [activeFilterAgent, setActiveFilterAgent] = useState<string | null>(null);
  const [boardInput, setBoardInput] = useState('');
  const [swarmTaskInput, setSwarmTaskInput] = useState('');
  const [boardSubmissionError, setBoardSubmissionError] = useState('');
  const [swarmSubmissionError, setSwarmSubmissionError] = useState('');

  const agents: SwarmAgent[] = useMemo(() => {
    if (propAgents && propAgents.length > 0) return propAgents;
    if (workflow?.agents && workflow.agents.length > 0) {
      return workflow.agents.map((agent, index) => {
        const mapped = mapAgentStatusToSwarmAgent(agent, index);
        if (mapped.state === 'stale') {
          mapped.brief = isAr
            ? mapped.heartbeatAgeSecs === undefined
              ? 'لم تصل إشارة حديثة. ستُنقل المهمة تلقائياً إذا ظل العامل غير مستجيب.'
              : `لم تصل إشارة منذ ${mapped.heartbeatAgeSecs} ثانية. ستُنقل المهمة تلقائياً إذا ظل العامل غير مستجيب.`
            : mapped.heartbeatAgeSecs === undefined
              ? 'No recent heartbeat. AlphaCode will move the task if the worker stays unresponsive.'
              : `No heartbeat for ${mapped.heartbeatAgeSecs}s. AlphaCode will move the task if the worker stays unresponsive.`;
        }
        return mapped;
      });
    }
    return [];
  }, [isAr, propAgents, workflow?.agents]);

  const messages: SwarmBoardMessage[] = useMemo(() => {
    if (propMessages && propMessages.length > 0) return propMessages;
    if (workflow?.swarmMessages && workflow.swarmMessages.length > 0) {
      return workflow.swarmMessages;
    }
    return [];
  }, [propMessages, workflow?.swarmMessages]);

  const todos: TodoItem[] = workflow?.todos ?? [];
  const planText = workflow?.plan ?? '';

  const filteredMessages = useMemo(() => {
    if (!activeFilterAgent) return messages;
    const selectedAgent = agents.find(agent => agent.name === activeFilterAgent);
    return messages.filter(
      message => message.agent === activeFilterAgent
        || message.agent === selectedAgent?.id
        || message.text.includes(`@${activeFilterAgent}`)
        || Boolean(selectedAgent?.id && message.text.includes(`@${selectedAgent.id}`)),
    );
  }, [messages, agents, activeFilterAgent]);

  const handleSend = () => {
    const trimmed = boardInput.trim();
    if (!trimmed || !connected || !onPostMessage) return;
    setBoardSubmissionError('');
    if (onPostMessage(trimmed) === false) {
      setBoardSubmissionError(isAr ? 'لم تُرسل الرسالة. احتفظنا بالنص لتتمكن من المحاولة مجددًا.' : 'Message not sent. Your text is kept so you can retry.');
      return;
    }
    setBoardInput('');
  };

  const handleStartSwarm = () => {
    const trimmed = swarmTaskInput.trim();
    if (!trimmed || !connected || !onLaunchSwarm) return;
    setSwarmSubmissionError('');
    if (onLaunchSwarm(trimmed) === false) {
      setSwarmSubmissionError(isAr ? 'تعذر بدء السرب. احتفظنا بالمهمة لتتمكن من المحاولة مجددًا.' : 'Could not start the swarm. Your task is kept so you can retry.');
      return;
    }
    setSwarmTaskInput('');
  };

  const getAgentStateBadge = (state: AgentState) => {
    switch (state) {
      case 'working':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-success-bg)] text-[var(--ac-success)] border border-[var(--ac-success-border)] shadow-sm">
            <Loader2 className="w-3 h-3 text-[var(--ac-success)] animate-spin" />
            {isAr ? 'يعمل' : 'Working'}
          </span>
        );
      case 'waiting':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-warning-bg)] text-[var(--ac-warning)] border border-[var(--ac-warning-border)]">
            <Clock className="w-3 h-3 text-[var(--ac-warning)]" />
            {isAr ? 'في الانتظار' : 'Waiting'}
          </span>
        );
      case 'done':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-info-bg)] text-[var(--ac-info)] border border-[var(--ac-info-border)]">
            <CheckCircle2 className="w-3 h-3 text-[var(--ac-info)]" />
            {isAr ? 'مكتمل' : 'Done'}
          </span>
        );
      case 'failed':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-danger-bg)] text-[var(--ac-danger)]">
            <AlertCircle className="w-3 h-3" />
            {isAr ? 'فشل' : 'Failed'}
          </span>
        );
      case 'killed':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-control)] text-[var(--ac-text-muted)] border border-[var(--ac-border-subtle)]">
            <Skull className="w-3 h-3 text-[var(--ac-text-dim)]" />
            {isAr ? 'متوقف' : 'Stopped'}
          </span>
        );
      case 'stale':
        return (
          <span title={isAr ? 'لم يصل نبض حديث؛ ستُنقل المهمة تلقائياً إذا ظل العامل غير مستجيب.' : 'No recent task heartbeat. AlphaCode will move the task if the worker stays unresponsive.'} className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-sev-high-bg)] text-[var(--ac-sev-high)] border border-[var(--ac-sev-high-border)]">
            <Clock className="w-3 h-3" />
            {isAr ? 'متأخر' : 'Stale'}
          </span>
        );
      case 'blocked':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-warning-bg)] text-[var(--ac-warning)] border border-[var(--ac-warning-border)]">
            <Clock className="w-3 h-3" />
            {isAr ? 'محجوب' : 'Blocked'}
          </span>
        );
      case 'crashed':
        return (
          <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-[var(--ac-danger-bg)] text-[var(--ac-danger)] border border-[var(--ac-danger)]/30">
            <AlertCircle className="w-3 h-3" />
            {isAr ? 'تعطل' : 'Crashed'}
          </span>
        );
    }
  };

  const waiting = workflow?.available === undefined;
  const unavailable = !connected || workflow?.available === false;
  const running = !unavailable && agents.some(agent => agent.state === 'working');
  const activeAgentCount = agents.filter(agent => agent.state === 'working').length;
  const completedAgentCount = agents.filter(agent => agent.state === 'done').length;
  const attentionAgentCount = agents.filter(agent => ['stale', 'blocked', 'crashed', 'failed'].includes(agent.state)).length;
  const criticalAgentCount = agents.filter(agent => ['crashed', 'failed'].includes(agent.state)).length;
  const needsAttention = attentionAgentCount > 0;
  const hasAnySwarmState = agents.length > 0 || messages.length > 0 || todos.length > 0 || Boolean(planText);

  return (
    <div
      className={cn(
        'flex flex-col bg-[var(--ac-bg-canvas)] border border-[var(--ac-border)] rounded-xl overflow-hidden shadow-2xl',
        className,
      )}
      dir={dir}
    >
      <div className="flex flex-wrap items-center justify-between gap-3 p-4 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0">
        <div className="flex items-center gap-3">
          <div className="p-2 rounded-xl bg-ac-gold-soft border border-ac-gold/30 text-ac-gold shadow-sm">
            <Users className="w-5 h-5" />
          </div>
          <div>
            <h2 className="text-base font-bold text-[var(--ac-text)] tracking-tight flex items-center gap-2">
              <span>{isAr ? 'منسق سرب الوكلاء المتعددين' : title}</span>
              <span
                className={cn(
                  'ac-status-pill font-mono uppercase tracking-wide',
                  needsAttention
                    ? criticalAgentCount > 0
                      ? 'ac-status-pill--danger'
                      : 'ac-status-pill--warning'
                    : running
                    ? 'ac-status-pill--success'
                    : 'bg-[var(--ac-bg-elevated)] text-[var(--ac-text-muted)]',
                )}
              >
                {unavailable
                  ? (isAr ? 'غير متاح' : 'Unavailable')
                  : waiting ? (isAr ? 'جارٍ التحميل' : 'Loading')
                  : needsAttention ? (isAr ? 'يتطلب الانتباه' : 'Needs attention')
                  : running ? (isAr ? 'نشط' : 'Running') : (isAr ? 'خامل' : 'Idle')}
              </span>
            </h2>
            <p className="text-xs text-[var(--ac-text-muted)]">
              {isAr
                ? `متصل بحالة سير العمل الحية • ${agents.length} وكيل • ${todos.length} مهمة`
                : `Live backend workflow state • ${agents.length} agents • ${todos.length} todos`}
            </p>
          </div>
        </div>

        {/* Swarm Quick Stats */}
        <div className="flex flex-wrap items-center gap-2 text-xs font-mono" aria-label={isAr ? 'إحصائيات السرب' : 'Swarm statistics'}>
          <span className="px-2.5 py-1 rounded-lg bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] text-[var(--ac-text)] flex items-center gap-1.5" title={isAr ? 'الوكلاء الذين يعملون الآن' : 'Agents currently working'}>
            <Cpu className="w-3.5 h-3.5 text-ac-gold" />
            <span>{isAr ? 'يعملون:' : 'Working:'} {activeAgentCount}</span>
          </span>
          <span className="px-2.5 py-1 rounded-lg bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] text-[var(--ac-text)] flex items-center gap-1.5" title={isAr ? 'الوكلاء المكتملون' : 'Agents completed'}>
            <CheckCircle2 className="w-3.5 h-3.5 text-[var(--ac-success)]" />
            <span>{isAr ? 'مكتمل:' : 'Done:'} {completedAgentCount}</span>
          </span>
          {attentionAgentCount > 0 && (
            <span className={cn('px-2.5 py-1 rounded-lg border flex items-center gap-1.5', criticalAgentCount > 0
              ? 'bg-[var(--ac-danger-bg)] border-[var(--ac-danger)]/30 text-[var(--ac-danger)]'
              : 'bg-[var(--ac-warning-bg)] border-[var(--ac-warning-border)] text-[var(--ac-warning)]')} title={isAr ? 'وكلاء يحتاجون إلى الانتباه' : 'Workers that need attention'}>
              <AlertCircle className="w-3.5 h-3.5" />
              <span>{isAr ? 'انتباه:' : 'Attention:'} {attentionAgentCount}</span>
            </span>
          )}
          <span className="px-2.5 py-1 rounded-lg bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] text-[var(--ac-text)] flex items-center gap-1.5" title={isAr ? 'رسائل لوحة السرب' : 'Swarm board messages'}>
            <MessageSquare className="w-3.5 h-3.5 text-[var(--ac-info)]" />
            <span>{messages.length} {isAr ? 'رسالة' : 'messages'}</span>
          </span>
        </div>
      </div>

      {!hasAnySwarmState ? (
        /* Clean Empty State when no swarm is active */
        <div className="flex-1 flex flex-col items-center justify-center p-8 text-center">
          <div className="w-16 h-16 rounded-2xl bg-ac-gold/10 border border-ac-gold/25 flex items-center justify-center mb-4">
            <Users className="w-8 h-8 text-ac-gold" />
          </div>
          <h3 role="status" className="text-base font-bold text-[var(--ac-text)] mb-1">
            {unavailable
              ? (isAr ? 'بيانات العمل غير متاحة' : 'Workflow data unavailable')
              : waiting ? (isAr ? 'جارٍ تحميل النشاط' : 'Loading workflow activity')
              : (isAr ? 'لا يوجد سرب وكلاء نشط حالياً' : 'No active swarm in this chat')}
          </h3>
          <p className="text-xs text-[var(--ac-text-muted)] max-w-md mb-5 leading-relaxed">
            {isAr
              ? 'ابدأ تنفيذ `/swarm` في المحادثة أو أدخل مهمة أدناه لإطلاق وكلاء متعاونين على مساحة العمل النشطة.'
              : (workflow?.detail || (connected ? 'Agent progress appears here for the selected live chat.' : 'Reconnect to AlphaCode to see live workflow activity.'))}
          </p>

          <div className="flex flex-col gap-2 w-full max-w-lg">
            <div className="flex flex-col sm:flex-row items-stretch sm:items-center gap-2 w-full">
            <input
              type="text"
              aria-label={isAr ? 'مهمة السرب' : 'Swarm task'}
              value={swarmTaskInput}
              onChange={e => {
                setSwarmTaskInput(e.target.value);
                if (swarmSubmissionError) setSwarmSubmissionError('');
              }}
              onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleStartSwarm()}
              placeholder={isAr ? 'مثال: راجع الاختبارات الفاشلة في الوحدات…' : 'e.g. Review failing tests across modules…'}
              className="min-w-0 flex-1 bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-xl px-3.5 py-2 text-xs text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] focus:outline-none focus:border-[var(--ac-gold)]"
            />
            <button
              onClick={handleStartSwarm}
              disabled={!connected || !onLaunchSwarm || !swarmTaskInput.trim()}
              className="flex items-center gap-1.5 px-4 py-2 rounded-xl text-xs font-bold bg-ac-gold hover:bg-ac-gold-bright text-ac-gold-text shadow-md disabled:opacity-40 cursor-pointer transition-all"
            >
              <Play className="w-3.5 h-3.5 fill-current" />
              <span>{isAr ? 'بدء /swarm' : 'Start /swarm'}</span>
            </button>
            </div>
            {swarmSubmissionError && <p role="alert" className="ac-inline-error w-full text-start">{swarmSubmissionError}</p>}
          </div>
        </div>
      ) : (
        <div className="flex-1 flex flex-col overflow-hidden">
          <div className="flex flex-col gap-2 p-3 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0">
            <div className="flex flex-col sm:flex-row items-stretch sm:items-center gap-2">
            <input
              type="text"
              aria-label={isAr ? 'مهمة سرب جديدة' : 'New swarm task'}
              value={swarmTaskInput}
              onChange={e => {
                setSwarmTaskInput(e.target.value);
                if (swarmSubmissionError) setSwarmSubmissionError('');
              }}
              onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleStartSwarm()}
              placeholder={isAr ? 'أدخل مهمة لإطلاق سرب جديد…' : 'Describe a task to start a new swarm…'}
              className="min-w-0 flex-1 bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-3 py-2 text-xs text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] focus:outline-none focus:border-[var(--ac-gold)]"
            />
            <button
              onClick={handleStartSwarm}
              disabled={!connected || !onLaunchSwarm || !swarmTaskInput.trim()}
              className="flex items-center justify-center gap-1.5 px-4 py-2 rounded-lg text-xs font-bold bg-ac-gold hover:bg-ac-gold-bright text-ac-gold-text shadow-md disabled:opacity-40 cursor-pointer transition-all"
            >
              <Play className="w-3.5 h-3.5 fill-current" />
              <span>{isAr ? 'بدء سرب' : 'Start swarm'}</span>
            </button>
            </div>
            {swarmSubmissionError && <p role="alert" className="ac-inline-error text-start">{swarmSubmissionError}</p>}
          </div>
          {/* Roster Cards Grid */}
          {agents.length > 0 && (
            <div className="p-4 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0">
              <div className="flex flex-wrap items-center justify-between gap-2 mb-2.5">
                <h3 className="text-xs font-bold text-[var(--ac-text)] uppercase tracking-wider flex items-center gap-1.5">
                  <Bot className="w-3.5 h-3.5 text-ac-gold" />
                  {isAr ? 'فريق الوكلاء' : 'Swarm roster'}
                  <span className="text-[10px] font-mono font-normal tracking-normal text-[var(--ac-text-dim)]">{agents.length}</span>
                </h3>
                {activeFilterAgent && (
                  <button
                    type="button"
                    onClick={() => setActiveFilterAgent(null)}
                    className="inline-flex min-h-11 items-center rounded-lg px-2 text-[11px] font-semibold text-ac-gold hover:bg-[var(--ac-control-hover)] hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                  >
                    {isAr ? `إلغاء التصفية (@${activeFilterAgent})` : `Clear filter (@${activeFilterAgent})`}
                  </button>
                )}
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 gap-3">
                {agents.map(agent => {
                  const isSelected = activeFilterAgent === agent.name;
                  return (
                    <button
                      key={agent.id}
                      aria-pressed={isSelected}
                      aria-label={isAr
                        ? `تصفية رسائل ${agent.name}، الحالة: ${agent.state}`
                        : `Filter messages from ${agent.name}, status ${agent.state}`}
                      title={isAr ? `تصفية الرسائل حسب ${agent.name}` : `Filter activity by ${agent.name}`}
                      onClick={() => setActiveFilterAgent(isSelected ? null : agent.name)}
                      className={cn(
                        'text-start w-full min-h-28 p-3 rounded-xl border transition-all cursor-pointer flex flex-col justify-between group relative overflow-hidden focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--ac-focus)] focus-visible:ring-offset-2 focus-visible:ring-offset-[var(--ac-bg-surface)]',
                        isSelected
                          ? 'bg-[var(--ac-control-hover)] border-ac-gold shadow-lg shadow-ac-gold/10'
                          : agent.state === 'failed' || agent.state === 'crashed'
                            ? 'bg-[var(--ac-danger-bg)] border-[var(--ac-danger)]/30 hover:border-[var(--ac-danger)]/60'
                            : agent.state === 'stale' || agent.state === 'blocked'
                              ? 'bg-[var(--ac-warning-bg)] border-[var(--ac-warning-border)] hover:border-[var(--ac-warning)]/60'
                            : 'bg-[var(--ac-bg-code)] border-[var(--ac-border-subtle)] hover:border-[var(--ac-border)] hover:bg-[var(--ac-control-hover)]',
                      )}
                    >
                      <div>
                        <div className="flex items-center justify-between gap-1.5 mb-2">
                          <div className="flex items-center gap-2 min-w-0">
                            <div
                              className={cn(
                                'w-6 h-6 rounded-md flex items-center justify-center font-bold text-xs text-white shadow-sm shrink-0',
                                agent.avatarColor,
                              )}
                            >
                              {agent.name.charAt(0).toUpperCase()}
                            </div>
                            <span className="text-xs font-mono font-bold text-[var(--ac-text)] truncate">
                              @{agent.name}
                            </span>
                          </div>
                          {getAgentStateBadge(agent.state)}
                        </div>

                        <div className="text-[11px] text-[var(--ac-text-muted)] font-medium mb-1 line-clamp-1">
                          {agent.role}
                        </div>
                        {agent.brief && (
                          <p className="text-[10px] text-[var(--ac-text-dim)] leading-normal line-clamp-2 mb-2 font-mono">
                            {agent.brief}
                          </p>
                        )}
                        {agent.taskLabel && agent.taskLabel !== agent.role && (
                          <p className="text-[10px] text-[var(--ac-text-muted)] leading-normal line-clamp-1 mb-2">
                            {agent.taskLabel}
                          </p>
                        )}
                      </div>

                      <div className="flex items-center justify-between text-[10px] font-mono text-[var(--ac-text-muted)] pt-2 border-t border-[var(--ac-border-subtle)]">
                        <span className="text-[var(--ac-text-dim)] truncate max-w-[140px]">
                          {[
                            agent.provider,
                            agent.model,
                            agent.authMethod && (isAr ? `المصادقة: ${agent.authMethod}` : `auth: ${agent.authMethod}`),
                          ].filter(Boolean).join(' · ') || 'session'}
                        </span>
                        {agent.todoProgress ? (
                          <span className="text-[var(--ac-success)] font-semibold">
                            {agent.todoProgress[0]}/{agent.todoProgress[1]}
                          </span>
                        ) : agent.heartbeatAgeSecs !== undefined && agent.state === 'stale' ? (
                          <span className="font-semibold text-[var(--ac-warning)]" title={isAr ? 'الوقت منذ آخر إشارة للعامل' : 'Time since the worker last checked in'}>
                            {isAr ? 'صامت ' : 'quiet '}{agent.heartbeatAgeSecs < 60 ? `${agent.heartbeatAgeSecs}${isAr ? 'ث' : 's'}` : `${Math.floor(agent.heartbeatAgeSecs / 60)}${isAr ? 'د' : 'm'}`}
                          </span>
                        ) : agent.statusAgeSecs !== undefined && ['blocked', 'waiting'].includes(agent.state) && (
                          <span className="font-semibold text-[var(--ac-text-muted)]">
                            {agent.statusAgeSecs < 60
                              ? `${agent.statusAgeSecs}${isAr ? 'ث' : 's'}`
                              : `${Math.floor(agent.statusAgeSecs / 60)}${isAr ? 'د' : 'm'}`}
                          </span>
                        )}
                        {!agent.todoProgress && agent.statusAgeSecs === undefined && agent.tasksCompleted !== undefined && agent.totalTasks !== undefined && (
                          <span className="text-[var(--ac-success)] font-semibold">
                            {agent.tasksCompleted}/{agent.totalTasks}
                          </span>
                        )}
                      </div>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {/* Plan & Todos strip when present */}
          {(planText || todos.length > 0) && (
            <div className="grid grid-cols-1 md:grid-cols-2 gap-3 p-4 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)] shrink-0 max-h-48 overflow-y-auto">
              {planText && (
                <div className="p-3 rounded-xl bg-[var(--ac-bg-code)] border border-[var(--ac-border-subtle)] space-y-1.5">
                  <div className="flex items-center gap-1.5 text-xs font-bold text-ac-gold">
                    <Compass className="w-3.5 h-3.5" />
                    <span>{isAr ? 'خطة التنفيذ الحالية' : 'Active Workflow Plan'}</span>
                  </div>
                  <pre className="text-[11px] text-[var(--ac-text)] whitespace-pre-wrap font-mono leading-relaxed">
                    {planText}
                  </pre>
                </div>
              )}
              {todos.length > 0 && (
                <div className="p-3 rounded-xl bg-[var(--ac-bg-code)] border border-[var(--ac-border-subtle)] space-y-1.5">
                  <div className="flex items-center justify-between text-xs font-bold text-[var(--ac-success)]">
                    <span className="flex items-center gap-1.5">
                      <ListChecks className="w-3.5 h-3.5" />
                      {isAr ? 'المهام' : 'Workflow Todos'}
                    </span>
                    <span className="font-mono text-[11px] text-[var(--ac-text-muted)]">
                      {todos.filter(t => t.done).length}/{todos.length}
                    </span>
                  </div>
                  <div className="space-y-1">
                    {todos.map(t => (
                      <div key={t.id} className="flex items-center gap-2 text-[11px]">
                        {t.done ? (
                          <CheckCircle2 className="w-3.5 h-3.5 text-[var(--ac-success)] shrink-0" />
                        ) : (
                          <AlertCircle className="w-3.5 h-3.5 text-[var(--ac-warning)] shrink-0" />
                        )}
                        <span className={cn(t.done ? 'line-through text-[var(--ac-text-dim)]' : 'text-[var(--ac-text)]')}>
                          {t.title}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* Live Swarm Board Message Stream */}
          <div className="flex-1 flex flex-col min-h-[200px] bg-[var(--ac-bg-canvas)] overflow-hidden">
            <div className="flex items-center justify-between px-4 py-2 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border-subtle)] text-xs text-[var(--ac-text-muted)] shrink-0">
              <div className="flex items-center gap-2">
                <Hash className="w-3.5 h-3.5 text-ac-gold" />
                <span className="font-semibold text-[var(--ac-text)]">
                  {isAr ? 'سجل رسائل السرب' : 'Swarm Activity & Messages'}
                </span>
                {activeFilterAgent && (
                  <span className="text-[var(--ac-text-muted)] font-mono text-[11px]">
                    (filtered: @{activeFilterAgent})
                  </span>
                )}
              </div>
              <span className="text-[11px] font-mono text-[var(--ac-text-dim)]">
                {filteredMessages.length} {isAr ? 'رسالة' : 'messages'}
              </span>
            </div>

            <div className="flex-1 overflow-y-auto p-4 space-y-3 font-mono text-xs">
              {filteredMessages.length === 0 ? (
                <div className="flex flex-col items-center gap-3 py-8 text-center text-xs font-sans text-[var(--ac-text-dim)]">
                  <p role="status">
                    {activeFilterAgent
                      ? isAr
                        ? <>لا توجد رسائل من <bdi>{activeFilterAgent}</bdi>.</>
                        : <>No messages from <bdi>{activeFilterAgent}</bdi>.</>
                      : isAr
                        ? 'لا توجد رسائل مسجلة بعد. استخدم الحقل أدناه لإرسال توجيه للسرب.'
                        : 'No board messages are available for this chat.'}
                  </p>
                  {activeFilterAgent && (
                    <button
                      type="button"
                      onClick={() => setActiveFilterAgent(null)}
                      className="min-h-11 rounded-lg border border-[var(--ac-border)] px-3 font-semibold text-ac-gold hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                    >
                      {isAr ? 'مسح تصفية الوكيل' : 'Clear agent filter'}
                    </button>
                  )}
                </div>
              ) : (
                filteredMessages.map(msg => {
                  const author = agents.find(a => a.name === msg.agent || a.id === msg.agent);
                  const avatarGrad = author?.avatarColor || 'bg-[var(--ac-text-dim)]';
                  return (
                    <div
                      key={msg.seq}
                      className="flex items-start gap-3 p-3 rounded-xl bg-[var(--ac-bg-code)] border border-[var(--ac-border-subtle)] hover:border-[var(--ac-border)] transition-colors"
                    >
                      <div
                        className={cn(
                          'w-7 h-7 rounded-lg flex items-center justify-center font-bold text-xs text-white shadow-sm shrink-0 mt-0.5',
                          avatarGrad,
                        )}
                      >
                        {msg.agent.charAt(0).toUpperCase()}
                      </div>
                      <div className="flex-1 min-w-0">
                        <div className="flex items-center justify-between gap-2 mb-1">
                          <div className="flex items-center gap-2">
                            <span className="font-bold text-[var(--ac-text)] font-mono text-xs">@{msg.agent}</span>
                            <span className="text-[10px] text-[var(--ac-text-dim)]">
                              {author?.role || 'Agent'}
                            </span>
                          </div>
                          <div className="flex items-center gap-2 text-[10px] text-[var(--ac-text-dim)]">
                            <span>{formatTime(msg.timestamp)}</span>
                            <span className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border-subtle)] text-[var(--ac-text-muted)]">
                              #{msg.seq}
                            </span>
                          </div>
                        </div>
                        <div className="text-xs text-[var(--ac-text)] leading-relaxed break-words font-sans whitespace-pre-wrap">
                          {renderBoardText(msg.text)}
                        </div>
                      </div>
                    </div>
                  );
                })
              )}
            </div>

            {/* Post Message Input Bar */}
            <div className="p-3 bg-[var(--ac-bg-surface)] border-t border-[var(--ac-border)] shrink-0">
              {boardSubmissionError && <p role="alert" className="ac-inline-error mb-2 text-start">{boardSubmissionError}</p>}
              <div className="flex items-center gap-2">
              <input
                type="text"
                aria-label={isAr ? 'رسالة إلى السرب' : 'Message to the swarm'}
                value={boardInput}
                onChange={e => {
                  setBoardInput(e.target.value);
                  if (boardSubmissionError) setBoardSubmissionError('');
                }}
                onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleSend()}
                placeholder={
                  isAr
                    ? "أرسل توجيهاً أو أمراً للجلسة/السرب (مثال: '/swarm status' أو '@agent ...')"
                    : 'Send a message to the selected chat'
                }
                className="min-w-0 flex-1 bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-3 py-1.5 text-xs text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] focus:outline-none focus:border-[var(--ac-gold)]"
              />
              <button
                onClick={handleSend}
                disabled={!connected || !onPostMessage || !boardInput.trim()}
                className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-ac-gold hover:bg-ac-gold-bright text-ac-gold-text shadow-md shadow-ac-gold/20 active:scale-95 transition-all disabled:opacity-40 cursor-pointer"
              >
                <Send className="w-3.5 h-3.5" />
                <span>{isAr ? 'إرسال' : 'Send'}</span>
              </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
