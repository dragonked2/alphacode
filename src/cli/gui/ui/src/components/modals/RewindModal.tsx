import { useEffect, useRef, useState } from 'react';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge, type RewindPoint } from '../../services/bridge';
import { useDialogA11y } from '../../utils/useDialogA11y';

interface RewindModalProps {
  sessionId: string;
  onClose: () => void;
  onRefreshError: (message: string) => void;
}

export function RewindModal({ sessionId, onClose, onRefreshError }: RewindModalProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const [points, setPoints] = useState<RewindPoint[]>();
  const [selected, setSelected] = useState<number>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const [error, setError] = useState('');
  const dialogRef = useDialogA11y(() => { if (!busy) onClose(); });

  useEffect(() => {
    let current = true;
    setPoints(undefined);
    setSelected(undefined);
    setError('');
    void bridge.listRewindPoints(sessionId).then(result => {
      if (current) setPoints(result.slice(0, -1).reverse());
    }).catch(err => {
      if (current) setError(err instanceof Error ? err.message : String(err));
    });
    return () => { current = false; };
  }, [sessionId]);

  const rewind = async () => {
    if (pending.current || selected === undefined) return;
    pending.current = true;
    setBusy(true);
    setError('');
    try {
      await bridge.executeSlashCommand('/rewind', selected, sessionId);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
      pending.current = false;
      return;
    }
    try {
      await bridge.fetchTranscript(sessionId);
    } catch {
      onRefreshError(isAr
        ? 'تم التراجع، لكن تعذّر تحديث المحادثة. أعد فتحها لرؤية الرسائل الحالية.'
        : 'Rewind succeeded, but the history could not refresh. Reopen this chat to see the current messages.');
    }
    pending.current = false;
    onClose();
  };

  return (
    <div className="fixed inset-0 z-50 grid place-items-center bg-black/65 p-4" dir={dir}>
      <form
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="ac-rewind-title"
        tabIndex={-1}
        onSubmit={event => { event.preventDefault(); void rewind(); }}
        className="flex w-full max-w-xl max-h-full flex-col gap-4 rounded-xl border border-[var(--ac-border)] bg-[var(--ac-bg-window)] p-5 shadow-xl"
      >
        <h2 id="ac-rewind-title" className="text-base font-semibold">
          {isAr ? 'التراجع في المحادثة' : 'Rewind conversation'}
        </h2>
        {points && points.length > 0 ? (
          <fieldset disabled={busy} className="min-h-0 space-y-2 overflow-y-auto p-1">
            <legend className="mb-2 text-sm text-[var(--ac-text-muted)]">
              {isAr ? 'اختر آخر رسالة تريد الاحتفاظ بها.' : 'Choose the last message to keep.'}
            </legend>
            {points.map(point => (
              <label key={point.index} className="flex gap-3 rounded-md border border-[var(--ac-border)] p-3 hover:bg-[var(--ac-control-hover)]">
                <input
                  type="radio"
                  name="rewind-point"
                  checked={selected === point.index}
                  onChange={() => setSelected(point.index)}
                />
                <span className="min-w-0">
                  <span className="block text-xs font-semibold">
                    {point.role === 'user' ? (isAr ? 'أنت' : 'You') : 'AlphaCode'}
                  </span>
                  <span className="text-sm break-words text-[var(--ac-text-muted)]" dir="auto">{point.preview}</span>
                </span>
              </label>
            ))}
          </fieldset>
        ) : !error && (
          <p role="status" className="text-sm text-[var(--ac-text-muted)]">
            {points
              ? (isAr ? 'لا توجد رسائل سابقة للتراجع إليها.' : 'No earlier messages to rewind to.')
              : (isAr ? 'جارٍ تحميل الرسائل…' : 'Loading earlier messages…')}
          </p>
        )}
        {error && <p role="alert" className="break-words text-sm text-[var(--ac-danger)]">{error}</p>}
        <div className="flex shrink-0 flex-wrap justify-end gap-2">
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            className="rounded-md px-3 py-2 text-sm hover:bg-[var(--ac-control-hover)] disabled:opacity-50"
          >
            {isAr ? 'إلغاء' : 'Cancel'}
          </button>
          {points && points.length > 0 && (
            <button
              type="submit"
              disabled={busy || selected === undefined}
              className="rounded-md bg-[var(--ac-gold)] px-3 py-2 text-sm font-semibold text-[var(--ac-gold-text)] disabled:opacity-50"
            >
              {busy ? (isAr ? 'جارٍ التراجع…' : 'Rewinding…') : (isAr ? 'التراجع إلى هذه الرسالة' : 'Rewind to this message')}
            </button>
          )}
        </div>
      </form>
    </div>
  );
}
