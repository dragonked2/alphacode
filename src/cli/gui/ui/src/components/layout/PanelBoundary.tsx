import { Component, type ReactNode, type ErrorInfo } from 'react';
import { AlertTriangle, RotateCcw } from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';

interface Props {
  children: ReactNode;
  label: string;
  onClose?: () => void;
  resetKey?: string | null;
}

export class PanelBoundary extends Component<Props, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`AlphaCode panel failed: ${this.props.label}`, error, info.componentStack);
  }

  componentDidUpdate(previous: Props) {
    if (this.state.failed && previous.resetKey !== this.props.resetKey) {
      this.setState({ failed: false });
    }
  }

  render() {
    if (!this.state.failed) return this.props.children;
    return <PanelError label={this.props.label} onClose={this.props.onClose} onRetry={() => this.setState({ failed: false })} />;
  }
}

function PanelError({ label, onClose, onRetry }: Omit<Props, 'children'> & { onRetry: () => void }) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  return (
    <section className="ac-panel-error" aria-label={isAr ? 'استعادة الواجهة' : 'Panel recovery'}>
      <AlertTriangle size={24} aria-hidden="true" className="text-[var(--ac-warning)]" />
      <div role="alert">
        <h2 className="text-base font-semibold">{isAr ? `تعذر عرض ${label}` : `Could not display ${label}`}</h2>
        <p className="mt-2 text-sm text-[var(--ac-text-muted)]">
          {isAr ? 'حاول فتح هذه الواجهة مجددًا للمتابعة.' : 'Try opening this view again to continue.'}
        </p>
      </div>
      <div className="flex flex-wrap items-center justify-center gap-2">
        <button type="button" onClick={onRetry} className="flex items-center gap-2 rounded-lg border border-[var(--ac-border)] px-3 py-2 text-sm hover:bg-[var(--ac-control-hover)]">
          <RotateCcw size={14} aria-hidden="true" />{isAr ? 'إعادة المحاولة' : 'Try again'}
        </button>
        {onClose && <button type="button" onClick={onClose} className="rounded-lg px-3 py-2 text-sm hover:bg-[var(--ac-control-hover)]">{isAr ? 'إغلاق' : 'Close'}</button>}
      </div>
    </section>
  );
}
