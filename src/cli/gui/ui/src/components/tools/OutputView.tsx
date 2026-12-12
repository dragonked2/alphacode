import { useLayoutEffect, useRef, useState } from 'react';
import { outputPage } from '../../utils/outputPage';

export function OutputView({ text, isAr, tail = false, source = false }: {
  text: string;
  isAr: boolean;
  tail?: boolean;
  source?: boolean;
}) {
  const [requested, setRequested] = useState<number | 'last' | null>(null);
  const viewport = useRef<HTMLPreElement>(null);
  const position = requested ?? (tail ? 'last' : 0);
  const [wrap, setWrap] = useState(!source);
  const { count, index, content } = outputPage(text, position);
  useLayoutEffect(() => {
    const element = viewport.current;
    if (element) element.scrollTop = position === 'last' ? element.scrollHeight : 0;
  }, [index, position]);
  const output = isAr ? 'المخرجات' : 'Output';
  const first = isAr ? 'الأولى' : 'First';
  const last = isAr ? 'الأخيرة' : 'Last';
  return (
    <div className="ac-output-view">
      {(count > 1 || text.length > 160) && <div className="ac-output-actions" role="group" aria-label={output}>
        {count > 1 && <>
          <button type="button" disabled={!index} onClick={() => setRequested(0)}>{first}</button>
          <button type="button" disabled={!index} onClick={() => setRequested(index - 1)}>
            {isAr ? 'السابقة' : 'Previous'}
          </button>
          <span role="status" dir="ltr">{index + 1} / {count}</span>
          <button type="button" disabled={index === count - 1} onClick={() => setRequested(index + 1)}>
            {isAr ? 'التالية' : 'Next'}
          </button>
          <button type="button" onClick={() => {
            setRequested('last');
            if (index === count - 1 && viewport.current) viewport.current.scrollTop = viewport.current.scrollHeight;
          }}>{last}</button>
        </>}
        <button type="button" aria-pressed={wrap} onClick={() => setWrap(value => !value)}>
          {isAr ? 'التفاف النص' : 'Wrap lines'}
        </button>
      </div>}
      <pre ref={viewport} key={index} tabIndex={0} role="region" aria-label={output} dir="ltr"
        style={{ whiteSpace: wrap ? 'pre-wrap' : 'pre', overflowWrap: wrap ? 'anywhere' : 'normal' }}>
        <code>{content}</code>
      </pre>
    </div>
  );
}
