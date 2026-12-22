import { createContext, useContext, useState, useCallback, useEffect, useMemo, ReactNode } from 'react';
import { bridge } from '../services/bridge';

export type Theme = 'dark' | 'light';
export type MainViewTab = 'chat' | 'terminal' | 'diff' | 'explorer' | 'recon' | 'swarm';
export type SettingsSection =
  | 'providers'
  | 'models'
  | 'connectors'
  | 'config'
  | 'doctor'
  | 'memory'
  | 'workspace'
  | 'appearance';

interface AppCtx {
  theme: Theme;
  setTheme: (v: Theme) => void;
  toggleTheme: () => void;
  sidebarOpen: boolean;
  setSidebarOpen: (v: boolean) => void;
  restoreSidebarPreference: (v: boolean) => void;
  workflowOpen: boolean;
  setWorkflowOpen: (v: boolean) => void;
  commandPaletteOpen: boolean;
  setCommandPaletteOpen: (v: boolean) => void;
  settingsOpen: boolean;
  setSettingsOpen: (v: boolean) => void;
  settingsSection: SettingsSection;
  setSettingsSection: (s: SettingsSection) => void;
  openSettingsSection: (s: SettingsSection) => void;
  toolsCatalogOpen: boolean;
  setToolsCatalogOpen: (v: boolean) => void;
  activeTab: MainViewTab;
  setActiveTab: (tab: MainViewTab) => void;
  fontSize: number;
  setFontSize: (n: number) => void;
}

const AppContext = createContext<AppCtx>(null!);
const STORAGE_KEYS = {
  theme: 'alphacode.gui.theme',
  sidebarOpen: 'alphacode.gui.sidebarOpen',
  fontSize: 'alphacode.gui.fontSize',
};

function readBool(key: string, fallback: boolean): boolean {
  try {
    const val = localStorage.getItem(key);
    if (val === 'true') return true;
    if (val === 'false') return false;
  } catch {
    // Ignore storage errors
  }
  return fallback;
}

export function AppProvider({ children }: { children: ReactNode }) {
  const [theme, setThemeState] = useState<Theme>(() => {
    try {
      return localStorage.getItem(STORAGE_KEYS.theme) === 'light' ? 'light' : 'dark';
    } catch {
      return 'dark';
    }
  });
  const [compact, setCompact] = useState(() => window.matchMedia('(max-width: 960px)').matches);
  const [desktopSidebarOpen, setDesktopSidebarOpen] = useState(() => readBool(STORAGE_KEYS.sidebarOpen, true));
  const [compactSidebarOpen, setCompactSidebarOpen] = useState(false);
  const sidebarOpen = compact ? compactSidebarOpen : desktopSidebarOpen;

  useEffect(() => {
    const viewport = window.matchMedia('(max-width: 960px)');
    const sync = () => {
      setCompact(viewport.matches);
      if (!viewport.matches) setCompactSidebarOpen(false);
    };
    viewport.addEventListener('change', sync);
    return () => viewport.removeEventListener('change', sync);
  }, []);
  const [workflowOpen, setWorkflowOpenState] = useState(false);
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>('providers');
  const [toolsCatalogOpen, setToolsCatalogOpen] = useState(false);
  const [activeTab, setActiveTab] = useState<MainViewTab>('chat');
  const [fontSize, setFontSizeState] = useState(() => {
    try {
      const n = Number(localStorage.getItem(STORAGE_KEYS.fontSize));
      return Number.isFinite(n) && n >= 10 && n <= 24 ? n : 14;
    } catch {
      return 14;
    }
  });

  useEffect(() => {
    document.documentElement.classList.toggle('light', theme === 'light');
    try {
      localStorage.setItem(STORAGE_KEYS.theme, theme);
    } catch {
      // Ignore storage errors
    }
  }, [theme]);

  useEffect(() => {
    document.documentElement.style.fontSize = String(fontSize / 14 * 100) + '%';
  }, [fontSize]);

  const setTheme = useCallback((next: Theme) => {
    setThemeState(next);
    bridge.saveGuiState({ theme: next }).catch(() => {});
  }, []);

  const toggleTheme = useCallback(() => {
    setTheme(theme === 'dark' ? 'light' : 'dark');
  }, [theme, setTheme]);

  const setWorkflowOpen = useCallback((open: boolean) => {
    if (open && window.matchMedia('(max-width: 1280px)').matches) setCompactSidebarOpen(false);
    setWorkflowOpenState(open);
  }, []);

  const setSidebarOpen = useCallback((v: boolean) => {
    if (window.matchMedia('(max-width: 960px)').matches) {
      if (v) setWorkflowOpenState(false);
      setCompactSidebarOpen(v);
      return;
    }
    if (v && window.matchMedia('(max-width: 1280px)').matches) setWorkflowOpenState(false);
    setDesktopSidebarOpen(v);
    try {
      localStorage.setItem(STORAGE_KEYS.sidebarOpen, String(v));
    } catch {
      // Ignore storage errors
    }
    bridge.saveGuiState({ sidebar_open: v }).catch(() => {});
  }, []);

  const setFontSize = useCallback((n: number) => {
    if (!Number.isFinite(n)) return;
    const clamped = Math.max(10, Math.min(24, n));
    setFontSizeState(clamped);
    try {
      localStorage.setItem(STORAGE_KEYS.fontSize, String(clamped));
    } catch {
      // Ignore storage errors
    }
    bridge.saveGuiState({ font_size: clamped }).catch(() => {});
  }, []);

  const openSettingsSection = useCallback((s: SettingsSection) => {
    setSettingsSection(s);
    setSettingsOpen(true);
  }, []);

  // Memoized so a provider re-render does not hand every consumer a new
  // context value (and re-render the tree) when nothing it exposes changed.
  const value = useMemo<AppCtx>(() => ({
    theme,
    setTheme,
    toggleTheme,
    sidebarOpen,
    setSidebarOpen,
    restoreSidebarPreference: setDesktopSidebarOpen,
    workflowOpen,
    setWorkflowOpen,
    commandPaletteOpen,
    setCommandPaletteOpen,
    settingsOpen,
    setSettingsOpen,
    settingsSection,
    setSettingsSection,
    openSettingsSection,
    toolsCatalogOpen,
    setToolsCatalogOpen,
    activeTab,
    setActiveTab,
    fontSize,
    setFontSize,
  }), [
    theme, setTheme, toggleTheme, sidebarOpen, setSidebarOpen,
    setDesktopSidebarOpen, workflowOpen, setWorkflowOpen,
    commandPaletteOpen, setCommandPaletteOpen, settingsOpen, setSettingsOpen,
    settingsSection, setSettingsSection, openSettingsSection,
    toolsCatalogOpen, setToolsCatalogOpen, activeTab, setActiveTab,
    fontSize, setFontSize,
  ]);

  return (
    <AppContext.Provider value={value}>
      {children}
    </AppContext.Provider>
  );
}

export const useApp = () => useContext(AppContext);
