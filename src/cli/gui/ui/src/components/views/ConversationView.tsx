import React, { type ReactNode, useCallback, useDeferredValue, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { cn, copyTextToClipboard, errorMessage, formatTime } from '../../utils/helpers';
import { AlertTriangle, Archive, Box, Brain, Check, ChevronDown, ChevronRight, ChevronUp, Clock, Copy, Cpu, Download, Edit2, ExternalLink, Eye, FileDown, FileText, FolderGit2, FolderOpen, Image as ImageIcon, Loader2, Minimize2, MoreHorizontal, Paperclip, Plus, RotateCcw, Search, SlidersHorizontal, Sparkles, Star, X, XCircle } from 'lucide-react';
import { HtmlPreview, isMediaFile, WorkspaceMedia } from '../workbench/WorkspacePreview';
import { OutputView } from '../tools/OutputView';
import { OUTPUT_PAGE_SIZE } from '../../utils/outputPage';
import type { MarkdownPart } from '../../utils/markdown';
import { openExternalLink } from '../../utils/externalLinks';
import type { ChatMessage, WorkspaceArtifact } from '../../services/bridge';
import { artifactsForMessage, workspaceRelativeArtifactPath } from '../../utils/artifactShelf';
import { classifyErrorRecovery } from '../../utils/errorRecovery';
import { isLongMessage, type SentAttachment, splitUserMessage } from '../../utils/userMessage';
import { classifyReusableBinaryName, isReusableImageName } from '../../utils/attachmentFiles';
import { elapsedLabel, formatElapsed } from '../../utils/turnTiming';
import { BrandMark } from '../layout/BrandMark';
import { ToolCallsCard } from '../tools/ToolCallsCard';
import { copySessionMarkdown } from '../../utils/sessionExport';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { useDialogA11y } from '../../utils/useDialogA11y';
import { useDelayedFlag } from '../../utils/useDelayedFlag';
import { ConversationSearch, firstCodeHit, HISTORY_PAGE, historyRange, promptsForPage, searchMatchIndex } from '../../utils/conversationSearch';
import { FollowFrame, isScrollbarPointer, isUpwardReadingGesture, isUpwardReadingKey, ScrollFollower } from '../../utils/scrollFollow';
import type { ModelInfo } from '../../services/bridge';
import { bridge } from '../../services/bridge';

// ── events.ts ──
/** Window events shared with the composer and workbench. Names are part of the app's contract. */
export function dispatchPrefillPrompt(
  prompt: string,
  images?: string[],
  reusableAttachments?: SentAttachment[],
  target?: { chatId?: string | null; workingDir?: string; imageNames?: string[] },
): boolean {
  let accepted = false;
  window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', { detail: {
    prompt, focus: true, images, reusableAttachments, ...target,
    onAccepted: () => { accepted = true; },
  } }));
  return accepted;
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
  if (event.defaultPrevented) return;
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

function CodeBlockView({ lang, code, highlightQuery }: { lang: string; code: string; highlightQuery?: string }) {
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
  const hit = useMemo(() => firstCodeHit(body, highlightQuery), [body, highlightQuery]);
  const [foldedQuery, setFoldedQuery] = useState<string>();
  const revealed = expanded || Boolean(hit && hit.end > previewEnd && foldedQuery !== highlightQuery);
  const shown = collapsible && !revealed ? body.slice(0, previewEnd) : body;
  const previewing = canPreviewHtml && showHtml;
  const label = lang || 'code';

  return (
    <div className="my-3 overflow-hidden rounded-xl text-xs" dir="ltr" style={{ background: 'var(--ac-bg-code)', border: '1px solid var(--ac-border)' }}>
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-x-2 gap-y-1 px-3 py-1" style={{ borderBottom: '1px solid var(--ac-border-subtle)', background: 'var(--ac-control)' }}>
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate font-mono text-[11px] font-medium" style={{ color: 'var(--ac-text-muted)' }}>{label}</span>
          {lineCount > 1 && (
            <span className="font-mono text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
              {lineCount} {L('lines', 'سطر')}
            </span>
          )}
        </div>

        <div className="flex min-w-0 flex-wrap items-center justify-end gap-0.5">
          {!paged && !previewing && (
            <button type="button" aria-pressed={wrap} onClick={() => setWrap(v => !v)} className={`${headerButton} ac-code-action`}
              title={wrap ? L('Turn off line wrapping', 'إيقاف التفاف الأسطر') : L('Wrap long lines', 'لف الأسطر الطويلة')}>
              {wrap ? L('No wrap', 'بلا التفاف') : L('Wrap', 'التفاف')}
            </button>
          )}
          {canPreviewHtml && (
            <button type="button" aria-pressed={showHtml} onClick={() => setShowHtml(v => !v)} className={`${headerButton} ac-code-action`}
              title={showHtml ? L('Show the HTML source', 'عرض شيفرة HTML') : L('Preview the HTML as a page', 'عرض الشيفرة كصفحة')}>
              {showHtml ? L('Show source', 'عرض المصدر') : L('Preview HTML', 'معاينة HTML')}
            </button>
          )}
          <button type="button" onClick={() => void copy(code)} className={`${headerButton} ac-code-action`}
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
            <code style={{ fontWeight: 400 }}>{hit && hit.end <= shown.length ? (
              <>{shown.slice(0, hit.start)}<mark className="ac-search-mark">{shown.slice(hit.start, hit.end)}</mark>{shown.slice(hit.end)}</>
            ) : shown}</code>
          </pre>
          {collapsible && (
            <button
              type="button"
              onClick={() => {
                setFoldedQuery(revealed ? highlightQuery : undefined);
                setExpanded(!revealed);
              }}
              aria-expanded={revealed}
              className="ac-code-action flex w-full cursor-pointer items-center justify-center gap-1 border-t py-2 text-[11px] hover:bg-[var(--ac-control)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
              style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)' }}
            >
              {revealed ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
              {revealed ? L('Show less', 'عرض أقل') : L(`Show all ${lineCount} lines`, `عرض كل ${lineCount} سطر`)}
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

// Stable empty identities: a fresh []/Map per render would defeat the
// React.memo on every bubble that has no delivered files or search hits.
const EMPTY_MATCH_IDS: string[] = [];
const EMPTY_DELIVERED_FILES: WorkspaceArtifact[] = [];
const EMPTY_DELIVERED_FILES_BY_MESSAGE = new Map<string, WorkspaceArtifact[]>();

// Matching delivered files to a message scans the message text against
// every artifact path. Message objects are immutable replacements (an
// unchanged row keeps its identity across streamed tokens), so cache the
// result per message object; it is recomputed only when the delivered
// set itself changes. Weak keys let retired messages be collected.
const deliveredFilesCache = new WeakMap<
  ChatMessage,
  { deliveredFiles: WorkspaceArtifact[]; matching: WorkspaceArtifact[] }
>();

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

type MarkdownModule = typeof import('../../utils/markdown');

// The parser/sanitizer chunk is loaded once for the whole transcript and
// cached at module level. Bubbles that mount after it arrives initialize
// from the cache and render formatted HTML on their first paint; before
// this, every bubble (and every streamed token, via MarkdownHtml's effect)
// cycled through a plain-text/placeholder paint while its own dynamic
// import resolved. `undefined` = not loaded yet, `null` = load failed.
let cachedMarkdownModule: MarkdownModule | null | undefined;
let markdownModulePromise: Promise<MarkdownModule | null> | null = null;

function loadMarkdownModule(): Promise<MarkdownModule | null> {
  if (cachedMarkdownModule !== undefined) return Promise.resolve(cachedMarkdownModule);
  markdownModulePromise ??= import('../../utils/markdown')
    .then(module => { cachedMarkdownModule = module; return module; })
    .catch(() => { cachedMarkdownModule = null; return null; });
  return markdownModulePromise;
}

function useMarkdownModule(): MarkdownModule | null | undefined {
  const [module, setModule] = useState<MarkdownModule | null | undefined>(() => cachedMarkdownModule);
  useEffect(() => {
    if (module !== undefined) return;
    // The chunk may have landed between this bubble's first render and its
    // effect; adopt the cache instead of waiting for a promise that has
    // already resolved.
    if (cachedMarkdownModule !== undefined) { setModule(cachedMarkdownModule); return; }
    let current = true;
    void loadMarkdownModule().then(loaded => { if (current) setModule(loaded); });
    return () => { current = false; };
  }, [module]);
  return module;
}

const MarkdownHtml = React.memo(function MarkdownHtml({ html, highlightQuery }: { html: string; highlightQuery?: string }) {
  const { L } = useLocalize();
  const markdown = useMarkdownModule();
  // Once the sanitizer is loaded it runs synchronously during render, so a
  // streamed token never blanks the bubble back to the placeholder.
  const safe = useMemo(
    () => (markdown ? markdown.sanitizeMarkdown(html, highlightQuery) : null),
    [markdown, html, highlightQuery],
  );
  const fallback = useMemo(() => {
    if (markdown !== null) return null;
    try { return new DOMParser().parseFromString(html, 'text/html').body.textContent || html; }
    catch { return html; } // Keep the literal markup as a last resort.
  }, [markdown, html]);
  // Keep the previous safe HTML on screen while the module is unavailable
  // rather than blanking a bubble that has already painted formatted text.
  const previousSafe = useRef<string | null>(null);
  if (safe !== null) previousSafe.current = safe;
  const shownSafe = safe ?? previousSafe.current;
  if (fallback !== null) {
    return (
      <div dir="auto">
        <p role="alert" className="my-1 text-xs text-[var(--ac-warning)]">{L('Formatted rendering is unavailable; showing the message as plain text.', 'تعذر عرض التنسيق؛ تُعرض الرسالة كنص عادي.')}</p>
        <pre className="my-2 whitespace-pre-wrap break-words font-[inherit] text-[inherit]">{fallback}</pre>
      </div>
    );
  }
  if (shownSafe === null) {
    return <p data-markdown-pending aria-hidden="true" className="my-2 text-xs text-[var(--ac-text-dim)]">{L('Rendering formatted message…', 'جارٍ تنسيق الرسالة…')}</p>;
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
      className="ac-markdown-prose"
      dangerouslySetInnerHTML={{ __html: shownSafe }}
    />
  );
});

function MarkdownParts({ parts, highlightQuery }: { parts: MarkdownPart[]; highlightQuery?: string }) {
  return (
    <>
      {parts.map((part, index) => {
        switch (part.kind) {
          case 'code':
            return <CodeBlock key={index} lang={part.language} code={part.code} highlightQuery={highlightQuery} />;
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
  const parser = useMarkdownModule();
  const parts = useMemo(() => parser?.parseMarkdownParts(content), [content, parser]);
  return (
    <div className="ac-markdown min-w-0 w-full" data-markdown-pending={parser === undefined || undefined}>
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
function RecoveryButton({ onClick, icon, children, primary, muted, disabled, busy }: {
  onClick: () => void; icon: ReactNode; children: ReactNode; primary?: boolean; muted?: boolean; disabled?: boolean; busy?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      aria-busy={busy || undefined}
      className="inline-flex min-h-11 cursor-pointer items-center gap-1.5 rounded-lg border px-3 py-2 text-xs font-medium transition-all hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-wait disabled:opacity-70"
      style={primary
        ? { background: 'var(--ac-gold)', borderColor: 'transparent', color: 'var(--ac-gold-text)', fontWeight: 600 }
        : { background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-border)', color: muted ? 'var(--ac-text-muted)' : 'var(--ac-text)' }}
    >
      {icon}
      <span>{children}</span>
    </button>
  );
}

export function ErrorAlertCard({ rawContent, retryPrompt, onOpenProviderSettings, onCompactContext, contextCompacting = false, onPickWorkspace }: {
  rawContent: string;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
  onCompactContext?: () => void;
  contextCompacting?: boolean;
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
          className="inline-flex min-h-11 shrink-0 cursor-pointer items-center gap-1.5 rounded-md px-2 text-[11px] font-medium transition hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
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
              <RecoveryButton disabled={contextCompacting} busy={contextCompacting} onClick={onCompactContext}
                icon={contextCompacting
                  ? <Loader2 size={12} aria-hidden="true" className="animate-spin" style={gold} />
                  : <Minimize2 size={12} aria-hidden="true" style={gold} />}>
                <span aria-live="polite">{contextCompacting ? L('Compacting…', 'جارٍ ضغط السياق…') : L('Compact context', 'ضغط السياق')}</span>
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

const SENT_ATTACHMENT_PREVIEW_CHARS = 48 * 1024;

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
        className="mt-2 flex min-h-11 cursor-pointer items-center gap-1 rounded-lg px-2 text-[11px] font-medium hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
        style={{ color: 'var(--ac-text-muted)' }}
      >
        {expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
        {expanded ? L('Show less', 'عرض أقل') : L('Show more', 'عرض المزيد')}
      </button>
    </>
  );
}

/** Files attached to a sent message, as compact chips; a text file opens to show what was sent. */
export function SentAttachments({ files, workingDir, onOpenArtifact }: {
  files: SentAttachment[];
  workingDir?: string;
  onOpenArtifact?: (path: string, workingDir: string) => void;
}) {
  const { L, isAr } = useLocalize();
  const { copied, failed, copy } = useCopyFeedback();
  const [open, setOpen] = useState<number | null>(null);
  const [showFullText, setShowFullText] = useState(false);
  const [downloadStarted, setDownloadStarted] = useState<number | null>(null);
  const [downloadFailed, setDownloadFailed] = useState<number | null>(null);
  const downloadTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(downloadTimer.current), []);
  const previewId = useId();
  const opened = open !== null ? files[open] : null;
  const hasLargeText = Boolean(opened?.text && opened.text.length > SENT_ATTACHMENT_PREVIEW_CHARS);
  const truncated = hasLargeText && !showFullText;
  const visibleText = opened?.text === undefined ? undefined
    : truncated ? `${opened.text.slice(0, SENT_ATTACHMENT_PREVIEW_CHARS)}\n\n…` : opened.text;

  return (
    <div className="ac-sent-attachments flex w-full max-w-full flex-col items-end gap-1.5">
      <div className="flex flex-wrap justify-end gap-1.5">
        {files.map((file, index) => {
          const inspectable = file.kind === 'text' && file.text !== undefined;
          const openable = (file.kind === 'document' || file.kind === 'cad') && Boolean(file.path && onOpenArtifact && workingDir);
          const reusableBinary = openable && (file.kind === 'document' || file.kind === 'cad') &&
            Number.isSafeInteger(file.bytes) && (file.bytes ?? 0) > 0 && (file.bytes ?? 0) <= 64 * 1024 * 1024;
          const preservedArchive = file.kind === 'document' && /\.(?:zip|tar|gz|tgz|7z|rar|bz2|xz|zst)$/i.test(file.name);
          const archiveOrigin = file.archiveSource
            ? L(`, extracted from ${file.archiveSource}`, `، مستخرج من ${file.archiveSource}`)
            : '';
          const opensWithDefaultApp = file.kind === 'cad' || preservedArchive;
          const archiveExtension = /\.(tar\.(?:gz|bz2|xz|zst))$/i.exec(file.name)?.[1].toUpperCase()
            ?? file.name.split(/[\\/]/).pop()?.split('.').pop()?.toUpperCase();
          const archiveBundleCount = file.kind === 'text' && file.archiveSource
            ? /\((\d+) files?\)\.txt$/i.exec(file.name)?.[1]
            : undefined;
          const localizedBundleCount = archiveBundleCount
            ? Number(archiveBundleCount).toLocaleString(isAr ? 'ar' : 'en')
            : undefined;
          const omittedCount = file.archiveOmitted?.toLocaleString(isAr ? 'ar' : 'en');
          const meta = file.kind === 'text'
            ? archiveBundleCount
              ? isAr
                ? `أرشيف · ${localizedBundleCount} ${archiveBundleCount === '1' ? 'ملف' : 'ملفات'}`
                : `Archive · ${localizedBundleCount} ${archiveBundleCount === '1' ? 'file' : 'files'}`
              : `${file.lines ?? 0} ${isAr ? 'سطر' : file.lines === 1 ? 'line' : 'lines'}`
            : file.kind === 'cad' ? (file.bytes ? formatBytes(file.bytes) : 'CAD')
              : file.kind === 'document' ? `${preservedArchive ? `${archiveExtension} ${L('archive', 'أرشيف')}` : L('document', 'مستند')}${file.bytes ? ` · ${formatBytes(file.bytes)}` : ''}`
                : L('image', 'صورة');
          const Icon = file.kind === 'image' ? ImageIcon : file.kind === 'cad' ? Box : preservedArchive || archiveBundleCount ? Archive : file.kind === 'document' ? FileDown : FileText;
          const chipClass = 'flex max-w-[16rem] items-center gap-2 rounded-lg border px-2.5 py-1.5 text-start text-xs';
          const chipStyle = { borderColor: 'var(--ac-border)', background: 'var(--ac-bg-user-msg)', color: 'var(--ac-text)' };
          const chipContent = <>
            <Icon size={14} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-dim)' }} />
            <span className="flex min-w-0 flex-col">
              <span className="whitespace-normal break-words font-medium leading-snug" dir="auto">{file.name}</span>
              {file.archiveSource && (
                <span className="whitespace-normal break-words text-[10px] leading-snug text-[var(--ac-info)]" dir="auto" title={isAr ? `مستخرج من ${file.archiveSource}` : `Extracted from ${file.archiveSource}`}>
                  {isAr ? `من ${file.archiveSource}` : `From ${file.archiveSource}`}
                </span>
              )}
              {file.archiveOmitted ? (
                <span className="whitespace-normal break-words text-[10px] leading-snug text-[var(--ac-warning)]" dir="auto">
                  {preservedArchive
                    ? isAr ? `الأرشيف الأصلي مرفق · ${omittedCount} ملفات غير ظاهرة في معاينة النص` : `Original archive attached · ${omittedCount} files not shown in the text preview`
                    : isAr ? `${omittedCount} ملفات من الأرشيف غير ظاهرة هنا · تحقق من إرفاق مصدر الأرشيف الموضح أعلاه` : `${omittedCount} archive files are not shown here · check whether the archive source shown above was attached`}
                </span>
              ) : null}
            </span>
            <span className="shrink-0 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-dim)' }}>{meta}</span>
            {inspectable && <Eye size={13} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-dim)' }} />}
            {openable && <ExternalLink size={13} aria-hidden="true" className="shrink-0" style={{ color: 'var(--ac-text-dim)' }} />}
          </>;
          return inspectable ? (
            <button
              key={`${file.name}-${index}`}
              type="button"
              aria-expanded={open === index}
              aria-controls={open === index ? previewId : undefined}
              onClick={() => {
                setShowFullText(false);
                setOpen(prev => (prev === index ? null : index));
              }}
              className={`${chipClass} cursor-pointer hover:bg-[var(--ac-control)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]`}
              style={chipStyle}
              title={L(`View ${file.name}`, `عرض ${file.name}`)}
            >
              {chipContent}
            </button>
          ) : openable ? (
            <div key={`${file.name}-${index}`} className="flex min-w-0 flex-wrap items-center justify-end gap-1">
              <button
                type="button"
                onClick={() => onOpenArtifact?.(file.path!, workingDir!)}
                className={`${chipClass} cursor-pointer hover:bg-[var(--ac-control)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]`}
                style={chipStyle}
                title={opensWithDefaultApp
                  ? L(`Open ${preservedArchive ? 'archive' : 'CAD file'} ${file.name} in the default app${archiveOrigin}`, `فتح ${preservedArchive ? 'الأرشيف' : 'ملف CAD'} ${file.name} في التطبيق الافتراضي${archiveOrigin}`)
                  : L(`Open ${file.name}${archiveOrigin}`, `فتح ${file.name}${archiveOrigin}`)}
                aria-label={opensWithDefaultApp
                  ? L(`Open uploaded ${preservedArchive ? 'archive' : 'CAD file'} ${file.name} in the default app${archiveOrigin}`, `فتح ${preservedArchive ? 'الأرشيف' : 'ملف CAD'} المرفوع ${file.name} في التطبيق الافتراضي${archiveOrigin}`)
                  : L(`Open uploaded file ${file.name}${archiveOrigin}`, `فتح الملف المرفوع ${file.name}${archiveOrigin}`)}
              >
                {chipContent}
              </button>
              {file.path && workingDir && <SentBinaryDownloadButton file={file} workingDir={workingDir} />}
              {reusableBinary && (
                <button type="button" onClick={() => dispatchPrefillPrompt('', undefined, [file])}
                  aria-label={L(`Attach ${file.name} again${archiveOrigin}`, `إرفاق ${file.name} مجددًا${archiveOrigin}`)}
                  title={L('Attach this file again', 'إرفاق هذا الملف مجددًا')}
                  className="inline-flex size-11 shrink-0 items-center justify-center rounded-md text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-gold)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                  <Paperclip size={14} aria-hidden="true" />
                </button>
              )}
            </div>
          ) : (
            <span key={`${file.name}-${index}`} className={chipClass} style={chipStyle} title={file.name}>
              {chipContent}
            </span>
          );
        })}
      </div>
      {visibleText !== undefined && (
        <div className="w-full min-w-0">
          {truncated && (
            <p role="note" className="mb-1 text-[11px] leading-snug text-[var(--ac-text-muted)]">
              {L('Showing a shortened preview; the full attachment was sent.', 'تُعرض معاينة مختصرة؛ تم إرسال المرفق كاملًا.')}
            </p>
          )}
          <pre
            id={previewId}
            dir="ltr"
            tabIndex={0}
            aria-label={opened?.name}
            className="max-h-64 w-full select-text overflow-auto whitespace-pre-wrap rounded-lg border p-3 font-mono text-xs leading-relaxed"
            style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-code)', color: 'var(--ac-text)', fontFamily: 'var(--ac-font-code)' }}
          >
            {visibleText}
          </pre>
          {hasLargeText && (
            <button type="button" onClick={() => setShowFullText(value => !value)} aria-controls={previewId} aria-expanded={showFullText}
              className="mt-1 inline-flex min-h-11 items-center rounded-md px-3 text-xs font-medium text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
              {showFullText ? L('Show preview only', 'عرض المعاينة فقط') : L('Load full attachment', 'تحميل المرفق كاملًا')}
            </button>
          )}
          {opened?.kind === 'text' && opened.text !== undefined && (
            <>
              <button type="button" onClick={() => {
                window.clearTimeout(downloadTimer.current);
                setDownloadFailed(null);
                let url: string | undefined;
                let anchor: HTMLAnchorElement | undefined;
                try {
                  const blob = new Blob([opened.text!], { type: 'text/plain;charset=utf-8' });
                  url = URL.createObjectURL(blob);
                  anchor = document.createElement('a');
                  anchor.href = url;
                  anchor.download = opened.name.split(/[\\/]/).pop() || 'attachment.txt';
                  anchor.hidden = true;
                  document.body.append(anchor);
                  anchor.click();
                  anchor.remove();
                  anchor = undefined;
                  const downloadUrl = url;
                  window.setTimeout(() => URL.revokeObjectURL(downloadUrl), 30_000);
                  url = undefined;
                  if (open === null) return;
                  setDownloadStarted(open);
                  downloadTimer.current = window.setTimeout(() => setDownloadStarted(null), 2400);
                } catch {
                  anchor?.remove();
                  if (url) URL.revokeObjectURL(url);
                  setDownloadStarted(null);
                  if (open !== null) setDownloadFailed(open);
                }
              }}
                aria-label={downloadFailed === open
                  ? L(`Download failed for ${opened.name}; retry`, `فشل تنزيل ${opened.name}؛ أعد المحاولة`)
                  : L(`Download ${opened.name}`, `تنزيل ${opened.name}`)}
                className={`mt-1 inline-flex min-h-11 items-center gap-1 rounded-md px-3 text-xs font-medium hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] ${downloadFailed === open ? 'text-[var(--ac-danger)]' : 'text-[var(--ac-gold)]'}`}>
                {downloadStarted === open ? <Check size={13} aria-hidden="true" />
                  : downloadFailed === open ? <AlertTriangle size={13} aria-hidden="true" />
                    : <Download size={13} aria-hidden="true" />}
                {downloadStarted === open ? L('Download started', 'بدأ التنزيل')
                  : downloadFailed === open ? L('Retry download', 'إعادة التنزيل')
                    : L('Download file', 'تنزيل الملف')}
              </button>
              <button type="button" onClick={() => void copy(opened.text!)}
                aria-label={failed
                  ? L(`Could not copy ${opened.name}`, `تعذر نسخ ${opened.name}`)
                  : copied ? L(`Copied ${opened.name}`, `تم نسخ ${opened.name}`)
                    : L(`Copy contents of ${opened.name}`, `نسخ محتوى ${opened.name}`)}
                className={`mt-1 inline-flex min-h-11 items-center gap-1 rounded-md px-3 text-xs font-medium hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] ${failed ? 'text-[var(--ac-danger)]' : 'text-[var(--ac-gold)]'}`}>
                {failed ? <AlertTriangle size={13} aria-hidden="true" />
                  : copied ? <Check size={13} aria-hidden="true" />
                    : <Copy size={13} aria-hidden="true" />}
                {failed ? L('Copy failed', 'تعذر النسخ') : copied ? L('Copied', 'تم النسخ') : L('Copy contents', 'نسخ المحتوى')}
              </button>
              <button type="button"
                onClick={() => dispatchPrefillPrompt('', undefined, [{ kind: 'text', name: opened.name, text: opened.text!, archiveSource: opened.archiveSource }])}
                className="mt-1 ms-1 inline-flex min-h-11 items-center rounded-md px-3 text-xs font-medium text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                {L('Attach this file again', 'إرفاق هذا الملف مجددًا')}
              </button>
              <span className="sr-only" role={downloadFailed === open ? 'alert' : 'status'} aria-live="polite">
                {downloadStarted === open ? L('Download started. Check your downloads.', 'بدأ التنزيل. تحقق من التنزيلات.')
                  : downloadFailed === open ? L('Could not start the download. Try again.', 'تعذر بدء التنزيل. حاول مرة أخرى.')
                    : ''}
              </span>
              <span className="sr-only" role={failed ? 'alert' : 'status'} aria-live="polite">
                {copied ? L('Attachment contents copied.', 'تم نسخ محتوى المرفق.')
                  : failed ? L('Could not copy the attachment contents.', 'تعذر نسخ محتوى المرفق.') : ''}
              </span>
            </>
          )}
        </div>
      )}
    </div>
  );
}

function SentBinaryDownloadButton({ file, workingDir }: { file: SentAttachment; workingDir: string }) {
  const { L, isAr } = useLocalize();
  const [status, setStatus] = useState<'idle' | 'loading' | 'complete' | 'failed'>('idle');
  const [error, setError] = useState('');
  const [progress, setProgress] = useState<{ received: number; total: number } | null>(null);
  const request = useRef<AbortController | null>(null);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => {
    request.current?.abort();
    window.clearTimeout(timer.current);
  }, []);

  const download = async () => {
    if (!file.path || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    window.clearTimeout(timer.current);
    setError('');
    setProgress({ received: 0, total: 0 });
    setStatus('loading');
    let url: string | undefined;
    let anchor: HTMLAnchorElement | undefined;
    try {
      const blob = await bridge.downloadWorkspaceFile(file.path, workingDir, controller.signal,
        (received, total) => setProgress({ received, total }));
      if (controller.signal.aborted) return;
      url = URL.createObjectURL(blob);
      anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = file.name.split(/[\\/]/).pop() || 'attachment';
      anchor.hidden = true;
      document.body.append(anchor);
      anchor.click();
      anchor.remove();
      anchor = undefined;
      const downloadUrl = url;
      window.setTimeout(() => URL.revokeObjectURL(downloadUrl), 30_000);
      url = undefined;
      setProgress(null);
      setStatus('complete');
      timer.current = window.setTimeout(() => setStatus('idle'), 2400);
    } catch (cause) {
      anchor?.remove();
      if (url) URL.revokeObjectURL(url);
      if (!controller.signal.aborted) {
        setProgress(null);
        setError(errorMessage(cause, L('Could not download this attachment. Try again.', 'تعذر تنزيل هذا المرفق. حاول مرة أخرى.')));
        setStatus('failed');
      }
    } finally {
      if (request.current === controller) request.current = null;
    }
  };

  const cancel = () => {
    const controller = request.current;
    if (!controller) return;
    request.current = null;
    controller.abort();
    window.clearTimeout(timer.current);
    setError('');
    setProgress(null);
    setStatus('idle');
  };
  const percent = progress?.total ? Math.min(100, Math.floor(progress.received / progress.total * 100)) : 0;
  const localizedPercent = percent.toLocaleString(isAr ? 'ar' : 'en');
  const label = status === 'loading' ? L(`Cancel download of ${file.name}`, `إلغاء تنزيل ${file.name}`)
    : status === 'failed' ? L(`Could not download ${file.name}; retry`, `تعذر تنزيل ${file.name}؛ أعد المحاولة`)
      : status === 'complete' ? L('Dismiss download status', 'إغلاق حالة التنزيل')
        : L(`Download ${file.name}`, `تنزيل ${file.name}`);
  return (
    <span className="flex min-w-0 flex-col items-center">
      <button type="button" onClick={() => {
        if (status === 'loading') cancel();
        else if (status === 'complete') { window.clearTimeout(timer.current); setStatus('idle'); }
        else void download();
      }}
        aria-label={label} title={status === 'failed' ? error : label}
        className={`inline-flex size-11 shrink-0 items-center justify-center rounded-md hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] ${status === 'failed' ? 'text-[var(--ac-danger)]' : status === 'complete' ? 'text-[var(--ac-success)]' : 'text-[var(--ac-text-dim)]'}`}>
        {status === 'loading' ? <X size={14} aria-hidden="true" />
          : status === 'complete' ? <Check size={14} aria-hidden="true" />
            : status === 'failed' ? <RotateCcw size={14} aria-hidden="true" />
              : <Download size={14} aria-hidden="true" />}
      </button>
      {status === 'loading' && progress?.total ? (
        <span className="flex w-20 flex-col items-center gap-0.5" dir="auto">
          <span className="text-[9px] leading-tight text-[var(--ac-text-dim)]">{L(`Downloading ${localizedPercent}%`, `جارٍ التنزيل ${localizedPercent}٪`)}</span>
          <span role="progressbar" aria-label={L(`Download progress for ${file.name}`, `تقدم تنزيل ${file.name}`)}
            aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}
            aria-valuetext={isAr ? `${localizedPercent}٪` : `${localizedPercent}%`}
            className="block h-1 w-full overflow-hidden rounded-full bg-[var(--ac-control)]">
            <span aria-hidden="true" className="block h-full rounded-full bg-[var(--ac-gold)]" style={{ width: `${percent}%` }} />
          </span>
        </span>
      ) : status !== 'idle' && <span className={`max-w-24 text-center text-[9px] leading-tight ${status === 'failed' ? 'text-[var(--ac-danger)]' : 'text-[var(--ac-text-dim)]'}`} role={status === 'failed' ? 'alert' : 'status'}>
        {status === 'loading' ? L('Preparing…', 'جارٍ التجهيز…')
          : status === 'complete' ? L('Download started', 'بدأ التنزيل') : error}
      </span>}
    </span>
  );
}

// ── MessageBubble.tsx ──
const DATA_IMAGE = /^data:image\/(png|jpeg|webp|gif|avif);base64,/i;
const WARNING = '\u26a0\ufe0f';

export interface MessageBubbleProps {
  message: ChatMessage;
  chatId?: string;
  canAttachImages: boolean;
  workingDir: string;
  deliveredFiles?: WorkspaceArtifact[];
  onOpenArtifact?: (path: string, workingDir: string) => void;
  onRevealArtifact?: (path: string, workingDir: string) => void;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
  onCompactContext?: () => void;
  contextCompacting?: boolean;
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
  const [selectedImage, setSelectedImage] = useState<{ src: string; alt: string } | null>(null);
  const closeImage = useCallback(() => setSelectedImage(null), []);
  const dialogRef = useDialogA11y(closeImage);
  if (!images.length) return null;
  return (
    <>
      <div className="mt-1 flex flex-wrap gap-2">
        {images.map((src, index) => {
          if (DATA_IMAGE.test(src)) {
            const alt = guideRect && index === 0
              ? L('Desktop screenshot with the requested control highlighted', 'لقطة لسطح المكتب مع إبراز العنصر المطلوب')
              : L(`Image ${index + 1}`, `صورة ${index + 1}`);
            return (
              <button key={index} type="button" onClick={() => setSelectedImage({ src, alt })}
                aria-label={L(`View full-size ${alt}`, `عرض ${alt} بالحجم الكامل`)}
                title={L(`View full-size ${alt}`, `عرض ${alt} بالحجم الكامل`)}
                className="relative inline-flex max-w-full cursor-zoom-in rounded-xl focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                <img src={src} loading="lazy" decoding="async" alt={alt}
                  className="max-h-80 w-auto max-w-full rounded-xl border border-[var(--ac-border)] object-contain" />
                {guideRect && index === 0 && <svg viewBox="0 0 1000 1000" preserveAspectRatio="none"
                  className="pointer-events-none absolute inset-0 h-full w-full overflow-visible" aria-hidden="true">
                  <rect x={guideRect.x} y={guideRect.y} width={guideRect.width} height={guideRect.height}
                    rx="12" fill="rgba(250, 204, 21, 0.2)" stroke="#facc15" strokeWidth="5" />
                  <circle cx={guideRect.x + guideRect.width / 2} cy={guideRect.y + guideRect.height / 2}
                    r="12" fill="#facc15" stroke="#111827" strokeWidth="4" />
                </svg>}
              </button>
            );
          }
          if (workingDir && isMediaFile(src) && !/^\w+:\/\//.test(src)) {
            return (
              <div key={index} className="w-full overflow-hidden rounded-xl border border-[var(--ac-border)]">
                <WorkspaceMedia path={src} workingDir={workingDir} />
              </div>
            );
          }
          return null;
        })}
      </div>
      {selectedImage && (
        <div className="ac-backdrop fixed inset-0 z-[100] grid place-items-center p-3 sm:p-6"
          onClick={event => { if (event.target === event.currentTarget) closeImage(); }}>
          <div ref={dialogRef} role="dialog" aria-modal="true" aria-label={selectedImage.alt} tabIndex={-1}
            className="ac-dialog relative flex max-h-full max-w-full flex-col items-center gap-3 overflow-hidden p-3 sm:p-4">
            <div className="flex w-full min-w-0 items-center justify-between gap-3">
              <span className="min-w-0 truncate text-sm font-medium" dir="auto">{selectedImage.alt}</span>
              <button type="button" onClick={closeImage}
                aria-label={L('Close image preview', 'إغلاق معاينة الصورة')}
                className="ac-mbtn ac-mbtn--icon shrink-0">
                <X size={16} aria-hidden="true" />
              </button>
            </div>
            <img src={selectedImage.src} alt={selectedImage.alt} decoding="async"
              className="max-h-[calc(100dvh-6rem)] max-w-full rounded-lg object-contain" />
          </div>
        </div>
      )}
    </>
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
      role="group"
      aria-label={isUser ? L('User message actions', 'إجراءات رسالة المستخدم') : L('Assistant message actions', 'إجراءات رد المساعد')}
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
          aria-label={L('Edit your message', 'تعديل رسالتك')}>
          <Edit2 size={12} aria-hidden="true" /><span>{L('Edit', 'تعديل')}</span>
        </button>
      )}
      {cleanContent.trim() && (
        <button type="button" className={btn} onClick={() => void copy(cleanContent)}
          style={failed ? { color: 'var(--ac-danger)' } : undefined}
          title={failed
            ? isUser ? L('Could not copy your message to the clipboard', 'تعذر نسخ رسالتك إلى الحافظة') : L('Could not copy the assistant response to the clipboard', 'تعذر نسخ رد المساعد إلى الحافظة')
            : isUser ? L('Copy your message', 'نسخ رسالتك') : L('Copy assistant response', 'نسخ رد المساعد')}
          aria-label={isUser ? L('Copy your message', 'نسخ رسالتك') : L('Copy assistant response', 'نسخ رد المساعد')}>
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

function DeliveredArtifactCard({ file, chatId, canAttachImages, onOpen, onReveal }: {
  file: WorkspaceArtifact;
  chatId?: string;
  canAttachImages: boolean;
  onOpen?: (path: string, workingDir: string) => void | Promise<void>;
  onReveal?: (path: string, workingDir: string) => void | Promise<void>;
}) {
  const { L, isAr } = useLocalize();
  const { copied, failed, copy } = useCopyFeedback();
  const [downloadStatus, setDownloadStatus] = useState<'idle' | 'loading' | 'complete' | 'failed'>('idle');
  const [downloadError, setDownloadError] = useState('');
  const [attachStatus, setAttachStatus] = useState<'idle' | 'loading' | 'complete' | 'failed'>('idle');
  const [attachError, setAttachError] = useState('');
  const attachTimer = useRef<number | undefined>(undefined);
  const attachRequest = useRef<AbortController | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<{ received: number; total: number } | null>(null);
  const downloadRequest = useRef<AbortController | null>(null);
  const downloadTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => {
    downloadRequest.current?.abort();
    window.clearTimeout(downloadTimer.current);
    window.clearTimeout(attachTimer.current);
    attachRequest.current?.abort();
  }, []);
  useEffect(() => () => {
    attachRequest.current?.abort();
  }, [chatId, file.path, file.workingDir]);
  const [actionStatus, setActionStatus] = useState<'idle' | 'opening' | 'opened' | 'open-failed' | 'revealing' | 'revealed' | 'reveal-failed'>('idle');
  const actionTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(actionTimer.current), []);
  const displayPath = workspaceRelativeArtifactPath(file.path, file.workingDir) || file.path.split(/[\\/]/).pop() || file.path;
  const downloadPercent = downloadProgress?.total
    ? Math.min(100, Math.floor(downloadProgress.received / downloadProgress.total * 100)) : 0;
  const localizedDownloadPercent = downloadPercent.toLocaleString(isAr ? 'ar' : 'en');
  const normalizedArtifactPath = file.path.toLowerCase();
  const extension = /\.(tar\.(?:gz|bz2|xz|zst))$/i.exec(normalizedArtifactPath)?.[1].toUpperCase()
    ?? file.path.split(/[\\/]/).pop()?.split('.').pop()?.toUpperCase();
  const isArchive = /\.(?:zip|gz|tgz|tar|7z|rar|bz2|xz|zst)$/i.test(file.path);
  const reusableKind = classifyReusableBinaryName(file.path);
  const reusableImage = isReusableImageName(file.path);
  const isCad = reusableKind === 'cad';
  const hasAttachAction = reusableKind !== null || reusableImage;
  const canAttach = reusableKind !== null || (reusableImage && canAttachImages);
  const ArtifactIcon = isArchive ? Archive : isCad ? Box : file.kind === 'image' ? ImageIcon : file.kind === 'report' ? FileText : FileDown;
  const fileType = isArchive ? `${extension ? `${extension} ` : ''}${L('archive', 'أرشيف')}`
    : isCad ? `${extension ? `${extension} ` : ''}${L('CAD file', 'ملف CAD')}`
      : file.kind === 'image' ? `${extension ? `${extension} ` : ''}${L('image', 'صورة')}`
        : file.kind === 'report' ? `${extension ? `${extension} ` : ''}${L('report', 'تقرير')}`
          : extension ? `${extension} ${L('file', 'ملف')}` : L('File', 'ملف');
  const opensWithDefaultApp = isArchive || /\.(?:dxf|ifc|stl|obj|svg|docx?|docm|dotx|dotm|xlsx?|xlsm|xltx|xltm|pptx?|pptm|potx|potm|ppsx|ppsm|odt|ods|odp)$/i.test(file.path);
  const absolutePath = /^[a-z]:[\\/]/i.test(file.path) || /^\\\\/.test(file.path) || file.path.startsWith('/')
    ? file.path
    : `${file.workingDir.replace(/[\\/]+$/, '')}${file.workingDir.includes('\\') ? '\\' : '/'}${file.path}`;
  const runAction = async (kind: 'open' | 'reveal') => {
    const action = kind === 'open' ? onOpen : onReveal;
    if (!action) return;
    window.clearTimeout(actionTimer.current);
    setActionStatus(kind === 'open' ? 'opening' : 'revealing');
    try {
      await action(file.path, file.workingDir);
      setActionStatus(kind === 'open' ? 'opened' : 'revealed');
    } catch {
      setActionStatus(kind === 'open' ? 'open-failed' : 'reveal-failed');
    }
    actionTimer.current = window.setTimeout(() => setActionStatus('idle'), 2400);
  };
  const attachFile = async () => {
    if (attachRequest.current || !canAttach) return;
    const controller = new AbortController();
    attachRequest.current = controller;
    setAttachStatus('loading');
    setAttachError('');
    try {
      const bytes = await bridge.workspaceFileSize(file.path, file.workingDir, controller.signal);
      if (controller.signal.aborted) return;
      if (reusableImage) {
        if (bytes > 4 * 1024 * 1024) throw new Error(L('Images must be 4 MiB or smaller to attach in chat.', 'يجب ألا يتجاوز حجم الصور ٤ ميبيبايت لإرفاقها في المحادثة.'));
        const blob = await bridge.previewMedia(file.path, file.workingDir, controller.signal, file.chatId ?? chatId ?? null);
        if (controller.signal.aborted) return;
        if (!['image/png', 'image/jpeg', 'image/webp'].includes(blob.type) || blob.size > 4 * 1024 * 1024) {
          throw new Error(L('This image format or size is not supported in chat.', 'تنسيق هذه الصورة أو حجمها غير مدعوم في المحادثة.'));
        }
        const data = new Uint8Array(await blob.arrayBuffer());
        let binary = '';
        for (let offset = 0; offset < data.length; offset += 0x8000) {
          binary += String.fromCharCode(...data.subarray(offset, offset + 0x8000));
        }
        const accepted = dispatchPrefillPrompt(isAr ? `راجع الصورة المرفقة: ${JSON.stringify(file.path)}` : `Review the attached image: ${JSON.stringify(file.path)}`,
          [`data:${blob.type};base64,${btoa(binary)}`], undefined,
          { chatId: file.chatId ?? chatId, workingDir: file.workingDir, imageNames: [file.path.split(/[\\/]/).pop() || 'image'] });
        if (!accepted) throw new Error(L('This chat changed before the image could be attached. Try again in the original chat.', 'تغيّرت المحادثة قبل إرفاق الصورة. أعد المحاولة في المحادثة الأصلية.'));
      } else {
        if (!reusableKind) throw new Error(L('This file type cannot be attached again here.', 'لا يمكن إرفاق هذا النوع من الملفات هنا.'));
        const kind: SentAttachment['kind'] = reusableKind;
        const path = /^[a-z]:[\\/]/i.test(file.path) || /^\\\\/.test(file.path) || file.path.startsWith('/')
          ? file.path
          : `${file.workingDir.replace(/[\\/]+$/, '')}${file.workingDir.includes('\\') ? '\\' : '/'}${file.path}`;
        const accepted = dispatchPrefillPrompt(isAr ? `راجع الملف المرفق: ${JSON.stringify(file.path)}` : `Review the attached file: ${JSON.stringify(file.path)}`, undefined,
          [{ kind, name: file.path.split(/[\\/]/).pop() || 'file', path, bytes }],
          { chatId: file.chatId ?? chatId, workingDir: file.workingDir });
        if (!accepted) throw new Error(L('This chat changed before the file could be attached. Try again in the original chat.', 'تغيّرت المحادثة قبل إرفاق الملف. أعد المحاولة في المحادثة الأصلية.'));
      }
      setAttachStatus('complete');
      window.clearTimeout(attachTimer.current);
      attachTimer.current = window.setTimeout(() => setAttachStatus('idle'), 2400);
    } catch (error) {
      if (controller.signal.aborted) {
        setAttachStatus('idle');
      } else {
        setAttachError(errorMessage(error, L('Could not attach this file.', 'تعذر إرفاق هذا الملف.')));
        setAttachStatus('failed');
      }
    } finally {
      if (attachRequest.current === controller) attachRequest.current = null;
    }
  };
  const downloadFile = async () => {
    if (downloadRequest.current) return;
    const controller = new AbortController();
    downloadRequest.current = controller;
    window.clearTimeout(downloadTimer.current);
    setDownloadError('');
    setDownloadProgress({ received: 0, total: 0 });
    setDownloadStatus('loading');
    try {
      const blob = await bridge.downloadWorkspaceFile(file.path, file.workingDir, controller.signal,
        (received, total) => setDownloadProgress({ received, total }));
      if (controller.signal.aborted) return;
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = file.path.split(/[\\/]/).pop() || 'download';
      anchor.hidden = true;
      document.body.append(anchor);
      anchor.click();
      anchor.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
      setDownloadProgress(null);
      setDownloadStatus('complete');
      downloadTimer.current = window.setTimeout(() => setDownloadStatus('idle'), 2400);
    } catch (error) {
      if (!controller.signal.aborted) {
        setDownloadProgress(null);
        setDownloadError(errorMessage(error, L('Could not download this file. Try again.', 'تعذر تنزيل هذا الملف. حاول مرة أخرى.')));
        setDownloadStatus('failed');
      }
    } finally {
      if (downloadRequest.current === controller) downloadRequest.current = null;
    }
  };
  const cancelDownload = () => {
    const controller = downloadRequest.current;
    if (!controller) return;
    window.clearTimeout(downloadTimer.current);
    downloadRequest.current = null;
    controller.abort();
    setDownloadError('');
    setDownloadProgress(null);
    setDownloadStatus('idle');
  };
  const actionMessage = actionStatus === 'opening' ? L('Opening file…', 'جارٍ فتح الملف…')
    : actionStatus === 'opened' ? L('File opened.', 'تم فتح الملف.')
      : actionStatus === 'open-failed' ? L('Could not open the file.', 'تعذر فتح الملف.')
        : actionStatus === 'revealing' ? L('Showing file in folder…', 'جارٍ إظهار الملف في المجلد…')
          : actionStatus === 'revealed' ? L('File shown in folder.', 'تم إظهار الملف في المجلد.')
            : actionStatus === 'reveal-failed' ? L('Could not show the file in its folder.', 'تعذر إظهار الملف في المجلد.') : '';
  return (
    <article className="ac-delivered-file">
      <ArtifactIcon size={15} aria-hidden="true" className="shrink-0" />
      <span className="ac-delivered-file-details flex min-w-0 flex-1 flex-col">
        <span className="ac-delivered-file-name" title={file.path} dir="auto">{displayPath}</span>
        <span className="text-[10px] leading-snug text-[var(--ac-text-dim)]" dir="auto">{fileType}</span>
        {downloadStatus === 'loading' && downloadProgress && downloadProgress.total > 0 && (
          <span className="flex min-w-0 flex-col gap-1" dir="auto">
            <span className="text-[10px] leading-snug text-[var(--ac-gold)]">
              {L('Downloading', 'جارٍ التنزيل')} · {isAr ? `${localizedDownloadPercent}٪` : `${localizedDownloadPercent}%`}
            </span>
            <span role="progressbar" aria-label={L(`Download progress for ${displayPath}`, `تقدم تنزيل ${displayPath}`)}
              aria-valuemin={0} aria-valuemax={100}
              aria-valuenow={downloadPercent}
              aria-valuetext={isAr ? `${localizedDownloadPercent}٪` : `${localizedDownloadPercent}%`}
              className="block h-1.5 w-full overflow-hidden rounded-full bg-[var(--ac-control)]">
              <span aria-hidden="true" className="block h-full rounded-full bg-[var(--ac-gold)] transition-[width] duration-150"
                style={{ width: `${downloadProgress.total > 0 ? Math.min(100, downloadProgress.received / downloadProgress.total * 100) : 0}%` }} />
            </span>
          </span>
        )}
        {downloadStatus === 'complete' && <span className="text-[10px] leading-snug text-[var(--ac-success)]">{L('Download started. Check your downloads.', 'بدأ التنزيل. تحقق من التنزيلات.')}</span>}
        {downloadStatus === 'failed' && <span className="text-[11px] leading-snug text-[var(--ac-danger)]" role="alert" dir="auto">{downloadError}</span>}
      </span>
      <div className="ac-delivered-actions" role="group" aria-label={L(`Actions for ${displayPath}`, `إجراءات ${displayPath}`)}>
      <button type="button" data-action-state={actionStatus.startsWith('open') ? actionStatus : undefined} onClick={() => void runAction('open')} disabled={!onOpen || actionStatus === 'opening' || actionStatus === 'revealing'}
        aria-label={opensWithDefaultApp
          ? L(`Open ${displayPath} in its default app`, `فتح ${displayPath} في التطبيق الافتراضي`)
          : L(`Open ${displayPath} in the editor`, `فتح ${displayPath} في المحرر`)}
        title={actionStatus === 'open-failed' ? L('Could not open; try again', 'تعذر الفتح؛ حاول مرة أخرى') : opensWithDefaultApp ? L('Open in default app', 'فتح في التطبيق الافتراضي') : L('Open in editor', 'فتح في المحرر')}>
        {actionStatus === 'opening' ? L('Opening…', 'جارٍ الفتح…') : actionStatus === 'opened' ? L('Opened', 'تم الفتح') : actionStatus === 'open-failed' ? L('Retry open', 'إعادة المحاولة') : L('Open', 'فتح')}
      </button>
      <button type="button" onClick={() => void copy(absolutePath)}
        aria-label={failed ? L('Could not copy file path', 'تعذر نسخ مسار الملف') : copied ? L('File path copied', 'تم نسخ مسار الملف') : L('Copy file path', 'نسخ مسار الملف')}
        title={failed ? L('Copy failed', 'تعذر النسخ') : copied ? L('Path copied', 'تم نسخ المسار') : L('Copy path', 'نسخ المسار')}
        className={failed ? 'text-[var(--ac-danger)]' : undefined}>
        {failed ? <AlertTriangle size={14} aria-hidden="true" /> : copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
      </button>
      {hasAttachAction && <button type="button"
        className="ac-delivered-download ac-delivered-ask"
        onClick={() => void attachFile()}
        disabled={!canAttach || attachStatus === 'loading'}
        aria-label={!canAttach ? L(`Cannot attach ${displayPath}: this chat does not support images`, `لا يمكن إرفاق ${displayPath}: هذه المحادثة لا تدعم الصور`) : attachStatus === 'complete' ? L(`${displayPath} added to the composer`, `تمت إضافة ${displayPath} إلى مربع الرسالة`) : attachStatus === 'failed' ? L(`Retry attaching ${displayPath}`, `إعادة محاولة إرفاق ${displayPath}`) : L(`Attach ${displayPath} to a chat message. If a draft exists, you can keep or replace it.`, `إرفاق ${displayPath} برسالة في المحادثة. إذا كانت هناك مسودة، يمكنك إبقاؤها أو استبدالها.`)}
        title={!canAttach ? L('This chat does not support image attachments.', 'هذه المحادثة لا تدعم إرفاق الصور.') : attachStatus === 'failed' ? attachError : attachStatus === 'complete' ? L(`${displayPath} added to the composer`, `تمت إضافة ${displayPath} إلى مربع الرسالة`) : reusableImage
          ? L(`Add ${displayPath} and a review request to the composer · up to 4 MiB. If a draft exists, you can keep or replace it.`, `إضافة ${displayPath} وطلب مراجعته إلى مربع الكتابة · حتى ٤ ميبيبايت. إذا كانت هناك مسودة، يمكنك إبقاؤها أو استبدالها.`)
          : L(`Add ${displayPath} and a review request to the composer · up to 64 MiB. If a draft exists, you can keep or replace it.`, `إضافة ${displayPath} وطلب مراجعته إلى مربع الكتابة · حتى ٦٤ ميبيبايت. إذا كانت هناك مسودة، يمكنك إبقاؤها أو استبدالها.`)}>
        {attachStatus === 'loading' ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : attachStatus === 'complete' ? <Check size={14} aria-hidden="true" /> : <Paperclip size={14} aria-hidden="true" />}
        <span>{!canAttach ? L('Images unavailable', 'الصور غير متاحة') : attachStatus === 'loading' ? L('Checking…', 'جارٍ التحقق…') : attachStatus === 'complete' ? L('Added', 'تمت الإضافة') : attachStatus === 'failed' ? L('Retry attachment', 'إعادة محاولة الإرفاق') : L('Attach in chat', 'إرفاق في المحادثة')}</span>
      </button>}
      {canAttach && attachStatus === 'failed' && <span className="min-w-0 whitespace-normal break-words text-[10px] text-[var(--ac-danger)]" role="alert" dir="auto">{attachError}</span>}
      {reusableImage && !canAttachImages && <span className="sr-only" role="note">{L(`This chat does not support image attachments. ${displayPath} can still be downloaded or opened.`, `هذه المحادثة لا تدعم إرفاق الصور. لا يزال بإمكانك تنزيل ${displayPath} أو فتحه.`)}</span>}
      <button type="button"
        data-action-state={downloadStatus === 'failed' ? 'download-failed' : downloadStatus === 'loading' ? 'downloading' : downloadStatus === 'complete' ? 'download-complete' : undefined}
        onClick={() => {
          if (downloadStatus === 'loading') cancelDownload();
          else if (downloadStatus === 'complete') {
            window.clearTimeout(downloadTimer.current);
            setDownloadStatus('idle');
          } else void downloadFile();
        }}
        aria-label={downloadStatus === 'loading' ? L(`Cancel download of ${displayPath}`, `إلغاء تنزيل ${displayPath}`) : downloadStatus === 'failed' ? L(`Could not download ${displayPath}; try again`, `تعذر تنزيل ${displayPath}؛ حاول مرة أخرى`) : downloadStatus === 'complete' ? L('Dismiss download status', 'إغلاق حالة التنزيل') : L(`Download ${displayPath}`, `تنزيل ${displayPath}`)}
        className="ac-delivered-download"
        title={downloadStatus === 'failed' ? L(`Could not download ${displayPath}; try again`, `تعذر تنزيل ${displayPath}؛ حاول مرة أخرى`) : downloadStatus === 'loading' ? L(`Cancel download of ${displayPath}`, `إلغاء تنزيل ${displayPath}`) : downloadStatus === 'complete' ? L(`Download started for ${displayPath}`, `بدأ تنزيل ${displayPath}`) : L(`Download ${displayPath}`, `تنزيل ${displayPath}`)}>
        {downloadStatus === 'loading' ? <X size={14} aria-hidden="true" />
          : downloadStatus === 'failed' ? <RotateCcw size={14} aria-hidden="true" />
            : downloadStatus === 'complete' ? <Check size={14} aria-hidden="true" /> : <Download size={14} aria-hidden="true" />}
        <span>{downloadStatus === 'loading' ? L('Cancel', 'إلغاء') : downloadStatus === 'failed' ? L('Retry', 'إعادة المحاولة') : downloadStatus === 'complete' ? L('Done', 'تم') : L('Download', 'تنزيل')}</span>
      </button>
      <button type="button" data-action-state={actionStatus.startsWith('reveal') ? actionStatus : undefined} onClick={() => void runAction('reveal')} disabled={!onReveal || actionStatus === 'opening' || actionStatus === 'revealing'}
        aria-label={actionStatus === 'reveal-failed' ? L(`Could not show ${displayPath}; try again`, `تعذر إظهار ${displayPath}؛ حاول مرة أخرى`) : L(`Show ${displayPath} in folder`, `إظهار ${displayPath} في المجلد`)} title={actionStatus === 'reveal-failed' ? L(`Could not show ${displayPath} in folder; try again`, `تعذر إظهار ${displayPath} في المجلد؛ حاول مرة أخرى`) : actionStatus === 'revealing' ? L(`Showing ${displayPath} in folder`, `جارٍ إظهار ${displayPath} في المجلد`) : actionStatus === 'revealed' ? L(`${displayPath} shown in folder`, `تم إظهار ${displayPath} في المجلد`) : L(`Show ${displayPath} in folder`, `إظهار ${displayPath} في المجلد`)}>
        {actionStatus === 'revealing' ? <Loader2 size={14} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
          : actionStatus === 'revealed' ? <Check size={14} aria-hidden="true" />
            : actionStatus === 'reveal-failed' ? <AlertTriangle size={14} aria-hidden="true" />
              : <FolderOpen size={14} aria-hidden="true" />}
      </button>
      </div>
      <span className="sr-only" role={failed ? 'alert' : 'status'}>
        {copied ? L('File path copied', 'تم نسخ مسار الملف') : failed ? L('Could not copy the file path', 'تعذر نسخ مسار الملف') : ''}
      </span>
      <span className="sr-only" role={actionStatus.endsWith('failed') ? 'alert' : 'status'}>{downloadStatus === 'loading' ? L('Preparing file download…', 'جارٍ تجهيز تنزيل الملف…') : downloadStatus === 'complete' ? L('Download started. Check your downloads.', 'بدأ التنزيل. تحقق من التنزيلات.') : downloadStatus === 'failed' ? '' : actionMessage}</span>
    </article>
  );
}

function WorkflowHtmlArtifactPreview({ file }: { file: WorkspaceArtifact }) {
  const { L } = useLocalize();
  const [source, setSource] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    void bridge.readFile(file.path, file.workingDir).then(content => {
      if (current) setSource(content);
    }).catch(() => {
      if (current) setFailed(true);
    });
    return () => { current = false; };
  }, [file.path, file.workingDir]);
  if (failed) return <p className="px-3 py-2 text-xs text-[var(--ac-text-muted)]">{L('Preview unavailable. Open the file to view it.', 'المعاينة غير متاحة. افتح الملف لعرضه.')}</p>;
  if (source === null) return <p role="status" className="px-3 py-2 text-xs text-[var(--ac-text-muted)]">{L('Loading website preview…', 'جارٍ تحميل معاينة الموقع…')}</p>;
  return <div className="mt-2 overflow-hidden rounded-lg border border-[var(--ac-border)]"><HtmlPreview source={source} title={file.path.split(/[\\/]/).pop() || 'Website preview'} /></div>;
}

export const MessageBubble = React.memo(function MessageBubble({
  message, chatId, canAttachImages, workingDir, retryPrompt, onOpenProviderSettings, onCompactContext, contextCompacting, onPickWorkspace,
  deliveredFiles = EMPTY_DELIVERED_FILES, onOpenArtifact, onRevealArtifact,
  highlightQuery, isActiveMatch = false, entering = false, onContextMenu,
}: MessageBubbleProps) {
  const { L, isAr } = useLocalize();
  const view = useMessageView(message);
  const { isUser, structuredThinking, cleanContent, partialFailure, isErrorBanner, userParts, bubbleText } = view;
  const images = message.images ?? [];
  const toolCalls = message.toolCalls ?? [];
  const guideRect = desktopGuideRect(toolCalls);

  const bubbleRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const bubble = bubbleRef.current;
    if (!isActiveMatch || !bubble) return;
    // Sanitization and lazy parsing can replace a short placeholder with
    // several screens of text. Measure once, after both have finished.
    const reveal = () => {
      if (bubble.querySelector('[data-markdown-pending]')) return false;
      const target = bubble.querySelector('mark.ac-search-mark') ?? bubble;
      const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
      target.scrollIntoView({ behavior: reducedMotion ? 'instant' : 'smooth', block: 'center', inline: 'nearest' });
      return true;
    };
    if (reveal()) return;
    const observer = new MutationObserver(() => {
      if (reveal()) observer.disconnect();
    });
    observer.observe(bubble, { childList: true, subtree: true, attributeFilter: ['data-markdown-pending'] });
    return () => observer.disconnect();
  }, [isActiveMatch, highlightQuery]);

  // Nothing to show: an empty, finished assistant turn.
  if (!isUser && !message.isStreaming && !cleanContent.trim() && !structuredThinking && !images.length && !toolCalls.length) {
    return null;
  }

  const recovery = { retryPrompt, onOpenProviderSettings, onCompactContext, contextCompacting, onPickWorkspace };
  const hasText = bubbleText.trim().length > 0;
  const userBubbleStyle = message.delivery === 'queued' ? { borderStyle: 'dashed', opacity: 0.78 } as const
    : message.delivery === 'discarded' ? { borderStyle: 'dashed', opacity: 0.55 } as const : undefined;

  return (
    <div
      ref={bubbleRef}
      id={`msg-${message.id}`}
      // Physical layout stays LTR so the user's prompt is always right and the reply left,
      // whatever the interface language. Each text block sets dir="auto".
      dir="ltr"
      onContextMenu={e => onContextMenu?.(e, cleanContent || message.content)}
      className={cn(
        'ac-message-slot group/msg flex select-text gap-3 rounded-2xl py-1.5',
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
            className={cn('max-w-full cursor-text select-text text-sm leading-relaxed [overflow-wrap:anywhere]', isUser ? 'ac-message--user px-4 py-3' : 'w-full min-w-0 max-w-[min(100%,78ch)] py-0.5')}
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

        {userParts && userParts.files.length > 0 && <SentAttachments
          files={userParts.files}
          workingDir={workingDir}
          onOpenArtifact={onOpenArtifact}
        />}
        <ImageGallery images={images} workingDir={workingDir} guideRect={guideRect} />
        {partialFailure && <ErrorAlertCard rawContent={partialFailure} {...recovery} />}
        {toolCalls.length > 0 && <ToolCallsCard toolCalls={toolCalls} />}
        {deliveredFiles.length > 0 && (
          <section dir={isAr ? 'rtl' : 'ltr'} className="ac-delivered-files" aria-label={L('Files delivered in this chat', 'الملفات التي تم تسليمها في هذه المحادثة')}>
            <div className="ac-delivered-files-heading"><FileDown size={14} aria-hidden="true" />{L(`Files from this response (${deliveredFiles.length.toLocaleString('en')})`, `ملفات من هذا الرد (${deliveredFiles.length.toLocaleString('ar')})`)}</div>
            <div className="ac-delivered-files-list">
              {deliveredFiles.map(file => <div key={`${file.workingDir}\n${file.path}`} className="w-full min-w-0">
                <DeliveredArtifactCard file={file} chatId={chatId} canAttachImages={canAttachImages}
                  onOpen={onOpenArtifact} onReveal={onRevealArtifact} />
                {file.source === 'workflow-output' && /\.html?$/i.test(file.path) && <WorkflowHtmlArtifactPreview file={file} />}
              </div>)}
            </div>
          </section>
        )}

        {message.completed && !isUser && entering && <span className="sr-only" role="status">{L('Assistant response complete', 'اكتمل رد المساعد')}</span>}
        {!message.isStreaming && (
          <div className="flex max-w-full flex-wrap items-center gap-x-3 gap-y-1">
            {typeof message.workDurationMs === 'number' && (
              <div className="ac-work-duration" aria-live="off">
                <Clock size={13} aria-hidden="true" />
                {message.workOutcome
                  ? elapsedLabel(message.workOutcome, message.workDurationMs, isAr)
                  : `${L('Worked for', 'مدة العمل')} ${formatElapsed(message.workDurationMs)}`}
              </div>
            )}
            {!isErrorBanner && (
              <MessageActions message={message} isUser={isUser} cleanContent={cleanContent} prose={userParts?.prose} />
            )}
          </div>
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
  canAttachImages?: boolean;
  activeWorkspacePath?: string;
  onOpenWorkspace: (path: string) => Promise<boolean>;
  onRenameChat?: (id: string, newTitle: string) => void;
  onBookmarkChat?: (id: string, saved: boolean) => void;
  onRunSessionCommand?: (command: '/rewind' | '/compact') => void;
  onNewChat?: () => void;
  sessionActionsDisabled?: boolean;
  contextCompacting?: boolean;
  deliveredFiles?: WorkspaceArtifact[];
  onOpenArtifact?: (path: string, workingDir: string) => void;
  onRevealArtifact?: (path: string, workingDir: string) => void;
}

function ConversationViewImpl({
  messages,
  chatId,
  viewKey,
  chatTitle,
  isBookmarked = false,
  isLoadingChat = false,
  hasWorkspace,
  canAttachImages = true,
  activeWorkspacePath,
  onOpenWorkspace,
  onRenameChat,
  onBookmarkChat,
  onRunSessionCommand,
  onNewChat,
  sessionActionsDisabled,
  contextCompacting,
  deliveredFiles = EMPTY_DELIVERED_FILES,
  onOpenArtifact,
  onRevealArtifact,
}: ConversationViewProps) {
  const { t, dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const L = (en: string, ar: string) => (isAr ? ar : en);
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
  const [searchSelection, setSearchSelection] = useState<{ query: string; index: number; messageId?: string }>({ query: '', index: 0 });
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

  useLayoutEffect(() => {
    if (searchOpen) searchInputRef.current?.focus({ preventScroll: true });
  }, [searchOpen]);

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
  // With no query (the normal streaming state) there is nothing to find:
  // return the stable empty result instead of calling into the index on
  // every token. The effect below still drops the retained lowercase
  // cache when search closes, as find('') used to do.
  const matchingMsgIds = useMemo(
    () => (deferredSearchQuery.trim() ? searchIndex.find(messages, deferredSearchQuery) : EMPTY_MATCH_IDS),
    [messages, deferredSearchQuery, searchIndex],
  );
  useEffect(() => {
    if (!deferredSearchQuery.trim()) searchIndex.clear();
  }, [deferredSearchQuery, searchIndex]);
  const searchPending = searchOpen && searchQuery !== deferredSearchQuery;
  const currentMatchIndex = searchMatchIndex(searchSelection, deferredSearchQuery, matchingMsgIds);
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
    const index = (currentMatchIndex + 1) % matchingMsgIds.length;
    setSearchSelection({ query: deferredSearchQuery, index, messageId: matchingMsgIds[index] });
  };
  const handlePrevMatch = () => {
    if (searchPending || matchingMsgIds.length === 0) return;
    const index = (currentMatchIndex - 1 + matchingMsgIds.length) % matchingMsgIds.length;
    setSearchSelection({ query: deferredSearchQuery, index, messageId: matchingMsgIds[index] });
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
  const deliveredFilesByMessage = useMemo(() => {
    if (!deliveredFiles.length) return EMPTY_DELIVERED_FILES_BY_MESSAGE;
    const result = new Map<string, WorkspaceArtifact[]>();
    for (const message of messages) {
      // A streaming bubble's text changes per token and its deliverables
      // are only recorded once it completes, so matching it now would
      // rescan growing text for a result that cannot be final yet. The
      // completed replacement is a new object and is matched then.
      if (message.role !== 'assistant' || message.isStreaming) continue;
      const cached = deliveredFilesCache.get(message);
      let matching: WorkspaceArtifact[];
      if (cached && cached.deliveredFiles === deliveredFiles) {
        matching = cached.matching;
      } else {
        matching = artifactsForMessage(deliveredFiles, message.content, message.id);
        deliveredFilesCache.set(message, { deliveredFiles, matching });
      }
      // The cached array keeps its identity across tokens, so bubbles
      // with files stay memoized while another message streams.
      if (matching.length) result.set(message.id, matching);
    }
    return result;
  }, [messages, deliveredFiles]);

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
    <div className="ac-conversation-view flex flex-col flex-1 min-h-0 overflow-hidden relative" dir={dir}>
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
        <div role="alert" className="shrink-0 flex items-center gap-2 px-4 py-2 text-sm text-[var(--ac-danger)]">
          <span className="min-w-0 flex-1">{copySessionError}</span>
          <button type="button" onClick={() => setCopySessionError('')}
            aria-label={L('Dismiss copy error', 'إغلاق خطأ النسخ')}
            className="grid size-11 shrink-0 place-items-center rounded-md hover:bg-[var(--ac-danger-bg)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
            <X size={14} aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Messages scroll area. Full-width rows keep the user prompt on the right
          edge and the reply on the left; see `.ac-transcript` in index.css. */}
      <div
        ref={transcriptRef}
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
        role="region"
        aria-label={chatTitle
          ? `${isAr ? 'رسائل المحادثة' : 'Conversation messages'}: ${chatTitle}`
          : (isAr ? 'رسائل المحادثة' : 'Conversation messages')}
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
              modelServiceUnavailable={connection === 'connected' && modelInfo.catalogAvailable === false}
              model={displayModel || ''}
              provider={displayProvider}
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
                  chatId={chatId}
                  canAttachImages={canAttachImages}
                  workingDir={effectiveWorkingDir}
                  deliveredFiles={deliveredFilesByMessage.get(msg.id)}
                  onOpenArtifact={onOpenArtifact}
                  onRevealArtifact={onRevealArtifact}
                  retryPrompt={previousPrompts[idx]}
                  onOpenProviderSettings={openProviderSettings}
                  onCompactContext={onRunSessionCommand && (!sessionActionsDisabled || contextCompacting) ? compactContext : undefined}
                  contextCompacting={contextCompacting}
                  onPickWorkspace={pickWorkspace}
                  highlightQuery={searchOpen && matchingMsgSet.has(msg.id) ? deferredSearchQuery : undefined}
                  isActiveMatch={activeTab === 'chat' && searchOpen && activeMatchId === msg.id}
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
  const titleErrorId = useId();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState('');
  const [titleError, setTitleError] = useState(false);
  const cancelled = useRef(false);
  const restoreFocus = useRef(false);
  const button = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!editing && restoreFocus.current) { restoreFocus.current = false; button.current?.focus({ preventScroll: true }); }
  }, [editing]);

  const finish = (save: boolean) => {
    const next = draft.trim();
    if (save && !next) {
      setTitleError(true);
      return;
    }
    restoreFocus.current = true;
    cancelled.current = !save;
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
          aria-invalid={titleError || undefined}
          aria-describedby={titleError ? titleErrorId : undefined}
          placeholder={L('Conversation title…', 'عنوان المحادثة…')}
          onFocus={e => e.currentTarget.select()}
          onChange={e => { setDraft(e.target.value); if (e.target.value.trim()) setTitleError(false); }}
          onKeyDown={e => {
            if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter') { e.preventDefault(); finish(true); }
            else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); finish(false); }
          }}
          className="h-8 min-w-0 max-w-64 flex-1 rounded-lg bg-[var(--ac-bg-elevated)] px-2 text-[13px] font-semibold text-[var(--ac-text)] outline-none ring-1 ring-[var(--ac-gold)]"
        />
        {titleError && <span id={titleErrorId} role="alert" className="max-w-36 text-[10px] leading-tight text-[var(--ac-danger)]">{L('Title cannot be empty.', 'لا يمكن أن يكون العنوان فارغًا.')}</span>}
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
    <h2 className="flex min-w-0 max-w-full flex-1 overflow-hidden">
      {canRename ? (
        <button ref={button} type="button" className="ac-hbtn group min-w-0 max-w-full flex-1 overflow-hidden"
          onClick={() => { setDraft(title || ''); setTitleError(false); setEditing(true); }}
          aria-label={L(`Rename conversation: ${text}`, `إعادة تسمية المحادثة: ${text}`)}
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
      <div className="flex min-w-0 flex-1 items-center gap-1 overflow-hidden">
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
  id: string; inputRef: React.RefObject<HTMLInputElement | null>; query: string; onQueryChange: (q: string) => void;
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
        {query && (
          <button type="button" className={iconBtn} onClick={() => {
            onQueryChange('');
            inputRef.current?.focus({ preventScroll: true });
          }} aria-label={L('Clear search', 'مسح البحث')} title={L('Clear search', 'مسح البحث')}>
            <X size={14} aria-hidden="true" />
          </button>
        )}
      </div>
      <div className="ac-transcript-find-controls">
        <span role="status" aria-live="polite" aria-atomic="true" className="ac-transcript-find-count">
          {pending ? L('Searching…', 'جاري البحث…')
            : query.trim() ? (matchCount > 0
              ? <span><strong style={{ color: 'var(--ac-gold)' }}>{current + 1}</strong>{' / '}{matchCount}</span>
              : <span style={{ color: 'var(--ac-text-muted)' }}>{L('No matches', 'لا توجد نتائج')}</span>)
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
  modelServiceUnavailable: boolean;
  model: string;
  provider: string;
  onConnectProvider: () => void;
}

const pill = 'flex min-h-11 min-w-0 max-w-full cursor-pointer items-center gap-2 rounded-xl border px-3.5 py-2 text-xs font-medium transition-all hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-not-allowed disabled:opacity-50';
const surface = { background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)', boxShadow: 'var(--ac-surface-sheen)', color: 'var(--ac-text)' } as const;

export function WelcomeScreen(p: WelcomeScreenProps) {
  const { L } = useLocalize();
  const connectionStatusId = useId();
  const workspaceName = p.workingDir.split(/[\\/]/).filter(Boolean).pop() || p.workingDir;
  const modelAction = p.needsProvider
    ? L('Connect a provider', 'ربط مزوّد')
    : p.modelServiceUnavailable
      ? L('Check provider settings', 'تحقق من إعدادات المزوّد')
      : L('Choose a model', 'اختر نموذجاً');
  const pickDisabled = p.pickingFolder || !p.connected;
  const waiting = !p.connected
    ? p.hasWorkspace
      ? L(
        'Waiting for the AlphaCode service to reconnect. Workspace switching will be available when it returns.',
        'بانتظار إعادة اتصال خدمة AlphaCode. سيتاح تغيير مساحة العمل بعد عودة الاتصال.',
      )
      : L(
        'Waiting for the AlphaCode service to connect. You can still enter a folder path below.',
        'بانتظار اتصال خدمة AlphaCode. يمكنك إدخال مسار المجلد أدناه الآن.',
      )
    : undefined;

  return (
    <div className="ac-chat-welcome-frame">
      <div className="ac-chat-welcome">
        <div className="ac-welcome-intro flex flex-col items-center gap-4 text-center">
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

        <div className={p.hasWorkspace && p.connected ? 'ac-workspace-controls' : 'flex flex-wrap items-center justify-center gap-2.5'}>
          {p.hasWorkspace && p.workingDir ? (
            <button ref={p.workspacePickerButton} type="button" disabled={pickDisabled} aria-busy={p.pickingFolder} aria-describedby={waiting ? connectionStatusId : undefined} onClick={p.onPickFolder} className={pill} style={surface}
              title={waiting ?? p.workingDir}
              aria-label={L(`Workspace ${workspaceName}. Switch folder`, `مساحة العمل ${workspaceName}. تغيير المجلد`)}>
              <FolderGit2 size={14} aria-hidden="true" style={{ color: 'var(--ac-gold)' }} />
              <span className="grid min-w-0 text-start">
                <span className="truncate font-semibold" dir="auto">{workspaceName}</span>
                <span className="truncate font-mono text-[11px] text-[var(--ac-text-muted)]" dir="ltr">{p.workingDir}</span>
              </span>
              <span className="ms-auto shrink-0 rounded px-1.5 py-0.5 text-[11px] font-semibold" style={{ background: 'var(--ac-control)', color: 'var(--ac-text-muted)' }}>{L('Switch', 'تغيير')}</span>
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
              className="min-h-11 cursor-pointer rounded-lg px-3 py-2 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
              {L('Enter folder path', 'أدخل مسار المجلد')}
            </button>
          )}

          {p.connected && (p.hasWorkspace || p.needsProvider || p.modelServiceUnavailable) && (
            <button type="button" onClick={p.needsProvider || p.modelServiceUnavailable ? p.onConnectProvider : dispatchOpenModelPicker} className={pill} style={surface}
              aria-label={p.model ? `${modelAction} · ${p.model}` : modelAction}
              title={[p.provider, p.model, modelAction].filter(Boolean).join(' · ')}>
              <Cpu size={14} aria-hidden="true" style={{ color: 'var(--ac-gold)' }} />
              <span className="grid min-w-0 text-start">
                <span className="truncate font-semibold" dir="auto">{p.model || modelAction}</span>
                {p.model && p.provider && <span className="truncate text-[11px] text-[var(--ac-text-muted)]" dir="auto">{p.provider}</span>}
              </span>
              {p.model && <span aria-hidden="true" className="ms-auto text-[var(--ac-text-muted)]">⌄</span>}
            </button>
          )}
        </div>

        {p.hasWorkspace && (
          <section aria-label={L('Starter prompts', 'طلبات مقترحة')} className="flex max-w-2xl flex-col items-center gap-2">
            <p className="text-[11px] font-medium text-[var(--ac-text-dim)]">{L('Try asking', 'جرّب أن تطلب')}</p>
            <div className="flex flex-wrap justify-center gap-2">
              {[
                [L('Summarize this project and show me where to start.', 'لخّص هذا المشروع وأرني من أين أبدأ.'), L('Project overview', 'نظرة عامة على المشروع')],
                [L('Find likely bugs and explain how to reproduce them.', 'ابحث عن أخطاء محتملة واشرح كيفية إعادة ظهورها.'), L('Find bugs', 'ابحث عن أخطاء')],
                [L('Explain how to run this project locally.', 'اشرح كيفية تشغيل هذا المشروع محليًا.'), L('How to run', 'طريقة التشغيل')],
                [L('After I attach an archive, map its structure and summarize the important files.', 'بعد أن أرفق الأرشيف، اعرض بنيته ولخّص الملفات المهمة.'), L('Review an archive', 'راجع أرشيفًا')],
              ].map(([prompt, label]) => (
                <button key={label} type="button" title={prompt} onClick={() => dispatchPrefillPrompt(prompt)}
                  aria-label={L(`${label}: add this prompt to the message box`, `${label}: أضف هذا الطلب إلى مربع الرسالة`)}
                  className="flex min-h-11 cursor-pointer items-center rounded-full border px-3 py-1.5 text-xs font-medium transition-colors hover:border-[var(--ac-border-glow)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-gold)]"
                  style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-surface)', color: 'var(--ac-text-muted)' }}>
                  {label}
                </button>
              ))}
            </div>
          </section>
        )}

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
              <span className="inline-flex items-center gap-1"><Paperclip size={11} aria-hidden="true" />{L('attach files or archives', 'إرفاق ملفات أو أرشيفات')}</span>
          </p>
        )}
      </div>
    </div>
  );
}
