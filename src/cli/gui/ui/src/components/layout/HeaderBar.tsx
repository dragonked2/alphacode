import {
  Command,
  Moon,
  Sun,
  Loader2,
  SlidersHorizontal,
  PanelLeftClose,
  PanelLeft,
  Wrench,
  MessageSquare,
  Terminal,
  GitCompare,
  FolderTree,
  Shield,
  Users,
  LayoutList,
  Minus,
  Square,
  X,
} from 'lucide-react';
import { BrandMark } from './BrandMark';
import type { CSSProperties } from 'react';
import { memo } from 'react';
import { useApp } from '../../context/AppContext';
import { useTranslation, tx } from '../../i18n/useTranslation';
import { cn } from '../../utils/helpers';
import { themeBase } from '../../utils/themePacks';
import type { ConnectionStatus, ProviderDescriptor } from '../../services/bridge';

// Extend React CSSProperties to include Electron/Tauri-specific drag region
interface ExtCSS extends CSSProperties {
  WebkitAppRegion?: 'drag' | 'no-drag';
}

const drag: ExtCSS = { WebkitAppRegion: 'drag' };
const noDrag: ExtCSS = { WebkitAppRegion: 'no-drag' };

interface HeaderBarProps {
  connectionStatus: ConnectionStatus;
  toolCount?: number;
  artifactCount?: number;
  activeProvider?: string;
  providers?: ProviderDescriptor[];
}

export const HeaderBar = memo(function HeaderBar({
  connectionStatus,
  toolCount = 0,
  artifactCount = 0,
  activeProvider = '',
  providers = [],
}: HeaderBarProps) {
  const {
    theme,
    toggleTheme,
    setCommandPaletteOpen,
    setSettingsOpen,
    openSettingsSection,
    sidebarOpen,
    setSidebarOpen,
    activeTab,
    setActiveTab,
    toolsCatalogOpen,
    setToolsCatalogOpen,
    workflowOpen,
    setWorkflowOpen,
  } = useApp();
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const artifactCountLabel = isAr
    ? `الملفات المحفوظة: ${artifactCount}`
    : `${artifactCount} saved ${artifactCount === 1 ? 'file' : 'files'}`;
  const visibleArtifactCount = artifactCount > 99 ? '99+' : artifactCount;

  const statusConfig = {
    connected: { label: t('connected'), dot: 'var(--ac-success)' },
    connecting: { label: t('connecting'), dot: 'var(--ac-warning)' },
    disconnected: { label: t('disconnected'), dot: 'var(--ac-danger)' },
  }[connectionStatus];

  const ipc = (window as Window & { ipc?: { postMessage?: (message: string) => void } }).ipc;
  const nativeWindow = typeof ipc?.postMessage === 'function';

  const sendWindowEvent = (action: string) => {
    try {
      ipc?.postMessage?.(action);
    } catch (error) {
      console.warn('Window IPC error:', error);
    }
  };

  const handleHeaderMouseDown = (e: React.MouseEvent) => {
    if (!nativeWindow || e.button !== 0) return;
    const target = e.target as Element | null;
    if (
      target?.closest('button') ||
      target?.closest('input') ||
      target?.closest('select') ||
      target?.closest('nav')
    ) {
      return;
    }
    sendWindowEvent('drag');
  };

  const handleHeaderDoubleClick = (e: React.MouseEvent) => {
    if (!nativeWindow || e.button !== 0) return;
    const target = e.target as Element | null;
    if (
      target?.closest('button') ||
      target?.closest('input') ||
      target?.closest('select') ||
      target?.closest('nav')
    ) {
      return;
    }
    sendWindowEvent('maximize');
  };

  const NAV_TABS = [
    { id: 'chat' as const, label: tx(isAr, 'headerBarChat_b26d89'), icon: MessageSquare },
    { id: 'terminal' as const, label: tx(isAr, 'appTerminal_f15f17'), icon: Terminal },
    { id: 'diff' as const, label: tx(isAr, 'headerBarDiffs_ab8268'), icon: GitCompare },
    { id: 'explorer' as const, label: tx(isAr, 'appFiles_ed3e85'), icon: FolderTree },
    { id: 'recon' as const, label: tx(isAr, 'headerBarRecon_f2d7d4'), icon: Shield },
    { id: 'swarm' as const, label: tx(isAr, 'headerBarSwarm_48c4cb'), icon: Users },
  ];

  return (
    <header
      onMouseDown={handleHeaderMouseDown}
      onDoubleClick={handleHeaderDoubleClick}
      className="ac-header relative grid items-center gap-x-3 px-3 w-full min-w-0 shrink-0 select-none border-b"
      style={{
        background: 'var(--ac-bg-window)',
        borderColor: 'var(--ac-border)',
        ...drag,
      } as CSSProperties}
    >
      <div className="ac-header-brand flex items-center gap-2 min-w-0">
        {/* Sidebar toggle */}
        <button
          type="button"
          onClick={() => setSidebarOpen(!sidebarOpen)}
          style={noDrag as CSSProperties}
          className={cn(
            'p-1.5 rounded-lg transition-colors shrink-0 cursor-pointer',
            'hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
          )}
          title={t('cmdToggleSidebar')}
          aria-label={t('cmdToggleSidebar')}
          aria-expanded={sidebarOpen}
          aria-controls={sidebarOpen ? 'workspace-sidebar' : undefined}
        >
          {sidebarOpen ? <PanelLeftClose size={16} /> : <PanelLeft size={16} />}
        </button>

        {/* Logo + Title */}
        <div
          className="flex items-center gap-2 mr-1 shrink-0"
          style={drag as CSSProperties}
        >
          <BrandMark />
          <span className="text-[13px] font-semibold tracking-tight hidden sm:inline" style={{ color: 'var(--ac-text)' }}>
            {t('appTitle')}
          </span>
        </div>

      </div>

      {/* View Switcher Tabs */}
      <nav
        aria-label={tx(isAr, 'headerBarWorkspaceViews_ff786f')}
        onKeyDown={event => {
          if (event.defaultPrevented || event.nativeEvent.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
          const buttons = Array.from(event.currentTarget.querySelectorAll('button'));
          const index = buttons.indexOf(event.target as HTMLButtonElement);
          if (index < 0) return;
          let next: number;
          if (event.key === 'Home') next = 0;
          else if (event.key === 'End') next = buttons.length - 1;
          else if (event.key === 'ArrowRight') next = (index + (isAr ? -1 : 1) + buttons.length) % buttons.length;
          else if (event.key === 'ArrowLeft') next = (index + (isAr ? 1 : -1) + buttons.length) % buttons.length;
          else return;
          event.preventDefault();
          buttons[next].focus({ preventScroll: true });
          buttons[next].scrollIntoView({ block: 'nearest', inline: 'nearest' });
        }}
        className="ac-header-nav flex items-center gap-1 min-w-0"
        style={{
          ...noDrag,
        } as CSSProperties}
      >
        {NAV_TABS.map(tab => {
          const Icon = tab.icon;
          const isActive = activeTab === tab.id;
          return (
            <button
              type="button"
              key={tab.id}
              onClick={() => setActiveTab(tab.id)}
              aria-current={isActive ? 'page' : undefined}
              aria-label={tab.label}
              title={tab.label}
              className={cn(
                'ac-view-tab flex items-center justify-center gap-1.5 text-xs font-medium transition-colors cursor-pointer',
                isActive ? 'text-[var(--ac-text)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
              )}
            >
              <Icon size={15} aria-hidden="true" />
              <span className="ac-view-tab-label">{tab.label}</span>
            </button>
          );
        })}
      </nav>

      <div className="ac-header-actions flex items-center justify-end gap-1 min-w-0">
        <button
          type="button"
          onClick={() => setToolsCatalogOpen(true)}
          aria-pressed={toolsCatalogOpen}
          aria-label={tx(isAr, 'headerBarTools_dcc700')}
          title={tx(isAr, 'composerBrowseAlphacodeToolsSkillsCtrl_da5768')}
          aria-keyshortcuts="Control+T Meta+T"
          className="ac-hbtn"
        >
          <Wrench size={15} aria-hidden="true" />
          <span className="hidden lg:inline">{tx(isAr, 'headerBarTools_dcc700')}</span>
          {toolCount > 0 && <span className="ac-hbtn-count">{toolCount}</span>}
        </button>

        <button
          type="button"
          onClick={() => setWorkflowOpen(!workflowOpen)}
          aria-pressed={workflowOpen}
          aria-controls={workflowOpen ? 'workflow-panel' : undefined}
          aria-label={artifactCount > 0 ? `${t('workflowPanel')}, ${artifactCountLabel}` : t('workflowPanel')}
          title={artifactCount > 0 ? `${t('workflowPanel')} · ${artifactCountLabel}` : t('workflowPanel')}
          className="ac-hbtn"
        >
          <LayoutList size={15} aria-hidden="true" />
          <span className="hidden xl:inline">{t('workflowPanel')}</span>
          {artifactCount > 0 && <span className="ac-hbtn-count" aria-hidden="true">{visibleArtifactCount}</span>}
        </button>

        {/* Connection: quiet while healthy, loud only when something needs attention. */}
        {(() => {
          const configuredOAuth = providers.filter(p => p.configured && p.account);
          const label =
            connectionStatus === 'connected' && activeProvider ? activeProvider : statusConfig.label;
          const accounts = configuredOAuth.map(p => `${p.name}: ${p.account}`).join('\n');
          const tooltip = [statusConfig.label, activeProvider, accounts].filter(Boolean).join('\n');
          return (
            <button
              type="button"
              onClick={() => openSettingsSection('providers')}
              title={tooltip}
              aria-label={`${statusConfig.label}${activeProvider ? ` · ${activeProvider}` : ''}`}
              aria-busy={connectionStatus === 'connecting'}
              data-status={connectionStatus}
              className="ac-conn ac-header-connection"
            >
              {connectionStatus === 'connecting' ? (
                <Loader2 size={12} aria-hidden="true" className="spin shrink-0" />
              ) : (
                <span aria-hidden="true" className="ac-conn-dot" style={{ background: statusConfig.dot }} />
              )}
              <span className="ac-connection-label truncate" aria-live="polite" aria-atomic="true">{label}</span>
            </button>
          );
        })()}

        <div className="flex items-center gap-1 shrink-0" style={noDrag as CSSProperties}>
          <button
            type="button"
            onClick={toggleTheme}
            className="ac-hbtn ac-hbtn--icon ac-optional-header-control"
            title={t('themeToggle')}
            aria-label={t('themeToggle')}
          >
            {themeBase(theme) === 'dark' ? <Sun size={15} aria-hidden="true" /> : <Moon size={15} aria-hidden="true" />}
          </button>

          <button
            type="button"
            onClick={() => setCommandPaletteOpen(true)}
            className="ac-hbtn ac-hbtn--icon ac-optional-header-control"
            title={`${t('commandPalette')} (Ctrl+Shift+P)`}
            aria-label={t('commandPalette')}
            aria-keyshortcuts="Control+Shift+P Meta+Shift+P"
          >
            <Command size={15} aria-hidden="true" />
          </button>

          <button
            type="button"
            onClick={() => setSettingsOpen(true)}
            className="ac-hbtn ac-hbtn--icon"
            title={t('settings')}
            aria-label={t('settings')}
          >
            <SlidersHorizontal size={15} aria-hidden="true" />
          </button>
        </div>

        {nativeWindow && <>
        <span aria-hidden="true" className="w-px h-4 bg-[var(--ac-border)] mx-2 shrink-0" />

        {/* Native Window Controls */}
        <div className="flex items-center gap-0.5 shrink-0" style={noDrag as CSSProperties}>
          <button
            type="button"
            onClick={() => sendWindowEvent('minimize')}
            className="h-8 w-8 flex items-center justify-center rounded-lg hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] transition cursor-pointer"
            title={tx(isAr, 'headerBarMinimize_0bdfd7')}
            aria-label={tx(isAr, 'headerBarMinimize_0bdfd7')}
          >
            <Minus size={13} aria-hidden="true" />
          </button>
          <button
            type="button"
            onClick={() => sendWindowEvent('maximize')}
            className="h-8 w-8 flex items-center justify-center rounded-lg hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] transition cursor-pointer"
            title={tx(isAr, 'headerBarMaximizeRestore_b7230d')}
            aria-label={tx(isAr, 'headerBarMaximizeRestore_b7230d')}
          >
            <Square size={12} aria-hidden="true" />
          </button>
          <button
            type="button"
            onClick={() => sendWindowEvent('close')}
            className="h-8 w-8 flex items-center justify-center rounded-lg hover:bg-[var(--ac-danger-solid)] hover:text-[var(--ac-on-danger)] text-[var(--ac-text-muted)] transition cursor-pointer"
            title={tx(isAr, 'close')}
            aria-label={tx(isAr, 'close')}
          >
            <X size={14} aria-hidden="true" />
          </button>
        </div>
        </>}
      </div>
    </header>
  );
});
