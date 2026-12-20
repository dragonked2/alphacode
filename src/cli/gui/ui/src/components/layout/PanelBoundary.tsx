import { Component, type ReactNode, type ErrorInfo } from 'react';
import { AlertTriangle, RotateCcw } from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';

interface Props {
  children: ReactNode;
  label: string;
  onClose?: () => void;
  resetKey?: string | null;
}

export class PanelBoundary extends Component<Props, { failed: boolean; retrying: boolean; errorMessage: string }> {
  state = { failed: false, retrying: false, errorMessage: '' };

  static getDerivedStateFromError(error: Error) {
    // Preserve retrying when the remounted child immediately fails again so
    // the fallback can explain that a plain retry did not recover it.
    return { failed: true, errorMessage: error.message };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`AlphaCode panel failed: ${this.props.label}`, error, info.componentStack);
  }

  componentDidUpdate(previous: Props) {
    if (this.state.failed && previous.resetKey !== this.props.resetKey) {
      this.setState({ failed: false, retrying: false, errorMessage: '' });
    } else if (!this.state.failed && this.state.retrying) {
      // A child survived the retry. Clear the retry marker so a later,
      // unrelated crash starts with the normal recovery guidance.
      this.setState({ retrying: false, errorMessage: '' });
    }
  }

  retryPanel() {
    this.setState({ failed: false, retrying: true, errorMessage: '' });
  }

  reloadPanel() {
    this.setState({ failed: false, retrying: false, errorMessage: '' });
  }

  render() {
    if (!this.state.failed) return this.props.children;
    const onRetry = this.state.retrying ? () => this.reloadPanel() : () => this.retryPanel();
    return <PanelError
      label={this.props.label}
      onClose={this.props.onClose}
      retrying={this.state.retrying}
      onRetry={onRetry}
      errorMessage={this.state.errorMessage}
    />;
  }
}

function PanelError({ label, onClose, onRetry, retrying, errorMessage }: Omit<Props, 'children'> & { onRetry: () => void; retrying: boolean; errorMessage: string }) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  return (
    <section className="ac-panel-error" aria-label={isAr ? 'استعادة الواجهة' : 'Panel recovery'}>
      <AlertTriangle size={24} aria-hidden="true" className="text-[var(--ac-warning)]" />
      <div role="alert">
        <h2 className="text-base font-semibold">{isAr ? `تعذر عرض ${label}` : `Could not display ${label}`}</h2>
        <p className="mt-2 text-sm text-[var(--ac-text-muted)]">
          {retrying
            ? (isAr ? 'تعذر استعادة هذه الواجهة. أعد تحميلها أو انتقل إلى عرض آخر ثم عُد إليها.' : 'The view failed again. Reload it, or switch views and return.')
            : (isAr ? 'حاول فتح هذه الواجهة مجددًا للمتابعة.' : 'Try opening this view again to continue.')}
        </p>
        {errorMessage && (
          <details className="mt-3 text-start text-xs">
            <summary className="cursor-pointer text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]">
              {isAr ? 'تفاصيل تقنية' : 'Technical details'}
            </summary>
            <pre dir="ltr" className="mt-2 max-h-32 overflow-auto overscroll-contain whitespace-pre-wrap break-words rounded-md border border-[var(--ac-border-subtle)] bg-[var(--ac-bg-code)] p-2 text-left font-mono text-[var(--ac-text-dim)]">{errorMessage}</pre>
          </details>
        )}
      </div>
      <div className="flex flex-wrap items-center justify-center gap-2">
        <button type="button" onClick={onRetry} className="flex min-h-11 items-center gap-2 rounded-lg border border-[var(--ac-border)] px-4 py-2.5 text-sm font-medium hover:bg-[var(--ac-control-hover)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-focus)]">
          <RotateCcw size={14} aria-hidden="true" />{retrying ? (isAr ? 'إعادة تحميل العرض' : 'Reload view') : (isAr ? 'إعادة المحاولة' : 'Try again')}
        </button>
        {onClose && <button type="button" onClick={onClose} className="min-h-11 rounded-lg px-4 py-2.5 text-sm font-medium hover:bg-[var(--ac-control-hover)] focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--ac-focus)]">{isAr ? 'إغلاق' : 'Close'}</button>}
      </div>
    </section>
  );
}
