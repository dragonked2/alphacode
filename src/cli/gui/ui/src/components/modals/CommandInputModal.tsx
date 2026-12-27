import { useRef, useState } from 'react';
import { useTranslation, tx } from '../../i18n/useTranslation';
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

  const dialogRef = useDialogA11y(() => { void run(onCancel); }, () => !busy);

  return (
    <div className="ac-backdrop fixed inset-0 z-[60] grid place-items-center p-4" dir={dir}>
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
        className="ac-dialog ac-dialog-pad w-full max-w-md max-h-full overflow-auto space-y-4"
      >
        <h2 id="ac-command-input-title" className="text-base font-semibold">
          {tx(isAr, 'commandInputModalCommandAwaitingInput_2a7849')}
        </h2>
        <p id="ac-command-input-prompt" dir="auto" className="ac-prompt-block whitespace-pre-wrap break-words font-mono text-[13px]">
          {request.prompt}
        </p>
        <div className="space-y-2">
          <label htmlFor="ac-command-input-answer" className="block text-xs font-medium text-[var(--ac-text-muted)]">
            {request.is_password ? (tx(isAr, 'commandInputModalPassword_1b1808')) : (tx(isAr, 'commandInputModalResponse_74c2bf'))}
          </label>
          <input
            ref={answerRef}
            id="ac-command-input-answer"
            type={request.is_password ? 'password' : 'text'}
            autoComplete="off"
            spellCheck={false}
            readOnly={busy}
            dir="auto"
            className="ac-field w-full"
          />
        </div>
        {error && <p role="alert" className="break-words text-sm text-[var(--ac-danger)]">{error}</p>}
        <div className="flex flex-wrap justify-end gap-2">
          <button
            type="button"
            disabled={busy}
            onClick={() => { void run(onCancel); }}
            className="ac-mbtn"
          >
            {tx(isAr, 'commandInputModalStopCommand_8285aa')}
          </button>
          <button
            type="submit"
            disabled={busy}
            className="ac-pbtn"
          >
            {tx(isAr, 'commandInputModalSendResponse_f9cd0a')}
          </button>
        </div>
      </form>
    </div>
  );
}
