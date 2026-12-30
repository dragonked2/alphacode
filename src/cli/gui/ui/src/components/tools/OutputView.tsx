import { memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { tx } from '../../i18n/useTranslation';
import { findOutput, outputHighlight, outputPage, outputPageAt } from '../../utils/outputPage';

export const OutputView = memo(function OutputView({ text, isAr, tail = false, source = false }: {
  text: string;
  isAr: boolean;
  tail?: boolean;
  source?: boolean;
}) {
  const [requested, setRequested] = useState<number | 'last' | null>(null);
  const [searching, setSearching] = useState(false);
  const [query, setQuery] = useState('');
  const [hit, setHit] = useState<ReturnType<typeof findOutput> | undefined>();
  const mark = useRef<HTMLElement>(null);
  const opener = useRef<HTMLButtonElement>(null);
  const viewport = useRef<HTMLPreElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const searchId = useId();
  const outputId = useId();
  const returnFocus = useRef<HTMLElement | null>(null);
  const resumeOnClose = useRef(false);
  const [missed, setMissed] = useState(false);
  const validHit = hit && text.startsWith(query, hit.offset) ? hit : undefined;
  // A "No matches" result belongs to the query and text it was found in.
  useEffect(() => setMissed(false), [query, text]);
  const selectedPage = useMemo(() => validHit
    ? outputPageAt(text, validHit.offset)
    : null, [text, validHit]);
  const position = selectedPage ?? requested ?? (tail ? 'last' : 0);
  const [wrap, setWrap] = useState(!source);
  const { count, index, content } = useMemo(() => outputPage(text, position), [text, position]);
  const match = useMemo(() => validHit && outputHighlight(text, index, validHit.offset, query),
    [text, index, validHit, query]);
  const find = (backwards: boolean) => {
    const next = findOutput(text, query, match && validHit ? validHit.offset : null, backwards);
    setHit(next);
    if (next) {
      resumeOnClose.current = false;
      setRequested(next.page);
    } else {
      setMissed(true);
    }
  };
  const navigate = (page: number | 'last') => {
    setHit(undefined);
    setMissed(false);
    resumeOnClose.current = false;
    setRequested(page);
  };
  const closeSearch = () => {
    if (resumeOnClose.current) setRequested('last');
    else if (hit) setRequested(index);
    setSearching(false);
    setHit(undefined);
    const target = returnFocus.current;
    returnFocus.current = null;
    (target?.isConnected ? target : opener.current ?? viewport.current)?.focus({ preventScroll: true });
  };
  useLayoutEffect(() => {
    const element = viewport.current;
    if (!element) return;
    element.scrollTop = 0;
    element.scrollLeft = 0;
  }, [index]);
  useLayoutEffect(() => {
    if (searching) searchInput.current?.focus({ preventScroll: true });
  }, [searching]);
  useLayoutEffect(() => {
    const element = viewport.current;
    if (element && position === 'last' && !searching) element.scrollTop = element.scrollHeight;
  }, [content, position, index, searching, wrap]);
  useLayoutEffect(() => {
    const element = viewport.current;
    const target = mark.current;
    if (element && target) {
      const box = element.getBoundingClientRect();
      const rect = target.getBoundingClientRect();
      element.scrollTop += rect.top - box.top - element.clientHeight / 2;
      element.scrollLeft += rect.left - box.left - element.clientWidth / 3;
    }
  }, [index, position, hit, wrap]);
  const openSearch = () => {
    // Freeze the current page while the reader types, even if the log grows.
    resumeOnClose.current = position === 'last';
    if (resumeOnClose.current) setRequested(index);
    setSearching(true);
  };
  const output = tx(isAr, 'outputViewOutput_9e6dc7');
  const pausedTail = tail && position !== 'last' && !searching;
  const first = tx(isAr, 'outputViewFirst_a1dff4');
  const last = tx(isAr, 'outputViewLast_a28c5f');
  return (
    <div className="ac-output-view" onKeyDown={event => {
      if (event.defaultPrevented || event.nativeEvent.isComposing || event.altKey ||
          !(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== 'f') return;
      event.preventDefault();
      event.stopPropagation();
      if (!searching) {
        returnFocus.current = viewport.current;
        openSearch();
      } else {
        searchInput.current?.focus();
        searchInput.current?.select();
      }
    }}>
      {(searching || pausedTail || count > 1 || text.length > 160) && <div className="ac-output-actions" role="group" aria-label={output}>
        {count > 1 && <>
          <button type="button" disabled={!index} onClick={() => navigate(0)}>{first}</button>
          <button type="button" disabled={!index} onClick={() => navigate(index - 1)}>
            {tx(isAr, 'outputViewPrevious_b92024')}
          </button>
          <span
            role="status"
            dir="ltr"
            aria-label={tx(isAr, 'outputViewPageV0OfV1_a4a187', { v0: index + 1, v1: count })}
          >
            {index + 1} / {count}
          </span>
          <button type="button" disabled={index === count - 1} onClick={() => navigate(index + 1)}>
            {tx(isAr, 'outputViewNext_78dcfb')}
          </button>
          <button type="button" onClick={() => {
            navigate('last');
            if (index === count - 1 && viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight;
          }}>{last}</button>
        </>}
        {pausedTail && count === 1 && (
          <button type="button" onClick={() => {
            navigate('last');
            viewport.current?.focus({ preventScroll: true });
          }}>{tx(isAr, 'outputViewLatestOutput_5455f2')}</button>
        )}
        <button ref={opener} type="button" aria-expanded={searching} aria-controls={searching ? searchId : undefined}
          aria-keyshortcuts="Control+F Meta+F"
          title={tx(isAr, 'outputViewFindCtrlF_ed9083')}
          onClick={() => searching ? closeSearch() : openSearch()}>
          {tx(isAr, 'outputViewFind_cd978c')}
        </button>
        <button type="button" aria-pressed={wrap} title={tx(isAr, 'outputViewWrapLongLines_edada3')} onClick={() => setWrap(value => !value)}>
          {tx(isAr, 'outputViewWrapLines_74c344')}
        </button>
      </div>}
      {searching && <div id={searchId} className="ac-output-actions ac-output-search" role="search" aria-label={output}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            closeSearch();
          }
        }}>
        <input ref={searchInput} aria-controls={outputId} autoFocus dir="auto" type="text" maxLength={512} value={query}
          aria-label={tx(isAr, 'outputViewFindExactTextInOutput_0f7bcd')}
          placeholder={tx(isAr, 'outputViewCaseSensitiveSearch_c03073')}
          onChange={event => {
            if (hit) setRequested(index);
            setQuery(event.target.value);
            setHit(undefined);
          }}
          onKeyDown={event => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault();
              event.stopPropagation();
              if (query) find(event.shiftKey);
            }
          }} />
        <button type="button" disabled={!query} onClick={() => find(true)}
          aria-label={tx(isAr, 'outputViewPreviousMatch_8f7b34')}>{'\u2191'}</button>
        <button type="button" disabled={!query} onClick={() => find(false)}
          aria-label={tx(isAr, 'outputViewNextMatch_9f5206')}>{'\u2193'}</button>
        <span role="status">{hit === null && missed ? (tx(isAr, 'outputViewNoMatches_d7cab3'))
          : match && validHit?.wrapped ? (tx(isAr, 'outputViewWrapped_c612b4'))
            : validHit ? (tx(isAr, 'outputViewMatchFound_043073')) : ''}</span>
        <button type="button" onClick={closeSearch} aria-label={tx(isAr, 'outputViewCloseSearch_9c97f7')}>{'\u00d7'}</button>
      </div>}
      <pre ref={viewport} id={outputId} tabIndex={0} role="region" aria-label={output} dir="ltr"
        onWheel={event => {
          // Reading a nested output should not pause the surrounding chat.
          if (event.currentTarget.scrollHeight > event.currentTarget.clientHeight) event.stopPropagation();
        }}
        onTouchMove={event => {
          if (event.currentTarget.scrollHeight > event.currentTarget.clientHeight) event.stopPropagation();
        }}
        onScroll={event => {
          if (position !== 'last' || searching) return;
          const target = event.currentTarget;
          if (target.scrollHeight - target.clientHeight - target.scrollTop > 3) {
            // Keep the current page mounted if incoming text starts another page.
            setRequested(index);
          }
        }}
        style={{ whiteSpace: wrap ? 'pre-wrap' : 'pre', overflowWrap: wrap ? 'anywhere' : 'normal' }}>
        <code>{match ? <>{match.before}<mark ref={mark}>{query}</mark>{match.after}</> : content}</code>
      </pre>
    </div>
  );
});
