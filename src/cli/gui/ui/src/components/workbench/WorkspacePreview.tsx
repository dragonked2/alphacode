import { useEffect, useState } from 'react';
import { Download, RotateCcw } from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { errorMessage } from '../../utils/helpers';
import { bridge } from '../../services/bridge';

const SAFE_PREVIEW_STYLES = `
  :root { color-scheme: light; font: 16px/1.6 system-ui, sans-serif; }
  body { box-sizing: border-box; max-width: 76rem; margin: 0 auto; padding: 1.5rem clamp(1rem, 4vw, 3rem); color: #20242a; overflow-wrap: anywhere; }
  img { max-width: 100%; height: auto; }
  a { color: #175ea8; text-underline-offset: .15em; }
  pre { max-width: 100%; overflow: auto; padding: 1rem; border: 1px solid #d8dde5; border-radius: .5rem; background: #f4f6f8; }
  code { font-family: ui-monospace, SFMono-Regular, Consolas, monospace; }
  :not(pre) > code { padding: .1em .3em; border-radius: .25em; background: #eef1f4; }
  table { display: block; max-width: 100%; overflow: auto; border-collapse: collapse; }
  th, td { padding: .4rem .65rem; border: 1px solid #cbd1d9; text-align: start; }
  th { background: #f1f3f6; }
  blockquote { margin-inline: 0; padding-inline-start: 1rem; border-inline-start: .2rem solid #aab4c0; color: #505a66; }
  @media (max-width: 40rem) { body { padding: 1rem; } }
`;

export function isMediaFile(path: string) {
  return /\.(png|jpe?g|gif|webp|avif|mp4|m4v|webm|ogv|pdf)$/i.test(path);
}

export function isHtmlFile(path: string) {
  return /\.html?$/i.test(path);
}

export function HtmlPreview({ source, title }: { source: string; title: string }) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const [attempt, setAttempt] = useState(0);
  const [sanitized, setSanitized] = useState<
    | { source: string; status: 'loading' }
    | { source: string; status: 'ready'; documentSource: string }
    | { source: string; status: 'error' }
  >({ source, status: 'loading' });
  const current = sanitized.source === source ? sanitized : { source, status: 'loading' as const };
  useEffect(() => {
    let current = true;
    // The sanitizer is loaded only when an HTML preview is actually opened.
    setSanitized({ source, status: 'loading' });
    void import('../../utils/previewSanitizer').then(({ sanitizePreviewHtml }) => {
      if (!current) return;
      const body = sanitizePreviewHtml(source);
      const styleNonce = crypto.randomUUID().replaceAll('-', '');
      const documentSource = `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self' data: https:; style-src 'nonce-${styleNonce}'; base-uri 'none'; form-action 'none'"><style nonce="${styleNonce}">${SAFE_PREVIEW_STYLES}</style>${body}`;
      setSanitized({ source, status: 'ready', documentSource });
    }).catch(() => {
      if (current) setSanitized({ source, status: 'error' });
    });
    return () => { current = false; };
  }, [source, attempt]);

  if (current.status === 'loading') {
    return <p role="status" className="p-4 text-sm text-[var(--ac-text-muted)]">{isAr ? 'جارٍ تجهيز معاينة HTML الآمنة…' : 'Loading safe HTML preview…'}</p>;
  }
  if (current.status === 'error') {
    return (
      <div className="ac-inline-error">
        <span role="alert">{isAr ? 'تعذر تجهيز معاينة HTML آمنة. لم يتغير الملف الأصلي.' : 'Could not prepare a safe HTML preview. The source file is unchanged.'}</span>
        <button type="button" onClick={() => setAttempt(value => value + 1)}>
          <RotateCcw size={12} aria-hidden="true" /> {isAr ? 'إعادة المحاولة' : 'Retry preview'}
        </button>
      </div>
    );
  }

  return <iframe title={title} sandbox="" srcDoc={current.documentSource} className="min-h-80 w-full flex-1 bg-white" />;
}

type MediaState = { key: string } & (
  | { status: 'loading' }
  | { status: 'ready'; url: string; mime: string }
  | { status: 'error'; message: string }
);

export function WorkspaceMedia({ path, workingDir }: { path: string; workingDir: string }) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const [attempt, setAttempt] = useState(0);
  const requestKey = JSON.stringify([workingDir, path, attempt]);
  const [storedState, setState] = useState<MediaState>({ key: requestKey, status: 'loading' });
  const state: MediaState = storedState.key === requestKey
    ? storedState : { key: requestKey, status: 'loading' };
  const [playbackError, setPlaybackError] = useState(false);
  const filename = path.split(/[\\/]/).pop() || path;

  useEffect(() => {
    let current = true;
    let url = '';
    const controller = new AbortController();
    setState({ key: requestKey, status: 'loading' });
    setPlaybackError(false);
    bridge.previewMedia(path, workingDir, controller.signal).then(blob => {
      if (!current) return;
      url = URL.createObjectURL(blob);
      setState({ key: requestKey, status: 'ready', url, mime: blob.type });
    }).catch(error => {
      if (current) setState({
        key: requestKey,
        status: 'error',
        message: errorMessage(error, isAr ? 'تعذر تحميل المعاينة.' : 'Could not load the preview.'),
      });
    });
    return () => {
      current = false;
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [path, workingDir, requestKey, isAr]);

  if (state.status === 'loading') {
    return <p role="status" className="p-4 text-sm text-[var(--ac-text-muted)]">{isAr ? 'جارٍ تحميل المعاينة…' : 'Loading preview…'}</p>;
  }
  if (state.status === 'error') {
    return (
      <div className="ac-inline-error">
        <div role="alert">
          <p>{isAr
            ? 'تعذّر تحميل معاينة الملف. تحقّق من أن الملف ما زال متاحًا ثم أعد المحاولة.'
            : 'Could not load this preview. Check that the file is still available, then retry.'}</p>
          {state.message && (
            <details className="mt-2 text-xs">
              <summary className="min-h-10 w-fit cursor-pointer py-2 text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-focus)]">
                {isAr ? 'تفاصيل تقنية' : 'Technical details'}
              </summary>
              <pre dir="ltr" className="mt-1 max-h-32 max-w-full overflow-auto overscroll-contain whitespace-pre-wrap break-words text-left font-mono">{state.message}</pre>
            </details>
          )}
        </div>
        <button type="button" onClick={() => setAttempt(current => current + 1)}>
          <RotateCcw size={12} aria-hidden="true" /> {isAr ? 'إعادة المحاولة' : 'Retry'}
        </button>
      </div>
    );
  }

  return (
    <div className="flex min-h-full min-w-0 flex-col bg-[var(--ac-bg-canvas)]">
      <div className="flex justify-end p-2">
        <a download={filename} href={state.url} className="inline-flex min-h-11 items-center gap-1.5 rounded-md px-3 py-2 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-focus)]">
          <Download size={14} aria-hidden="true" /> {isAr ? 'تنزيل' : 'Download'}
        </a>
      </div>
      {playbackError ? (
        <p role="alert" className="p-4 text-sm text-[var(--ac-text-muted)]">
          {isAr ? 'يتعذر عرض هذا الملف هنا. يمكنك تنزيله.' : 'This file could not be displayed here. You can download it above.'}
        </p>
      ) : state.mime.startsWith('image/') ? (
        <img src={state.url} alt={filename} className="mx-auto max-h-[65vh] max-w-full object-contain p-2" onError={() => setPlaybackError(true)} />
      ) : state.mime.startsWith('video/') ? (
        <video src={state.url} aria-label={filename} controls playsInline preload="metadata" className="mx-auto max-h-[65vh] w-full" onError={() => setPlaybackError(true)} />
      ) : (
        // Media/PDF preview of a blob the app itself created. Sandboxed like
        // the HTML preview; `allow-scripts` is the one token the built-in
        // PDF viewers need to run at all (Chrome's viewer is script-driven),
        // and without `allow-same-origin` the frame keeps an opaque origin,
        // so document scripts still cannot reach the app.
        <iframe src={state.url} title={filename} sandbox="allow-scripts" className="min-h-[60vh] w-full flex-1 bg-white" />
      )}
    </div>
  );
}
