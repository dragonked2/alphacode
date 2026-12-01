import { Component, type ReactNode } from 'react';
import { useTranslation } from '../../i18n/useTranslation';

interface Props {
  children: ReactNode;
  label: string;
  onClose?: () => void;
}

export class PanelBoundary extends Component<Props, { failed: boolean }> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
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
    <div className="ac-inline-error">
      <span role="alert">{isAr ? `تعذر فتح ${label}` : `Could not open ${label}.`}</span>
      <button type="button" onClick={onRetry}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
      {onClose && <button type="button" onClick={onClose}>{isAr ? 'إغلاق' : 'Close'}</button>}
    </div>
  );
}
