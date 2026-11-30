import { useRef, useState } from 'react';
import { useTranslation } from '../../i18n/useTranslation';
import { type InputRequest } from '../../services/bridge';
import { useDialogA11y } from '../../utils/useDialogA11y';

interface CommandInputModalProps {
  request: InputRequest;
  onSubmit: (response: string) => Promise<void>;
  onCancel: () => Promise<void>;
}

export function CommandInputModal({ request, onSubmit, onCancel }: CommandInputModalProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const answerRef = useRef<HTMLInputElement>(null);
  const submitting = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  const run = async (action: () => Promise<void>) => {
    if (submitting.current) return;
    submitting.current = true;
    setBusy(true);
    setError('');
    try {
      await action();
      if (answerRef.current) answerRef.current.value = '';
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };

  const dialogRef = useDialogA11y(() => { void run(onCancel); });

  return (
    <div className="fixed inset-0 z-[60] grid place-items-center bg-black/65 p-4" dir={dir}>
      <form
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="ac-command-input-title"
        aria-describedby="ac-command-input-prompt"
        tabIndex={-1}
        onSubmit={event => {
          event.preventDefault();
          const answer = answerRef.current?.value ?? '';
          void run(() => onSubmit(answer));
        }}
        className="w-full max-w-md max-h-full overflow-auto space-y-4 rounded-xl border border-[var(--ac-border)] bg-[var(--ac-bg-window)] p-5 shadow-xl"
      >
        <h2 id="ac-command-input-title" className="text-base font-semibold">
          {isAr ? 'أمر بانتظار الإدخال' : 'Command awaiting input'}
        </h2>
        <p id="ac-command-input-prompt" dir="auto" className="whitespace-pre-wrap break-words rounded-md bg-[var(--ac-bg-code)] p-3 font-mono text-sm">
          {request.prompt}
        </p>
        <div className="space-y-1.5">
          <label htmlFor="ac-command-input-answer" className="text-sm font-medium">
            {request.is_password ? (isAr ? 'كلمة المرور' : 'Password') : (isAr ? 'الرد' : 'Response')}
          </label>
          <input
            ref={answerRef}
            id="ac-command-input-answer"
            type={request.is_password ? 'password' : 'text'}
            autoComplete="off"
            spellCheck={false}
            readOnly={busy}
            dir="auto"
            className="w-full rounded-md border border-[var(--ac-border)] bg-[var(--ac-bg-canvas)] px-3 py-2 text-sm"
          />
        </div>
        {error && <p role="alert" className="break-words text-sm text-[var(--ac-danger)]">{error}</p>}
        <div className="flex flex-wrap justify-end gap-2">
          <button
            type="button"
            disabled={busy}
            onClick={() => { void run(onCancel); }}
            className="rounded-md px-3 py-2 text-sm hover:bg-[var(--ac-control-hover)] disabled:opacity-50"
          >
            {isAr ? 'إيقاف الأمر' : 'Stop command'}
          </button>
          <button
            type="submit"
            disabled={busy}
            className="rounded-md bg-[var(--ac-gold)] px-3 py-2 text-sm font-semibold text-[var(--ac-gold-text)] disabled:opacity-50"
          >
            {isAr ? 'إرسال' : 'Send response'}
          </button>
        </div>
      </form>
    </div>
  );
}
