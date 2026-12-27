import { lazy, memo, Suspense, useId, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, Loader2, Square, Wrench } from 'lucide-react';
import type { ToolCall } from '../../services/bridge';
import { bridge } from '../../services/bridge';
import { useTranslation, tx } from '../../i18n/useTranslation';
import { errorMessage } from '../../utils/helpers';
import { toolSummary } from '../../utils/toolView';

const ToolCard = lazy(() => import('./ToolCard').then(module => ({ default: module.ToolCard })));

export const ToolCallsCard = memo(function ToolCallsCard({ toolCalls }: { toolCalls: ToolCall[] }) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const [expanded, setExpanded] = useState(false);
  const [stopping, setStopping] = useState(false);
  const stoppingRef = useRef(false);
  const [stopError, setStopError] = useState('');
  const listId = useId();

  if (!toolCalls.length) return null;

  let current: ToolCall | undefined;
  let failed = 0;
  for (const toolCall of toolCalls) {
    if (toolCall.status === 'running' || toolCall.status === 'pending') current = toolCall;
    if (toolCall.status === 'error') failed++;
  }
  const currentSummary = current
    ? toolSummary(
      current.name,
      current.args,
      current.status === 'running' || current.status === 'pending' ? undefined : current.result,
    ).text
    : '';
  const canStopDesktop = current?.guiDirect === true
    && current.name.toLowerCase() === 'desktop'
    && (current.args.action === 'quick' || current.args.action === 'watch');
  const isLiveMonitor = current?.name.toLowerCase() === 'desktop'
    && current?.args.action === 'watch'
    && current?.args.frame_count === 1;
  const isWatchStop = current?.name.toLowerCase() === 'desktop' && current?.args.action === 'watch';
  const stopDesktop = async () => {
    if (stoppingRef.current) return;
    stoppingRef.current = true;
    setStopping(true);
    setStopError('');
    try {
      const watchId = current?.args.watch_id;
      const result = current?.name.toLowerCase() === 'desktop' && current.args.action === 'watch'
        && typeof watchId === 'number' && watchId > 0
        ? await bridge.stopDesktopWatch(watchId)
        : await bridge.stopDesktop();
      if (!result.ok) setStopError(result.error || (tx(isAr, 'toolCallsCardCouldNotStopDesktopControl_a381ea')));
      else window.dispatchEvent(new Event('alphacode-desktop-monitor-stop'));
    } catch (error) {
      setStopError(errorMessage(error, tx(isAr, 'settingsModalAnUnexpectedErrorOccurred_5d4dbc')));
    } finally {
      stoppingRef.current = false;
      setStopping(false);
    }
  };
  const label = current
    ? (tx(isAr, 'agentWorking'))
    : toolCalls.length === 1
      ? (tx(isAr, 'toolCallsCardUsed1Tool_c8e2bf'))
      : (tx(isAr, 'toolCallsCardUsedV0Tools_bd4c57', { v0: toolCalls.length }));

  return (
    <div className="ac-tool-calls-card mt-1 w-full min-w-0 overflow-hidden rounded-xl border" style={{ borderColor: 'var(--ac-border-subtle)', background: 'color-mix(in srgb, var(--ac-control) 28%, transparent)' }}>
      <span role="status" aria-live="polite" className="sr-only">
        {current
          ? (tx(isAr, 'toolCallsCardV0IsRunning_05db2b', { v0: current.name }))
          : failed > 0
            ? (tx(isAr, 'toolCallsCardV0OfV1ToolsFailed_ddcdae', { v0: failed, v1: toolCalls.length }))
            : (tx(isAr, 'toolCallsCardV0ToolsCompleted_30450b', { v0: toolCalls.length }))}
      </span>
      <div className="flex min-w-0 items-center gap-1">
        <button
          type="button"
          aria-expanded={expanded}
          aria-controls={expanded ? listId : undefined}
          onClick={() => setExpanded(value => !value)}
          className="flex min-w-0 flex-1 items-center gap-2 px-3 py-2 text-xs hover:bg-[var(--ac-control)]"
          style={{ color: 'var(--ac-text-muted)' }}
        >
        {expanded ? <ChevronDown className="w-3.5 h-3.5 shrink-0" aria-hidden="true" /> : <ChevronRight className="w-3.5 h-3.5 shrink-0 rtl:rotate-180" aria-hidden="true" />}
        {current ? (
          <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" style={{ color: 'var(--ac-gold)' }} aria-hidden="true" />
        ) : (
          <Wrench className="w-3.5 h-3.5 shrink-0" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true" />
        )}
        <span className="shrink-0 font-medium" style={{ color: 'var(--ac-text)' }}>{label}</span>
        {current && (
          <span className="min-w-0 truncate font-mono" style={{ color: 'var(--ac-text-dim)' }} dir="ltr">
            {current.name}{currentSummary ? ` · ${currentSummary}` : ''}
          </span>
        )}
        <span className="flex-1" />
        {failed > 0 && (
          <span className="shrink-0 rounded-full px-2 py-0.5 text-[11px] font-semibold" style={{ color: 'var(--ac-danger)', background: 'var(--ac-danger-bg)' }}>
            {failed} {tx(isAr, 'toolCallsCardFailed_81bf17')}
          </span>
        )}
        {!current && (
          <span className="shrink-0 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-dim)' }}>{toolCalls.length}</span>
        )}
        </button>
        {canStopDesktop && (
          <button
            type="button"
            onClick={() => { void stopDesktop(); }}
            disabled={stopping}
            aria-busy={stopping}
            className="mr-2 flex min-h-7 shrink-0 items-center gap-1 rounded px-2 text-[11px] font-medium hover:bg-[var(--ac-danger-bg)] disabled:opacity-60"
            style={{ color: 'var(--ac-danger)' }}
            title={isWatchStop
              ? (isLiveMonitor
                ? (tx(isAr, 'toolCallsCardStopLiveDesktopMonitor_da4261'))
                : (tx(isAr, 'toolCallsCardStopDesktopWatch_d445ce')))
              : (tx(isAr, 'toolCallsCardStopTheRunningDesktopAction_17b5ed'))}
            aria-label={isWatchStop
              ? (isLiveMonitor
                ? (tx(isAr, 'toolCallsCardStopLiveDesktopMonitor_da4261'))
                : (tx(isAr, 'toolCallsCardStopDesktopWatch_d445ce')))
              : (tx(isAr, 'toolCallsCardStopDesktopAction_b4c661'))}
          >
            {stopping ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <Square className="h-3 w-3 fill-current" aria-hidden="true" />}
            <span>{stopping ? (tx(isAr, 'toolCallsCardStopping_9a97a5')) : (tx(isAr, 'stop'))}</span>
          </button>
        )}
      </div>
      {stopError && <p role="alert" aria-live="assertive" className="px-3 pb-2 text-xs text-[var(--ac-danger)]">{stopError}</p>}

      {expanded && (
        <Suspense fallback={
          <div id={listId} role="status" className="border-t px-3 py-2 text-xs" style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)' }}>
            {tx(isAr, 'toolCallsCardLoadingToolDetails_a8d055')}
          </div>
        }>
          <div id={listId} className="space-y-1 border-t px-2 py-2" style={{ borderColor: 'var(--ac-border-subtle)' }}>
            {toolCalls.map(toolCall => <ToolCard key={toolCall.id} toolCall={toolCall} />)}
          </div>
        </Suspense>
      )}
    </div>
  );
});
