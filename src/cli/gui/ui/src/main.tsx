import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App';
import { AppProvider } from './context/AppContext';
import { I18nProvider } from './i18n/useTranslation';
import { PanelBoundary } from './components/layout/PanelBoundary';
import '@fontsource-variable/inter/wght.css';
import '@fontsource-variable/noto-sans-arabic/wght.css';
import './index.css';

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <I18nProvider>
      <AppProvider>
        <PanelBoundary label="AlphaCode">
          <App />
        </PanelBoundary>
      </AppProvider>
    </I18nProvider>
  </React.StrictMode>,
);
