import { useEffect, useMemo, useState } from 'react';
import { Download, RotateCcw } from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge } from '../../services/bridge';
import { sanitizePreviewHtml } from '../../utils/previewSanitizer';

export function isMediaFile(path: string) {
  return /\.(png|jpe?g|gif|webp|avif|mp4|m4v|webm|ogv|pdf)$/i.test(path);
}

export function isHtmlFile(path: string) {
  return /\.html?$/i.test(path);
}

export function HtmlPreview({ source, title }: { source: string; title: string }) {
  const documentSource = useMemo(() => {
    // `sanitizePreviewHtml` reduces the untrusted file to an explicit tag and
    // attribute whitelist (no scripts, no event handlers, no javascript: URLs)
    // and returns escaped text, so no input markup is ever re-parsed here.
    // The frame is still sandboxed with an opaque origin and a strict CSP;
    // this is defence in depth for a future CSP regression.
    const body = sanitizePreviewHtml(source);

    // The frame has an opaque origin. Its static preview can show embedded
    // `data:` images and the remote `https:` images the sanitizer
    // deliberately preserves (the one permitted network fetch), with no
    // scripts, no styles — the sanitizer strips `style` attributes and
    // elements, so the CSP needs no 'unsafe-inline' — and no navigation.
    return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self' data: https:; style-src 'none'; base-uri 'none'; form-action 'none'">${body}`;
  }, [source]);

  return <iframe title={title} sandbox="" srcDoc={documentSource} className="min-h-80 w-full flex-1 bg-white" />;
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
      if (current) setState({ key: requestKey, status: 'error', message: error instanceof Error ? error.message : String(error) });
    });
    return () => {
      current = false;
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [path, workingDir, requestKey]);

  if (state.status === 'loading') {
    return <p role="status" className="p-4 text-sm text-[var(--ac-text-muted)]">{isAr ? 'جارٍ تحميل المعاينة…' : 'Loading preview…'}</p>;
  }
  if (state.status === 'error') {
    return (
      <div className="ac-inline-error">
        <span role="alert">{state.message}</span>
        <button type="button" onClick={() => setAttempt(current => current + 1)}>
          <RotateCcw size={12} aria-hidden="true" /> {isAr ? 'إعادة المحاولة' : 'Retry'}
        </button>
      </div>
    );
  }

  return (
    <div className="flex min-h-full min-w-0 flex-col bg-[var(--ac-bg-canvas)]">
      <div className="flex justify-end p-2">
        <a download={filename} href={state.url} className="inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]">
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
