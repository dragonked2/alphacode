import { useEffect, useState, type ReactNode } from 'react';
import { useTranslation } from '../i18n/useTranslation';
import type { TranslationKey } from '../i18n/en';
import { classifyErrorKind, type ErrorKind } from '../utils/errorRecovery';
import { copyTextToClipboard } from '../utils/helpers';

/**
 * One error surface for the whole GUI: a localized, actionable summary for
 * the common error classes (network / auth / rate-limit / context), with the
 * raw engine text kept as expandable, copyable detail for bug reports.
 * Unknown messages are shown verbatim — that slot also carries friendly
 * notices ("/doctor completed", slash-command output) that must not be
 * replaced by a generic headline.
 */
const SUMMARY_KEYS: Record<Exclude<ErrorKind, 'unknown'>, TranslationKey> = {
  network: 'errorNetwork',
  auth: 'errorAuth',
  'rate-limit': 'errorRateLimit',
  context: 'errorContext',
};

export function ErrorNotice({
  message,
  history,
  onDismiss,
  className,
  children,
}: {
  message: string;
  /** Earlier errors kept by the round-1 history; copied together. */
  history?: string[];
  onDismiss: () => void;
  className?: string;
  /** Extra actions (e.g. Retry stop / Force stop) rendered before Dismiss. */
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  useEffect(() => setCopyState('idle'), [message]);

  const kind = classifyErrorKind(message);
  const summary = kind === 'unknown' ? message : t(SUMMARY_KEYS[kind]);
  const detail = history && history.length > 1 ? history.join('\n') : message;

  return (
    <div className={`ac-inline-error ac-error-notice${className ? ` ${className}` : ''}`} data-error-kind={kind}>
      <div className="ac-error-notice-main">
        {/* key remounts the alert node when a new error replaces the old
            one, so assistive tech re-announces instead of staying silent. */}
        <span key={message} role="alert" className="whitespace-pre-line">{summary}</span>
        {history && history.length > 1 && (
          <span className="ac-error-notice-count">
            ({t('errorRecentCount', { count: history.length })})
          </span>
        )}
        {(kind !== 'unknown' || (history && history.length > 1)) && (
          <details className="ac-error-notice-details">
            <summary>{t('errorDetails')}</summary>
            <pre dir="auto">{detail}</pre>
          </details>
        )}
      </div>
      <button
        type="button"
        onClick={() => {
          void copyTextToClipboard(detail).then(ok => setCopyState(ok ? 'copied' : 'failed'));
        }}
      >
        {copyState === 'copied' ? t('errorCopied') : copyState === 'failed' ? t('errorCopyFailed') : t('errorCopyDetails')}
      </button>
      {children}
      <button type="button" onClick={onDismiss}>{t('errorDismiss')}</button>
    </div>
  );
}
