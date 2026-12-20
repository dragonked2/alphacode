import React, { useState, useMemo, useCallback, useEffect, useId, useRef } from 'react';
import {
  Terminal,
  FileCode,
  Search,
  ShieldAlert,
  CheckCircle2,
  AlertCircle,
  Clock,
  Loader2,
  Copy,
  Check,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  Users,
  CheckSquare,
  Square,
  Shield,
  Bug,
  Database,
  ArrowRight,
  Wifi,
  Server,
  Layers,
  Sparkles,
  Eye,
  FilePlus2,
  Pencil,
  CircleDot,
  CircleSlash,
} from 'lucide-react';
import type { ToolCall } from '../../services/bridge';
import { getToolById } from '../../data/toolsRegistry';
import { OUTPUT_PAGE_SIZE } from '../../utils/outputPage';
import { OutputView } from './OutputView';
import { ToolIcon } from './ToolIcon';
import { useTranslation } from '../../i18n/useTranslation';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { batchResult, batchRowLabel, todoListView, editView, fileLabel, codeAction, toolSummary, toolFailure, savedItemPaths, type TodoItem } from '../../utils/toolView';

export interface ToolCardProps {
  toolCall: ToolCall;
  defaultExpanded?: boolean;
  onExecuteAgain?: (toolCall: ToolCall) => void;
  className?: string;
}
export const ToolCard = React.memo(function ToolCard({
  toolCall,
  defaultExpanded = false,
  onExecuteAgain,
  className,
}: ToolCardProps) {
  const { lang, dir } = useTranslation();
  const isAr = lang === 'ar';
  const [isExpanded, setIsExpanded] = useState(defaultExpanded);
  const [copied, setCopied] = useState(false);
  const [copyFailed, setCopyFailed] = useState(false);
  const [copiedPath, setCopiedPath] = useState<string | null>(null);
  const copyTimer = useRef<number | undefined>(undefined);
  const pathCopyTimer = useRef<number | undefined>(undefined);
  const copyVersion = useRef(0);
  const bodyId = useId();
  const failure = useMemo(() => toolFailure(toolCall.status === 'error' ? toolCall.result : undefined), [toolCall.status, toolCall.result]);

  useEffect(() => () => {
    copyVersion.current++;
    window.clearTimeout(copyTimer.current);
    window.clearTimeout(pathCopyTimer.current);
  }, []);

  useEffect(() => {
    copyVersion.current++;
    window.clearTimeout(copyTimer.current);
    window.clearTimeout(pathCopyTimer.current);
    setCopied(false);
    setCopiedPath(null);
    setCopyFailed(false);
  }, [toolCall.id, toolCall.result, toolCall.args.content, toolCall.status]);

  const toolMeta = useMemo(() => getToolById(toolCall.name), [toolCall.name]);
  const batch = useMemo(() => toolCall.name.toLowerCase() === 'batch' && toolCall.status !== 'running'
    ? batchResult(toolCall.result) : null, [toolCall.name, toolCall.status, toolCall.result]);
  const summary = useMemo(() => toolSummary(
    toolCall.name,
    toolCall.args,
    toolCall.status === 'running' || toolCall.status === 'pending' ? undefined : toolCall.result,
  ), [toolCall.name, toolCall.args, toolCall.result, toolCall.status]);
  const savedPaths = useMemo(() => toolCall.status === 'done' ? savedItemPaths(toolCall.result, toolCall.name) : [], [toolCall.name, toolCall.status, toolCall.result]);
  const desktopTiming = useMemo(() => {
    if (!toolCall.name.toLowerCase().startsWith('desktop_') || !toolCall.metadata) return null;
    const elapsed = toolCall.metadata.tool_elapsed_ms;
    if (typeof elapsed !== 'number' || !Number.isFinite(elapsed) || elapsed < 0) return null;
    const observation = toolCall.metadata.observation_elapsed_ms;
    const lookup = toolCall.metadata.lookup_elapsed_ms;
    return {
      elapsed: Math.round(elapsed),
      observation: typeof observation === 'number' && Number.isFinite(observation) && observation >= 0 ? Math.round(observation) : null,
      lookup: typeof lookup === 'number' && Number.isFinite(lookup) && lookup >= 0 ? Math.round(lookup) : null,
    };
  }, [toolCall.name, toolCall.metadata]);

  const copyResult = useCallback(async () => {
    const version = ++copyVersion.current;
    const textToCopy = toolCall.name.toLowerCase() === 'write' && typeof toolCall.args.content === 'string'
      ? toolCall.args.content
      : toolCall.result !== undefined
        ? toolCall.result
        : JSON.stringify(toolCall.args, null, 2);
    window.clearTimeout(copyTimer.current);
    window.clearTimeout(pathCopyTimer.current);
    setCopiedPath(null);
    let success = false;
    try {
      success = await copyTextToClipboard(textToCopy);
    } catch {
      success = false;
    }
    if (version !== copyVersion.current) return;
    setCopied(success);
    setCopyFailed(!success);
    if (success) copyTimer.current = window.setTimeout(() => setCopied(false), 2000);
  }, [toolCall]);

  const copySavedPath = async (path: string) => {
    const version = ++copyVersion.current;
    window.clearTimeout(pathCopyTimer.current);
    window.clearTimeout(copyTimer.current);
    setCopied(false);
    let success = false;
    try {
      success = await copyTextToClipboard(path);
    } catch {
      success = false;
    }
    if (version !== copyVersion.current) return;
    setCopiedPath(success ? path : null);
    setCopyFailed(!success);
    if (success) pathCopyTimer.current = window.setTimeout(() => setCopiedPath(null), 2000);
  };

  // Determine which specialized renderer to use
  const toolNameLower = toolCall.name.toLowerCase();

  const isBash = ['bash', 'terminal', 'sh', 'cmd', 'exec'].includes(toolNameLower);
  const isCode = ['read', 'write', 'edit', 'multiedit', 'patch', 'apply_patch'].includes(toolNameLower);
  const isGrepOrList = ['alphagrep', 'glob', 'ls'].includes(toolNameLower);
  const isRecon = ['subfinder', 'dnsx', 'naabu', 'assetfinder', 'gau', 'waybackurls', 'httpx'].includes(toolNameLower);
  const isVuln = ['nuclei', 'sqlmap', 'dalfox', 'corsy', 'crlfuzz'].includes(toolNameLower);
  const isTodoOrPlan = ['todo', 'plan'].includes(toolNameLower);
  const isSwarm = toolNameLower === 'swarm';

  return (
    <div
      className={cn('group/tool w-full overflow-hidden rounded-lg border text-xs transition-colors', className)}
      style={{
        background: isExpanded ? 'var(--ac-bg-code)' : 'color-mix(in srgb, var(--ac-bg-surface) 40%, transparent)',
        borderColor: toolCall.status === 'error' ? 'var(--ac-danger-border)' : isExpanded ? 'var(--ac-border)' : 'var(--ac-border-subtle)',
      }}
      dir={dir}
    >
      {/* One line per call: what ran, on what, and how it went. The detail opens on demand. */}
      <div
        className="flex items-center gap-2 px-2 py-1.5 hover:bg-[var(--ac-control)]"
      >
        <button
          type="button"
          className="flex min-h-7 min-w-0 flex-1 items-center gap-2 rounded text-start text-[var(--ac-text-dim)]"
          onClick={() => setIsExpanded(prev => !prev)}
          aria-expanded={isExpanded}
          aria-controls={isExpanded ? bodyId : undefined}
          aria-label={`${isExpanded ? (isAr ? 'طي مخرجات الأداة' : 'Collapse tool output') : (isAr ? 'توسيع مخرجات الأداة' : 'Expand tool output')}: ${toolCall.name}`}
        >
          {isExpanded ? <ChevronDown className="w-3.5 h-3.5" aria-hidden="true" /> : <ChevronRight className="w-3.5 h-3.5 rtl:rotate-180" aria-hidden="true" />}
          {batch?.failed ? (
            <span className="shrink-0 font-medium tabular-nums text-[var(--ac-danger)]">
              {batch.failed} {isAr ? '\u0641\u0634\u0644' : 'failed'} / {batch.rows.length}
            </span>
          ) : <StatusBadge status={toolCall.status} isAr={isAr} />}
          <ToolIcon name={toolMeta?.iconName || 'Wrench'} className="w-3.5 h-3.5 shrink-0" style={{ color: 'var(--ac-text-dim)' }} />
          <span className="shrink-0 font-mono text-xs font-semibold" style={{ color: 'var(--ac-text)' }} dir="ltr">
            {toolCall.name}
          </span>
          {summary.text && (
            <span className="min-w-0 flex-1 truncate font-mono text-xs" style={{ color: 'var(--ac-text-muted)' }} dir="ltr" title={summary.text}>
              {summary.text}
            </span>
          )}
          {!summary.text && <span className="flex-1" />}
          {summary.meta && (
            <span className="shrink-0 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-dim)' }} dir="ltr">
              {summary.meta}
            </span>
          )}
          {desktopTiming && toolCall.status !== 'running' && (
            <span className="shrink-0 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-dim)' }} dir="ltr"
              title={isAr
                ? `زمن التنفيذ ${desktopTiming.elapsed} مللي ثانية${desktopTiming.lookup === null ? '' : `؛ البحث ${desktopTiming.lookup} مللي ثانية`}${desktopTiming.observation === null ? '' : `؛ الملاحظة ${desktopTiming.observation} مللي ثانية`}`
                : `Desktop action ${desktopTiming.elapsed} ms${desktopTiming.lookup === null ? '' : `; lookup ${desktopTiming.lookup} ms`}${desktopTiming.observation === null ? '' : `; observation ${desktopTiming.observation} ms`}`}>
              <Clock className="mr-1 inline h-3 w-3" aria-hidden="true" />{desktopTiming.elapsed} ms
            </span>
          )}
        </button>
        <button
          type="button"
          onClick={e => {
            e.stopPropagation();
            copyResult();
          }}
          className={cn('ac-tool-copy shrink-0 rounded transition-opacity hover:bg-[var(--ac-control-hover)] focus-visible:opacity-100 group-hover/tool:opacity-100', toolCall.status === 'error' ? 'opacity-100' : 'opacity-0')}
          style={{ color: copied ? 'var(--ac-success)' : 'var(--ac-text-dim)' }}
          title={copied ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ مخرجات الأداة' : 'Copy tool output')}
          aria-label={copied ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ مخرجات الأداة' : 'Copy tool output')}
        >
          {copied ? <Check className="w-3.5 h-3.5" /> : <Copy className="w-3.5 h-3.5" />}
        </button>
      </div>

      {toolCall.status === 'error' && failure.reason && (
        <div className="space-y-1 px-3 pb-3 pt-1 text-xs leading-relaxed" dir="auto">
          <p className="break-words whitespace-pre-wrap text-[var(--ac-danger)]">{failure.reason}</p>
          {failure.hint && <p className="break-words whitespace-pre-wrap text-[var(--ac-text-muted)]"><strong>{isAr ? 'الخطوة التالية: ' : 'Next: '}</strong>{failure.hint}</p>}
        </div>
      )}

      {savedPaths.length > 0 && (
        <div className="ac-saved-items" aria-label={isAr ? 'العناصر المحفوظة' : 'Saved items'}>
          {savedPaths.map(path => (
            <div key={path} className="ac-saved-item">
              <FilePlus2 size={14} aria-hidden="true" />
              <code dir="ltr">{path}</code>
              <button type="button" className="ac-mbtn ac-mbtn--icon"
                aria-label={`${isAr ? 'نسخ المسار' : 'Copy saved path'}: ${path}`}
                onClick={() => { void copySavedPath(path); }}>
                {copiedPath === path ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
              </button>
            </div>
          ))}
        </div>
      )}

      {/* Expanded Body with Specialized Renderer */}
      {copyFailed && (
        <p role="status" className="px-3 py-2 text-[var(--ac-danger)]">
          {isAr ? 'تعذر النسخ. حدد النص وانسخه يدويًا.' : 'Could not copy. Select the text and copy it manually.'}
        </p>
      )}
      {isExpanded && (
        <div id={bodyId} className="border-t px-3 pb-3 pt-2.5" style={{ borderColor: 'var(--ac-border)' }}>
          {isBash && <BashRenderer toolCall={toolCall} isAr={isAr} />}
          {isCode && <CodeRenderer toolCall={toolCall} onCopy={copyResult} copied={copied} />}
          {isGrepOrList && <GrepListRenderer toolCall={toolCall} isAr={isAr} />}
          {isRecon && <ReconRenderer toolCall={toolCall} isAr={isAr} />}
          {isVuln && <VulnAlertRenderer toolCall={toolCall} isAr={isAr} />}
          {isTodoOrPlan && <TaskChecklistRenderer toolCall={toolCall} isAr={isAr} />}
          {isSwarm && <SwarmBadgeRenderer toolCall={toolCall} isAr={isAr} />}

          {/* Fallback for other tools */}
          {!isBash && !isCode && !isGrepOrList && !isRecon && !isVuln && !isTodoOrPlan && !isSwarm && (
            batch ? <BatchOutput batch={batch} toolCall={toolCall} isAr={isAr} />
              : <GenericToolRenderer toolCall={toolCall} isAr={isAr} />
          )}
        </div>
      )}
    </div>
  );
});

// ----------------------------------------------------
// 1. Bash / Shell Terminal Renderer
// ----------------------------------------------------
function BashRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  const command = String(toolCall.args.command || toolCall.args.cmd || '');
  const result = toolCall.result || '';
  const status = toolCall.status;
  const labels = isAr
    ? { pending: 'في الانتظار', running: 'جارٍ', done: 'اكتمل', error: 'فشل' }
    : { pending: 'Pending', running: 'Running', done: 'Completed', error: 'Failed' };

  return (
    <div
      className="rounded-lg overflow-hidden border shadow-inner"
      style={{
        background: 'var(--ac-term-bg)',
        borderColor: 'var(--ac-term-border)',
      }}
    >
      {/* Terminal Bar Chrome */}
      <div
        className="flex flex-wrap items-center justify-between gap-2 px-3 py-1.5 border-b"
        style={{
          background: 'var(--ac-term-bar)',
          borderColor: 'var(--ac-term-border)',
        }}
      >
        <div className="flex items-center gap-2">
          {/* Traffic dots */}
          <div className="flex items-center gap-1.5">
            <span className="w-2.5 h-2.5 rounded-full opacity-80" style={{ background: 'var(--ac-term-dot-close)' }} />
            <span className="w-2.5 h-2.5 rounded-full opacity-80" style={{ background: 'var(--ac-term-dot-min)' }} />
            <span className="w-2.5 h-2.5 rounded-full opacity-80" style={{ background: 'var(--ac-term-dot-max)' }} />
          </div>
          <span className="font-mono text-[11px] text-[var(--ac-text-muted)] font-semibold ml-2">
            alphacode-sh
          </span>
        </div>

        <div className="flex items-center gap-2">
          <span className="rounded px-2 py-0.5 text-xs font-medium"
            style={{ color: status === 'error' ? 'var(--ac-danger)' : status === 'done' ? 'var(--ac-success)' : 'var(--ac-warning)' }}>
            {labels[status]}
          </span>
          {typeof toolCall.durationMs === 'number' && (
            <span className="text-xs tabular-nums text-[var(--ac-text-muted)]" dir="ltr">
              {toolCall.durationMs < 1000 ? toolCall.durationMs + ' ms' : (toolCall.durationMs / 1000).toFixed(1) + ' s'}
            </span>
          )}
        </div>
      </div>

      {/* Terminal Viewport */}
      <div className="p-3 font-mono text-[12px] leading-relaxed overflow-x-auto space-y-2">
        {command && (
          <div className="flex items-center gap-2 text-[var(--ac-warning)] font-semibold">
            <span className="text-[var(--ac-success)] select-none">$</span>
            <span dir="ltr" className="min-w-0 whitespace-pre-wrap [overflow-wrap:anywhere]">{command}</span>
          </div>
        )}

        {result ? <OutputView text={result} isAr={isAr} tail={status === 'error'} /> : (
          <p className="text-[var(--ac-text-muted)]">
            {status === 'running' || status === 'pending'
              ? (isAr ? 'بانتظار المخرجات' : 'Waiting for output')
              : (isAr ? 'لا توجد مخرجات' : 'No output returned')}
          </p>
        )}
      </div>
    </div>
  );
}

// ----------------------------------------------------
// 2. Code Block Renderer with Syntax/Diff & Line Numbers
// ----------------------------------------------------
function CodeRenderer({
  toolCall,
  onCopy,
  copied,
}: {
  toolCall: ToolCall;
  onCopy: () => void;
  copied: boolean;
}) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const [expanded, setExpanded] = useState(false);
  const action = codeAction(toolCall.name);
  const file = fileLabel(toolCall.args);
  const diff = useMemo(() => action === 'edit' ? editView(toolCall.args) : null, [action, toolCall.args]);
  const content =
    action === 'write'
      ? String(toolCall.args.content ?? toolCall.result ?? '')
      : String(toolCall.result ?? toolCall.args.content ?? toolCall.args.patch_content ?? '');
  const byteOffset = action === 'read' ? toolCall.args.byte_offset : undefined;
  const paged = !diff && (content.length > OUTPUT_PAGE_SIZE || byteOffset != null);
  const bodyLines = useMemo(() => paged || diff || !content
    ? [] : content.replace(/\r\n/g, '\n').split('\n'), [content, paged, diff]);
  const startLine = action === 'read' && typeof toolCall.args.offset === 'number' ? Number(toolCall.args.offset) + 1 : 1;
  const rowCount = diff ? diff.rows.length : bodyLines.length;
  const COLLAPSED_ROWS = 14;
  const collapsible = rowCount > COLLAPSED_ROWS;
  const visible = (n: number) => (collapsible && !expanded ? Math.min(n, COLLAPSED_ROWS) : n);

  const ActionIcon = action === 'read' ? Eye : action === 'write' ? FilePlus2 : action === 'edit' ? Pencil : FileCode;
  const actionLabel =
    action === 'read' ? (isAr ? 'قراءة' : 'Read')
    : action === 'write' ? (isAr ? 'كتابة' : 'Write')
    : action === 'edit' ? (isAr ? 'تعديل' : 'Edit')
    : (isAr ? 'تصحيح' : 'Patch');

  return (
    <div className="rounded-lg overflow-hidden border" style={{ borderColor: 'var(--ac-border)' }}>
      {/* File bar */}
      <div className="flex items-center justify-between gap-3 px-3 py-1.5 border-b" style={{ borderColor: 'var(--ac-border)' }}>
        <div className="flex min-w-0 items-center gap-2" dir="ltr">
          <ActionIcon className="w-3.5 h-3.5 shrink-0" style={{ color: 'var(--ac-gold)' }} aria-hidden="true" />
          <span className="shrink-0 text-[10px] font-semibold uppercase tracking-wide" style={{ color: 'var(--ac-text-dim)' }}>{actionLabel}</span>
          <span className="min-w-0 truncate font-mono text-xs" title={file.full}>
            <span style={{ color: 'var(--ac-text-dim)' }}>{file.dir}</span>
            <span className="font-semibold" style={{ color: 'var(--ac-text)' }}>{file.name}</span>
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-2 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-muted)' }}>
          {diff ? (
            <>
              <span style={{ color: 'var(--ac-success)' }}>+{diff.added}</span>
              <span style={{ color: 'var(--ac-danger)' }}>−{diff.removed}</span>
            </>
          ) : (
            rowCount > 0 && <span>{rowCount} {isAr ? 'سطر' : rowCount === 1 ? 'line' : 'lines'}</span>
          )}
          <button
            type="button"
            onClick={onCopy}
            className="flex items-center gap-1 rounded px-1.5 py-0.5 hover:bg-[var(--ac-control-hover)]"
            style={{ color: copied ? 'var(--ac-success)' : 'var(--ac-text-muted)' }}
          >
            {copied ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
            <span>{copied ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ' : 'Copy')}</span>
          </button>
        </div>
      </div>

      {/* Body */}
      <div className="overflow-x-auto py-2 font-mono text-xs leading-relaxed" style={{ fontFamily: 'var(--ac-font-code)' }} dir="ltr">
        {paged ? (
          <>
            {byteOffset != null && (
              <div className="px-3 text-xs text-[var(--ac-text-muted)]">
                {isAr ? 'بداية البايت' : 'Starting byte'} {String(byteOffset)}
              </div>
            )}
            <OutputView text={content} isAr={isAr} source />
          </>
        ) : rowCount === 0 ? (
          <p className="px-3 py-1 font-sans" style={{ color: 'var(--ac-text-dim)' }}>
            {action === 'write' ? (isAr ? 'ملف فارغ' : 'Empty file') : (isAr ? 'لا توجد مخرجات' : 'No output')}
          </p>
        ) : diff ? (
          diff.rows.slice(0, visible(diff.rows.length)).map((row, idx) =>
            row.kind === 'sep' ? (
              <div key={idx} className="my-1 border-t border-dashed" style={{ borderColor: 'var(--ac-border)' }} />
            ) : (
              <div
                key={idx}
                className="flex"
                style={{
                  background: row.kind === 'add' ? 'var(--ac-success-bg)' : 'var(--ac-sev-critical-bg)',
                  color: row.kind === 'add' ? 'var(--ac-success)' : 'var(--ac-danger)',
                }}
              >
                <span className="w-6 shrink-0 select-none text-center" aria-hidden="true">{row.kind === 'add' ? '+' : '−'}</span>
                <span className="whitespace-pre pe-3">{row.text || ' '}</span>
              </div>
            ),
          )
        ) : (
          bodyLines.slice(0, visible(bodyLines.length)).map((line, idx) => {
            const isAdded = action === 'patch' && line.startsWith('+') && !line.startsWith('+++');
            const isRemoved = action === 'patch' && line.startsWith('-') && !line.startsWith('---');
            const isHunk = action === 'patch' && line.startsWith('@@');
            return (
              <div
                key={idx}
                className="flex"
                style={{
                  background: isAdded ? 'var(--ac-success-bg)' : isRemoved ? 'var(--ac-sev-critical-bg)' : isHunk ? 'var(--ac-gold-soft)' : 'transparent',
                  color: isAdded ? 'var(--ac-success)' : isRemoved ? 'var(--ac-danger)' : isHunk ? 'var(--ac-gold)' : 'var(--ac-text)',
                }}
              >
                <span className="w-10 shrink-0 select-none pe-3 text-end text-[10px] leading-[1.7]" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true">
                  {startLine + idx}
                </span>
                <span className="whitespace-pre pe-3">{line || ' '}</span>
              </div>
            );
          })
        )}
      </div>

      {collapsible && (
        <button
          type="button"
          onClick={() => setExpanded(v => !v)}
          aria-expanded={expanded}
          className="flex w-full items-center justify-center gap-1 border-t py-1.5 text-[11px] hover:bg-[var(--ac-control)]"
          style={{ borderColor: 'var(--ac-border)', color: 'var(--ac-text-muted)' }}
        >
          {expanded ? <ChevronDown className="w-3 h-3 rotate-180" aria-hidden="true" /> : <ChevronDown className="w-3 h-3" aria-hidden="true" />}
          {expanded
            ? (isAr ? 'عرض أقل' : 'Show less')
            : (isAr ? `عرض كل ${rowCount} سطرًا` : `Show all ${rowCount} lines`)}
        </button>
      )}
    </div>
  );
}

// ----------------------------------------------------
// 3. AlphaGrep / Glob / LS Match Items List
// ----------------------------------------------------
function GrepListRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  const result = toolCall.result || '';
  // Bound both the number of elements and the amount of text parsed.
  const lines = useMemo(() => {
    if (result.length > OUTPUT_PAGE_SIZE) return null;
    const rows = result.split('\n', 251);
    return rows.length > 250 ? null : rows.filter(row => row.trim().length > 0);
  }, [result]);
  if (!lines) return <OutputView text={result} isAr={isAr} source />;

  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
        <span>
          {isAr ? 'نتائج المطابقة:' : 'Found Matches:'} <strong>{lines.length}</strong>
        </span>
        {Boolean(toolCall.args.query) && (
          <span className="font-mono text-[var(--ac-warning)]">
            query: "{String(toolCall.args.query)}"
          </span>
        )}
      </div>

      <div
        className="rounded-lg border overflow-hidden divide-y max-h-64 overflow-y-auto"
        style={{
          background: 'var(--ac-bg-window)',
          borderColor: 'var(--ac-border)',
        }}
      >
        {lines.length === 0 ? (
          <div className="p-4 text-center text-[var(--ac-text-dim)] italic">{isAr ? 'لا توجد نتائج' : 'No items found'}</div>
        ) : (
          lines.map((item, idx) => {
            // Check if item is formatted like `file:line:content`
            const match = item.match(/^((?:[A-Za-z]:[\\/])?[^:]+):(\d+):(.*)\r?$/);
            if (match) {
              const [, file, lineNum, text] = match;
              return (
                <div key={idx} className="p-2.5 flex items-start gap-2 hover:bg-[var(--ac-control)] transition-colors">
                  <span
                    className="px-1.5 py-0.5 rounded text-[10px] font-mono font-bold shrink-0"
                    style={{ background: 'var(--ac-gold-soft)', color: 'var(--ac-gold)' }}
                  >
                    L{lineNum}
                  </span>
                  <div dir="ltr" className="min-w-0 flex-1 break-words select-text">
                    <span className="font-mono font-semibold text-[var(--ac-text)] mr-2">{file}</span>
                    <span className="font-mono text-[var(--ac-text-muted)]">{text}</span>
                  </div>
                </div>
              );
            }

            return (
              <div key={idx} className="p-2 font-mono text-xs text-[var(--ac-text)] hover:bg-[var(--ac-control)] break-words select-text" dir="auto">
                {item}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

// ----------------------------------------------------
// 4. Subfinder / DNSX / Naabu Recon Table
// ----------------------------------------------------
function ReconRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  const result = toolCall.result || '';
  const lines = useMemo(() => {
    if (toolCall.status === 'running' || toolCall.status === 'pending' || result.length > OUTPUT_PAGE_SIZE) return null;
    const rawLines = result.split('\n', 501);
    if (rawLines.length > 500) return null;
    return rawLines
      .map(line => line.trim())
      .filter(line => line && !line.startsWith('[INF]') && !line.startsWith('::'));
  }, [result, toolCall.status]);

  if (!lines) return <OutputView text={result} isAr={isAr} source />;

  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between text-[11px]">
        <div className="flex items-center gap-1.5">
          <Wifi className="w-3.5 h-3.5 text-[var(--ac-success)]" />
          <span className="font-semibold" style={{ color: 'var(--ac-text)' }}>
            {isAr ? 'الأهداف المستكشفة' : 'Reconnaissance Targets'} ({lines.length})
          </span>
        </div>
      </div>

      <div
        className="rounded-lg border overflow-hidden max-h-60 overflow-y-auto"
        style={{
          background: 'var(--ac-bg-window)',
          borderColor: 'var(--ac-border)',
        }}
      >
        <table className="w-full text-left text-xs border-collapse">
          <thead>
            <tr
              className="border-b text-[10px] uppercase font-bold text-[var(--ac-text-muted)]"
              style={{ background: 'var(--ac-control)', borderColor: 'var(--ac-border)' }}
            >
              <th className="p-2.5">#</th>
              <th className="p-2.5">{isAr ? 'الهدف / النطاق' : 'Target Host / Endpoint'}</th>
              <th className="p-2.5">{isAr ? 'الحالة' : 'Status'}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--ac-border-subtle)] font-mono">
            {lines.map((item, idx) => (
              <tr key={idx} className="hover:bg-[var(--ac-control)]">
                <td className="p-2 text-[var(--ac-text-dim)] text-[10px]">{idx + 1}</td>
                <td className="p-2 text-[var(--ac-warning)] font-semibold">{item}</td>
                <td className="p-2">
                  <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-[var(--ac-success-bg)] text-[var(--ac-success)] border border-[var(--ac-success-border)]">
                    Active
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

// ----------------------------------------------------
// 5. Nuclei / SQLMap / DalFox Vulnerability Alert Pill
// ----------------------------------------------------
function VulnAlertRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  const result = toolCall.result || '';
  const normalizedResult = result.toLowerCase();
  const isCritical = normalizedResult.includes('critical') || toolCall.name === 'sqlmap';
  const isHigh = normalizedResult.includes('high');

  const severity = isCritical ? 'CRITICAL' : isHigh ? 'HIGH' : 'MEDIUM';

  const severityStyle = {
    CRITICAL: {
      bg: 'var(--ac-sev-critical-bg)',
      border: 'var(--ac-sev-critical-border)',
      text: 'var(--ac-sev-critical)',
      pillBg: 'var(--ac-sev-critical-solid)',
      pillText: 'var(--ac-sev-critical-on)',
    },
    HIGH: {
      bg: 'var(--ac-sev-high-bg)',
      border: 'var(--ac-sev-high-border)',
      text: 'var(--ac-sev-high)',
      pillBg: 'var(--ac-sev-high-solid)',
      pillText: 'var(--ac-sev-high-on)',
    },
    MEDIUM: {
      bg: 'var(--ac-sev-medium-bg)',
      border: 'var(--ac-sev-medium-border)',
      text: 'var(--ac-sev-medium)',
      pillBg: 'var(--ac-sev-medium-solid)',
      pillText: 'var(--ac-sev-medium-on)',
    },
  }[severity];

  return (
    <div
      className="p-3.5 rounded-xl border space-y-3"
      style={{
        background: severityStyle.bg,
        borderColor: severityStyle.border,
      }}
    >
      {/* Alert Header */}
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <ShieldAlert className="w-4 h-4" style={{ color: severityStyle.text }} />
          <span
            className="px-2 py-0.5 rounded text-[11px] font-bold tracking-wider"
            style={{
              background: severityStyle.pillBg,
              color: severityStyle.pillText,
            }}
          >
            {severity} VULNERABILITY
          </span>
          <span className="font-mono text-xs font-bold" style={{ color: severityStyle.text }}>
            {toolCall.name.toUpperCase()}
          </span>
        </div>
      </div>

      {/* Payload and Evidence */}
      <div
        className="p-3 rounded-lg border font-mono text-xs whitespace-pre-wrap leading-relaxed"
        style={{
          background: 'var(--ac-term-track)',
          borderColor: 'var(--ac-term-border)',
          color: 'var(--ac-text)',
        }}
      >
        {result}
      </div>
    </div>
  );
}

// ----------------------------------------------------
// 6. Todo / Plan Task Checklist
// ----------------------------------------------------
function TodoStatusIcon({ status }: { status: TodoItem['status'] }) {
  if (status === 'completed') return <CheckCircle2 className="w-4 h-4 shrink-0" style={{ color: 'var(--ac-success)' }} aria-hidden="true" />;
  if (status === 'in_progress') return <Loader2 className="w-4 h-4 shrink-0 animate-spin" style={{ color: 'var(--ac-gold)' }} aria-hidden="true" />;
  if (status === 'cancelled') return <CircleSlash className="w-4 h-4 shrink-0" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true" />;
  return <CircleDot className="w-4 h-4 shrink-0" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true" />;
}

function TaskChecklistRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  const [showAll, setShowAll] = useState(false);
  const view = useMemo(
    () => todoListView(toolCall.args, toolCall.result, showAll ? Number.POSITIVE_INFINITY : 101),
    [toolCall.args, toolCall.result, showAll],
  );
  const { items, done, total } = view;
  const statusWord = (s: TodoItem['status']) =>
    s === 'completed' ? (isAr ? 'مكتملة' : 'completed')
    : s === 'in_progress' ? (isAr ? 'قيد التنفيذ' : 'in progress')
    : s === 'cancelled' ? (isAr ? 'ملغاة' : 'cancelled')
    : (isAr ? 'معلّقة' : 'pending');

  if (items.length === 0) {
    return (
      <p style={{ color: 'var(--ac-text-dim)' }}>
        {isAr ? 'لا توجد مهام بعد.' : 'No tasks yet.'}
      </p>
    );
  }

  const hasMore = items.length > 100;

  return (
    <div className="space-y-2.5">
      <div className="flex items-center gap-3">
        <div
          className="h-1.5 flex-1 overflow-hidden rounded-full"
          style={{ background: 'var(--ac-control-hover)' }}
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={total}
          aria-valuenow={done}
          aria-label={isAr ? 'تقدم المهام' : 'Task progress'}
        >
          <div className="h-full rounded-full" style={{ width: total ? `${(done / total) * 100}%` : '0%', background: 'var(--ac-success)', transition: 'width 240ms ease' }} />
        </div>
        <span className="shrink-0 text-[11px] font-semibold tabular-nums" style={{ color: 'var(--ac-text-muted)' }}>
          {done}/{total}
        </span>
      </div>

      <ul className="space-y-0.5">
        {items.slice(0, showAll ? items.length : 100).map((item, index) => (
          <React.Fragment key={item.id}>
            {item.group && (index === 0 || items[index - 1].group !== item.group) && (
              <li className="pt-2 pb-0.5 text-[10px] font-semibold uppercase tracking-wide" style={{ color: 'var(--ac-text-dim)' }}>
                {item.group}
              </li>
            )}
            <li
              className="flex items-start gap-2.5 rounded-md px-1.5 py-1"
              style={item.status === 'in_progress' ? { background: 'var(--ac-gold-soft)' } : undefined}
            >
              <span className="mt-0.5"><TodoStatusIcon status={item.status} /></span>
              <span
                dir="auto"
                className={cn(
                  'min-w-0 flex-1 leading-relaxed [overflow-wrap:anywhere]',
                  item.status === 'completed' && 'line-through',
                )}
                style={{
                  color:
                    item.status === 'in_progress' ? 'var(--ac-text)'
                    : item.status === 'pending' ? 'var(--ac-text)'
                    : 'var(--ac-text-dim)',
                  fontWeight: item.status === 'in_progress' ? 600 : 400,
                }}
              >
                {item.content}
                <span className="sr-only"> ({statusWord(item.status)})</span>
              </span>
              {item.priority && item.priority !== 'medium' && item.status !== 'completed' && (
                <span
                  className="shrink-0 rounded px-1.5 text-[10px] font-semibold uppercase leading-4"
                  style={{
                    background: item.priority === 'high' ? 'var(--ac-danger-bg)' : 'var(--ac-control)',
                    color: item.priority === 'high' ? 'var(--ac-danger)' : 'var(--ac-text-dim)',
                  }}
                >
                  {item.priority}
                </span>
              )}
            </li>
          </React.Fragment>
        ))}
      </ul>
      {hasMore && (
        <button
          type="button"
          className="text-xs font-medium text-[var(--ac-gold)] hover:underline"
          onClick={() => setShowAll(value => !value)}
        >
          {showAll
            ? (isAr ? 'عرض أول 100 مهمة' : 'Show first 100 tasks')
            : (isAr ? `عرض كل المهام (${total})` : `Show all tasks (${total})`)}
        </button>
      )}
    </div>
  );
}

// ----------------------------------------------------
// 7. Swarm Agent Inter-message Renderer
// ----------------------------------------------------
function SwarmBadgeRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  const action = (toolCall.args.action as string) || 'message';
  const name = (toolCall.args.name as string) || 'agent';
  const brief = (toolCall.args.brief as string) || '';

  return (
    <div
      className="p-3 rounded-xl border flex flex-col gap-2.5"
      style={{
        background: 'var(--ac-gold-soft)',
        borderColor: 'var(--ac-border-glow)',
      }}
    >
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <div className="w-6 h-6 rounded-full bg-[var(--ac-warning-bg)] text-[var(--ac-warning)] flex items-center justify-center font-bold text-[10px]">
            @
          </div>
          <span className="font-mono font-bold text-[var(--ac-warning)]">@{name}</span>
          <span className="text-[10px] px-1.5 py-0.5 rounded uppercase font-bold bg-[var(--ac-control-hover)] text-[var(--ac-text)]">
            {action}
          </span>
        </div>
        <span className="text-[10px] text-[var(--ac-text-muted)] font-mono">Swarm Board #</span>
      </div>

      {brief && (
        <p className="text-xs text-[var(--ac-text)] italic border-s-2 border-[var(--ac-warning-border)] pl-2 py-0.5">
          "{brief}"
        </p>
      )}

      {toolCall.result && (
        toolCall.result.length > OUTPUT_PAGE_SIZE
          ? <OutputView text={toolCall.result} isAr={isAr} source />
          : <pre className="font-mono text-xs text-[var(--ac-text-muted)] whitespace-pre-wrap bg-[var(--ac-control)] p-2.5 rounded-lg border border-[var(--ac-border-subtle)]">
              <code>{toolCall.result}</code>
            </pre>
      )}
    </div>
  );
}

// ----------------------------------------------------
// Fallback Generic Tool Renderer
// ----------------------------------------------------
type BatchData = NonNullable<ReturnType<typeof batchResult>>;

function BatchOutput({ batch, toolCall, isAr }: { batch: BatchData; toolCall: ToolCall; isAr: boolean }) {
  const [failedOnly, setFailedOnly] = useState(false);
  const [raw, setRaw] = useState(false);
  return (
    <div className="space-y-2">
      <div className="ac-output-actions">
        <span>{batch.succeeded} {isAr ? '\u0646\u062c\u062d' : 'succeeded'}</span>
        {batch.failed > 0 && !raw && (
          <button type="button" aria-pressed={failedOnly} onClick={() => setFailedOnly(value => !value)}>
            {isAr ? '\u0627\u0644\u0623\u062e\u0637\u0627\u0621 \u0641\u0642\u0637' : 'Failures only'} ({batch.failed})
          </button>
        )}
        <button type="button" aria-pressed={raw} onClick={() => setRaw(value => !value)}>
          {isAr ? '\u0627\u0644\u0646\u0635 \u0627\u0644\u0623\u0635\u0644\u064a' : 'Raw output'}
        </button>
      </div>
      {raw ? <GenericToolRenderer toolCall={toolCall} isAr={isAr} /> :
        batch.rows.map(row => failedOnly && batch.failed > 0 && !row.failed ? null :
          <BatchRow key={row.index} row={row} label={batchRowLabel(toolCall.args, row.index)} isAr={isAr} />)}
    </div>
  );
}

function BatchRow({ row, label, isAr }: { row: BatchData['rows'][number]; label: string; isAr: boolean }) {
  const [open, setOpen] = useState(row.failed);
  const id = useId();
  return (
    <div className="rounded-lg border border-[var(--ac-border)] overflow-hidden">
      <button type="button" aria-expanded={open} aria-controls={open ? id : undefined}
        className="flex w-full items-center gap-2 px-3 py-2 text-start hover:bg-[var(--ac-control)]"
        onClick={() => setOpen(value => !value)}>
        {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
        <span className="tabular-nums text-[var(--ac-text-muted)]">{row.index}</span>
        <bdi className="font-mono truncate">{row.name}</bdi>
        {label && <bdi className="truncate text-[var(--ac-text-muted)]" title={label}>{label}</bdi>}
        <span className="ms-auto shrink-0" style={{ color: row.failed ? 'var(--ac-danger)' : 'var(--ac-success)' }}>
          {row.failed ? (isAr ? '\u0641\u0634\u0644' : 'Failed') : (isAr ? '\u0646\u062c\u062d' : 'Succeeded')}
        </span>
      </button>
      {open && <div id={id}><OutputView text={row.content || (isAr ? '\u0628\u0644\u0627 \u0645\u062e\u0631\u062c\u0627\u062a' : 'No output')} isAr={isAr} /></div>}
    </div>
  );
}

function GenericToolRenderer({ toolCall, isAr }: { toolCall: ToolCall; isAr: boolean }) {
  return (
    <div className="space-y-2">
      {Object.keys(toolCall.args).length > 0 && (
        <div className="space-y-1">
          <span className="text-[10px] uppercase font-bold text-[var(--ac-text-muted)]">
            {isAr ? 'المدخلات (Arguments)' : 'Arguments'}
          </span>
          <pre
            className="p-2.5 rounded-lg font-mono text-xs overflow-x-auto border"
            style={{
              background: 'var(--ac-bg-code)',
              borderColor: 'var(--ac-border)',
              color: 'var(--ac-text-muted)',
            }}
          >
            <code>{JSON.stringify(toolCall.args, null, 2)}</code>
          </pre>
        </div>
      )}

      {toolCall.result && (
        <div className="space-y-1">
          <span className="text-[10px] uppercase font-bold text-[var(--ac-text-muted)]">
            {isAr ? 'المخرجات (Result)' : 'Output'}
          </span>
          <OutputView text={toolCall.result} isAr={isAr} tail={toolCall.status === 'error'} />
        </div>
      )}
    </div>
  );
}

// ----------------------------------------------------
// Helper: StatusBadge
// ----------------------------------------------------
function StatusBadge({
  status,
  isAr,
}: {
  status: 'pending' | 'running' | 'done' | 'error';
  isAr: boolean;
}) {
  if (status === 'done') {
    return (
      <span className="flex shrink-0 items-center" style={{ color: 'var(--ac-success)' }} title={isAr ? 'مكتمل' : 'Done'}>
        <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" />
        <span className="sr-only">{isAr ? 'مكتمل' : 'Done'}</span>
      </span>
    );
  }
  if (status === 'running') {
    return (
      <span className="flex shrink-0 items-center" style={{ color: 'var(--ac-gold)' }} title={isAr ? 'قيد التشغيل' : 'Running'}>
        <Loader2 className="w-3.5 h-3.5 animate-spin" aria-hidden="true" />
        <span className="sr-only">{isAr ? 'قيد التشغيل' : 'Running'}</span>
      </span>
    );
  }
  if (status === 'error') {
    return (
      <span className="flex shrink-0 items-center gap-1 font-semibold" style={{ color: 'var(--ac-danger)' }}>
        <AlertCircle className="w-3.5 h-3.5" aria-hidden="true" />
        <span className="text-[11px]">{isAr ? 'فشل' : 'Failed'}</span>
      </span>
    );
  }
  return (
    <span className="flex shrink-0 items-center" style={{ color: 'var(--ac-text-dim)' }} title={isAr ? 'معلق' : 'Pending'}>
      <Clock className="w-3.5 h-3.5" aria-hidden="true" />
      <span className="sr-only">{isAr ? 'معلق' : 'Pending'}</span>
    </span>
  );
}
