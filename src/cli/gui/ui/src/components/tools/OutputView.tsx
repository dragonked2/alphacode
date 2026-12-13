import { useLayoutEffect, useRef, useState } from 'react';
import { findOutput, outputHighlight, outputPage } from '../../utils/outputPage';

export function OutputView({ text, isAr, tail = false, source = false }: {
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
  const position = requested ?? (tail ? 'last' : 0);
  const [wrap, setWrap] = useState(!source);
  const { count, index, content } = outputPage(text, position);
  const match = hit && outputHighlight(text, index, hit.offset, query);
  const find = (backwards: boolean) => {
    const next = findOutput(text, query, match && hit ? hit.offset : null, backwards);
    setHit(next);
    if (next) setRequested(next.page);
  };
  const navigate = (page: number | 'last') => {
    setHit(undefined);
    setRequested(page);
  };
  const closeSearch = () => {
    setSearching(false);
    setHit(undefined);
    opener.current?.focus({ preventScroll: true });
  };
  useLayoutEffect(() => {
    const element = viewport.current;
    if (element) element.scrollTop = position === 'last' ? element.scrollHeight : 0;
  }, [index, position]);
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
  const output = isAr ? 'المخرجات' : 'Output';
  const first = isAr ? 'الأولى' : 'First';
  const last = isAr ? 'الأخيرة' : 'Last';
  return (
    <div className="ac-output-view">
      {(searching || count > 1 || text.length > 160) && <div className="ac-output-actions" role="group" aria-label={output}>
        {count > 1 && <>
          <button type="button" disabled={!index} onClick={() => navigate(0)}>{first}</button>
          <button type="button" disabled={!index} onClick={() => navigate(index - 1)}>
            {isAr ? 'السابقة' : 'Previous'}
          </button>
          <span role="status" dir="ltr">{index + 1} / {count}</span>
          <button type="button" disabled={index === count - 1} onClick={() => navigate(index + 1)}>
            {isAr ? 'التالية' : 'Next'}
          </button>
          <button type="button" onClick={() => {
            navigate('last');
            if (index === count - 1 && viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight;
          }}>{last}</button>
        </>}
        <button ref={opener} type="button" aria-expanded={searching}
          onClick={() => searching ? closeSearch() : setSearching(true)}>
          {isAr ? '\u0628\u062d\u062b' : 'Find'}
        </button>
        <button type="button" aria-pressed={wrap} onClick={() => setWrap(value => !value)}>
          {isAr ? 'التفاف النص' : 'Wrap lines'}
        </button>
      </div>}
      {searching && <div className="ac-output-actions ac-output-search" role="search" aria-label={output}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            closeSearch();
          }
        }}>
        <input autoFocus dir="auto" type="text" maxLength={512} value={query}
          aria-label={isAr ? '\u0628\u062d\u062b \u0645\u0637\u0627\u0628\u0642' : 'Find exact text in output'}
          placeholder={isAr ? '\u0628\u062d\u062b \u0645\u0637\u0627\u0628\u0642' : 'Case-sensitive search'}
          onChange={event => { setQuery(event.target.value); setHit(undefined); }}
          onKeyDown={event => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              event.preventDefault();
              event.stopPropagation();
              if (query) find(event.shiftKey);
            }
          }} />
        <button type="button" disabled={!query} onClick={() => find(true)}
          aria-label={isAr ? '\u0627\u0644\u0633\u0627\u0628\u0642' : 'Previous match'}>{'\u2191'}</button>
        <button type="button" disabled={!query} onClick={() => find(false)}
          aria-label={isAr ? '\u0627\u0644\u062a\u0627\u0644\u064a' : 'Next match'}>{'\u2193'}</button>
        <span role="status">{hit === null ? (isAr ? '\u0644\u0627 \u0646\u062a\u0627\u0626\u062c' : 'No matches')
          : match && hit?.wrapped ? (isAr ? '\u0628\u062d\u062b \u062f\u0627\u0626\u0631\u064a' : 'Wrapped') : ''}</span>
        <button type="button" onClick={closeSearch} aria-label={isAr ? '\u0625\u063a\u0644\u0627\u0642' : 'Close search'}>{'\u00d7'}</button>
      </div>}
      <pre ref={viewport} key={index} tabIndex={0} role="region" aria-label={output} dir="ltr"
        style={{ whiteSpace: wrap ? 'pre-wrap' : 'pre', overflowWrap: wrap ? 'anywhere' : 'normal' }}>
        <code>{match ? <>{match.before}<mark ref={mark}>{query}</mark>{match.after}</> : content}</code>
      </pre>
    </div>
  );
}
