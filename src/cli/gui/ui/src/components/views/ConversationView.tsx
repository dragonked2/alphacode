import React, { type ReactNode, useCallback, useDeferredValue, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { cn, copyTextToClipboard, formatTime } from '../../utils/helpers';
import { AlertTriangle, Brain, Check, ChevronDown, ChevronRight, ChevronUp, Clock, Copy, Cpu, Edit2, FileDown, FileText, FolderGit2, FolderOpen, Image as ImageIcon, Loader2, Minimize2, MoreHorizontal, Plus, RotateCcw, Search, SlidersHorizontal, Sparkles, Star, X, XCircle } from 'lucide-react';
import { HtmlPreview, isMediaFile, WorkspaceMedia } from '../workbench/WorkspacePreview';
import { OutputView } from '../tools/OutputView';
import { OUTPUT_PAGE_SIZE } from '../../utils/outputPage';
import type { MarkdownPart } from '../../utils/markdown';
import { openExternalLink } from '../../utils/externalLinks';
import type { ChatMessage } from '../../services/bridge';
import { classifyErrorRecovery } from '../../utils/errorRecovery';
import { isLongMessage, type SentAttachment, splitUserMessage } from '../../utils/userMessage';
import { elapsedLabel, formatElapsed } from '../../utils/turnTiming';
import { BrandMark } from '../layout/BrandMark';
import { ToolCallsCard } from '../tools/ToolCallsCard';
import { copySessionMarkdown } from '../../utils/sessionExport';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { useDelayedFlag } from '../../utils/useDelayedFlag';
import { ConversationSearch, HISTORY_PAGE, historyRange, promptsForPage, searchMatchIndex } from '../../utils/conversationSearch';
import { FollowFrame, isScrollbarPointer, isUpwardReadingGesture, isUpwardReadingKey, ScrollFollower } from '../../utils/scrollFollow';
import type { ModelInfo } from '../../services/bridge';
import { bridge } from '../../services/bridge';

// ── events.ts ──
/** Window events shared with the composer and workbench. Names are part of the app's contract. */
export function dispatchPrefillPrompt(prompt: string, images?: string[]) {
  window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', { detail: { prompt, focus: true, images } }));
}

export function dispatchOpenModelPicker() {
  window.dispatchEvent(new CustomEvent('alphacode:open-model-picker'));
}

export function dispatchOpenWorkspaceFile(path: string) {
  window.dispatchEvent(new CustomEvent('alphacode:open-workspace-file', { detail: { path } }));
}

// ── menuKeyboard.ts ──
const items = (root: HTMLElement | null) =>
  Array.from(root?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? []);

/** Moves focus to the first item when a menu opens, so keyboard users land inside it. */
export function useMenuFocus(open: boolean, id: string) {
  useEffect(() => {
    if (!open) return;
    const frame = window.requestAnimationFrame(() =>
      items(document.getElementById(id))[0]?.focus({ preventScroll: true }));
    return () => window.cancelAnimationFrame(frame);
  }, [open, id]);
}

/** WAI-ARIA menu keys: arrows, Home/End, Escape and Tab to leave. */
export function handleMenuKeyDown(event: React.KeyboardEvent<HTMLElement>, close: () => void) {
  if (event.key === 'Escape') {
    event.preventDefault();
    event.stopPropagation();
    close();
    return;
  }
  if (event.key === 'Tab') { close(); return; }
  const list = items(event.currentTarget);
  if (!list.length) return;
  const current = list.indexOf(document.activeElement as HTMLElement);
  let next: number;
  switch (event.key) {
    case 'ArrowDown': next = (current + 1) % list.length; break;
    case 'ArrowUp': next = (current - 1 + list.length) % list.length; break;
    case 'Home': next = 0; break;
    case 'End': next = list.length - 1; break;
    default: return;
  }
  event.preventDefault();
  list[next].focus({ preventScroll: true });
}

// ── useLocalize.ts ──
/** `L(en, ar)` picks the string for the active UI language. Keeps copy next to the markup that uses it. */
export function useLocalize() {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const L = useCallback((en: string, ar: string) => (isAr ? ar : en), [isAr]);
  return { L, isAr };
}

// ── useCopyFeedback.ts ──
export type CopyStatus = 'idle' | 'copied' | 'failed';

/** One implementation of "copy, show a check for a moment, show an error if it failed". */
export function useCopyFeedback(successMs = 1600, failureMs = 2400) {
  const [status, setStatus] = useState<CopyStatus>('idle');
  const timer = useRef<number | undefined>(undefined);
  const request = useRef(0);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      request.current++;
      window.clearTimeout(timer.current);
    };
  }, []);

  const copy = useCallback(async (text: string) => {
    const current = ++request.current;
    window.clearTimeout(timer.current);
    let ok = false;
    try { ok = await copyTextToClipboard(text); } catch { ok = false; }
    // A slower earlier clipboard write must not overwrite feedback from a newer click,
    // and a completed async write must not update a component that has unmounted.
    if (!mounted.current || request.current !== current) return ok;
    setStatus(ok ? 'copied' : 'failed');
    timer.current = window.setTimeout(() => {
      if (mounted.current && request.current === current) setStatus('idle');
    }, ok ? successMs : failureMs);
    return ok;
  }, [successMs, failureMs]);

  return { status, copied: status === 'copied', failed: status === 'failed', copy };
}

// ── CodeBlock.tsx ──
const COLLAPSE_AFTER_LINES = 24;
const COLLAPSED_PREVIEW_LINES = 12;

/** Trims trailing newlines and finds where the collapsed preview ends, in one pass. */
function analyzeCode(code: string) {
  let end = code.length;
  while (end && code.charCodeAt(end - 1) === 10) end--;
  const body = code.slice(0, end);
  let lineCount = end ? 1 : 0;
  let previewEnd = end;
  for (let pos = body.indexOf('\n'); pos !== -1; pos = body.indexOf('\n', pos + 1)) {
    if (lineCount === COLLAPSED_PREVIEW_LINES) previewEnd = pos;
    lineCount++;
  }
  return { body, lineCount, previewEnd };
}

const headerButton =
  'flex cursor-pointer items-center gap-1.5 rounded-md px-2 py-1 text-xs transition-colors text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-default disabled:opacity-60';

function CodeBlockView({ lang, code }: { lang: string; code: string }) {
  const { t } = useTranslation();
  const { L, isAr } = useLocalize();
  const { copied, failed, copy } = useCopyFeedback(2000, 3000);
  const [showHtml, setShowHtml] = useState(false);
  const [wrap, setWrap] = useState(false);
  const [expanded, setExpanded] = useState(false);

  const paged = code.length > OUTPUT_PAGE_SIZE;
  const { body, lineCount, previewEnd } = useMemo(
    () => (paged ? { body: '', lineCount: 0, previewEnd: 0 } : analyzeCode(code)),
    [code, paged],
  );
  const canPreviewHtml = /^(html|htm)$/i.test(lang);
  const collapsible = lineCount > COLLAPSE_AFTER_LINES;
  const shown = collapsible && !expanded ? body.slice(0, previewEnd) : body;
  const previewing = canPreviewHtml && showHtml;
  const label = lang || 'code';

  return (
    <div className="my-3 overflow-hidden rounded-xl text-xs" dir="ltr" style={{ background: 'var(--ac-bg-code)', border: '1px solid var(--ac-border)' }}>
      <div className="flex items-center justify-between gap-2 px-3 py-1" style={{ borderBottom: '1px solid var(--ac-border-subtle)', background: 'var(--ac-control)' }}>
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate font-mono text-[11px] font-medium" style={{ color: 'var(--ac-text-muted)' }}>{label}</span>
          {lineCount > 1 && (
            <span className="font-mono text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
              {lineCount} {L('lines', 'سطر')}
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-0.5">
          {!paged && !previewing && (
            <button type="button" aria-pressed={wrap} onClick={() => setWrap(v => !v)} className={headerButton}
              title={wrap ? L('Turn off line wrapping', 'إيقاف التفاف الأسطر') : L('Wrap long lines', 'لف الأسطر الطويلة')}>
              {wrap ? L('No wrap', 'بلا التفاف') : L('Wrap', 'التفاف')}
            </button>
          )}
          {canPreviewHtml && (
            <button type="button" aria-pressed={showHtml} onClick={() => setShowHtml(v => !v)} className={headerButton}
              title={showHtml ? L('Show the HTML source', 'عرض شيفرة HTML') : L('Preview the HTML as a page', 'عرض الشيفرة كصفحة')}>
              {showHtml ? L('Show source', 'عرض المصدر') : L('Preview HTML', 'معاينة HTML')}
            </button>
          )}
          <button type="button" onClick={() => void copy(code)} className={headerButton}
            style={copied ? { color: 'var(--ac-success)' } : failed ? { color: 'var(--ac-danger)' } : undefined}
            title={L('Copy code', 'نسخ الشيفرة')} aria-label={L(`Copy ${label} code`, 'نسخ الشيفرة')}>
            {copied ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
            <span>{copied ? t('copied') : failed ? L('Failed', 'فشل') : t('copyCode')}</span>
          </button>
          <span role="status" className="sr-only">
            {copied ? L('Code copied', 'تم نسخ الشيفرة') : ''}
          </span>
        </div>
      </div>

      {failed && (
        <p role="alert" className="px-3 py-2 text-xs text-[var(--ac-danger)]">
          {L('Could not copy. Select the code and copy it manually.', 'تعذر النسخ. حدد الشيفرة وانسخها يدويًا.')}
        </p>
      )}

      {previewing ? (
        <HtmlPreview source={code} title={L('HTML preview', 'معاينة HTML')} />
      ) : paged ? (
        <OutputView text={code} isAr={isAr} source />
      ) : (
        <>
          <pre
            dir="ltr"
            tabIndex={0}
            aria-label={L(`${label} code, ${lineCount} lines`, `شيفرة ${label}، ${lineCount} سطر`)}
            className={cn('overflow-x-auto', wrap && 'whitespace-pre-wrap [overflow-wrap:anywhere]')}
            style={{ margin: 0, padding: '0.75rem 1rem', border: 0, borderRadius: 0, background: 'transparent', fontFamily: 'var(--ac-font-code)', fontSize: '0.8125rem', fontWeight: 400, color: 'var(--ac-text)', lineHeight: 1.6, tabSize: 2 }}
          >
            <code style={{ fontWeight: 400 }}>{shown}</code>
          </pre>
          {collapsible && (
            <button
              type="button"
              onClick={() => setExpanded(v => !v)}
              aria-expanded={expanded}
              className="flex w-full cursor-pointer items-center justify-center gap-1 border-t py-2 text-[11px] hover:bg-[var(--ac-control)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
              style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)' }}
            >
              {expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
              {expanded ? L('Show less', 'عرض أقل') : L(`Show all ${lineCount} lines`, `عرض كل ${lineCount} سطر`)}
            </button>
          )}
        </>
      )}
    </div>
  );
}

export const CodeBlock = React.memo(CodeBlockView);

// ── Markdown.tsx ──
const WORKSPACE_LINK = '#workspace-file:';

/**
 * Streaming re-parses Markdown for every token. Past a few KB that is wasteful, so the parsed
 * text is throttled (trailing edge, never restarted by new tokens so it keeps painting).
 * Everything else (search, clipboard, final answer) keeps using the latest content.
 */
function useThrottledContent(content: string, enabled: boolean) {
  const delay = !enabled || content.length < 2048 ? 0
    : content.length < 16384 ? 50
      : content.length < 65536 ? 100
        : Math.min(1000, Math.max(160, Math.ceil(content.length * 0.0006)));
  const [shown, setShown] = useState(content);
  const latest = useRef(content);
  latest.current = content;
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    const clear = () => { if (timer.current !== null) { clearTimeout(timer.current); timer.current = null; } };
    if (!delay) { clear(); return; }
    if (content.length < shown.length) { clear(); setShown(content); return; }
    if (shown !== content && timer.current === null) {
      timer.current = setTimeout(() => { timer.current = null; setShown(latest.current); }, delay);
    }
  }, [content, delay, shown]);
  useEffect(() => () => { if (timer.current !== null) clearTimeout(timer.current); }, []);

  return delay && shown.length <= content.length ? shown : content;
}

const MarkdownHtml = React.memo(function MarkdownHtml({ html, highlightQuery }: { html: string; highlightQuery?: string }) {
  const { L } = useLocalize();
  const [sanitized, setSanitized] = useState<
    | { html: string; query?: string; status: 'loading' }
    | { html: string; query?: string; status: 'ready'; safe: string }
    | { html: string; query?: string; status: 'error'; fallback: string }
  >({ html, query: highlightQuery, status: 'loading' });
  useEffect(() => {
    let current = true;
    setSanitized({ html, query: highlightQuery, status: 'loading' });
    void import('../../utils/markdown').then(({ sanitizeMarkdown }) => {
      if (current) setSanitized({ html, query: highlightQuery, status: 'ready', safe: sanitizeMarkdown(html, highlightQuery) });
    }).catch(() => {
      if (!current) return;
      let fallback = html;
      try { fallback = new DOMParser().parseFromString(html, 'text/html').body.textContent || html; } catch { /* Keep the literal markup as a last resort. */ }
      setSanitized({ html, query: highlightQuery, status: 'error', fallback });
    });
    return () => { current = false; };
  }, [html, highlightQuery]);
  const current = sanitized.html === html && sanitized.query === highlightQuery ? sanitized : null;
  if (!current || current.status === 'loading') {
    return <p role="status" className="my-2 text-xs text-[var(--ac-text-dim)]">{L('Rendering formatted message…', 'جارٍ تنسيق الرسالة…')}</p>;
  }
  if (current.status === 'error') {
    return (
      <div dir="auto">
        <p role="alert" className="my-1 text-xs text-[var(--ac-warning)]">{L('Formatted rendering is unavailable; showing the message as plain text.', 'تعذر عرض التنسيق؛ تُعرض الرسالة كنص عادي.')}</p>
        <pre className="my-2 whitespace-pre-wrap break-words font-[inherit] text-[inherit]">{current.fallback}</pre>
      </div>
    );
  }
  return (
    <div
      dir="auto"
      onClick={event => {
        const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
        if (!link || !event.currentTarget.contains(link)) return;
        event.preventDefault();
        const href = link.getAttribute('href') || '';
        if (href.startsWith(WORKSPACE_LINK)) dispatchOpenWorkspaceFile(decodeURIComponent(href.slice(WORKSPACE_LINK.length)));
        else openExternalLink(href);
      }}
      dangerouslySetInnerHTML={{ __html: current.safe }}
    />
  );
});

function MarkdownParts({ parts, highlightQuery }: { parts: MarkdownPart[]; highlightQuery?: string }) {
  return (
    <>
      {parts.map((part, index) => {
        switch (part.kind) {
          case 'code':
            return <CodeBlock key={index} lang={part.language} code={part.code} />;
          case 'details':
            return (
              <details key={index} open={part.open}>
                <summary dir="auto">{part.summary}</summary>
                <MarkdownParts parts={part.parts} highlightQuery={highlightQuery} />
              </details>
            );
          case 'html':
            return <MarkdownHtml key={index} html={part.html} highlightQuery={highlightQuery} />;
        }
      })}
    </>
  );
}

const MarkdownFrame = React.memo(function MarkdownFrame({ content, highlightQuery }: { content: string; highlightQuery?: string }) {
  const [parser, setParser] = useState<typeof import('../../utils/markdown') | null>(null);
  useEffect(() => {
    let current = true;
    void import('../../utils/markdown').then(module => { if (current) setParser(module); }).catch(() => {});
    return () => { current = false; };
  }, []);
  const parts = useMemo(() => parser?.parseMarkdownParts(content), [content, parser]);
  return (
    <div className="ac-markdown min-w-0 w-full">
      {parts ? <MarkdownParts parts={parts} highlightQuery={highlightQuery} /> : <p dir="auto" className="whitespace-pre-wrap">{content}</p>}
    </div>
  );
});

export const MarkdownContent = React.memo(function MarkdownContent({ content, highlightQuery, streaming = false }: {
  content: string; highlightQuery?: string; streaming?: boolean;
}) {
  // While searching, always render the latest text so highlights are exact.
  const frame = useThrottledContent(content, streaming && !highlightQuery);
  return <MarkdownFrame content={frame} highlightQuery={highlightQuery} />;
});

// ── ThinkingProcessCard.tsx ──
/** Only the visible edge of a growing trace is inspected; the full text is never split per token. */
function tracePreview(thinking: string, live: boolean) {
  if (live) {
    const scanFloor = Math.max(0, thinking.length - 256);
    let lineStart = scanFloor;
    let foundLineBreak = false;
    for (let index = thinking.length - 1; index >= scanFloor; index--) {
      if (thinking.charCodeAt(index) === 10) {
        lineStart = index + 1;
        foundLineBreak = true;
        break;
      }
    }
    let end = thinking.length;
    while (end > scanFloor && /\s/.test(thinking[end - 1])) end--;
    const start = Math.max(lineStart, end - 240);
    const preview = thinking.slice(start, end).trimStart();
    return `${start > lineStart || (!foundLineBreak && scanFloor > 0) ? '…' : ''}${preview}`;
  }
  const text = thinking.trimStart();
  const end = text.indexOf('\n');
  return (end < 0 ? text : text.slice(0, end)).trimEnd();
}

export function ThinkingProcessCard({ thinking, isThinking }: { thinking: string; isThinking?: boolean }) {
  const { L } = useLocalize();
  const [collapsed, setCollapsed] = useState(true);
  const { copied, failed, copy } = useCopyFeedback();
  const followTrace = useRef(true);
  const scrollRef = useRef<HTMLDivElement>(null);
  const preview = useMemo(() => tracePreview(thinking, Boolean(isThinking)), [thinking, isThinking]);

  useLayoutEffect(() => {
    const trace = scrollRef.current;
    const body = trace?.firstElementChild;
    followTrace.current = true;
    if (!trace || !body || collapsed || !isThinking) return;
    const pin = () => { if (followTrace.current) trace.scrollTop = trace.scrollHeight; };
    pin();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(pin);
    observer.observe(body);
    return () => observer.disconnect();
  }, [isThinking, collapsed]);

  const label = isThinking ? L('Thinking…', 'يفكّر…') : L('Thought', 'التفكير');
  const copyLabel = failed ? L('Could not copy', 'تعذر النسخ') : L('Copy thinking', 'نسخ التفكير');

  return (
    <div
      className="group/think mb-2 w-full min-w-0 overflow-hidden rounded-xl border"
      style={{
        borderColor: isThinking ? 'color-mix(in srgb, var(--ac-gold) 35%, var(--ac-border))' : 'var(--ac-border-subtle)',
        background: isThinking ? 'color-mix(in srgb, var(--ac-gold-soft) 45%, transparent)' : 'color-mix(in srgb, var(--ac-control) 35%, transparent)',
      }}
    >
      <div className="flex min-w-0 items-center gap-1 px-2 py-1">
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => setCollapsed(v => !v)}
          className="flex min-w-0 max-w-full cursor-pointer items-center gap-2 rounded-md px-1.5 py-1 text-start text-xs hover:bg-[var(--ac-control)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          style={{ color: 'var(--ac-text-muted)' }}
        >
          {collapsed ? <ChevronRight size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
          <Brain size={13} aria-hidden="true" className={cn('shrink-0', isThinking && 'animate-pulse motion-reduce:animate-none')} style={{ color: isThinking ? 'var(--ac-gold)' : 'var(--ac-text-dim)' }} />
          <span className="shrink-0 font-medium" style={{ color: isThinking ? 'var(--ac-gold)' : 'var(--ac-text-muted)' }}>{label}</span>
          {collapsed && preview && (
            <span dir="auto" className="min-w-0 max-w-[34rem] truncate" style={{ color: 'var(--ac-text-dim)' }}>{preview}</span>
          )}
        </button>
        <div className="flex-1" />
        <button
          type="button"
          onClick={() => void copy(thinking)}
          className="shrink-0 cursor-pointer rounded p-1 opacity-0 transition-opacity hover:bg-[var(--ac-control-hover)] focus-visible:opacity-100 group-hover/think:opacity-100 [@media(hover:none)]:opacity-100"
          style={{ color: failed ? 'var(--ac-danger)' : 'var(--ac-text-dim)' }}
          title={copyLabel}
          aria-label={L('Copy thinking', 'نسخ التفكير')}
        >
          {failed ? <AlertTriangle size={12} aria-hidden="true" />
            : copied ? <Check size={12} aria-hidden="true" style={{ color: 'var(--ac-success)' }} />
            : <Copy size={12} aria-hidden="true" />}
        </button>
        <span className="sr-only" role="status">
          {copied ? L('Thinking copied', 'تم نسخ التفكير') : failed ? L('Could not copy thinking', 'تعذر نسخ التفكير') : ''}
        </span>
      </div>

      {!collapsed && (
        <div
          ref={scrollRef}
          tabIndex={0}
          role="region"
          aria-label={label}
          dir="auto"
          onScroll={({ currentTarget: trace }) => {
            followTrace.current = trace.scrollHeight - trace.clientHeight - trace.scrollTop <= 1;
          }}
          onWheel={event => {
            const trace = event.currentTarget;
            if (trace.scrollHeight <= trace.clientHeight) return;
            event.stopPropagation();
            if (event.deltaY < 0 && trace.scrollTop > 0) followTrace.current = false;
          }}
          onTouchMove={event => {
            if (event.currentTarget.scrollHeight > event.currentTarget.clientHeight) event.stopPropagation();
          }}
          className="max-h-72 cursor-text select-text overflow-y-auto overscroll-contain whitespace-pre-wrap border-t px-3 py-2.5 text-[12px] leading-relaxed"
          style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)', background: 'color-mix(in srgb, var(--ac-bg-code) 55%, transparent)' }}
        >
          <div>{thinking}</div>
        </div>
      )}
    </div>
  );
}

/** Reasoning can arrive as <think>…</think> text; split it from the answer. Handles partial streams. */
export function extractThinking(content: string, streaming = false) {
  const opening = /^\s*<(think|thinking|thought)>/i.exec(content);
  if (!opening) return { thinking: null, cleanContent: content, active: false };
  const remainder = content.slice(opening[0].length);
  const closing = new RegExp('</' + opening[1] + '>', 'i').exec(remainder);
  if (closing) {
    return {
      thinking: remainder.slice(0, closing.index).trim(),
      cleanContent: remainder.slice(closing.index + closing[0].length).trimStart(),
      active: false,
    };
  }
  return streaming
    ? { thinking: remainder.trimStart(), cleanContent: '', active: true }
    : { thinking: null, cleanContent: content, active: false };
}

// ── ErrorAlertCard.tsx ──
function RecoveryButton({ onClick, icon, children, primary, muted }: {
  onClick: () => void; icon: ReactNode; children: ReactNode; primary?: boolean; muted?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium transition-all hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-gold)]"
      style={primary
        ? { background: 'var(--ac-gold)', borderColor: 'transparent', color: 'var(--ac-gold-text)', fontWeight: 600 }
        : { background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-border)', color: muted ? 'var(--ac-text-muted)' : 'var(--ac-text)' }}
    >
      {icon}
      <span>{children}</span>
    </button>
  );
}

export function ErrorAlertCard({ rawContent, retryPrompt, onOpenProviderSettings, onCompactContext, onPickWorkspace }: {
  rawContent: string;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
  onCompactContext?: () => void;
  onPickWorkspace?: () => void;
}) {
  const { L } = useLocalize();
  const { copied, failed, copy } = useCopyFeedback();
  const { isProviderIssue, isContextLimit, isWorkspaceIssue } = classifyErrorRecovery(rawContent);
  const message = rawContent.replace(/^\u26a0\ufe0f\s*/, '').trim() || L('An unexpected error occurred.', 'حدث خطأ غير متوقع.');
  const gold = { color: 'var(--ac-gold)' };
  const hasActions = retryPrompt || (isContextLimit && onCompactContext) || (isWorkspaceIssue && onPickWorkspace) || isProviderIssue;

  return (
    <div
      role="alert"
      className="w-full min-w-0 overflow-hidden rounded-xl border"
      style={{ background: 'color-mix(in srgb, var(--ac-danger-bg) 70%, var(--ac-bg-surface))', borderColor: 'var(--ac-danger-border)' }}
    >
      <div
        className="flex items-center justify-between gap-3 border-b px-3 py-2"
        style={{ borderColor: 'var(--ac-danger-border)', background: 'color-mix(in srgb, var(--ac-danger-bg) 55%, transparent)' }}
      >
        <div className="flex min-w-0 items-center gap-2">
          <div className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md" style={{ background: 'var(--ac-danger-bg)', color: 'var(--ac-danger)' }}>
            <AlertTriangle size={14} aria-hidden="true" />
          </div>
          <div className="text-xs font-semibold tracking-tight" style={{ color: 'var(--ac-danger)' }}>
            {L('Request failed', 'تعذر إتمام الطلب')}
          </div>
        </div>
        <button
          type="button"
          onClick={() => void copy(message)}
          className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-md px-2 py-1 text-[11px] font-medium transition hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          style={{ color: 'var(--ac-text-muted)' }}
          title={L('Copy error details', 'نسخ تفاصيل الخطأ')}
          aria-label={L('Copy error details', 'نسخ تفاصيل الخطأ')}
        >
          {copied ? <Check size={12} aria-hidden="true" style={{ color: 'var(--ac-success)' }} /> : <Copy size={12} aria-hidden="true" />}
          <span>{copied ? L('Copied', 'تم النسخ') : L('Copy', 'نسخ')}</span>
        </button>
      </div>

      <div className="px-3 py-3">
        <div
          dir="auto"
          tabIndex={0}
          className="max-h-72 cursor-text select-text overflow-y-auto whitespace-pre-wrap rounded-lg border px-3 py-2.5 text-[13px] leading-relaxed [overflow-wrap:anywhere]"
          style={{ color: 'var(--ac-text)', background: 'color-mix(in srgb, var(--ac-bg-code) 55%, var(--ac-bg-surface))', borderColor: 'var(--ac-border-subtle)' }}
        >
          {message}
        </div>

        {failed && (
          <p role="status" className="mt-2 text-xs" style={{ color: 'var(--ac-danger)' }}>
            {L('Could not copy. Select the message and copy it manually.', 'تعذر النسخ. حدد النص وانسخه يدويًا.')}
          </p>
        )}

        {hasActions && (
          <div className="mt-3 flex flex-wrap items-center gap-2">
            {retryPrompt && (
              <RecoveryButton primary icon={<RotateCcw size={12} aria-hidden="true" />}
                onClick={() => dispatchPrefillPrompt(retryPrompt.content, retryPrompt.images ?? [])}>
                {L('Load prompt to retry', 'إعادة تعبئة المحاولة')}
              </RecoveryButton>
            )}
            {isContextLimit && onCompactContext && (
              <RecoveryButton onClick={onCompactContext} icon={<Minimize2 size={12} aria-hidden="true" style={gold} />}>
                {L('Compact context', 'ضغط السياق')}
              </RecoveryButton>
            )}
            {isWorkspaceIssue && onPickWorkspace && (
              <RecoveryButton onClick={onPickWorkspace} icon={<FolderOpen size={12} aria-hidden="true" style={gold} />}>
                {L('Open folder', 'فتح مجلد')}
              </RecoveryButton>
            )}
            {isProviderIssue && (
              <>
                <RecoveryButton onClick={dispatchOpenModelPicker} icon={<Cpu size={12} aria-hidden="true" style={gold} />}>
                  {L('Switch model', 'تغيير النموذج')}
                </RecoveryButton>
                <RecoveryButton muted onClick={onOpenProviderSettings} icon={<SlidersHorizontal size={12} aria-hidden="true" />}>
                  {L('Provider settings', 'إعدادات المزود')}
                </RecoveryButton>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

// ── SentAttachments.tsx ──
function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** A long message starts clamped, with a control to read the rest, so one big paste doesn't fill the screen. */
export function ClampedBody({ enabled, children }: { enabled: boolean; children: React.ReactNode }) {
  const { L } = useLocalize();
  const [expanded, setExpanded] = useState(false);
  const id = useId();
  if (!enabled) return <>{children}</>;
  return (
    <>
      <div id={id} className={cn(!expanded && 'max-h-60 overflow-hidden [mask-image:var(--ac-clamp-fade)]')}>{children}</div>
      <button
        type="button"
        onClick={() => setExpanded(v => !v)}
        aria-expanded={expanded}
        aria-controls={id}
        className="mt-2 flex cursor-pointer items-center gap-1 rounded text-[11px] font-medium hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
        style={{ color: 'var(--ac-text-muted)' }}
      >
        {expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
        {expanded ? L('Show less', 'عرض أقل') : L('Show more', 'عرض المزيد')}
      </button>
    </>
  );
}

/** Files attached to a sent message, as compact chips; a text file opens to show what was sent. */
export function SentAttachments({ files }: { files: SentAttachment[] }) {
  const { L, isAr } = useLocalize();
  const [open, setOpen] = useState<number | null>(null);
  const previewId = useId();
  const opened = open !== null ? files[open] : null;

  return (
    <div className="flex w-full max-w-full flex-col items-end gap-1.5">
      <div className="flex flex-wrap justify-end gap-1.5">
        {files.map((file, index) => {
          const inspectable = file.kind === 'text' && file.text !== undefined;
          const meta = file.kind === 'text'
            ? `${file.lines ?? 0} ${isAr ? 'سطر' : file.lines === 1 ? 'line' : 'lines'}`
            : file.kind === 'cad' ? (file.bytes ? formatBytes(file.bytes) : 'CAD') : L('image', 'صورة');
          const Icon = file.kind === 'image' ? ImageIcon : FileText;
          return (
            <button
              key={`${file.name}-${index}`}
              type="button"
              disabled={!inspectable}
              aria-expanded={inspectable ? open === index : undefined}
              aria-controls={inspectable && open === index ? previewId : undefined}
              onClick={() => setOpen(prev => (prev === index ? null : index))}
              className="flex max-w-[16rem] items-center gap-2 rounded-lg border px-2.5 py-1.5 text-start text-xs enabled:cursor-pointer enabled:hover:bg-[var(--ac-control)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
              style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-user-msg)', color: 'var(--ac-text)' }}
              title={inspectable ? L(`View ${file.name}`, `عرض ${file.name}`) : file.name}
            >
              <Icon size={14} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-dim)' }} />
              <span className="min-w-0 truncate font-medium" dir="auto">{file.name}</span>
              <span className="shrink-0 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-dim)' }}>{meta}</span>
            </button>
          );
        })}
      </div>
      {opened?.text !== undefined && (
        <pre
          id={previewId}
          dir="ltr"
          tabIndex={0}
          aria-label={opened.name}
          className="max-h-64 w-full select-text overflow-auto whitespace-pre-wrap rounded-lg border p-3 font-mono text-xs leading-relaxed"
          style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-code)', color: 'var(--ac-text)', fontFamily: 'var(--ac-font-code)' }}
        >
          {opened.text}
        </pre>
      )}
    </div>
  );
}

// ── MessageBubble.tsx ──
const DATA_IMAGE = /^data:image\/(png|jpeg|webp|gif|avif);base64,/i;
const WARNING = '\u26a0\ufe0f';

export interface MessageBubbleProps {
  message: ChatMessage;
  workingDir: string;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
  onCompactContext?: () => void;
  onPickWorkspace?: () => void;
  highlightQuery?: string;
  isActiveMatch?: boolean;
  /** Arrived after the chat settled: eases in. Loaded history never animates. */
  entering?: boolean;
  onContextMenu?: (e: React.MouseEvent, rawText: string) => void;
}

/** Everything derived from a message, computed once per content change. */
function useMessageView(message: ChatMessage) {
  const isUser = message.role === 'user';
  const hasStructuredThinking = Boolean(message.thinking);
  const extracted = useMemo(
    () => (isUser || hasStructuredThinking
      ? { thinking: null, cleanContent: message.content, active: false }
      : extractThinking(message.content, message.isStreaming)),
    [isUser, hasStructuredThinking, message.content, message.isStreaming],
  );
  const structuredThinking = !isUser && message.thinking ? message.thinking : extracted.thinking;

  // Only a failure supplied by the bridge is split off; a ⚠️ in ordinary Markdown is part of the answer.
  const detail = !isUser && message.failureDetail ? message.failureDetail : '';
  const suffix = detail ? `\n\n${WARNING} ${detail}` : '';
  const body = suffix && extracted.cleanContent.endsWith(suffix)
    ? extracted.cleanContent.slice(0, -suffix.length)
    : extracted.cleanContent;
  const cleanContent = detail && !body.trim() ? `${WARNING} ${detail}` : body;
  const partialFailure = detail && !cleanContent.trimStart().startsWith(WARNING) ? detail : null;
  const isErrorBanner = !isUser && !partialFailure && cleanContent.trimStart().startsWith(WARNING);
  const userParts = useMemo(() => (isUser ? splitUserMessage(cleanContent) : null), [isUser, cleanContent]);
  const bubbleText = userParts ? userParts.prose : cleanContent;

  return {
    isUser, structuredThinking, thinkingActive: message.thinking ? Boolean(message.thinkingActive) : extracted.active,
    cleanContent, partialFailure, isErrorBanner, userParts, bubbleText,
  };
}

function BubbleHeader({ message, isUser, isErrorBanner }: { message: ChatMessage; isUser: boolean; isErrorBanner: boolean }) {
  const { t } = useTranslation();
  const { L } = useLocalize();
  const queued = isUser && message.delivery === 'queued';
  const discarded = isUser && message.delivery === 'discarded';
  if (isUser && !message.isStreaming && !queued && !discarded) return null;
  return (
    <div className={cn('flex min-h-5 items-center gap-2', isUser && 'justify-end')}>
      {!isUser && (
        <span className="text-[13px] font-semibold tracking-tight" style={{ color: isErrorBanner ? 'var(--ac-danger)' : 'var(--ac-text)' }}>
          {t('assistant')}
        </span>
      )}
      {!isUser && !message.isStreaming && !isErrorBanner && (
        <span className="text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>{formatTime(message.timestamp)}</span>
      )}
      {message.isStreaming && (
        <span className="inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium" style={{ color: 'var(--ac-gold)', borderColor: 'color-mix(in srgb, var(--ac-gold) 30%, var(--ac-border))', background: 'var(--ac-gold-soft)' }}>
          <Sparkles size={11} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
          {t('thinking')}
        </span>
      )}
      {queued && (
        <span role="status" className="flex items-center gap-1 text-xs font-medium" style={{ color: 'var(--ac-gold)' }}>
          <Clock size={11} aria-hidden="true" />{L('Queued', 'في الانتظار')}
        </span>
      )}
      {discarded && (
        <span role="status" className="flex items-center gap-1 text-xs font-medium" style={{ color: 'var(--ac-text-dim)' }}>
          <XCircle size={11} aria-hidden="true" />{L('Not sent', 'لم تُرسَل')}
        </span>
      )}
    </div>
  );
}

/** Shown while the assistant has produced no text yet: a retry notice if the bridge reports one, else typing dots. */
function PendingIndicator({ statusDetail, hasThinking }: { statusDetail?: string; hasThinking: boolean }) {
  const { L } = useLocalize();
  if (statusDetail && /retry|failed|reconnect/i.test(statusDetail)) {
    return (
      <div role="status" className="inline-flex flex-wrap items-center gap-2.5 rounded-xl border px-3 py-2 text-xs" style={{ background: 'var(--ac-warning-bg)', borderColor: 'var(--ac-border)', color: 'var(--ac-warning)' }}>
        <Loader2 size={13} aria-hidden="true" className="shrink-0 animate-spin motion-reduce:animate-none" />
        <span className="min-w-0 flex-1 break-words whitespace-pre-wrap font-medium">{statusDetail}</span>
        <button type="button" onClick={dispatchOpenModelPicker}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-medium hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          style={{ background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-border)', color: 'var(--ac-text)' }}>
          <Cpu size={11} aria-hidden="true" style={{ color: 'var(--ac-gold)' }} />
          <span>{L('Switch model', 'تغيير النموذج')}</span>
        </button>
      </div>
    );
  }
  return (
    <div role="status" className="flex select-none items-center gap-2.5 py-0.5 text-xs" style={{ color: 'var(--ac-text-muted)' }}>
      <span aria-hidden="true" className="inline-flex items-center gap-1">
        {[0, 160, 320].map(delay => (
          <span key={delay} className="ac-typing-dot h-1.5 w-1.5 rounded-full bg-[var(--ac-gold)]" style={{ animationDelay: `${delay}ms` }} />
        ))}
      </span>
      <span className="min-w-0 break-words whitespace-pre-wrap">{statusDetail || (hasThinking ? L('Thinking…', 'يفكر في الإجابة…') : L('Preparing a reply…', 'جاري التحضير والكتابة…'))}</span>
    </div>
  );
}

type GuideRect = { x: number; y: number; width: number; height: number };

function desktopGuideRect(toolCalls: ChatMessage['toolCalls']): GuideRect | null {
  if (toolCalls?.length !== 1) return null;
  const guide = toolCalls[0];
  if (guide.name.toLowerCase() !== 'desktop' || guide.args.action !== 'guide' || !guide.metadata) return null;
  const target = guide?.metadata?.guide_target_bounds;
  const capture = guide?.metadata?.capture_screen_bounds;
  if (!Array.isArray(target) || !Array.isArray(capture)
    || target.length !== 4 || capture.length !== 4
    || !target.every(value => typeof value === 'number' && Number.isFinite(value))
    || !capture.every(value => typeof value === 'number' && Number.isFinite(value))) return null;
  const [tx, ty, tw, th] = target as number[];
  const [cx, cy, cw, ch] = capture as number[];
  if (cw <= 0 || ch <= 0 || tw <= 0 || th <= 0) return null;
  const left = Math.max(0, ((tx - cx) / cw) * 1000);
  const top = Math.max(0, ((ty - cy) / ch) * 1000);
  const right = Math.min(1000, ((tx + tw - cx) / cw) * 1000);
  const bottom = Math.min(1000, ((ty + th - cy) / ch) * 1000);
  return right > left && bottom > top
    ? { x: left, y: top, width: right - left, height: bottom - top }
    : null;
}

function ImageGallery({ images, workingDir, guideRect }: {
  images: string[];
  workingDir: string;
  guideRect?: GuideRect | null;
}) {
  const { L } = useLocalize();
  if (!images.length) return null;
  return (
    <div className="mt-1 flex flex-wrap gap-2">
      {images.map((src, index) => DATA_IMAGE.test(src) ? (
        <span key={index} className="relative inline-flex max-w-full">
          <img src={src} loading="lazy" decoding="async" alt={guideRect && index === 0
            ? L('Desktop screenshot with the requested control highlighted', 'لقطة لسطح المكتب مع إبراز العنصر المطلوب')
            : L(`Image ${index + 1}`, `صورة ${index + 1}`)}
            className="max-h-80 w-auto max-w-full rounded-xl border border-[var(--ac-border)] object-contain" />
          {guideRect && index === 0 && <svg viewBox="0 0 1000 1000" preserveAspectRatio="none"
            className="pointer-events-none absolute inset-0 h-full w-full overflow-visible" aria-hidden="true">
            <rect x={guideRect.x} y={guideRect.y} width={guideRect.width} height={guideRect.height}
              rx="12" fill="rgba(250, 204, 21, 0.2)" stroke="#facc15" strokeWidth="5" />
            <circle cx={guideRect.x + guideRect.width / 2} cy={guideRect.y + guideRect.height / 2}
              r="12" fill="#facc15" stroke="#111827" strokeWidth="4" />
          </svg>}
        </span>
      ) : workingDir && isMediaFile(src) && !/^\w+:\/\//.test(src) ? (
        <div key={index} className="w-full overflow-hidden rounded-xl border border-[var(--ac-border)]">
          <WorkspaceMedia path={src} workingDir={workingDir} />
        </div>
      ) : null)}
    </div>
  );
}

function MessageActions({ message, isUser, cleanContent, prose }: {
  message: ChatMessage; isUser: boolean; cleanContent: string; prose?: string;
}) {
  const { L } = useLocalize();
  const { copied, failed, copy } = useCopyFeedback();
  const btn = 'flex cursor-pointer items-center gap-1 rounded px-1.5 py-1 transition hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]';
  return (
    <div
      className={cn(
        'ac-message-actions flex items-center gap-1 text-[11px] opacity-0 transition-opacity focus-within:opacity-100 group-hover/msg:opacity-100 [@media(hover:none)]:opacity-100',
        isUser && 'flex-row-reverse',
      )}
      style={{ color: 'var(--ac-text-dim)' }}
    >
      {isUser && <span className="px-1 tabular-nums">{formatTime(message.timestamp)}</span>}
      {prose && message.delivery !== 'queued' && (
        <button type="button" className={btn} onClick={() => dispatchPrefillPrompt(prose)}
          title={L('Put it back in the composer to edit and send again', 'انسخ إلى مربع الكتابة لتعديلها وإرسالها مجددًا')}
          aria-label={L('Edit message', 'تعديل الرسالة')}>
          <Edit2 size={12} aria-hidden="true" /><span>{L('Edit', 'تعديل')}</span>
        </button>
      )}
      {cleanContent.trim() && (
        <button type="button" className={btn} onClick={() => void copy(cleanContent)}
          style={failed ? { color: 'var(--ac-danger)' } : undefined}
          title={failed ? L('Could not copy to the clipboard', 'تعذر النسخ إلى الحافظة') : L('Copy message', 'نسخ الرسالة')}
          aria-label={L('Copy message', 'نسخ الرسالة')}>
          {failed ? <AlertTriangle size={12} aria-hidden="true" />
            : copied ? <Check size={12} aria-hidden="true" style={{ color: 'var(--ac-success)' }} />
            : <Copy size={12} aria-hidden="true" />}
          <span>{failed ? L('Copy failed', 'تعذر النسخ') : copied ? L('Copied', 'تم النسخ') : L('Copy', 'نسخ')}</span>
        </button>
      )}
      <span className="sr-only" role={failed ? 'alert' : 'status'}>
        {copied ? L('Message copied', 'تم نسخ الرسالة') : failed ? L('Could not copy the message', 'تعذر نسخ الرسالة') : ''}
      </span>
    </div>
  );
}

export const MessageBubble = React.memo(function MessageBubble({
  message, workingDir, retryPrompt, onOpenProviderSettings, onCompactContext, onPickWorkspace,
  highlightQuery, isActiveMatch = false, entering = false, onContextMenu,
}: MessageBubbleProps) {
  const { L, isAr } = useLocalize();
  const view = useMessageView(message);
  const { isUser, structuredThinking, cleanContent, partialFailure, isErrorBanner, userParts, bubbleText } = view;
  const images = message.images ?? [];
  const toolCalls = message.toolCalls ?? [];
  const guideRect = desktopGuideRect(toolCalls);

  // Nothing to show: an empty, finished assistant turn.
  if (!isUser && !message.isStreaming && !cleanContent.trim() && !structuredThinking && !images.length && !toolCalls.length) {
    return null;
  }

  const recovery = { retryPrompt, onOpenProviderSettings, onCompactContext, onPickWorkspace };
  const hasText = bubbleText.trim().length > 0;
  const userBubbleStyle = message.delivery === 'queued' ? { borderStyle: 'dashed', opacity: 0.78 } as const
    : message.delivery === 'discarded' ? { borderStyle: 'dashed', opacity: 0.55 } as const : undefined;

  return (
    <div
      id={`msg-${message.id}`}
      // Physical layout stays LTR so the user's prompt is always right and the reply left,
      // whatever the interface language. Each text block sets dir="auto".
      dir="ltr"
      onContextMenu={e => onContextMenu?.(e, cleanContent || message.content)}
      className={cn(
        'ac-message-slot group/msg flex select-text gap-3 rounded-2xl py-3',
        entering && 'ac-message-slot--enter',
        isUser ? 'justify-end' : 'justify-start',
        !isUser && 'hover:bg-[color-mix(in_srgb,var(--ac-control)_18%,transparent)]',
        isActiveMatch && 'bg-[var(--ac-gold-soft)] ring-2 ring-[var(--ac-gold)]',
      )}
    >
      {!isUser && (
        <div
          className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-xl border"
          aria-hidden="true"
          style={isErrorBanner
            ? { background: 'var(--ac-danger-bg)', borderColor: 'var(--ac-danger-border)' }
            : { background: 'color-mix(in srgb, var(--ac-bg-elevated) 85%, transparent)', borderColor: 'var(--ac-border-subtle)' }}
        >
          {isErrorBanner ? <AlertTriangle size={15} style={{ color: 'var(--ac-danger)' }} /> : <BrandMark size={22} />}
        </div>
      )}

      <div className={cn('flex min-w-0 flex-col gap-2', isUser ? 'max-w-[92%] items-end sm:max-w-[78%]' : 'max-w-full flex-1 items-start')}>
        <BubbleHeader message={message} isUser={isUser} isErrorBanner={isErrorBanner} />

        {structuredThinking && <ThinkingProcessCard thinking={structuredThinking} isThinking={view.thinkingActive} />}

        {isErrorBanner ? (
          <ErrorAlertCard rawContent={cleanContent} {...recovery} />
        ) : (hasText || (!isUser && message.isStreaming)) && (
          <div
            dir={isUser ? 'auto' : undefined}
            className={cn('max-w-full cursor-text select-text text-sm leading-relaxed [overflow-wrap:anywhere]', isUser ? 'ac-message--user px-4 py-3' : 'w-full min-w-0 py-0.5')}
            style={isUser ? userBubbleStyle : { color: 'var(--ac-text)' }}
          >
            {hasText ? (
              <>
                <ClampedBody enabled={isUser && isLongMessage(bubbleText)}>
                  <MarkdownContent content={bubbleText} streaming={message.isStreaming} highlightQuery={highlightQuery} />
                </ClampedBody>
                {message.isStreaming && (
                  <span aria-hidden="true" className="ms-1 inline-block h-4 w-2 rounded-xs align-middle motion-reduce:animate-none"
                    style={{ background: 'var(--ac-gold)', animation: 'copyPulse 0.7s ease infinite' }} />
                )}
              </>
            ) : (
              <PendingIndicator statusDetail={message.statusDetail} hasThinking={Boolean(structuredThinking)} />
            )}
          </div>
        )}

        {userParts && userParts.files.length > 0 && <SentAttachments files={userParts.files} />}
        <ImageGallery images={images} workingDir={workingDir} guideRect={guideRect} />
        {partialFailure && <ErrorAlertCard rawContent={partialFailure} {...recovery} />}
        {toolCalls.length > 0 && <ToolCallsCard toolCalls={toolCalls} />}

        {message.completed && <span className="sr-only" role="status">{L('Response complete', 'اكتمل الرد')}</span>}
        {!message.isStreaming && typeof message.workDurationMs === 'number' && (
          <div className="ac-work-duration" aria-live="off">
            <Clock size={13} aria-hidden="true" />
            {message.workOutcome
              ? elapsedLabel(message.workOutcome, message.workDurationMs, isAr)
              : `${L('Worked for', 'مدة العمل')} ${formatElapsed(message.workDurationMs)}`}
          </div>
        )}

        {!message.isStreaming && !isErrorBanner && (
          <MessageActions message={message} isUser={isUser} cleanContent={cleanContent} prose={userParts?.prose} />
        )}
      </div>
    </div>
  );
});

// ── ConversationView.tsx ──
/**
 * The conversation surface: toolbar, find-in-conversation, and the transcript.
 *
 * Layout contract (see `.ac-transcript-content` in index.css):
 *  - The transcript uses a *physical* LTR direction, so the user's prompt is on
 *    the right and the reply on the left in both English and Arabic. Text
 *    direction inside each block is `dir="auto"`.
 *  - `.ac-transcript-content` pads itself into the same centered reading band
 *    as the composer, and every row fills that band (`inline-size: 100%`), so a
 *    row's own `justify-end` puts the prompt on the band's right edge. A row must
 *    never be an auto-margin box: in a column flex container that stops the row
 *    being stretched, so a short message shrinks to its own width and the auto
 *    margins center it — the alignment bug this layout exists to prevent.
 */
interface ConversationViewProps {
  messages: ChatMessage[];
  renderEnabled: boolean;
  chatId?: string;
  /** Stable across a draft becoming a real session; changes only when a different chat is shown. */
  viewKey?: string;
  chatTitle?: string;
  isBookmarked?: boolean;
  isLoadingChat?: boolean;
  hasWorkspace?: boolean;
  activeWorkspacePath?: string;
  onOpenWorkspace: (path: string) => Promise<boolean>;
  onRenameChat?: (id: string, newTitle: string) => void;
  onBookmarkChat?: (id: string, saved: boolean) => void;
  onRunSessionCommand?: (command: '/rewind' | '/compact') => void;
  onNewChat?: () => void;
  sessionActionsDisabled?: boolean;
}

function ConversationViewImpl({
  messages,
  chatId,
  viewKey,
  chatTitle,
  isBookmarked = false,
  isLoadingChat = false,
  hasWorkspace,
  activeWorkspacePath,
  onOpenWorkspace,
  onRenameChat,
  onBookmarkChat,
  onRunSessionCommand,
  onNewChat,
  sessionActionsDisabled,
}: ConversationViewProps) {
  const { t, dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const { activeTab, openSettingsSection } = useApp();
  const transcriptRef = useRef<HTMLDivElement>(null);
  const transcriptContentRef = useRef<HTMLDivElement>(null);
  const [follower] = useState(() => new ScrollFollower());
  const [followFrame] = useState(() => new FollowFrame(
    callback => window.requestAnimationFrame(callback),
    id => window.cancelAnimationFrame(id),
  ));
  const followEnabled = useRef(false);
  const searchActive = useRef(false);
  const [showLatest, setShowLatest] = useState(false);

  const applyFollow = useCallback(() => {
    const transcript = transcriptRef.current;
    if (transcript) {
      const height = transcript.scrollHeight;
      const top = Math.max(0, height - transcript.clientHeight);
      // A no-op scroll emits no event; don't leave a settling marker that
      // could cause the next real scrollbar movement to be ignored.
      if (Math.abs(transcript.scrollTop - top) > 1) {
        follower.noteProgrammaticScroll(height, top);
        transcript.scrollTop = top;
      }
    }
    setShowLatest(false);
  }, [follower]);

  const queueFollow = useCallback(() => {
    if (!followEnabled.current || searchActive.current || !follower.isFollowing) return;
    followFrame.enqueue(() => {
      if (followEnabled.current && !searchActive.current && follower.isFollowing) applyFollow();
    });
  }, [applyFollow, followFrame, follower]);

  const touchStartY = useRef<number | null>(null);
  const pauseFollow = useCallback((reading = false) => {
    followFrame.cancel();
    follower.pause(reading);
    setShowLatest(true);
  }, [followFrame, follower]);

  const scrollToLatest = useCallback(() => {
    followFrame.cancel();
    follower.followLatest();
    applyFollow();
    // This button is removed once the view reaches the bottom.
    transcriptRef.current?.focus({ preventScroll: true });
  }, [applyFollow, followFrame, follower]);
  const searchInputRef = useRef<HTMLInputElement>(null);

  // Live workspace, model & capabilities state for the welcome screen.
  const [pickingFolder, setPickingFolder] = useState(false);
  const [folderPickerError, setFolderPickerError] = useState('');
  const workspacePickerButton = useRef<HTMLButtonElement>(null);
  const workspacePathButton = useRef<HTMLButtonElement>(null);
  const [connection, setConnection] = useState(() => bridge.getStatus());
  const [workingDir, setWorkingDir] = useState<string>(() => bridge.getActiveWorkingDir() || '');
  const [modelInfo, setModelInfo] = useState<ModelInfo>(() => bridge.getModelInfo());
  useEffect(() => {
    const offStatus = bridge.onStatus(setConnection);
    const offDir = bridge.onWorkingDir(nextDir => {
      setWorkingDir(nextDir || '');
      setFolderPickerError('');
    });
    const offModel = bridge.onModelInfo(setModelInfo);
    return () => {
      offStatus();
      offDir();
      offModel();
    };
  }, []);

  const handleOpenProjectFolder = useCallback(async () => {
    if (pickingFolder) return;
    setPickingFolder(true);
    setFolderPickerError('');
    try {
      const picked = await bridge.pickFolder(workingDir);
      if (picked && !(await onOpenWorkspace(picked))) {
        setFolderPickerError(isAr
          ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.'
          : 'Could not open that workspace. Check the path and try again.');
      }
    } catch (error) {
      const detail = error instanceof Error ? error.message.trim() : '';
      setFolderPickerError(detail
        ? `${isAr ? 'تعذر اختيار مساحة العمل أو فتحها' : 'Workspace selection failed'}: ${detail}`
        : (isAr
          ? 'تعذر اختيار مساحة العمل أو فتحها. يمكنك إدخال مسار مساحة العمل من الإعدادات.'
          : 'Could not select or open the workspace. You can enter a workspace path in Settings.'));
    } finally {
      setPickingFolder(false);
    }
  }, [onOpenWorkspace, pickingFolder, workingDir, isAr]);

  // Search in conversation state.
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const [searchSelection, setSearchSelection] = useState({ query: '', index: 0 });
  const deferredSearchQuery = useDeferredValue(searchOpen ? searchQuery : '');
  const conversationKey = viewKey ?? chatId ?? '';
  const searchIndex = useMemo(() => new ConversationSearch(), [conversationKey]);
  const searchReturnFocus = useRef<HTMLElement | null>(null);
  const openSearch = useCallback(() => {
    if (!searchActive.current) {
      searchReturnFocus.current = document.activeElement as HTMLElement | null;
      searchActive.current = true;
      pauseFollow();
    }
    setSearchOpen(true);
    searchInputRef.current?.focus({ preventScroll: true });
  }, [pauseFollow]);
  const closeSearch = useCallback(() => {
    searchActive.current = false;
    setSearchOpen(false);
    const transcript = transcriptRef.current;
    if (transcript) {
      // End any in-flight smooth search navigation before follow decisions.
      transcript.scrollTo({ top: transcript.scrollTop, behavior: 'instant' });
      const { scrollHeight, scrollTop, clientHeight } = transcript;
      setShowLatest(!follower.handleScroll({ scrollHeight, scrollTop, clientHeight }));
    }
    const target = searchReturnFocus.current;
    (target?.isConnected ? target : transcript)?.focus({ preventScroll: true });
  }, [follower]);

  const [copiedSession, setCopiedSession] = useState(false);
  const [copySessionError, setCopySessionError] = useState('');
  const [msgContextMenu, setMsgContextMenu] = useState<{
    x: number;
    y: number;
    messageText: string;
    selectedText: string;
  } | null>(null);
  const messageMenuRef = usePopupMenu(msgContextMenu, () => setMsgContextMenu(null));
  const messageMenuId = useId();

  const showMessageMenu = useCallback((event: React.MouseEvent, text: string) => {
    event.preventDefault();
    setMsgContextMenu({
      x: Math.min(event.clientX, window.innerWidth - 220),
      y: Math.min(event.clientY, window.innerHeight - 170),
      messageText: text,
      selectedText: window.getSelection()?.toString().trim() || '',
    });
  }, []);
  const openProviderSettings = useCallback(() => {
    openSettingsSection('providers');
  }, [openSettingsSection]);
  // Stable per-message handlers: creating these inline in the list would give
  // every MessageBubble a new prop on each render and defeat its React.memo.
  const compactContext = useCallback(() => {
    onRunSessionCommand?.('/compact');
  }, [onRunSessionCommand]);
  const pickWorkspace = useCallback(() => {
    void handleOpenProjectFolder();
  }, [handleOpenProjectFolder]);
  const copyGeneration = useRef(0);
  useLayoutEffect(() => {
    setCopiedSession(false);
    setCopySessionError('');
    setMsgContextMenu(null);
    return () => { copyGeneration.current++; };
  }, [conversationKey]);
  useEffect(() => {
    if (!copiedSession) return;
    const timer = window.setTimeout(() => setCopiedSession(false), 2000);
    return () => window.clearTimeout(timer);
  }, [copiedSession]);
  const handleCopyMarkdown = useCallback(async () => {
    const generation = ++copyGeneration.current;
    setCopiedSession(false);
    setCopySessionError('');
    const result = await copySessionMarkdown(async () => {
      const markdown = await bridge.copySession();
      return markdown || messages
        .map(m => `## ${m.role === 'user' ? 'You' : 'AlphaCode'}\n\n${m.content}`)
        .join('\n\n---\n\n');
    }, async markdown => generation === copyGeneration.current && await copyTextToClipboard(markdown));
    if (generation !== copyGeneration.current) return;
    if (result === 'copied') {
      setCopiedSession(true);
      return;
    }
    setCopySessionError(result === 'empty'
      ? (isAr ? 'لا توجد رسائل لنسخها بعد.' : 'There are no messages to copy yet.')
      : result === 'clipboard-failed'
        ? (isAr ? 'تعذر النسخ إلى الحافظة. تحقق من أذونات الحافظة ثم حاول مجددًا.' : 'Could not copy to the clipboard. Check clipboard permissions and try again.')
        : (isAr ? 'تعذر تصدير المحادثة. حاول النسخ مجددًا.' : 'Could not export the conversation. Try copying again.'));
  }, [messages, isAr]);

  const handleCopyContextText = useCallback(async (text: string) => {
    setCopySessionError('');
    const copied = await copyTextToClipboard(text);
    if (copied) return;
    setCopySessionError(isAr
      ? 'تعذر النسخ إلى الحافظة. تحقق من أذونات الحافظة ثم حاول مجددًا.'
      : 'Could not copy to the clipboard. Check clipboard permissions and try again.');
  }, [isAr]);

  // Switching chats (or a chat finishing its load) used to show the previous scroll position for a frame,
  // then jump to the bottom up to three times as off-screen messages measured themselves, with every
  // message fading in on its own. Now the transcript stays invisible while it settles (scroll set before
  // paint, then two frames for layout), and fades in once. Only messages that arrive after that animate.
  const settleKey = `${conversationKey}${isLoadingChat ? ':loading' : ''}`;
  const [range, setRange] = useState(() => historyRange(messages.length));
  const [settledKey, setSettledKey] = useState(settleKey);
  const switching = settledKey !== settleKey;
  const rangeKey = useRef(settleKey);
  const page = rangeKey.current !== settleKey || range.start >= messages.length
    ? historyRange(messages.length) : range;
  const pageEnd = Math.min(messages.length, page.end ?? messages.length);
  const hasLater = pageEnd < messages.length;
  const previousPrompts = useMemo(
    () => promptsForPage(messages, page.start, pageEnd),
    [messages, page.start, pageEnd],
  );
  const anchor = useRef<{ node: Element; top: number } | null>(null);
  const expandHistory = (earlier: boolean) => {
    follower.pause();
    setShowLatest(true);
    const first = transcriptContentRef.current?.querySelector('[id^="msg-"]');
    if (earlier && first) anchor.current = { node: first, top: first.getBoundingClientRect().top };
    setRange(earlier
      ? { ...page, start: Math.max(0, page.start - HISTORY_PAGE) }
      : { ...page, end: pageEnd + HISTORY_PAGE >= messages.length ? null : pageEnd + HISTORY_PAGE });
  };
  useLayoutEffect(() => {
    const saved = anchor.current;
    anchor.current = null;
    if (saved?.node.isConnected && transcriptRef.current) {
      transcriptRef.current.scrollTop += saved.node.getBoundingClientRect().top - saved.top;
    }
  }, [range]);
  const jumpToLive = () => {
    setRange(historyRange(messages.length));
    scrollToLatest();
    // The follow scheduler cancels pending work on pause, tab switch
    // and unmount. Do not refocus the transcript after the click.
    queueFollow();
  };
  const messagesRef = useRef(messages);
  messagesRef.current = messages;
  // useRef(expression) evaluates expression every render; initialize the set
  // once, then replace it only when a conversation opens or finishes loading.
  const knownMessageIds = useRef<Set<string> | null>(null);
  const settledIds = knownMessageIds.current ??= new Set(messages.map(message => message.id));
  const lastMessageId = useRef(messages.at(-1)?.id);
  const searchControlsId = useId();
  const conversationActionsId = useId();
  const [actionMenu, setActionMenu] = useState<{ x: number; y: number } | null>(null);
  const actionButton = useRef<HTMLButtonElement>(null);
  const actionMenuRef = usePopupMenu(actionMenu, () => setActionMenu(null));

  useLayoutEffect(() => {
    setActionMenu(null);
    searchActive.current = false;
    searchReturnFocus.current = null;
    setSearchOpen(false);
    setSearchQuery('');
    setSearchSelection({ query: '', index: 0 });
  }, [conversationKey]);

  // Follow work is admitted only while the chat view is mounted and not
  // switching chats, so a background tab or a settling transcript cannot
  // enqueue scrolls.
  useLayoutEffect(() => {
    followEnabled.current = activeTab === 'chat' && messages.length > 0 && !switching && !hasLater;
    return () => {
      followEnabled.current = false;
      followFrame.cancel();
    };
  }, [activeTab, messages.length, switching, hasLater, followFrame]);

  useLayoutEffect(() => {
    rangeKey.current = settleKey;
    setRange(historyRange(messagesRef.current.length));
    lastMessageId.current = messagesRef.current.at(-1)?.id;
    if (!messagesRef.current.length) {
      if (transcriptRef.current) transcriptRef.current.scrollTop = 0;
    } else if (!searchActive.current) {
      follower.followLatest();
      applyFollow();
    }
    // The layout pass handles the initial jump before paint; the next frame
    // accommodates wrapped content, without rereading layout twice per frame.
    const frame = window.requestAnimationFrame(() => {
      if (!searchActive.current && follower.isFollowing && messagesRef.current.length) applyFollow();
      const ids = new Set<string>();
      for (const message of messagesRef.current) ids.add(message.id);
      knownMessageIds.current = ids;
      setSettledKey(settleKey);
    });
    return () => window.cancelAnimationFrame(frame);
  }, [settleKey, applyFollow, followFrame, follower, searchActive]);

  // A load that finishes quickly never shows the skeleton at all.
  const showLoadingSkeleton = useDelayedFlag(isLoadingChat && messages.length === 0, 160);

  useLayoutEffect(() => {
    if (activeTab !== 'chat' || switching || messages.length === 0) return;
    const last = messages.at(-1);
    const newPrompt = last?.role === 'user' && last.id !== lastMessageId.current;
    lastMessageId.current = last?.id;
    // Only the newly arrived prompt repins, not every render where the same
    // user message remains last while waiting for the answer.
    if (newPrompt && !searchActive.current && last?.delivery !== 'discarded') {
      // A search may have mounted an older page. Scrolling that page to
      // its end would leave the just-sent prompt outside the DOM.
      if (hasLater) setRange(historyRange(messages.length));
      follower.followLatest();
    }
    // Reposition after the streamed message commits but before paint. A frame
    // queued from a passive effect can leave the transcript visibly one chunk
    // behind while the agent is working, especially when the last row grows.
    if (!hasLater && follower.isFollowing && !searchActive.current) applyFollow();
  }, [activeTab, messages, switching, follower, hasLater, applyFollow]);

  useEffect(() => {
    const viewport = transcriptRef.current;
    const content = transcriptContentRef.current;
    if (!viewport || !content || activeTab !== 'chat' || typeof ResizeObserver === 'undefined') return;
    // Follow when content or the viewport grows (streaming, images, split
    // view resize), but avoid queuing work for a viewport that only shrank.
    let previousViewportHeight = viewport.clientHeight;
    const observer = new ResizeObserver(entries => {
      for (const entry of entries) {
        if (entry.target !== viewport) continue;
        const nextHeight = entry.contentRect.height;
        if (nextHeight > previousViewportHeight) queueFollow();
        previousViewportHeight = nextHeight;
      }
      if (follower.handleContentGrowth()) queueFollow();
    });
    observer.observe(viewport);
    observer.observe(content);
    return () => observer.disconnect();
  }, [activeTab, follower, queueFollow]);

  // Defer expensive history work so typing remains responsive on long chats.
  const matchingMsgIds = useMemo(
    () => searchIndex.find(messages, deferredSearchQuery),
    [messages, deferredSearchQuery, searchIndex],
  );
  const searchPending = searchOpen && searchQuery !== deferredSearchQuery;
  const currentMatchIndex = searchMatchIndex(searchSelection, deferredSearchQuery, matchingMsgIds.length);
  const activeMatchId = searchPending ? undefined : matchingMsgIds[currentMatchIndex];
  const matchingMsgSet = useMemo(() => new Set(matchingMsgIds), [matchingMsgIds]);

  // Search indexes all messages. Mount a bounded page around distant hits
  // before measuring them, and keep that page when the search bar closes.
  const pendingMatch = useRef<string | null>(null);
  useLayoutEffect(() => {
    pendingMatch.current = activeTab === 'chat' && searchOpen && activeMatchId ? activeMatchId : null;
  }, [activeTab, searchOpen, activeMatchId]);
  useLayoutEffect(() => {
    const id = pendingMatch.current;
    if (!id || !searchActive.current) return;
    follower.pause();
    setShowLatest(true);
    const index = messages.findIndex(message => message.id === id);
    if (index < 0) return;
    if (index < page.start || index >= pageEnd) {
      setRange(historyRange(messages.length, index));
      return;
    }
    pendingMatch.current = null;
    const elem = document.getElementById('msg-' + id);
    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    elem?.scrollIntoView({ behavior: reducedMotion ? 'instant' : 'smooth', block: 'center' });
  }, [activeMatchId, activeTab, searchOpen, messages, page.start, pageEnd]);

  // Global Ctrl+F keyboard shortcut for search.
  useEffect(() => {
    if (searchOpen && activeTab === 'chat') searchInputRef.current?.focus({ preventScroll: true });
  }, [searchOpen, activeTab]);

  useEffect(() => {
    if (activeTab !== 'chat') return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || document.querySelector('[aria-modal="true"]') || transcriptRef.current?.closest('[inert]')) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        openSearch();
      } else if (e.key === 'Escape' && searchOpen) {
        e.preventDefault();
        closeSearch();
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [searchOpen, activeTab, openSearch, closeSearch]);

  const handleNextMatch = () => {
    if (searchPending || matchingMsgIds.length === 0) return;
    setSearchSelection({ query: deferredSearchQuery, index: (currentMatchIndex + 1) % matchingMsgIds.length });
  };
  const handlePrevMatch = () => {
    if (searchPending || matchingMsgIds.length === 0) return;
    setSearchSelection({ query: deferredSearchQuery, index: (currentMatchIndex - 1 + matchingMsgIds.length) % matchingMsgIds.length });
  };
  const handleSearchKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      if (e.shiftKey) handlePrevMatch();
      else handleNextMatch();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeSearch();
    }
  };

  const effectiveWorkingDir = (activeWorkspacePath !== undefined ? activeWorkspacePath : workingDir).trim();
  const effectiveHasWorkspace = hasWorkspace ?? Boolean(effectiveWorkingDir);

  const activeModelOption = modelInfo.modelOptions?.find(o => o.id === modelInfo.model);
  const displayModel = activeModelOption?.name || modelInfo.model;
  const displayProvider = modelInfo.provider || activeModelOption?.provider || '';
  const needsProvider = connection === 'connected' && modelInfo.catalogAvailable === true && !displayModel && !modelInfo.models.length;

  const openConversationActions = (button: HTMLButtonElement) => {
    if (actionMenu) {
      setActionMenu(null);
      return;
    }
    button.focus({ preventScroll: true });
    const bounds = button.getBoundingClientRect();
    setActionMenu({ x: dir === 'rtl' ? bounds.left : Math.max(8, bounds.right - 224), y: bounds.bottom + 6 });
  };
  const runConversationAction = (action: () => void) => {
    setActionMenu(null);
    actionButton.current?.focus({ preventScroll: true });
    action();
  };

  return (
    <div className="flex flex-col flex-1 min-h-0 overflow-hidden relative" dir={dir}>
      <ConversationToolbar
        chatId={chatId}
        title={chatTitle}
        fallbackTitle={t('appTitle')}
        isBookmarked={isBookmarked}
        onBookmark={onBookmarkChat}
        onRename={onRenameChat}
        hasMessages={messages.length > 0}
        searchOpen={searchOpen}
        searchControlsId={searchControlsId}
        onToggleSearch={searchOpen ? closeSearch : openSearch}
        actionsOpen={Boolean(actionMenu)}
        actionsMenuId={conversationActionsId}
        copiedSession={copiedSession}
        actionButtonRef={actionButton}
        onToggleActions={openConversationActions}
      />

      {folderPickerError && (
        <div role="alert" className="flex flex-wrap items-center gap-2 border-b border-[var(--ac-danger-border)] bg-[var(--ac-danger-bg)] px-3 py-2 text-xs text-[var(--ac-danger)]">
          <span className="min-w-0 flex-1 break-words">{folderPickerError}</span>
          <button type="button" className="min-h-11 rounded-md border border-[var(--ac-danger-border)] bg-[var(--ac-bg-surface)] px-3 font-medium" onClick={() => openSettingsSection('workspace')}>
            {isAr ? 'فتح الإعدادات' : 'Open Settings'}
          </button>
          <button type="button" className="min-h-11 rounded-md px-3" onClick={() => {
            setFolderPickerError('');
            const picker = workspacePickerButton.current;
            if (picker && !picker.disabled) picker.focus({ preventScroll: true });
            else workspacePathButton.current?.focus({ preventScroll: true });
          }}>
            {isAr ? 'إغلاق' : 'Dismiss'}
          </button>
        </div>
      )}

      {actionMenu && messages.length > 0 && (
        <ConversationActionsMenu
          id={conversationActionsId}
          menuRef={actionMenuRef}
          x={actionMenu.x}
          y={actionMenu.y}
          onKeyDown={e => handleMenuKeyDown(e, () => setActionMenu(null))}
          onCopyMarkdown={() => runConversationAction(() => void handleCopyMarkdown())}
          onRewind={onRunSessionCommand ? () => runConversationAction(() => onRunSessionCommand('/rewind')) : undefined}
          onCompact={onRunSessionCommand ? () => runConversationAction(() => onRunSessionCommand('/compact')) : undefined}
          onNewChat={onNewChat ? () => runConversationAction(onNewChat) : undefined}
        />
      )}
      {copiedSession && <span className="sr-only" role="status">{isAr ? 'تم نسخ المحادثة' : 'Conversation copied'}</span>}

      {searchOpen && (
        <TranscriptSearchBar
          id={searchControlsId}
          inputRef={searchInputRef}
          query={searchQuery}
          onQueryChange={value => {
            setSearchQuery(value);
            setSearchSelection({ query: value, index: 0 });
          }}
          pending={searchPending}
          matchCount={matchingMsgIds.length}
          current={currentMatchIndex}
          onNext={handleNextMatch}
          onPrev={handlePrevMatch}
          onClose={closeSearch}
          onKeyDown={handleSearchKeyDown}
        />
      )}
      {copySessionError && (
        <div role="alert" className="shrink-0 px-4 py-2 text-sm text-[var(--ac-danger)]">
          {copySessionError}
        </div>
      )}

      {/* Messages scroll area. Full-width rows keep the user prompt on the right
          edge and the reply on the left; see `.ac-transcript` in index.css. */}
      <div
        ref={transcriptRef}
        role="region"
        aria-label={chatTitle || (isAr ? 'المحادثة' : 'Conversation')}
        aria-busy={isLoadingChat}
        tabIndex={0}
        onWheel={event => {
          if (!isUpwardReadingGesture(event.deltaY, event.ctrlKey, follower.isFollowing)) return;
          // The first upward gesture at the bottom is still explicit reading
          // intent. Pausing only after scrollTop became positive let the next
          // streamed layout commit pull the user back down before the wheel
          // could move the viewport away.
          pauseFollow(true);
        }}
        onPointerDown={event => {
          const transcript = event.currentTarget;
          if (event.button !== 0 || transcript.scrollHeight <= transcript.clientHeight) return;
          const bounds = transcript.getBoundingClientRect();
          const gutter = Math.min(18, transcript.offsetWidth - transcript.clientWidth);
          if (isScrollbarPointer(event.clientX, bounds.left, bounds.right, gutter)) pauseFollow(true);
        }}
        onTouchStart={event => {
          touchStartY.current = event.touches.length === 1 ? event.touches.item(0)?.clientY ?? null : null;
        }}
        onTouchMove={event => {
          const start = touchStartY.current;
          if (start === null || !follower.isFollowing || event.touches.length !== 1) return;
          const touch = event.touches.item(0);
          if (touch && touch.clientY > start + 4) pauseFollow(true);
        }}
        onKeyDown={event => {
          if (event.target !== event.currentTarget || event.defaultPrevented || event.nativeEvent.isComposing) return;
          if (isUpwardReadingKey(event.key, event.shiftKey)) {
            pauseFollow(true);
          }
        }}
        onScroll={event => {
          if (activeTab !== 'chat' || searchActive.current || hasLater) return;
          const { scrollHeight, scrollTop, clientHeight } = event.currentTarget;
          const following = follower.handleScroll({ scrollHeight, scrollTop, clientHeight });
          if (!following) followFrame.cancel();
          else if (scrollHeight - scrollTop - clientHeight > 1) queueFollow();
          setShowLatest(!following);
        }}
        onLoadCapture={event => {
          // Media inside a message finishing loading grows the transcript
          // after the follow scroll; re-pin while following.
          if ((event.target as HTMLElement).tagName === 'IMG') queueFollow();
        }}
        data-switching={switching || undefined}
        className="ac-transcript flex-1 min-h-0 overflow-y-auto py-6"
        style={{ background: 'var(--ac-bg-canvas)' }}
      >
        <div ref={transcriptContentRef} className="ac-transcript-content">
          {isLoadingChat && messages.length === 0 ? (
            !showLoadingSkeleton ? null : <LoadingSkeleton title={chatTitle} />
          ) : messages.length === 0 ? (
            <WelcomeScreen
              hasWorkspace={effectiveHasWorkspace}
              workingDir={effectiveWorkingDir}
              connected={connection === 'connected'}
              pickingFolder={pickingFolder}
              workspacePickerButton={workspacePickerButton}
              workspacePathButton={workspacePathButton}
              onPickFolder={() => void handleOpenProjectFolder()}
              onEnterFolderPath={() => openSettingsSection('workspace')}
              needsProvider={needsProvider}
              onConnectProvider={() => openSettingsSection('providers')}
            />
          ) : (
            <>
              {page.start > 0 && (
                <button
                  type="button"
                  className="ac-history-page"
                  aria-label={isAr
                    ? `عرض ${page.start} رسالة أقدم`
                    : `Show ${page.start} earlier messages`}
                  onClick={() => expandHistory(true)}
                >
                  {isAr ? 'عرض رسائل أقدم' : 'Show earlier messages'} ({page.start})
                </button>
              )}
              {messages.slice(page.start, pageEnd).map((msg, idx) => (
                <MessageBubble
                  key={msg.id}
                  message={msg}
                  workingDir={effectiveWorkingDir}
                  retryPrompt={previousPrompts[idx]}
                  onOpenProviderSettings={openProviderSettings}
                  onCompactContext={onRunSessionCommand && !sessionActionsDisabled ? compactContext : undefined}
                  onPickWorkspace={pickWorkspace}
                  highlightQuery={searchOpen && matchingMsgSet.has(msg.id) ? deferredSearchQuery : undefined}
                  isActiveMatch={searchOpen && activeMatchId === msg.id}
                  entering={!switching && !settledIds.has(msg.id)}
                  onContextMenu={showMessageMenu}
                />
              ))}
              {hasLater && (
                <button
                  type="button"
                  className="ac-history-page"
                  aria-label={isAr
                    ? `عرض ${messages.length - pageEnd} رسالة أحدث`
                    : `Show ${messages.length - pageEnd} later messages`}
                  onClick={() => expandHistory(false)}
                >
                  {isAr ? 'عرض رسائل أحدث' : 'Show later messages'} ({messages.length - pageEnd})
                </button>
              )}
            </>
          )}
        </div>
      </div>

      {(showLatest || hasLater) && !searchOpen && messages.length > 0 && (
        <JumpToLatest onClick={jumpToLive} />
      )}

      {msgContextMenu && (
        <MessageContextMenu
          id={messageMenuId}
          menuRef={messageMenuRef}
          x={msgContextMenu.x}
          y={msgContextMenu.y}
          selectedText={msgContextMenu.selectedText}
          onKeyDown={e => handleMenuKeyDown(e, () => setMsgContextMenu(null))}
          onCopySelection={() => {
            void handleCopyContextText(msgContextMenu.selectedText);
            setMsgContextMenu(null);
          }}
          onCopyMessage={() => {
            void handleCopyContextText(msgContextMenu.messageText);
            setMsgContextMenu(null);
          }}
          onCopyChat={() => {
            void handleCopyMarkdown();
            setMsgContextMenu(null);
          }}
        />
      )}
    </div>
  );
}

export const ConversationView = React.memo(ConversationViewImpl, (previous, next) => {
  // The hidden transcript remains mounted for scroll and draft continuity, but
  // streaming snapshots need not reconcile hundreds of hidden message rows.
  // Returning to Chat changes renderEnabled and renders the latest snapshot.
  if (!previous.renderEnabled && !next.renderEnabled) return true;
  const keys = Object.keys(previous) as (keyof ConversationViewProps)[];
  return keys.length === Object.keys(next).length && keys.every(key => previous[key] === next[key]);
});

// ── ConversationChrome.tsx ──
const iconBtn = 'ac-hbtn ac-hbtn--icon';

/* ───────────── Title (click to rename) ───────────── */

function ChatTitle({ chatId, title, canRename, onRename, fallback }: {
  chatId?: string; title?: string; canRename: boolean; onRename?: (id: string, title: string) => void; fallback: string;
}) {
  const { L } = useLocalize();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const cancelled = useRef(false);
  const restoreFocus = useRef(false);
  const button = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!editing && restoreFocus.current) { restoreFocus.current = false; button.current?.focus({ preventScroll: true }); }
  }, [editing]);

  const finish = (save: boolean) => {
    restoreFocus.current = true;
    cancelled.current = !save;
    const next = draft.trim();
    if (save && next && next !== title && onRename && chatId) onRename(chatId, next);
    setEditing(false);
  };

  if (editing) {
    return (
      <div className="flex min-w-0 max-w-full flex-1 items-center gap-1"
        onBlur={e => {
          if (cancelled.current) { cancelled.current = false; return; }
          if (!(e.relatedTarget instanceof Node) || !e.currentTarget.contains(e.relatedTarget)) finish(true);
        }}>
        <input
          autoFocus
          type="text"
          maxLength={120}
          value={draft}
          aria-label={L('Conversation title', 'عنوان المحادثة')}
          placeholder={L('Conversation title…', 'عنوان المحادثة…')}
          onFocus={e => e.currentTarget.select()}
          onChange={e => setDraft(e.target.value)}
          onKeyDown={e => {
            if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter') { e.preventDefault(); finish(true); }
            else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); finish(false); }
          }}
          className="h-8 min-w-0 max-w-64 flex-1 rounded-lg bg-[var(--ac-bg-elevated)] px-2 text-[13px] font-semibold text-[var(--ac-text)] outline-none ring-1 ring-[var(--ac-gold)]"
        />
        <button type="button" className={iconBtn} onClick={() => finish(true)} title={L('Save title', 'حفظ')} aria-label={L('Save title', 'حفظ العنوان')}>
          <Check size={15} aria-hidden="true" />
        </button>
        <button type="button" className={iconBtn} onClick={() => finish(false)} title={L('Cancel', 'إلغاء')} aria-label={L('Cancel title edit', 'إلغاء تعديل العنوان')}>
          <X size={15} aria-hidden="true" />
        </button>
      </div>
    );
  }

  const text = title || fallback;
  return (
    <h2 className="flex min-w-0">
      {canRename ? (
        <button ref={button} type="button" className="ac-hbtn group min-w-0"
          onClick={() => { setDraft(title || ''); setEditing(true); }}
          title={L('Click to rename conversation', 'انقر لتعديل اسم المحادثة')}>
          <span dir="auto" className="truncate text-[13px] font-semibold text-[var(--ac-text)]">{text}</span>
          <Edit2 size={12} aria-hidden="true" className="shrink-0 text-[var(--ac-text-dim)] opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100 [@media(hover:none)]:opacity-60" />
        </button>
      ) : (
        <span dir="auto" className="truncate px-2.5 py-1 text-[13px] font-semibold text-[var(--ac-text)]">{text}</span>
      )}
    </h2>
  );
}

/* ───────────── Toolbar ───────────── */

export interface ToolbarProps {
  chatId?: string;
  title?: string;
  fallbackTitle: string;
  isBookmarked: boolean;
  onBookmark?: (id: string, saved: boolean) => void;
  onRename?: (id: string, title: string) => void;
  hasMessages: boolean;
  searchOpen: boolean;
  searchControlsId: string;
  onToggleSearch: () => void;
  actionsOpen: boolean;
  actionsMenuId: string;
  copiedSession: boolean;
  actionButtonRef: React.Ref<HTMLButtonElement>;
  onToggleActions: (button: HTMLButtonElement) => void;
}

export function ConversationToolbar(p: ToolbarProps) {
  const { L } = useLocalize();
  const bookmarkLabel = p.isBookmarked ? L('Remove bookmark', 'إلغاء الإشارة المرجعية') : L('Bookmark conversation', 'حفظ كإشارة مرجعية');
  return (
    <div className="ac-conversation-toolbar">
      <div className="flex min-w-0 flex-1 items-center gap-1">
        {p.chatId && (
          <button type="button" className="ac-hbtn ac-hbtn--icon ac-hbtn--flag"
            onClick={() => p.onBookmark?.(p.chatId!, !p.isBookmarked)}
            style={p.isBookmarked ? { color: 'var(--ac-gold)' } : undefined}
            title={bookmarkLabel} aria-label={bookmarkLabel} aria-pressed={p.isBookmarked}>
            <Star size={15} aria-hidden="true" className={cn(p.isBookmarked && 'fill-current')} />
          </button>
        )}
        {/* Keyed by chat so an in-progress rename never leaks into another conversation. */}
        <ChatTitle key={p.chatId ?? 'draft'} chatId={p.chatId} title={p.title} fallback={p.fallbackTitle} canRename={Boolean(p.chatId && p.onRename)} onRename={p.onRename} />
      </div>

      <div className="flex shrink-0 items-center gap-0.5">
        {(p.hasMessages || p.searchOpen) && (
          <button type="button" className={iconBtn} onClick={p.onToggleSearch}
            aria-expanded={p.searchOpen} aria-controls={p.searchOpen ? p.searchControlsId : undefined}
            aria-keyshortcuts="Control+F Meta+F"
            aria-label={L('Find in conversation', 'البحث داخل المحادثة')}
            title={L('Find in conversation (Ctrl+F)', 'البحث داخل المحادثة (Ctrl+F)')}>
            <Search size={16} aria-hidden="true" />
          </button>
        )}
        {p.hasMessages && (
          <button
            ref={p.actionButtonRef}
            type="button"
            className={iconBtn}
            // Stops the outside-click listener closing the menu first, which would make the click reopen it.
            onPointerDown={e => { if (p.actionsOpen) e.stopPropagation(); }}
            onClick={e => p.onToggleActions(e.currentTarget)}
            onKeyDown={e => {
              if ((e.key === 'ArrowDown' || e.key === 'Enter' || e.key === ' ') && !p.actionsOpen) {
                e.preventDefault();
                p.onToggleActions(e.currentTarget);
              }
            }}
            aria-haspopup="menu" aria-expanded={p.actionsOpen} aria-controls={p.actionsOpen ? p.actionsMenuId : undefined}
            aria-label={L('Conversation actions', 'إجراءات المحادثة')} title={L('Conversation actions', 'إجراءات المحادثة')}>
            {p.copiedSession ? <Check size={16} aria-hidden="true" style={{ color: 'var(--ac-success)' }} /> : <MoreHorizontal size={18} aria-hidden="true" />}
          </button>
        )}
      </div>
    </div>
  );
}

/* ───────────── Actions menu ───────────── */

export function ConversationActionsMenu({ id, menuRef, x, y, onKeyDown, onCopyMarkdown, onRewind, onCompact, onNewChat }: {
  id: string; menuRef: React.Ref<HTMLDivElement>; x: number; y: number;
  onKeyDown: (e: React.KeyboardEvent<HTMLElement>) => void;
  onCopyMarkdown: () => void; onRewind?: () => void; onCompact?: () => void; onNewChat?: () => void;
}) {
  const { L } = useLocalize();
  return (
    <div ref={menuRef} id={id} role="menu" aria-label={L('Conversation actions', 'إجراءات المحادثة')}
      className="ac-conversation-actions" style={{ left: x, top: y }} onKeyDown={onKeyDown}>
      <button type="button" role="menuitem" onClick={onCopyMarkdown}>
        <FileDown size={15} aria-hidden="true" /><span>{L('Copy as Markdown', 'نسخ بصيغة Markdown')}</span><kbd>/copy</kbd>
      </button>
      {onRewind && (
        <button type="button" role="menuitem" onClick={onRewind}>
          <RotateCcw size={15} aria-hidden="true" /><span>{L('Rewind conversation', 'التراجع في المحادثة')}</span><kbd>/rewind</kbd>
        </button>
      )}
      {onCompact && (
        <button type="button" role="menuitem" onClick={onCompact}>
          <Minimize2 size={15} aria-hidden="true" /><span>{L('Compact context', 'ضغط السياق')}</span><kbd>/compact</kbd>
        </button>
      )}
      {onNewChat && (
        <button type="button" role="menuitem" onClick={onNewChat}>
          <Plus size={15} aria-hidden="true" /><span>{L('New chat', 'محادثة جديدة')}</span>
        </button>
      )}
    </div>
  );
}

/* ───────────── Find in conversation ───────────── */

export function TranscriptSearchBar({ id, inputRef, query, onQueryChange, pending, matchCount, current, onNext, onPrev, onClose, onKeyDown }: {
  id: string; inputRef: React.Ref<HTMLInputElement>; query: string; onQueryChange: (q: string) => void;
  pending: boolean; matchCount: number; current: number;
  onNext: () => void; onPrev: () => void; onClose: () => void;
  onKeyDown: (e: React.KeyboardEvent<HTMLInputElement>) => void;
}) {
  const { L } = useLocalize();
  const idle = pending || matchCount === 0;
  return (
    <div id={id} className="ac-transcript-find" role="search" aria-label={L('Find in conversation', 'البحث داخل المحادثة')} aria-busy={pending}>
      <div className="ac-transcript-find-field">
        <Search size={14} aria-hidden="true" className="text-[var(--ac-gold)]" />
        <input ref={inputRef} type="text" value={query} onChange={e => onQueryChange(e.target.value)} onKeyDown={onKeyDown}
          aria-label={L('Find in conversation', 'البحث داخل المحادثة')} aria-keyshortcuts="Escape"
          placeholder={L('Find in messages… (Enter for next)', 'ابحث في الرسائل… (Enter للتالي)')} />
      </div>
      <div className="ac-transcript-find-controls">
        <span role="status" aria-live="polite" aria-atomic="true" className="ac-transcript-find-count">
          {pending ? L('Searching…', 'جاري البحث…')
            : query.trim() ? (matchCount > 0
              ? <span><strong style={{ color: 'var(--ac-gold)' }}>{current + 1}</strong>{' / '}{matchCount}</span>
              : <span style={{ color: 'var(--ac-danger)' }}>{L('No matches', 'لا توجد نتائج')}</span>)
            : L('Type to search', 'اكتب للبحث')}
        </span>
        <button type="button" className={iconBtn} onClick={onPrev} disabled={idle} aria-keyshortcuts="Shift+Enter"
          title={L('Previous match (Shift+Enter)', 'المطابقة السابقة (Shift+Enter)')} aria-label={L('Previous match', 'المطابقة السابقة')}>
          <ChevronUp size={15} aria-hidden="true" />
        </button>
        <button type="button" className={iconBtn} onClick={onNext} disabled={idle} aria-keyshortcuts="Enter"
          title={L('Next match (Enter)', 'المطابقة التالية (Enter)')} aria-label={L('Next match', 'المطابقة التالية')}>
          <ChevronDown size={15} aria-hidden="true" />
        </button>
        <button type="button" className={iconBtn} onClick={onClose} aria-keyshortcuts="Escape"
          title={L('Close search (Esc)', 'إغلاق البحث (Esc)')} aria-label={L('Close search', 'إغلاق البحث')}>
          <X size={15} aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}

/* ───────────── Right-click / long-press message menu ───────────── */

export function MessageContextMenu({ id, menuRef, x, y, selectedText, onKeyDown, onCopySelection, onCopyMessage, onCopyChat }: {
  id: string; menuRef: React.Ref<HTMLDivElement>; x: number; y: number; selectedText: string;
  onKeyDown: (e: React.KeyboardEvent<HTMLElement>) => void;
  onCopySelection: () => void; onCopyMessage: () => void; onCopyChat: () => void;
}) {
  const { L } = useLocalize();
  const item = 'flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-start hover:bg-[var(--ac-control-hover)] focus-visible:bg-[var(--ac-control-hover)] focus-visible:outline-none';
  return (
    <div ref={menuRef} id={id} role="menu" aria-label={L('Message actions', 'إجراءات الرسالة')}
      onMouseDown={e => e.stopPropagation()} onKeyDown={onKeyDown}
      className="fixed z-50 max-h-[calc(100dvh-1rem)] w-52 max-w-[calc(100vw-1rem)] overflow-y-auto rounded-xl border p-1.5 text-xs shadow-2xl"
      style={{ left: x, top: y, background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-border)', boxShadow: '0 18px 40px var(--ac-shadow)', color: 'var(--ac-text)' }}>
      {selectedText && (
        <button type="button" role="menuitem" className={item} onClick={onCopySelection}>
          <Copy size={13} aria-hidden="true" className="shrink-0 text-[var(--ac-gold)]" /><span>{L('Copy selection', 'نسخ النص المحدد')}</span>
        </button>
      )}
      <button type="button" role="menuitem" className={item} onClick={onCopyMessage}>
        <Copy size={13} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-muted)' }} /><span>{L('Copy message', 'نسخ الرسالة كاملة')}</span>
      </button>
      <button type="button" role="menuitem" className={item} onClick={onCopyChat}>
        <FileDown size={13} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-muted)' }} /><span>{L('Copy chat as Markdown', 'نسخ المحادثة (Markdown)')}</span>
      </button>
    </div>
  );
}

/* ───────────── Loading skeleton & jump-to-latest ───────────── */

export function LoadingSkeleton({ title }: { title?: string }) {
  const { L } = useLocalize();
  const line = 'ac-skeleton ac-skeleton--shimmer h-3 rounded';
  const turn = (widths: string[]) => (
    <div className="flex gap-3" aria-hidden="true">
      <div className="ac-skeleton size-7 shrink-0 rounded-full" />
      <div className="flex-1 space-y-2.5 pt-1">
        <div className={cn(line, 'w-1/4')} />
        {widths.map(w => <div key={w} className={cn(line, w)} />)}
      </div>
    </div>
  );
  return (
    <div className="fade-in mx-auto flex w-full max-w-[54rem] flex-col gap-8 py-6" role="status" aria-live="polite">
      <span className="sr-only">{L('Loading conversation…', 'جاري تحميل المحادثة…')}</span>
      <div className="flex justify-end" aria-hidden="true"><div className="ac-skeleton ac-skeleton--shimmer h-10 w-[34%] rounded-2xl" /></div>
      {turn(['w-full', 'w-11/12', 'w-2/3'])}
      <div className="flex justify-end" aria-hidden="true"><div className="ac-skeleton ac-skeleton--shimmer h-10 w-[22%] rounded-2xl" /></div>
      {turn(['w-5/6', 'w-3/5'])}
      {title && <p dir="auto" className="text-center text-xs" style={{ color: 'var(--ac-text-dim)' }}>{title}</p>}
    </div>
  );
}

export function JumpToLatest({ onClick }: { onClick: () => void }) {
  const { L } = useLocalize();
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
      <button type="button" onClick={onClick}
        className="ac-jump-latest pointer-events-auto flex cursor-pointer items-center gap-1.5 rounded-full border border-[var(--ac-border-glow)] bg-[var(--ac-bg-elevated)] px-3.5 py-2 text-xs font-semibold text-[var(--ac-gold)] shadow-lg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-gold)]"
        aria-label={L('Jump to the latest message', 'الانتقال إلى أحدث رسالة')}>
        <ChevronDown size={14} aria-hidden="true" />{L('Jump to latest', 'أحدث رسالة')}
      </button>
    </div>
  );
}

export function CopiedToast({ text }: { text: string }) {
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-16 z-30 flex justify-center px-4" role="status" aria-live="polite">
      <span className="animate-fadeIn flex items-center gap-1.5 rounded-full border px-3 py-1.5 text-xs font-medium shadow-lg"
        style={{ background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-success-border)', color: 'var(--ac-text)', boxShadow: 'var(--ac-shadow-lg)' }}>
        <Check size={12} aria-hidden="true" style={{ color: 'var(--ac-success)' }} />{text}
      </span>
    </div>
  );
}

// ── WelcomeScreen.tsx ──
interface WelcomeScreenProps {
  hasWorkspace: boolean;
  workingDir: string;
  connected: boolean;
  pickingFolder: boolean;
  workspacePickerButton: React.RefObject<HTMLButtonElement | null>;
  workspacePathButton: React.RefObject<HTMLButtonElement | null>;
  onPickFolder: () => void;
  onEnterFolderPath: () => void;
  needsProvider: boolean;
  onConnectProvider: () => void;
}

const pill = 'flex min-w-0 max-w-full cursor-pointer items-center gap-2 rounded-xl border px-3.5 py-2 text-xs font-medium transition-all hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-not-allowed disabled:opacity-50';
const surface = { background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)', boxShadow: 'var(--ac-surface-sheen)', color: 'var(--ac-text)' } as const;

export function WelcomeScreen(p: WelcomeScreenProps) {
  const { L } = useLocalize();
  const connectionStatusId = useId();
  const workspaceName = p.workingDir.split(/[\\/]/).filter(Boolean).pop() || p.workingDir;
  const pickDisabled = p.pickingFolder || !p.connected;
  const waiting = !p.connected
    ? L(
      'Waiting for the AlphaCode service to connect. You can still enter a folder path in Settings.',
      'بانتظار اتصال خدمة AlphaCode. يمكنك إدخال مسار المجلد من الإعدادات الآن.',
    )
    : undefined;

  return (
    <div className="ac-chat-welcome-frame">
      <div className="ac-chat-welcome">
        <div className="flex flex-col items-center gap-4 text-center">
          <BrandMark size={48} />
          <div className="min-w-0">
            <h1 className="ac-chat-welcome-title">
              {p.hasWorkspace ? L('Start a conversation', 'محادثة جديدة') : L('Open a workspace', 'افتح مساحة عمل')}
            </h1>
            <p className="text-sm text-[var(--ac-text-muted)]">
              {p.hasWorkspace
                ? L('Ask about your project or describe a change you want to make.', 'اسأل عن مشروعك أو صف التغيير الذي تريده.')
                : L('Choose a folder to start working.', 'اختر مجلداً للعمل فيه.')}
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-center gap-2.5">
          {p.hasWorkspace && p.workingDir ? (
            <button ref={p.workspacePickerButton} type="button" disabled={pickDisabled} aria-busy={p.pickingFolder} aria-describedby={waiting ? connectionStatusId : undefined} onClick={p.onPickFolder} className={pill} style={surface}
              title={waiting ?? p.workingDir}
              aria-label={L(`Workspace ${workspaceName}. Switch folder`, `مساحة العمل ${workspaceName}. تغيير المجلد`)}>
              <FolderGit2 size={14} aria-hidden="true" style={{ color: 'var(--ac-gold)' }} />
              <span className="min-w-0 truncate font-semibold" dir="auto">{workspaceName}</span>
              <span className="hidden max-w-[200px] truncate font-mono text-[11px] sm:inline" dir="ltr" style={{ color: 'var(--ac-text-dim)' }}>{p.workingDir}</span>
              <span className="rounded px-1.5 py-0.5 text-[10px] font-semibold" style={{ background: 'var(--ac-control)', color: 'var(--ac-text-muted)' }}>{L('Switch', 'تغيير')}</span>
            </button>
          ) : (
            <button ref={p.workspacePickerButton} type="button" disabled={pickDisabled} aria-busy={p.pickingFolder} aria-describedby={waiting ? connectionStatusId : undefined} onClick={p.onPickFolder} className={pill} title={waiting}
              style={{ background: 'var(--ac-gold-soft)', borderColor: 'var(--ac-border-glow)', color: 'var(--ac-gold)', fontWeight: 600 }}>
              <FolderOpen size={14} aria-hidden="true" />
              <span>{p.pickingFolder ? L('Opening folder picker…', 'جارٍ فتح منتقي المجلدات…') : L('Open project folder', 'فتح مجلد مشروع')}</span>
            </button>
          )}

          {!p.hasWorkspace && (
            <button ref={p.workspacePathButton} type="button" onClick={p.onEnterFolderPath}
              className="cursor-pointer rounded-lg px-3 py-2 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
              {L('Enter folder path', 'أدخل مسار المجلد')}
            </button>
          )}

          {p.hasWorkspace && p.needsProvider && (
            <button type="button" onClick={p.needsProvider ? p.onConnectProvider : dispatchOpenModelPicker} className={pill} style={surface}
              title={L('Connect a model provider', 'ربط مزوّد نماذج')}>
              <Cpu size={14} aria-hidden="true" style={{ color: 'var(--ac-gold)' }} />
              <span className="min-w-0 truncate font-semibold" dir="auto">{L('Connect a provider', 'ربط مزوّد')}</span>
            </button>
          )}
        </div>

        {!p.connected && waiting && (
          <p id={connectionStatusId} role="status" className="max-w-md text-center text-xs text-[var(--ac-text-muted)]">
            {waiting}
          </p>
        )}

        {p.hasWorkspace && (
          <p className="ac-chat-shortcuts flex flex-wrap items-center justify-center gap-x-3 gap-y-1.5 pt-1 text-center text-[11px] text-[var(--ac-text-dim)]">
              <span><kbd>Enter</kbd> {L('send', 'إرسال')}</span>
              <span><kbd>Shift</kbd> + <kbd>Enter</kbd> {L('new line', 'سطر جديد')}</span>
              <span><kbd>@</kbd> {L('files', 'ملفات')}</span>
              <span><kbd>/</kbd> {L('commands', 'أوامر')}</span>
          </p>
        )}
      </div>
    </div>
  );
}
