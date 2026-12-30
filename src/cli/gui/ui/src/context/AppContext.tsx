import { createContext, useContext, useState, useCallback, useEffect, useMemo, ReactNode } from 'react';
import { bridge } from '../services/bridge';
import {
  applyThemeCssVars,
  fontPxToScale,
  fontScaleToPx,
  isAccessibilityPack,
  isThemeId,
  resolveThemeCssVars,
  themeBase,
  type ThemeId,
  type ThemePackPayload,
} from '../utils/themePacks';

export type Theme = ThemeId;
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
      const saved = localStorage.getItem(STORAGE_KEYS.theme);
      return isThemeId(saved) ? saved : 'dark';
    } catch {
      return 'dark';
    }
  });
  // Accessibility packs delivered by the bridge (platform seeds as GUI
  // CSS variables). Null until config_get answers; fallback seed values
  // in themePacks.ts render the pack in the meantime.
  const [themePacks, setThemePacks] = useState<ThemePackPayload[] | null>(null);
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
    const root = document.documentElement;
    root.classList.toggle('light', themeBase(theme) === 'light');
    root.dataset.theme = theme;
    applyThemeCssVars(resolveThemeCssVars(theme, themePacks), root);
    try {
      localStorage.setItem(STORAGE_KEYS.theme, theme);
    } catch {
      // Ignore storage errors
    }
  }, [theme, themePacks]);

  // On (re)connect, pull the platform theme packs + shared font scale
  // from config so GUI and TUI agree on the shared surfaces.
  useEffect(() => {
    let cancelled = false;
    const load = () => {
      bridge.configGet().then(cfg => {
        if (cancelled) return;
        const display = cfg.display;
        if (!display) return;
        if (Array.isArray(display.theme_packs)) setThemePacks(display.theme_packs);
        if (typeof display.font_scale === 'number') {
          setFontSizeState(fontScaleToPx(display.font_scale));
        }
      }).catch(() => {});
    };
    if (bridge.getStatus() === 'connected') load();
    const off = bridge.onStatus(status => { if (status === 'connected') load(); });
    return () => { cancelled = true; off(); };
  }, []);

  useEffect(() => {
    document.documentElement.style.fontSize = String(fontSize / 14 * 100) + '%';
  }, [fontSize]);

  const setTheme = useCallback((next: Theme) => {
    setThemeState(next);
    bridge.saveGuiState({ theme: next }).catch(() => {});
    // Keep the shared config in step: packs are display.preset (the TUI
    // reads the same seed), built-ins are display.theme.
    if (isAccessibilityPack(next)) {
      bridge.configSet({ 'display.preset': next }).catch(() => {});
    } else {
      bridge.configSet({ 'display.theme': next }).catch(() => {});
    }
  }, []);

  const toggleTheme = useCallback(() => {
    setTheme(themeBase(theme) === 'dark' ? 'light' : 'dark');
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
    // Shared with the TUI as display.font_scale. The terminal itself
    // cannot resize its font; the GUI applies it as CSS text size and
    // the config value is the common surface both sides read.
    bridge.configSet({ 'display.font_scale': fontPxToScale(clamped) }).catch(() => {});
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
