import { memo, useState, useEffect, useRef, useId } from 'react';
import {
  Layers,
  DollarSign,
  Clock,
  Wrench,
  Minimize2,
  GitBranch,
  Cpu,
  Check,
  Zap,
  FolderOpen,
} from 'lucide-react';
import { cn, errorMessage } from '../../utils/helpers';
import { contextProgressPercent, contextUsagePercent } from '../../utils/contextUsage';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge, type TokenMetrics, type ModelInfo } from '../../services/bridge';

interface TelemetryBarProps {
  className?: string;
  activeToolCount?: number;
  activeModel?: string;
  gitBranch?: string;
  workingDir?: string;
  compactDisabled?: boolean;
  onCompactContext: () => Promise<boolean>;
}

export const TelemetryBar = memo(function TelemetryBar({
  className,
  activeToolCount = 0,
  activeModel = '',
  gitBranch = '',
  workingDir = '',
  compactDisabled,
  onCompactContext,
}: TelemetryBarProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';

  const [isCompacting, setIsCompacting] = useState(false);
  const [compactedSuccess, setCompactedSuccess] = useState(false);
  const [showCostDetails, setShowCostDetails] = useState(false);
  const [compactError, setCompactError] = useState('');
  const costDetails = useRef<HTMLDivElement>(null);
  const costToggle = useRef<HTMLButtonElement>(null);
  const costDetailsId = useId();

  useEffect(() => {
    if (!showCostDetails) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !costDetails.current?.contains(event.target)) {
        setShowCostDetails(false);
      }
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.isComposing || event.defaultPrevented) return;
      if (document.querySelector('[aria-modal="true"]')) return;
      if (!showCostDetails) return;
      event.preventDefault();
      setShowCostDetails(false);
      costToggle.current?.focus({ preventScroll: true });
    };
    document.addEventListener('pointerdown', dismiss);
    document.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('pointerdown', dismiss);
      document.removeEventListener('keydown', escape);
    };
  }, [showCostDetails]);

  // Dynamic live subscriptions directly from AlphaCode Bridge
  const [liveMetrics, setLiveMetrics] = useState<TokenMetrics>(() => bridge.getTokenMetrics());
  const [liveWorkingDir, setLiveWorkingDir] = useState<string>(() => workingDir || bridge.getActiveWorkingDir());
  const [liveModelInfo, setLiveModelInfo] = useState<ModelInfo>(() => bridge.getModelInfo());
  const [liveBranch, setLiveBranch] = useState<string>(() => bridge.getGitBranch() || gitBranch);

  useEffect(() => {
    const offMetrics = bridge.onTokenMetrics(setLiveMetrics);
    const offDir = bridge.onWorkingDir(setLiveWorkingDir);
    const offModel = bridge.onModelInfo(setLiveModelInfo);
    const offBranch = bridge.onGitBranch(setLiveBranch);

    return () => {
      offMetrics();
      offDir();
      offModel();
      offBranch();
    };
  }, []);

  // Compute effective real telemetry metrics (zero hardcoded defaults)
  const effectiveUsed = liveMetrics.contextSize;
  const hasContext = liveMetrics.contextSource !== 'unknown';
  const estimated = liveMetrics.contextSource === 'estimated';
  const effectiveMax = hasContext ? liveMetrics.contextMax ?? 0 : 0;
  const contextLabel = !hasContext
    ? (isAr ? 'استخدام السياق غير متاح' : 'Context usage unavailable')
    : effectiveMax <= 0
      ? (isAr ? 'عدد الرموز معروف، لكن حد نافذة السياق غير متاح' : 'Token count is available; the context window limit is unknown')
      : estimated ? (isAr ? 'تقدير استخدام السياق' : 'Estimated context usage')
      : (isAr ? 'استخدام نافذة السياق' : 'Context window usage');
  const effectiveSpeed = liveMetrics.tokensPerSec;
  const effectiveCost = liveMetrics.sessionCostUsd;
  const effectiveModel = liveModelInfo.model || activeModel;
  const effectiveProvider = liveModelInfo.provider || '';
  const effectiveWs = liveWorkingDir || workingDir;
  const effectiveBranch = liveBranch || gitBranch;

  const activeWsFolder = effectiveWs
    ? effectiveWs.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || effectiveWs
    : '';

  const tokenPercent = contextUsagePercent(effectiveUsed, effectiveMax);
  // Keep the visual bar within its accessible 0–100 range while preserving
  // the actual percentage in the text and value description when over limit.
  const progressPercent = contextProgressPercent(tokenPercent);

  const getProgressColor = () => {
    if (tokenPercent >= 80) return 'bg-[var(--ac-danger)]';
    if (tokenPercent >= 50) return 'bg-[var(--ac-warning)]';
    return 'bg-[var(--ac-gold)]';
  };

  useEffect(() => {
    if (!compactedSuccess) return;
    const timer = window.setTimeout(() => setCompactedSuccess(false), 2500);
    return () => window.clearTimeout(timer);
  }, [compactedSuccess]);

  const handleCompact = async () => {
    if (isCompacting) return;
    setCompactedSuccess(false);
    setCompactError('');
    setIsCompacting(true);
    try {
      if (await onCompactContext()) {
        setCompactedSuccess(true);
      } else {
        setCompactError(isAr ? 'تعذر ضغط السياق. حاول مرة أخرى.' : 'Context compaction did not complete. Try again.');
      }
    } catch (error) {
      setCompactError(errorMessage(error, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
    } finally {
      setIsCompacting(false);
    }
  };

  return (
    <footer
      className={cn(
        'ac-statusbar relative flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-3 py-1.5 bg-[var(--ac-bg-window)] border-t border-[var(--ac-border)] text-xs select-none z-20',
        className,
      )}
      dir={dir}
    >
      {/* Left side: Context window meter & Compact trigger */}
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
        <div className="flex items-center gap-2">
          <Layers className="w-3.5 h-3.5 text-[var(--ac-gold)]" />
          <span className="text-[var(--ac-text-muted)] font-mono text-[11px]">
            {isAr ? 'السياق:' : 'Context:'}
          </span>
          <bdi dir="ltr" title={contextLabel} className="font-mono text-[var(--ac-text)] font-semibold text-[11px]">
            {hasContext ? (
              <>
                {estimated && '≈'}{effectiveUsed.toLocaleString()}
                {effectiveMax > 0 && ' / ' + effectiveMax.toLocaleString()}
              </>
            ) : '—'}
          </bdi>
          {effectiveMax > 0 && (
            <>
              <span className="text-[10px] font-mono text-[var(--ac-text-dim)]">({tokenPercent}%)</span>
              <div
                className="ac-status-progress w-20 h-1.5 rounded-full bg-[var(--ac-control-hover)] overflow-hidden ms-1"
                role="progressbar"
                aria-label={contextLabel}
                aria-valuemin={0}
                aria-valuemax={100}
                  aria-valuenow={progressPercent}
                aria-valuetext={isAr
                  ? `${effectiveUsed.toLocaleString()} من ${effectiveMax.toLocaleString()} رمزًا، ${tokenPercent}٪${estimated ? '، تقديري' : ''}`
                  : `${effectiveUsed.toLocaleString()} of ${effectiveMax.toLocaleString()} tokens, ${tokenPercent}%${estimated ? ', estimated' : ''}`}
              >
                <div
                  className={cn('h-full motion-safe:transition-[width] duration-200 rounded-full', getProgressColor())}
                  style={{ width: `${progressPercent}%` }}
                />
              </div>
            </>
          )}
        </div>

        {/* Compact trigger button */}
        <button
          type="button"
          onClick={handleCompact}
          disabled={isCompacting || compactDisabled}
          title={compactDisabled
            ? (isAr ? 'الضغط غير متاح الآن. أوقف الطلب الجاري أو أعد الاتصال وافتح محادثة.' : 'Compaction is unavailable right now. Stop the current request, reconnect, or open a conversation.')
            : (isAr ? 'ضغط وتقليص حجم نافذة السياق (/compact)' : 'Compact context window (/compact)')}
          aria-busy={isCompacting}
          className={cn(
            'flex items-center gap-1 px-2 py-0.5 rounded text-[11px] font-medium transition-all active:scale-95 cursor-pointer disabled:cursor-not-allowed disabled:opacity-60',
            compactedSuccess
              ? 'bg-[var(--ac-success-bg)] text-[var(--ac-success)] border border-[var(--ac-success-border)]'
              : 'bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] hover:border-[var(--ac-border-glow)]',
          )}
        >
          {compactedSuccess ? (
            <>
              <Check className="w-3 h-3 text-[var(--ac-success)]" />
              <span>{isAr ? 'تم الضغط' : 'Compacted'}</span>
            </>
          ) : (
            <>
              <Minimize2 className={cn('w-3 h-3 text-[var(--ac-gold)]', isCompacting && 'animate-spin')} />
              <span>{isCompacting ? (isAr ? 'جاري الضغط…' : 'Compacting…') : (isAr ? 'ضغط السياق' : 'Compact')}</span>
            </>
          )}
        </button>
      </div>

      {compactError && (
        <span
          role="alert"
          className="max-w-full rounded-md border border-[var(--ac-danger)]/30 bg-[var(--ac-danger-bg)] px-2 py-1 font-sans text-[11px] text-[var(--ac-danger)]"
        >
          {compactError}
        </span>
      )}

      {/* Middle & Right side metrics */}
      <div className="ac-status-metrics flex min-w-0 items-center gap-x-3 gap-y-1 text-[var(--ac-text-muted)] font-mono text-[11px] flex-wrap">
        {/* Live Streaming Generation Speed (tok/s) */}
        <div
          className="flex items-center gap-1.5 px-2 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border-subtle)] text-[var(--ac-text)]"
          title={isAr ? 'سرعة التوليد المباشر للرموز (رموز/ثانية)' : 'Live token generation speed'}
        >
          <Zap
            className={cn(
              'w-3 h-3 text-[var(--ac-gold)]',
              effectiveSpeed > 0 && 'animate-pulse text-ac-gold-bright',
            )}
          />
          <span className="font-semibold text-[var(--ac-text)]">
            {effectiveSpeed > 0 ? `${effectiveSpeed.toFixed(1)} tok/s` : '— tok/s'}
          </span>
        </div>

        {/* Active Workspace Path */}
        {activeWsFolder && (
          <div
            className="ac-status-workspace flex items-center gap-1.5 text-[var(--ac-text)] max-w-[170px] truncate"
            title={`${isAr ? 'مساحة العمل:' : 'Workspace:'} ${effectiveWs}`}
          >
            <FolderOpen className="w-3 h-3 text-[var(--ac-gold)] shrink-0" />
            <span className="truncate font-sans text-xs">{activeWsFolder}</span>
          </div>
        )}

        {/* Active Model & Provider */}
        {effectiveModel && (
          <div
            className="flex items-center gap-1.5 px-2 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border-subtle)] text-[var(--ac-text)]"
            title={isAr ? 'النموذج النشط ومزود الخدمة' : 'Active Model & Provider'}
          >
            <Cpu className="w-3 h-3 text-[var(--ac-gold)]" />
            <span className="max-w-32 truncate font-semibold" title={effectiveModel}>{effectiveModel}</span>
            {effectiveProvider && (
              <bdi
                dir="ltr"
                title={effectiveProvider}
                className="max-w-20 truncate text-[10px] text-[var(--ac-text-dim)] uppercase"
              >
                ({effectiveProvider})
              </bdi>
            )}
          </div>
        )}

        {/* Real Session Cost & Token Usage from backend ledger */}
        <div className="relative" ref={costDetails}>
          <button
            ref={costToggle}
            type="button"
            aria-label={isAr ? 'عرض استهلاك الجلسة والتكلفة التقديرية' : 'Show session usage and estimated cost'}
            aria-expanded={showCostDetails}
            aria-controls={showCostDetails ? costDetailsId : undefined}
            onClick={() => setShowCostDetails(!showCostDetails)}
            className="ac-status-cost-toggle flex items-center gap-1.5 hover:text-[var(--ac-text)] cursor-pointer transition-colors"
          >
          <DollarSign className="w-3.5 h-3.5 text-[var(--ac-success)]" />
          <span>{isAr ? 'التكلفة:' : 'Cost:'}</span>
          <span className="text-[var(--ac-text)] font-semibold">
            {effectiveCost !== null ? `$${effectiveCost.toFixed(4)}` : '—'}
          </span>
          </button>

          {showCostDetails && (
            <div id={costDetailsId} role="region" aria-label={isAr ? 'استهلاك الجلسة والتكلفة التقديرية' : 'Session usage and estimated cost'} className="absolute bottom-full mb-2 end-0 w-60 max-w-[calc(100vw-2rem)] p-2.5 rounded-xl bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] shadow-2xl text-[11px] space-y-1.5 z-50">
              <div className="font-sans font-bold text-[var(--ac-text)] border-b border-[var(--ac-border-subtle)] pb-1">
                {isAr ? 'استهلاك الجلسة والتكلفة التقديرية' : 'Session usage and estimated cost'}
              </div>
              <div className="flex justify-between text-[var(--ac-text-muted)]">
                <span>{isAr ? 'رموز الإدخال' : 'Input tokens'}</span>
                <span className="text-[var(--ac-text)]">{liveMetrics.inputTokens.toLocaleString()}</span>
              </div>
              <div className="flex justify-between text-[var(--ac-text-muted)]">
                <span>{isAr ? 'رموز الإخراج' : 'Output tokens'}</span>
                <span className="text-[var(--ac-text)]">{liveMetrics.outputTokens.toLocaleString()}</span>
              </div>
              {liveMetrics.cacheReadTokens > 0 && (
                <div className="flex justify-between text-[var(--ac-text-muted)]">
                  <span>{isAr ? 'قراءة الذاكرة المؤقتة' : 'Cache reads'}</span>
                  <span className="text-[var(--ac-text)]">{liveMetrics.cacheReadTokens.toLocaleString()}</span>
                </div>
              )}
              {liveMetrics.cacheCreationTokens > 0 && (
                <div className="flex justify-between text-[var(--ac-text-muted)]">
                  <span>{isAr ? 'كتابة الذاكرة المؤقتة' : 'Cache writes'}</span>
                  <span className="text-[var(--ac-text)]">{liveMetrics.cacheCreationTokens.toLocaleString()}</span>
                </div>
              )}
              {liveMetrics.lifetimeTokens > 0 && (
                <div className="flex justify-between text-[var(--ac-text-muted)]">
                  <span>{isAr ? 'إجمالي الرموز' : 'Lifetime tokens'}</span>
                  <span className="text-[var(--ac-text)]">{liveMetrics.lifetimeTokens.toLocaleString()}</span>
                </div>
              )}
              <div className="flex justify-between font-semibold text-[var(--ac-success)] pt-1 border-t border-[var(--ac-border-subtle)]">
                <span>{isAr ? 'التكلفة التقديرية' : 'Estimated cost'}</span>
                <span>{effectiveCost !== null ? `$${effectiveCost.toFixed(4)}` : '—'}</span>
              </div>
            </div>
          )}
        </div>

        {/* Lifetime requests indicator when > 0 */}
        {liveMetrics.lifetimeRequests > 0 && (
          <div className="flex items-center gap-1.5" title={isAr ? 'إجمالي الطلبات' : 'Lifetime requests'}>
            <Clock className="w-3.5 h-3.5 text-[var(--ac-info)]" aria-hidden="true" />
            <span>{liveMetrics.lifetimeRequests} {isAr ? 'طلب' : 'req'}</span>
          </div>
        )}

        {/* Active Tools Count */}
        {activeToolCount > 0 && (
          <div className="flex items-center gap-1.5">
            <Wrench className="w-3.5 h-3.5 text-[var(--ac-gold)]" />
            <span>{activeToolCount} {isAr ? 'أداة' : 'tools'}</span>
          </div>
        )}

        {/* Git Branch */}
        {effectiveBranch && (
          <div
            className="flex items-center gap-1.5 px-2 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border-subtle)] text-[var(--ac-text)]"
            title={`${isAr ? 'فرع Git الحالي:' : 'Current Git Branch:'} ${effectiveBranch}`}
          >
            <GitBranch className="w-3.5 h-3.5 text-[var(--ac-text-muted)]" />
            <bdi dir="ltr" className="max-w-36 truncate font-semibold text-[var(--ac-text)]">
              {effectiveBranch}
            </bdi>
          </div>
        )}

      </div>
    </footer>
  );
});
