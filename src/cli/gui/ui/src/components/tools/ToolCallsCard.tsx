import { lazy, Suspense, useId, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, Loader2, Square, Wrench } from 'lucide-react';
import type { ToolCall } from '../../services/bridge';
import { bridge } from '../../services/bridge';
import { useTranslation } from '../../i18n/useTranslation';
import { errorMessage } from '../../utils/helpers';
import { toolSummary } from '../../utils/toolView';

const ToolCard = lazy(() => import('./ToolCard').then(module => ({ default: module.ToolCard })));

export const ToolCallsCard = function ToolCallsCard({ toolCalls }: { toolCalls: ToolCall[] }) {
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
      if (!result.ok) setStopError(result.error || (isAr ? 'تعذر إيقاف التحكم بسطح المكتب.' : 'Could not stop desktop control.'));
      else window.dispatchEvent(new Event('alphacode-desktop-monitor-stop'));
    } catch (error) {
      setStopError(errorMessage(error, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
    } finally {
      stoppingRef.current = false;
      setStopping(false);
    }
  };
  const label = current
    ? (isAr ? 'يعمل' : 'Working')
    : toolCalls.length === 1
      ? (isAr ? 'استخدم أداة' : 'Used 1 tool')
      : (isAr ? `استخدم ${toolCalls.length} أدوات` : `Used ${toolCalls.length} tools`);

  return (
    <div className="mt-1 w-full min-w-0 overflow-hidden rounded-xl border" style={{ borderColor: 'var(--ac-border-subtle)', background: 'color-mix(in srgb, var(--ac-control) 28%, transparent)' }}>
      <span role="status" aria-live="polite" className="sr-only">
        {current
          ? (isAr ? `الأداة ${current.name} قيد التشغيل` : `${current.name} is running`)
          : failed > 0
            ? (isAr ? `انتهت الأدوات مع فشل ${failed} من ${toolCalls.length}` : `${failed} of ${toolCalls.length} tools failed`)
            : (isAr ? `اكتمل تنفيذ ${toolCalls.length} من الأدوات` : `${toolCalls.length} tools completed`)}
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
            {failed} {isAr ? 'فشل' : 'failed'}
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
                ? (isAr ? 'إيقاف المراقبة المباشرة' : 'Stop live desktop monitor')
                : (isAr ? 'إيقاف مراقبة سطح المكتب' : 'Stop desktop watch'))
              : (isAr ? 'إيقاف إجراء سطح المكتب الجاري' : 'Stop the running desktop action')}
            aria-label={isWatchStop
              ? (isLiveMonitor
                ? (isAr ? 'إيقاف المراقبة المباشرة' : 'Stop live desktop monitor')
                : (isAr ? 'إيقاف مراقبة سطح المكتب' : 'Stop desktop watch'))
              : (isAr ? 'إيقاف إجراء سطح المكتب' : 'Stop desktop action')}
          >
            {stopping ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <Square className="h-3 w-3 fill-current" aria-hidden="true" />}
            <span>{stopping ? (isAr ? 'جارٍ الإيقاف' : 'Stopping') : (isAr ? 'إيقاف' : 'Stop')}</span>
          </button>
        )}
      </div>
      {stopError && <p role="alert" aria-live="assertive" className="px-3 pb-2 text-xs text-[var(--ac-danger)]">{stopError}</p>}

      {expanded && (
        <Suspense fallback={
          <div id={listId} role="status" className="border-t px-3 py-2 text-xs" style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)' }}>
            {isAr ? 'جارٍ تحميل تفاصيل الأدوات…' : 'Loading tool details…'}
          </div>
        }>
          <div id={listId} className="space-y-1 border-t px-2 py-2" style={{ borderColor: 'var(--ac-border-subtle)' }}>
            {toolCalls.map(toolCall => <ToolCard key={toolCall.id} toolCall={toolCall} />)}
          </div>
        </Suspense>
      )}
    </div>
  );
};
