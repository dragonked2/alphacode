import { useState, useEffect, useCallback, useMemo, useRef } from 'react';
import {
  X,
  Sun,
  Moon,
  FolderOpen,
  Key,
  Sliders,
  CheckCircle2,
  AlertCircle,
  Loader2,
  ShieldCheck,
  Cpu,
  Eye,
  EyeOff,
  RefreshCw,
  Send,
  Sparkles,
  Stethoscope,
  Brain,
  Trash2,
  Plus,
  Users,
  Calendar,
  BarChart3,
  UserCheck,
  Pause,
  Play,
  LogOut,
  Plug,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp, type SettingsSection } from '../../context/AppContext';
import {
  bridge,
  type ProviderDescriptor,
  type ProviderConnectionStatus,
  type ModelInfo,
  type AccountDescriptor,
  type ConfigPayload,
  type MemoryEntry,
  type DoctorResult,
  type UsageResult,
  type ScheduleResult,
} from '../../services/bridge';
import { cn } from '../../utils/helpers';
import { ConnectorsHub } from './ConnectorsHub';
import { useDialogA11y } from '../../utils/useDialogA11y';
import { useRequestEpoch } from '../../utils/useRequestEpoch';
import { buildModelChoices } from '../../utils/modelChoices';

interface SettingsModalProps {
  onSelectWorkspace: (path: string) => Promise<boolean>;
  workspaceError: string;
  chatBusy: boolean;
  onClose: () => void;
  initialSection?: SettingsSection;
}

export function SettingsModal({ onClose, initialSection, onSelectWorkspace, workspaceError, chatBusy }: SettingsModalProps) {
  const { lang, dir, setLang } = useTranslation();
  const dialogRef = useDialogA11y(onClose);
  const isAr = lang === 'ar';
  const { theme, toggleTheme, fontSize, setFontSize, settingsSection, setSettingsSection } = useApp();

  const section = initialSection ?? settingsSection;
  const sectionContent = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (sectionContent.current) sectionContent.current.scrollTop = 0;
  }, [section]);
  const setSection = (s: SettingsSection) => setSettingsSection(s);

  // Provider & Multi-Account Auth State
  const [providers, setProviders] = useState<ProviderDescriptor[]>(() => bridge.getProviders());
  const [accounts, setAccounts] = useState<AccountDescriptor[]>([]);
  const [providersStatus, setProvidersStatus] = useState<'loading' | 'ready' | 'error'>(
    () => bridge.getProviders().length > 0 ? 'ready' : 'loading',
  );
  const [accountsStatus, setAccountsStatus] = useState<'loading' | 'ready' | 'error'>('loading');
  const [selectedProviderId, setSelectedProviderId] = useState<string>('');
  const [authMethod, setAuthMethod] = useState<'api_key' | 'oauth' | 'local'>('api_key');
  const [apiKey, setApiKey] = useState('');
  const [showApiKey, setShowApiKey] = useState(false);
  const [apiBase, setApiBase] = useState('');
  const [setupValue, setSetupValue] = useState('');
  const [connectionStatus, setConnectionStatus] = useState<ProviderConnectionStatus | null>(null);
  const [interactiveInput, setInteractiveInput] = useState('');
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [loggingOutKey, setLoggingOutKey] = useState<string | null>(null);

  // Model & Agent Role Mapping State
  const [modelInfo, setModelInfo] = useState<ModelInfo>(bridge.getModelInfo());

  const [bridgeStatus, setBridgeStatus] = useState(() => bridge.getStatus());
  const [modelSaving, setModelSaving] = useState(false);
  const [modelError, setModelError] = useState('');
  const [accountError, setAccountError] = useState('');
  const [switchingAccount, setSwitchingAccount] = useState(false);

  // Config State (/config + /agents)
  const [configState, setConfigState] = useState<ConfigPayload>({});
  const [configSaving, setConfigSaving] = useState(false);
  const [configMsg, setConfigMsg] = useState<{ text: string; error: boolean } | null>(null);
  const [configLoadFailed, setConfigLoadFailed] = useState(false);

  // Doctor & Usage State (/doctor, /usage, /info)
  const [diagnosticsFailed, setDiagnosticsFailed] = useState({ doctor: false, usage: false });
  const [doctorData, setDoctorData] = useState<DoctorResult | null>(null);
  const [usageData, setUsageData] = useState<UsageResult | null>(null);
  const [loadingDiag, setLoadingDiag] = useState(false);

  // Memory & Schedule State (/memory, /schedule)
  const [memories, setMemories] = useState<MemoryEntry[]>([]);
  const [memCategory, setMemCategory] = useState('convention');
  const [memContent, setMemContent] = useState('');
  const [memTags, setMemTags] = useState('');
  const [memScope, setMemScope] = useState<'project' | 'global'>('project');
  const [scheduleData, setScheduleData] = useState<ScheduleResult | null>(null);
  const [loadingMem, setLoadingMem] = useState(false);
  const [memorySaving, setMemorySaving] = useState(false);
  const [memoryError, setMemoryError] = useState('');
  const [scheduleError, setScheduleError] = useState('');
  const memoryBusy = loadingMem || memorySaving;

  // Workspace Directory State
  const [workspaceDir, setWorkspaceDir] = useState<string>(bridge.getActiveWorkingDir());
  const [customWorkspace, setCustomWorkspace] = useState('');
  const beginAccountsRead = useRequestEpoch();
  const beginProvidersRead = useRequestEpoch();
  const beginConfigRead = useRequestEpoch();
  const beginDiagnosticsRead = useRequestEpoch();
  const beginMemoryRead = useRequestEpoch();
  const pendingMutations = useRef(new Set<string>());
  const beginMutation = useCallback((key: string) => {
    if (pendingMutations.current.has(key)) return false;
    pendingMutations.current.add(key);
    return true;
  }, []);

  const loadAccounts = useCallback(async () => {
    const current = beginAccountsRead();
    setAccountsStatus('loading');
    try {
      const res = await bridge.listAccounts();
      if (!current()) return;
      setAccounts(Array.isArray(res.accounts) ? res.accounts : []);
      setAccountsStatus('ready');
    } catch {
      if (current()) setAccountsStatus('error');
    }
  }, [beginAccountsRead]);

  const loadProviders = useCallback(async () => {
    const current = beginProvidersRead();
    setProvidersStatus('loading');
    const success = await bridge.fetchProviders();
    if (current()) setProvidersStatus(success ? 'ready' : 'error');
  }, [beginProvidersRead]);

  const loadConfig = useCallback(async () => {
    const current = beginConfigRead();
    try {
      const cfg = await bridge.configGet();
      if (!current()) return;
      setConfigState(cfg);
      setConfigLoadFailed(false);
    } catch {
      if (current()) setConfigLoadFailed(true);
    }
  }, [beginConfigRead]);

  const loadDiagnosticsAndUsage = useCallback(async () => {
    const current = beginDiagnosticsRead();
    setLoadingDiag(true);
    try {
      const [doc, usg] = await Promise.allSettled([bridge.runDoctor(), bridge.fetchUsage()]);
      if (!current()) return;
      setDiagnosticsFailed({ doctor: doc.status === 'rejected', usage: usg.status === 'rejected' });
      setDoctorData(doc.status === 'fulfilled' ? doc.value : null);
      setUsageData(usg.status === 'fulfilled' ? usg.value : null);
    } finally {
      if (current()) setLoadingDiag(false);
    }
  }, [beginDiagnosticsRead]);

  useEffect(() => bridge.onStatus(setBridgeStatus), []);

  const loadMemoryAndSchedule = useCallback(async () => {
    const current = beginMemoryRead();
    setLoadingMem(true);
    setMemoryError('');
    setScheduleError('');
    try {
      const [memList, schedRes] = await Promise.allSettled([
        bridge.listMemory('all'),
        bridge.scheduleAction('list'),
      ]);
      if (!current()) return;
      if (memList.status === 'fulfilled') setMemories(memList.value);
      else setMemoryError(String(memList.reason));
      if (schedRes.status === 'fulfilled') setScheduleData(schedRes.value);
      else setScheduleError(String(schedRes.reason));
    } finally {
      if (current()) setLoadingMem(false);
    }
  }, [beginMemoryRead]);

  useEffect(() => {
    const offProviders = bridge.onProviders(setProviders);

    const offConn = bridge.onProviderConnection(status => {
      setConnectionStatus(status);
      if (
        status.phase === 'completed' ||
        status.phase === 'succeeded' ||
        status.phase === 'failed' ||
        status.phase === 'cancelled'
      ) {
        setIsSubmitting(false);
        bridge.fetchProviders();
        loadAccounts();
      }
    });

    const offModel = bridge.onModelInfo(setModelInfo);
    const offWorkingDir = bridge.onWorkingDir(setWorkspaceDir);

    return () => {
      offProviders();
      offConn();
      offModel();
      offWorkingDir();
    };
  }, [loadAccounts]);

  useEffect(() => {
    if (section === 'doctor') loadDiagnosticsAndUsage();
    if (section === 'memory') loadMemoryAndSchedule();
    if (section === 'config' || section === 'models') loadConfig();
    if (section !== 'providers') return;
    const load = () => { loadProviders(); loadAccounts(); };
    if (bridge.getStatus() === 'connected') load();
    else {
      setProvidersStatus('error');
      setAccountsStatus('error');
    }
    return bridge.onStatus(status => { if (status === 'connected') load(); });
  }, [section, loadDiagnosticsAndUsage, loadMemoryAndSchedule, loadConfig, loadAccounts, loadProviders]);

  const selectedProvider = providers.find(p => p.id === selectedProviderId) || providers[0];

  const providerId = selectedProvider?.id;
  const defaultAuthMethod = selectedProvider?.api_key ? 'api_key'
    : selectedProvider?.oauth ? 'oauth' : 'local';

  useEffect(() => {
    if (!providerId) return;
    setAuthMethod(defaultAuthMethod);
    setApiKey('');
    setApiBase('');
    setSetupValue('');
  }, [providerId, defaultAuthMethod]);

  const handleConnectProvider = useCallback(async () => {
    if (!selectedProvider || isSubmitting || switchingAccount || loggingOutKey !== null || !beginMutation('accounts')) return;
    setIsSubmitting(true);
    setConnectionStatus({ provider: selectedProvider.id, phase: 'connecting', detail: '' });
    try {
      await bridge.providerConnect({
      provider: selectedProvider.id,
      auth_method: authMethod,
      api_key: apiKey.trim() || undefined,
      api_base: apiBase.trim() || undefined,
      setup_value: setupValue.trim() || undefined,
      });
    } catch (error) {
      setIsSubmitting(false);
      setConnectionStatus({
        provider: selectedProvider.id,
        phase: 'failed',
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      pendingMutations.current.delete('accounts');
    }
  }, [selectedProvider, isSubmitting, switchingAccount, loggingOutKey, authMethod, apiKey, apiBase, setupValue, beginMutation]);

  const handleSwitchAccount = async (acc: AccountDescriptor) => {
    if (isSubmitting || !beginMutation('accounts')) return;
    setSwitchingAccount(true);
    setAccountError('');
    try {
      await bridge.switchAccount(acc.provider, acc.label);
      await loadAccounts();
      bridge.fetchProviders();
    } catch (err) {
      setAccountError(String(err));
    } finally {
      pendingMutations.current.delete('accounts');
      setSwitchingAccount(false);
    }
  };

  const handleLogoutProvider = async (providerId: string, label?: string) => {
    if (isSubmitting || !beginMutation('accounts')) return;
    const busyKey = label ? `${providerId}:${label}` : providerId;
    setLoggingOutKey(busyKey);
    try {
      const res = await bridge.logoutProvider(providerId, label);
      await loadAccounts();
      bridge.fetchProviders();
      setConnectionStatus({
        provider: providerId,
        phase: 'completed',
        detail: res?.message || (isAr ? 'تم تسجيل الخروج بنجاح.' : 'Signed out successfully.'),
      });
    } catch (err) {
      setConnectionStatus({
        provider: providerId,
        phase: 'failed',
        detail: err instanceof Error ? err.message : String(err),
      });
    } finally {
      pendingMutations.current.delete('accounts');
      setLoggingOutKey(null);
    }
  };

  const handleConfigUpdate = async (updates: Record<string, unknown>) => {
    if (!beginMutation('config')) return;
    beginConfigRead();
    setConfigSaving(true);
    setConfigMsg(null);
    try {
      const updated = await bridge.configSet(updates);
      beginConfigRead();
      setConfigState(updated);
      setConfigMsg({ text: isAr ? 'تم حفظ الإعدادات' : 'Saved', error: false });
    } catch (err) {
      setConfigMsg({ text: err instanceof Error ? err.message : String(err), error: true });
    } finally {
      pendingMutations.current.delete('config');
      setConfigSaving(false);
    }
  };

  const handleSaveMemory = async () => {
    if (!memContent.trim() || memoryBusy || !beginMutation('memory')) return;
    const submittedContent = memContent.trim();
    const submittedTags = memTags;
    setMemorySaving(true);
    setMemoryError('');
    try {
      const tags = memTags
        .split(',')
        .map(t => t.trim())
        .filter(Boolean);
      await bridge.saveMemory(submittedContent, memCategory.trim() || 'convention', tags, memScope);
      setMemContent(current => current.trim() === submittedContent ? '' : current);
      setMemTags(current => current === submittedTags ? '' : current);
      await loadMemoryAndSchedule();
    } catch (err) {
      setMemoryError(String(err));
    } finally {
      pendingMutations.current.delete('memory');
      setMemorySaving(false);
    }
  };

  const handleDeleteMemory = async (id: string) => {
    if (memoryBusy || !beginMutation('memory')) return;
    setMemorySaving(true);
    setMemoryError('');
    try {
      await bridge.deleteMemory(id);
      await loadMemoryAndSchedule();
    } catch (err) {
      setMemoryError(String(err));
    } finally {
      pendingMutations.current.delete('memory');
      setMemorySaving(false);
    }
  };

  const handleScheduleOp = async (op: 'cancel' | 'pause' | 'resume', id: string) => {
    if (memoryBusy || !beginMutation('memory')) return;
    setMemorySaving(true);
    setScheduleError('');
    try {
      await bridge.scheduleAction(op, id);
      await loadMemoryAndSchedule();
    } catch (err) {
      setScheduleError(String(err));
    } finally {
      pendingMutations.current.delete('memory');
      setMemorySaving(false);
    }
  };

  const updateModelSettings = async (update: () => Promise<unknown>) => {
    if (!beginMutation('model')) return;
    setModelSaving(true);
    setModelError('');
    try {
      await update();
    } catch (error) {
      setModelError(String(error));
    } finally {
      pendingMutations.current.delete('model');
      setModelSaving(false);
    }
  };

  const handleSendInteractiveInput = useCallback(() => {
    if (!interactiveInput.trim()) return;
    bridge.providerInput(interactiveInput.trim());
    setInteractiveInput('');
  }, [interactiveInput]);

  const handleCancelProvider = useCallback(() => {
    bridge.providerCancel();
    setIsSubmitting(false);
  }, []);

  const [folderPickerError, setFolderPickerError] = useState('');
  const [pickingFolder, setPickingFolder] = useState(false);

  const handleApplyWorkspace = async () => {
    if (!customWorkspace.trim() || !beginMutation('workspace')) return;
    const submittedWorkspace = customWorkspace.trim();
    setFolderPickerError('');
    setPickingFolder(true);
    try {
      if (await onSelectWorkspace(submittedWorkspace)) {
        setCustomWorkspace(current => current.trim() === submittedWorkspace ? '' : current);
      }
    } catch (error) {
      setFolderPickerError(error instanceof Error ? error.message : String(error));
    } finally {
      pendingMutations.current.delete('workspace');
      setPickingFolder(false);
    }
  };

  const handlePickNativeFolder = async () => {
    if (!beginMutation('workspace')) return;
    setFolderPickerError('');
    setPickingFolder(true);
    try {
      const picked = await bridge.pickFolder();
      if (picked) await onSelectWorkspace(picked);
    } catch {
      setFolderPickerError(isAr ? 'تعذر فتح نافذة المجلد. أدخل المسار أدناه.' : 'The folder picker could not open. Enter the path below.');
    } finally {
      pendingMutations.current.delete('workspace');
      setPickingFolder(false);
    }
  };

  const sections: { id: SettingsSection; labelEn: string; labelAr: string; icon: React.ReactNode }[] = [
    { id: 'providers', labelEn: 'Providers & Accounts', labelAr: 'المزودات والحسابات', icon: <Key size={15} /> },
    { id: 'models', labelEn: 'Models & Agent Roles', labelAr: 'النماذج وأدوار الوكلاء', icon: <Cpu size={15} /> },
    { id: 'connectors', labelEn: 'Connectors', labelAr: 'الموصلات', icon: <Plug size={15} /> },
    { id: 'config', labelEn: 'Config & Arabic', labelAr: 'الإعدادات والعربية', icon: <Sliders size={15} /> },
    { id: 'doctor', labelEn: 'Doctor & Usage', labelAr: 'التشخيص والاستهلاك', icon: <Stethoscope size={15} /> },
    { id: 'memory', labelEn: 'Memory & Schedule', labelAr: 'الذاكرة والجدولة', icon: <Brain size={15} /> },
    { id: 'workspace', labelEn: 'Workspace & Repo', labelAr: 'بيئة العمل', icon: <FolderOpen size={15} /> },
    { id: 'appearance', labelEn: 'Appearance & UI', labelAr: 'المظهر والخطوط', icon: <Sun size={15} /> },
  ];

  const displayCfg = configState.display || {};
  const providerCfg = configState.provider || {};
  const agentsCfg = configState.agents || {};

  // Only a *definitive* "catalog unavailable" disables model controls. An
  // unknown catalog (undefined: no probe has answered yet) must not freeze
  // the tab — that conflation is what made this whole section feel dead.
  const modelControlsDisabled = modelSaving || chatBusy || bridgeStatus !== 'connected' || modelInfo.catalogAvailable === false;
  const modelChoices = useMemo(() => buildModelChoices(modelInfo), [modelInfo]);
  const choicesByProvider = useMemo(() => {
    const groups = new Map<string, Array<(typeof modelChoices)[number] & { index: number }>>();
    modelChoices.forEach((choice, index) => {
      const group = groups.get(choice.provider) ?? [];
      group.push({ ...choice, index });
      groups.set(choice.provider, group);
    });
    return groups;
  }, [modelChoices]);

  const agentRoleFields: Array<{ key: string; label: string; value: string }> = [
    { key: 'swarm_model', label: 'Swarm Coordinator / Workers', value: agentsCfg.swarm_model || '' },
    { key: 'memory_model', label: 'Memory Sidecar', value: agentsCfg.memory_model || '' },
    { key: 'autoreview_model', label: 'Auto-Review', value: agentsCfg.autoreview_model || '' },
    { key: 'autojudge_model', label: 'Auto-Judge', value: agentsCfg.autojudge_model || '' },
  ];

  return (
    <div
      className="ac-backdrop fixed inset-0 z-50 flex items-center justify-center p-3 md:p-6"
      dir={dir}
      onClick={e => e.target === e.currentTarget && onClose()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={lang === 'ar' ? 'الإعدادات' : 'Settings'}
        tabIndex={-1}
        className="ac-dialog ac-settings-dialog w-full max-w-4xl max-h-[88dvh] overflow-hidden flex flex-col"
      >
        {/* Header */}
        <div
          className="flex items-center justify-between px-6 py-4 shrink-0 border-b"
          style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}
        >
          <div className="flex items-center gap-2.5">
            <div className="w-8 h-8 rounded-xl bg-[var(--ac-gold-soft)] border border-[var(--ac-border-glow)] flex items-center justify-center">
              <Sparkles size={16} style={{ color: 'var(--ac-gold)' }} />
            </div>
            <div className="min-w-0">
              <h2 className="text-base font-semibold text-[var(--ac-text)]">
                {isAr ? 'الإعدادات' : 'Settings'}
              </h2>
              {configState.config_path && (
                <p className="truncate font-mono text-xs text-[var(--ac-text-muted)]" title={configState.config_path}>
                  {configState.config_path}
                </p>
              )}
            </div>
          </div>
          <button
            onClick={onClose}
            aria-label={lang === 'ar' ? 'إغلاق' : 'Close'}
            className="w-8 h-8 rounded-lg flex items-center justify-center text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
          >
            <X size={16} />
          </button>
        </div>

        {/* Body */}
        <div className="ac-settings-body flex min-h-0 flex-1 overflow-hidden">
          <nav
            aria-label={isAr ? 'أقسام الإعدادات' : 'Settings sections'}
            className="ac-settings-nav w-52 shrink-0 py-3 px-2 border-e overflow-y-auto"
            style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-sidebar)' }}
          >
            {sections.map(s => {
              const active = section === s.id;
              return (
                <button
                  key={s.id}
                  onClick={() => setSection(s.id)}
                  aria-current={active ? 'page' : undefined}
                  className={cn(
                    'w-full flex items-center gap-2.5 px-3 py-2.5 rounded-xl text-xs font-semibold transition-all text-start cursor-pointer',
                    active
                      ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border border-[var(--ac-border-glow)] shadow-sm'
                      : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control)] border border-transparent',
                  )}
                >
                  <span style={{ color: active ? 'var(--ac-gold)' : 'inherit' }}>{s.icon}</span>
                  <span className="truncate">{isAr ? s.labelAr : s.labelEn}</span>
                </button>
              );
            })}
          </nav>

          {/* Section Content */}
          <div ref={sectionContent} className="ac-settings-content min-w-0 flex-1 overflow-auto p-4 sm:p-6 space-y-6 bg-[var(--ac-bg-canvas)]">
            {/* ── Section: Providers & Multi-Account Auth ── */}
            {section === 'providers' && (
              <div className="space-y-6">
                <div className="flex items-center justify-between">
                  <div>
                    <h3 className="text-sm font-bold text-[var(--ac-text)]">
                      {isAr ? 'مزودات الذكاء الاصطناعي والحسابات' : 'AI Providers & Multi-Account Auth'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'ربط المزودات وتبديل الحسابات المسجلة' : 'Configure API keys, OAuth, local endpoints, and switch active accounts'}
                    </p>
                  </div>
                  <div className="flex flex-wrap justify-end gap-2">
                    {providers.some(provider => provider.configured) && (
                      <button
                        type="button"
                        onClick={() => setSection('models')}
                        className="flex items-center gap-1.5 rounded-lg bg-[var(--ac-control)] px-2.5 py-1 text-xs text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]"
                      >
                        <Cpu size={13} aria-hidden="true" />
                        {isAr ? 'اختيار نموذج' : 'Choose model'}
                      </button>
                    )}
                  <button
                    onClick={() => { loadProviders(); loadAccounts(); }}
                    className="flex items-center gap-1.5 px-2.5 py-1 text-xs rounded-lg text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
                  >
                    <RefreshCw size={13} />
                    <span>{isAr ? 'تحديث' : 'Refresh'}</span>
                  </button>
                  </div>
                </div>

                <div className="p-4 rounded-xl border space-y-2.5" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 text-xs font-bold text-[var(--ac-text)]">
                      <UserCheck size={14} className="text-[var(--ac-gold)]" />
                      <span>{isAr ? 'حسابات OAuth المتصلة حالياً' : 'Signed-In OAuth Accounts'}</span>
                    </div>
                    <span className="text-[11px] font-mono text-[var(--ac-text-muted)]">
                      {accounts.length} {isAr ? 'حساب' : accounts.length === 1 ? 'account' : 'accounts'}
                    </span>
                  </div>
                  {accountError && <p role="alert" className="text-xs text-[var(--ac-danger)]">{accountError}</p>}
                  {accountsStatus === 'loading' && accounts.length === 0 ? (
                    <p className="px-4 py-3 text-sm text-[var(--ac-text-muted)]" role="status">
                      {isAr ? 'جاري تحميل الحسابات…' : 'Loading accounts…'}
                    </p>
                  ) : accountsStatus === 'error' ? (
                    <div className="ac-inline-error">
                      <span role="alert">{isAr ? 'تعذر تحميل الحسابات' : 'Could not load accounts.'}</span>
                      <button type="button" onClick={loadAccounts}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
                    </div>
                  ) : accounts.length === 0 ? (
                    <div className="text-xs text-[var(--ac-text-muted)] py-1">
                      {isAr
                        ? 'لا توجد حسابات OAuth مسجلة حالياً. اختر أي مزود بالأسفل وسجل الدخول بالمتصفح ليظهر إيميلك وحالته هنا.'
                        : 'No OAuth accounts signed in yet. Select a provider below to connect and see your exact email/account here.'}
                    </div>
                  ) : (
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                      {accounts.map((acc, idx) => {
                        const primaryIdentity =
                          acc.email ||
                          (acc.username ? `@${acc.username}` : undefined) ||
                          acc.label ||
                          acc.account_id ||
                          acc.provider;
                        const subMeta = [
                          acc.provider_name || acc.provider,
                          acc.label && acc.label !== primaryIdentity ? acc.label : null,
                          acc.project_id ? `proj: ${acc.project_id}` : null,
                          acc.subscription_type ? acc.subscription_type : null,
                        ]
                          .filter(Boolean)
                          .join(' · ');
                        return (
                          <div
                            key={`${acc.provider}-${acc.label}-${idx}`}
                            className={cn(
                              'flex items-center justify-between p-2.5 rounded-lg border text-xs gap-2',
                              acc.active
                                ? 'bg-[var(--ac-gold-soft)] border-[var(--ac-gold)]/50 text-[var(--ac-text)]'
                                : 'bg-[var(--ac-bg-canvas)] border-[var(--ac-border-subtle)] text-[var(--ac-text)]',
                            )}
                          >
                            <div className="min-w-0">
                              <div className="font-semibold truncate">{primaryIdentity}</div>
                              <div className="text-[10px] font-mono text-[var(--ac-text-muted)] truncate mt-0.5">
                                {subMeta}
                              </div>
                            </div>
                            <div className="flex items-center gap-1.5 shrink-0">
                              {acc.valid === false && (
                                <span className="text-[10px] font-semibold px-1.5 py-0.5 rounded bg-amber-500/15 text-[var(--ac-warning)] border border-amber-500/30">
                                  {isAr ? 'منتهي' : 'Expired'}
                                </span>
                              )}
                              {acc.active ? (
                                <span className="text-[10px] font-bold px-2 py-0.5 rounded-full bg-emerald-500/15 text-[var(--ac-success)] border border-emerald-500/30">
                                  {isAr ? 'نشط الآن' : 'Active'}
                                </span>
                              ) : acc.switchable ? (
                                <button
                                  type="button"
                                  disabled={switchingAccount || loggingOutKey !== null || isSubmitting || chatBusy || bridgeStatus !== 'connected'}
                                  onClick={() => handleSwitchAccount(acc)}
                                  className="px-2 py-1 rounded-md text-[11px] font-semibold bg-[var(--ac-control)] hover:bg-white/15 text-[var(--ac-gold)] cursor-pointer"
                                >
                                  {isAr ? 'تبديل' : 'Switch'}
                                </button>
                              ) : (
                                <span className="text-[10px] px-2 py-0.5 rounded-full bg-[var(--ac-control)] text-[var(--ac-text-muted)] border border-[var(--ac-border)]">
                                  {isAr ? 'محفوظ' : 'Saved'}
                                </span>
                              )}
                              <button
                                type="button"
                                onClick={() => handleLogoutProvider(acc.provider, acc.switchable ? acc.label : undefined)}
                                disabled={loggingOutKey !== null || switchingAccount || isSubmitting || bridgeStatus !== 'connected'}
                                title={isAr ? 'تسجيل الخروج من هذا الحساب' : 'Sign out of this account'}
                                className="flex items-center gap-1 px-2 py-1 rounded-md text-[11px] font-semibold bg-red-500/10 hover:bg-red-500/20 text-[var(--ac-danger)] border border-red-500/25 disabled:opacity-50 cursor-pointer"
                              >
                                {loggingOutKey === (acc.switchable ? `${acc.provider}:${acc.label}` : acc.provider) ? (
                                  <Loader2 size={11} className="animate-spin" />
                                ) : (
                                  <LogOut size={11} />
                                )}
                                <span>{isAr ? 'خروج' : 'Sign Out'}</span>
                              </button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>

                {providersStatus === 'loading' && providers.length === 0 && (
                  <p role="status" className="text-sm text-[var(--ac-text-muted)]">
                    {isAr ? 'جاري تحميل المزودات…' : 'Loading providers…'}
                  </p>
                )}
                {providersStatus === 'error' && (
                  <div className="ac-inline-error">
                    <span role="alert">{isAr ? 'تعذر تحميل المزودات' : 'Could not refresh providers.'}</span>
                    <button type="button" onClick={loadProviders}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
                  </div>
                )}
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 max-h-64 overflow-y-auto pe-1">
                  {providers.map(p => {
                    const isSelected = selectedProvider?.id === p.id;
                    return (
                      <button
                        key={p.id}
                        onClick={() => setSelectedProviderId(p.id)}
                        className={cn(
                          'flex items-center justify-between p-3 rounded-xl border text-start transition-all cursor-pointer gap-2',
                          isSelected
                            ? 'bg-[var(--ac-bg-elevated)] border-[var(--ac-gold)] shadow-md ring-1 ring-[var(--ac-gold)]'
                            : 'bg-[var(--ac-bg-surface)] border-[var(--ac-border)] hover:border-zinc-600',
                        )}
                      >
                        <div className="min-w-0 flex-1">
                          <div className="font-semibold text-xs text-[var(--ac-text)] truncate">{p.name}</div>
                          <div className="text-[11px] text-[var(--ac-text-muted)] truncate mt-0.5">
                            {p.account ? `${p.account} · ${p.detail}` : p.detail}
                          </div>
                        </div>
                        {p.configured ? (
                          <div
                            title={p.account || p.detail}
                            className="flex items-center gap-1 text-[11px] font-medium text-[var(--ac-success)] shrink-0 bg-emerald-500/10 px-2 py-0.5 rounded-full border border-emerald-500/20 max-w-[140px]"
                          >
                            <CheckCircle2 size={12} className="shrink-0" />
                            <span className="truncate">{p.account || (isAr ? 'مفعل' : 'Configured')}</span>
                          </div>
                        ) : (
                          <div className="text-[11px] font-medium text-[var(--ac-text-dim)] shrink-0">
                            {isAr ? 'غير مفعل' : 'Not setup'}
                          </div>
                        )}
                      </button>
                    );
                  })}
                </div>

                {selectedProvider && (
                  <div className="p-4 rounded-xl border space-y-4" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                    <div className="flex items-center justify-between border-b pb-3 border-[var(--ac-border-subtle)]">
                      <div className="flex items-center gap-2">
                        <Key size={15} style={{ color: 'var(--ac-gold)' }} />
                        <span className="font-bold text-xs text-[var(--ac-text)]">{selectedProvider.name}</span>
                      </div>
                      <div className="flex items-center gap-1 text-xs">
                        {selectedProvider.api_key && (
                          <button
                            onClick={() => setAuthMethod('api_key')}
                            className={cn(
                              'px-2.5 py-1 rounded-lg text-xs font-semibold cursor-pointer',
                              authMethod === 'api_key' ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border border-[var(--ac-border-glow)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                            )}
                          >
                            API Key
                          </button>
                        )}
                        {selectedProvider.oauth && (
                          <button
                            onClick={() => setAuthMethod('oauth')}
                            className={cn(
                              'px-2.5 py-1 rounded-lg text-xs font-semibold cursor-pointer',
                              authMethod === 'oauth' ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border border-[var(--ac-border-glow)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                            )}
                          >
                            OAuth / Browser
                          </button>
                        )}
                        {selectedProvider.local && (
                          <button
                            onClick={() => setAuthMethod('local')}
                            className={cn(
                              'px-2.5 py-1 rounded-lg text-xs font-semibold cursor-pointer',
                              authMethod === 'local' ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border border-[var(--ac-border-glow)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                            )}
                          >
                            Local Endpoint
                          </button>
                        )}
                      </div>
                    </div>

                    {authMethod === 'api_key' && (
                      <div>
                        <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                          {isAr ? 'مفتاح الـ API' : 'API Key'}
                          {selectedProvider.key_required === false && (
                            <span className="ml-2 normal-case tracking-normal text-[var(--ac-text-dim)]">
                              {isAr ? '(اختياري لهذا المزوّد)' : '(optional for this provider)'}
                            </span>
                          )}
                        </label>
                        <div className="relative">
                          <input
                            type={showApiKey ? 'text' : 'password'}
                            aria-label={isAr ? 'مفتاح الـ API' : 'API Key'}
                            autoComplete="off"
                            value={apiKey}
                            onChange={e => setApiKey(e.target.value)}
                            placeholder={selectedProvider.configured
                              ? (isAr ? 'المفتاح محفوظ (اتركه فارغاً للإبقاء عليه)' : 'Key configured (leave blank to keep)')
                              : selectedProvider.key_required === false
                                ? (isAr ? 'لا يلزم مفتاح — اتركه فارغاً للاتصال' : 'No key needed — leave blank to connect')
                                : 'sk-...'}
                            className="w-full px-3.5 py-2.5 pr-10 rounded-xl text-xs font-mono outline-none"
                            style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                          />
                          <button
                            type="button"
                            onClick={() => setShowApiKey(!showApiKey)}
                            aria-label={showApiKey ? (isAr ? 'إخفاء مفتاح الـ API' : 'Hide API key') : (isAr ? 'إظهار مفتاح الـ API' : 'Show API key')}
                            aria-pressed={showApiKey}
                            className="absolute right-3 top-1/2 -translate-y-1/2 text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]"
                          >
                            {showApiKey ? <EyeOff size={15} aria-hidden="true" /> : <Eye size={15} aria-hidden="true" />}
                          </button>
                        </div>
                      </div>
                    )}

                    {authMethod === 'oauth' && (
                      <div className="p-3 rounded-xl bg-blue-500/10 border border-blue-500/20 text-xs text-blue-300 space-y-1.5">
                        <p className="font-semibold">{isAr ? 'تسجيل الدخول التفاعلي عبر المتصفح' : 'Interactive Browser OAuth / Device Code'}</p>
                        {selectedProvider.account && (
                          <div className="text-[11px] text-[var(--ac-success)] font-medium">
                            {isAr ? 'متصل حالياً بحساب:' : 'Currently signed in as:'}{' '}
                            <span className="font-mono text-[var(--ac-text)]">{selectedProvider.account}</span>
                          </div>
                        )}
                        <p className="text-[11px] text-[var(--ac-text-muted)]">
                          {isAr ? 'سيفتح المحرك تدفق المصادقة الرسمي في المتصفح.' : 'Clicking Connect initiates the OAuth authorization flow.'}
                        </p>
                      </div>
                    )}

                    {(selectedProvider.endpoint || authMethod === 'local') && (
                      <div>
                        <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                          {isAr ? 'نقطة النهاية' : 'API Endpoint URL'}
                        </label>
                        <input
                          type="text"
                          aria-label={isAr ? 'نقطة النهاية' : 'API Endpoint URL'}
                          value={apiBase}
                          onChange={e => setApiBase(e.target.value)}
                          placeholder={isAr ? 'عنوان المزود الافتراضي' : 'Use provider default'}
                          className="w-full px-3.5 py-2.5 rounded-xl text-xs font-mono outline-none"
                          style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                        />
                      </div>
                    )}

                    {selectedProvider.setup_label && (
                      <div>
                        <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                          {selectedProvider.setup_label}
                        </label>
                        <input
                          type="text"
                          aria-label={selectedProvider.setup_label}
                          value={setupValue}
                          onChange={e => setSetupValue(e.target.value)}
                          className="w-full px-3.5 py-2.5 rounded-xl text-xs font-mono outline-none"
                          style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                        />
                      </div>
                    )}

                    {connectionStatus && connectionStatus.phase !== 'idle' && (() => {
                      const urlMatch = (connectionStatus.detail || '').match(/https:\/\/[^\s]+/i);
                      const authUrl = urlMatch ? urlMatch[0] : null;
                      const needsManualInput =
                        connectionStatus.phase === 'waiting_input' ||
                        (connectionStatus.phase === 'connecting' &&
                          /(?:callback url\s*:|authorization code\s*:|verification code\s*:|enter (?:verification |auth )?code\s*:|paste .*below)/i.test(
                            connectionStatus.detail || '',
                          ));
                      return (
                        <div className="p-3 rounded-xl border border-[var(--ac-border)] bg-black/20 text-xs space-y-2">
                          <div className="flex items-center justify-between gap-2">
                            <span className="font-semibold capitalize">{connectionStatus.phase}</span>
                            <div className="flex items-center gap-2">
                              {authUrl && connectionStatus.phase === 'connecting' && (
                                <button
                                  type="button"
                                  onClick={() => window.open(authUrl, '_blank', 'noopener')}
                                  className="px-2 py-0.5 rounded bg-[var(--ac-control-hover)] hover:bg-white/15 text-[11px] text-[var(--ac-gold)] cursor-pointer"
                                >
                                  {isAr ? 'فتح رابط الدخول' : 'Open Login URL'}
                                </button>
                              )}
                              {connectionStatus.phase === 'connecting' && (
                                <button onClick={handleCancelProvider} className="text-xs text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] underline cursor-pointer">
                                  {isAr ? 'إلغاء' : 'Cancel'}
                                </button>
                              )}
                            </div>
                          </div>
                          {connectionStatus.detail && (
                            <div className="text-[11px] font-mono text-[var(--ac-text)] whitespace-pre-wrap break-all max-h-48 overflow-y-auto">
                              {connectionStatus.detail}
                            </div>
                          )}
                          {needsManualInput && (
                            <div className="flex gap-2 pt-1">
                              <input
                                type="text"
                                aria-label={isAr ? 'رمز التحقق أو رابط الاستجابة' : 'Verification code or callback URL'}
                                value={interactiveInput}
                                onChange={e => setInteractiveInput(e.target.value)}
                                onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleSendInteractiveInput()}
                                placeholder={isAr ? 'أدخل الرمز أو رابط الاستجابة…' : 'Paste callback URL or verification code...'}
                                className="flex-1 px-3 py-1.5 rounded-lg text-xs bg-[var(--ac-bg-code)] border border-purple-500/30 text-[var(--ac-text)] outline-none"
                              />
                              <button type="button" onClick={handleSendInteractiveInput} aria-label={isAr ? 'إرسال الرمز' : 'Submit code'} className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-purple-600 text-white cursor-pointer">
                                <Send size={13} aria-hidden="true" />
                              </button>
                            </div>
                          )}
                        </div>
                      );
                    })()}

                    <div className="flex justify-end gap-2 pt-2">
                      {selectedProvider.configured && (
                        <button
                          type="button"
                          onClick={() => handleLogoutProvider(selectedProvider.id)}
                          disabled={isSubmitting || loggingOutKey !== null || switchingAccount || bridgeStatus !== 'connected'}
                          className="flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold bg-red-500/10 hover:bg-red-500/20 text-[var(--ac-danger)] border border-red-500/25 disabled:opacity-50 cursor-pointer"
                        >
                          {loggingOutKey === selectedProvider.id ? (
                            <Loader2 size={13} className="animate-spin" />
                          ) : (
                            <LogOut size={13} />
                          )}
                          <span>{isAr ? 'تسجيل الخروج' : 'Sign Out'}</span>
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={handleConnectProvider}
                        disabled={isSubmitting || loggingOutKey !== null || switchingAccount || bridgeStatus !== 'connected'}
                        className="flex items-center gap-2 px-4 py-2 rounded-xl text-xs font-bold shadow-md cursor-pointer"
                        style={{ background: 'var(--ac-gold)', color: 'var(--ac-gold-text)' }}
                      >
                        {isSubmitting ? <Loader2 size={13} className="animate-spin" /> : <ShieldCheck size={14} />}
                        <span>{isSubmitting ? (isAr ? 'جارٍ الربط…' : 'Connecting…') : (isAr ? 'تأكيد وحفظ الربط' : 'Save & Connect')}</span>
                      </button>
                    </div>
                  </div>
                )}
              </div>
            )}

            {/* ── Section: Connectors (MCP hub) ── */}
            {section === 'connectors' && <ConnectorsHub />}

            {/* ── Section: Models & Agent Role Mapping (/agents) ── */}
            {section === 'models' && (
              <div className="space-y-6">
                <div className="flex items-center justify-between">
                  <div>
                    <h3 className="text-sm font-bold text-[var(--ac-text)]">
                      {isAr ? 'النموذج النشط وتعيين نماذج أدوار الوكلاء (/agents)' : 'Active Model & Agent Role Mapping (/agents)'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'اختر النموذج الأساسي ومستوى التفكير ونماذج الأدوار المتخصصة' : 'Configure primary model, reasoning effort, and per-role models'}
                    </p>
                  </div>
                  {configLoadFailed && (
                    <div role="alert" className="text-xs text-[var(--ac-danger)]">
                      {isAr ? 'تعذر تحميل الإعدادات.' : 'Could not load settings.'}{' '}
                      <button type="button" className="underline" onClick={loadConfig}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
                    </div>
                  )}
                  {configMsg && (
                    <span role={configMsg.error ? 'alert' : 'status'} className="text-xs break-words"
                      style={{ color: configMsg.error ? 'var(--ac-danger)' : 'var(--ac-success)' }}>
                      {configMsg.text}
                    </span>
                  )}
                </div>

                <div className="p-4 rounded-xl border space-y-4" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div>
                    <label htmlFor="settings-current-model" className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                      {isAr ? 'النموذج والمزود' : 'Model and provider'}
                    </label>
                    <select
                      id="settings-current-model"
                      value=""
                      disabled={modelControlsDisabled || !modelChoices.length}
                      onChange={e => {
                        const choice = e.target.value && modelChoices[Number(e.target.value)];
                        if (choice) void updateModelSettings(() => bridge.switchModel(choice.id, undefined, choice.route));
                      }}
                      className="w-full px-3.5 py-2.5 rounded-xl text-xs font-mono outline-none cursor-pointer"
                      style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                    >
                      <option value="" disabled>
                        {modelInfo.model
                          ? [modelInfo.model, modelInfo.provider].filter(Boolean).join(' · ')
                          : isAr ? 'اختر نموذجاً' : 'Choose a model'}
                      </option>
                      {[...choicesByProvider].map(([provider, choices]) => (
                        <optgroup key={provider} label={provider || (isAr ? 'النماذج المتاحة' : 'Available models')}>
                          {choices.map(choice => <option key={choice.index} value={choice.index}>{choice.label}</option>)}
                        </optgroup>
                      ))}
                    </select>
                  </div>

                  <div>
                    <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-2 uppercase tracking-wider">
                      {isAr ? 'مستوى التفكير (Effort)' : 'Reasoning Effort'}
                    </label>
                    <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                      {(['auto', 'low', 'medium', 'high'] as const).map(eff => {
                        const active = modelInfo.effort.toLowerCase() === eff;
                        return (
                          <button
                            key={eff}
                            disabled={modelControlsDisabled}
                            aria-pressed={active}
                            onClick={() => void updateModelSettings(() => bridge.switchEffort(eff))}
                            className={cn(
                              'py-2 px-3 rounded-xl text-xs font-bold capitalize transition-all border text-center cursor-pointer disabled:opacity-50',
                              active
                                ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border-[var(--ac-gold)]'
                                : 'bg-[var(--ac-bg-canvas)] text-[var(--ac-text-muted)] border-[var(--ac-border)] hover:border-zinc-600',
                            )}
                          >
                            {eff}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </div>

                {bridgeStatus !== 'connected' && <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                  {isAr ? 'في انتظار الاتصال بالمحرك…' : 'Waiting for the engine to connect…'}
                </p>}
                {bridgeStatus === 'connected' && !chatBusy && !modelChoices.length && <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                  {modelInfo.catalogAvailable
                    ? (isAr ? 'اربط مزوداً لتفعيل نماذجه.' : 'Connect a provider to enable its models.')
                    : (isAr ? 'افتح محادثة لعرض النماذج.' : 'Open a live chat to load its models.')}
                </p>}
                {modelSaving && <p role="status" className="text-xs">{isAr ? 'جارٍ تحديث إعدادات النموذج…' : 'Updating model settings…'}</p>}
                {chatBusy && <p className="text-xs text-[var(--ac-text-muted)]">{isAr ? 'انتظر انتهاء الرد لتغيير النموذج.' : 'Wait for the response to finish before changing models.'}</p>}
                {modelError && <p role="alert" className="text-xs text-[var(--ac-danger)]">{modelError}</p>}

                {/* /agents Role Model Mapping */}
                <div className="p-4 rounded-xl border space-y-3" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div className="flex items-center gap-2 text-xs font-bold text-[var(--ac-text)]">
                    <Users size={14} className="text-[var(--ac-gold)]" />
                    <span>{isAr ? 'نماذج أدوار الوكلاء (/agents)' : 'Agent Role Model Mapping (/agents)'}</span>
                  </div>

                  <div className="space-y-2.5">
                    {agentRoleFields.map(role => (
                      <div key={role.key} className="flex items-center justify-between gap-3">
                        <span className="text-xs font-mono text-[var(--ac-text)] w-48 truncate">{role.label}</span>
                        <select
                          aria-label={role.label}
                          value={role.value}
                          disabled={configSaving}
                          onChange={e => handleConfigUpdate({ [role.key]: e.target.value })}
                          className="flex-1 px-3 py-1.5 rounded-lg text-xs font-mono outline-none"
                          style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                        >
                          <option value="">{isAr ? '(النموذج الافتراضي للجلسة)' : '(inherit default model)'}</option>
                          {modelInfo.models.map(m => (
                            <option key={m} value={m}>{m}</option>
                          ))}
                        </select>
                      </div>
                    ))}
                  </div>

                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-2 border-t border-[var(--ac-border-subtle)]">
                    <label className="flex items-center justify-between px-3 py-2 rounded-lg border cursor-pointer text-xs" style={{ background: 'var(--ac-bg-canvas)', borderColor: 'var(--ac-border)' }}>
                      <span className="text-[var(--ac-text)]">Auto-Review</span>
                      <input
                        type="checkbox"
                        checked={Boolean(agentsCfg.autoreview_enabled)}
                        onChange={e => handleConfigUpdate({ autoreview_enabled: e.target.checked })}
                        className="accent-[var(--ac-gold)]"
                      />
                    </label>
                    <label className="flex items-center justify-between px-3 py-2 rounded-lg border cursor-pointer text-xs" style={{ background: 'var(--ac-bg-canvas)', borderColor: 'var(--ac-border)' }}>
                      <span className="text-[var(--ac-text)]">Auto-Judge</span>
                      <input
                        type="checkbox"
                        checked={Boolean(agentsCfg.autojudge_enabled)}
                        onChange={e => handleConfigUpdate({ autojudge_enabled: e.target.checked })}
                        className="accent-[var(--ac-gold)]"
                      />
                    </label>
                  </div>
                </div>
              </div>
            )}

            {/* ── Section: Engine Config & Arabic Shaping (/config) ── */}
            {section === 'config' && (
              <div className="space-y-5">
                <div className="flex items-center justify-between">
                  <div>
                    <h3 className="text-sm font-bold text-[var(--ac-text)]">
                      {isAr ? 'إعدادات المحرك وتشكيل العربية (/config)' : 'Engine Configuration & Arabic Shaping (/config)'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'حفظ التفضيلات مباشرة في ملف إعدادات AlphaCode' : 'Inspect and persist live CLI/Engine preferences'}
                    </p>
                  </div>
                  {configLoadFailed && (
                    <div role="alert" className="text-xs text-[var(--ac-danger)]">
                      {isAr ? 'تعذر تحميل الإعدادات.' : 'Could not load settings.'}{' '}
                      <button type="button" className="underline" onClick={loadConfig}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
                    </div>
                  )}
                  {configMsg && (
                    <span role={configMsg.error ? 'alert' : 'status'} className="text-xs break-words"
                      style={{ color: configMsg.error ? 'var(--ac-danger)' : 'var(--ac-success)' }}>
                      {configMsg.text}
                    </span>
                  )}
                </div>

                <div className="p-4 rounded-xl border space-y-4" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  {/* Arabic Shaping Mode */}
                  <div>
                    <div className="flex items-center justify-between mb-1.5">
                      <label className="text-xs font-semibold text-[var(--ac-text-muted)] uppercase tracking-wider">
                        {isAr ? 'وضع تشكيل الحروف العربية في الطرفية' : 'Arabic Terminal Shaping Mode'}
                      </label>
                      {typeof displayCfg.native_shaping_supported === 'boolean' && (
                        <span className="text-[10px] font-mono px-2 py-0.5 rounded bg-[var(--ac-control)] text-[var(--ac-text)]">
                          Native shaping: {displayCfg.native_shaping_supported ? 'Supported' : 'Fallback'}
                        </span>
                      )}
                    </div>
                    <select
                      aria-label={isAr ? 'وضع تشكيل الحروف العربية في الطرفية' : 'Arabic Terminal Shaping Mode'}
                      value={String(displayCfg.arabic_shaping_mode || 'auto')}
                      disabled={configSaving}
                      onChange={e => handleConfigUpdate({ arabic_shaping_mode: e.target.value })}
                      className="w-full px-3.5 py-2 rounded-xl text-xs font-mono outline-none"
                      style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                    >
                      <option value="auto">auto (Detect Terminal Capabilities)</option>
                      <option value="native">native (Unicode Logical — Windows Terminal / iTerm2 / Kitty)</option>
                      <option value="presentation">presentation (Presentation Forms-B Fallback)</option>
                      <option value="off">off (Raw Unshaped)</option>
                    </select>
                  </div>

                  {/* Output Alignment */}
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                    <div>
                      <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                        {isAr ? 'محاذاة النص (Alignment)' : 'Text Alignment'}
                      </label>
                      <select
                        aria-label={isAr ? 'محاذاة النص' : 'Text Alignment'}
                        value={String(displayCfg.alignment || 'left')}
                        disabled={configSaving}
                        onChange={e => handleConfigUpdate({ alignment: e.target.value })}
                        className="w-full px-3.5 py-2 rounded-xl text-xs font-mono outline-none"
                        style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                      >
                        <option value="left">left</option>
                        <option value="center">center</option>
                        <option value="right">right</option>
                      </select>
                    </div>

                    <div>
                      <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                        {isAr ? 'وضع الفروقات (Diff Mode)' : 'Diff Display Mode'}
                      </label>
                      <select
                        aria-label={isAr ? 'وضع الفروقات' : 'Diff Display Mode'}
                        value={String(displayCfg.diff_mode || 'unified')}
                        disabled={configSaving}
                        onChange={e => handleConfigUpdate({ diff_mode: e.target.value })}
                        className="w-full px-3.5 py-2 rounded-xl text-xs font-mono outline-none"
                        style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                      >
                        <option value="unified">unified</option>
                        <option value="split">split</option>
                      </select>
                    </div>
                  </div>

                  {/* Transport & Fast Mode */}
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                    <div>
                      <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                        {isAr ? 'بروتوكول النقل (Transport)' : 'Transport'}
                      </label>
                      <select
                        aria-label={isAr ? 'بروتوكول النقل' : 'Transport'}
                        value={String(providerCfg.transport || 'auto')}
                        disabled={configSaving}
                        onChange={e => handleConfigUpdate({ transport: e.target.value })}
                        className="w-full px-3.5 py-2 rounded-xl text-xs font-mono outline-none"
                        style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                      >
                        <option value="auto">auto</option>
                        <option value="websocket">websocket</option>
                        <option value="sse">sse</option>
                      </select>
                    </div>

                    <div className="flex items-end">
                      <label
                        className="flex items-center justify-between w-full px-3.5 py-2 rounded-xl border cursor-pointer"
                        style={{ background: 'var(--ac-bg-canvas)', borderColor: 'var(--ac-border)' }}
                      >
                        <span className="text-xs font-semibold text-[var(--ac-text)]">
                          {isAr ? 'الوضع السريع (Fast Mode)' : 'Fast Mode'}
                        </span>
                        <input
                          type="checkbox"
                          checked={Boolean(providerCfg.fast_mode)}
                          onChange={e => handleConfigUpdate({ fast_mode: e.target.checked })}
                          className="accent-[var(--ac-gold)] w-4 h-4"
                        />
                      </label>
                    </div>
                  </div>

                  {/* Display Toggles */}
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-2 border-t border-[var(--ac-border-subtle)]">
                    <label className="flex items-center justify-between px-3 py-2 rounded-lg border cursor-pointer text-xs" style={{ background: 'var(--ac-bg-canvas)', borderColor: 'var(--ac-border)' }}>
                      <span className="text-[var(--ac-text)]">Show Tool Call Details</span>
                      <input
                        type="checkbox"
                        checked={Boolean(displayCfg.tool_call_details ?? true)}
                        onChange={e => handleConfigUpdate({ tool_call_details: e.target.checked })}
                        className="accent-[var(--ac-gold)]"
                      />
                    </label>
                    <label className="flex items-center justify-between px-3 py-2 rounded-lg border cursor-pointer text-xs" style={{ background: 'var(--ac-bg-canvas)', borderColor: 'var(--ac-border)' }}>
                      <span className="text-[var(--ac-text)]">Account Failover</span>
                      <input
                        type="checkbox"
                        checked={Boolean(providerCfg.same_provider_account_failover)}
                        onChange={e => handleConfigUpdate({ same_provider_account_failover: e.target.checked })}
                        className="accent-[var(--ac-gold)]"
                      />
                    </label>
                  </div>
                </div>
              </div>
            )}

            {/* ── Section: Doctor & Usage (/doctor, /usage, /info) ── */}
            {section === 'doctor' && (
              <div className="space-y-5">
                <div className="flex items-center justify-between">
                  <div>
                    <h3 className="text-sm font-bold text-[var(--ac-text)]">
                      {isAr ? 'تشخيص النظام والاستهلاك الحقيقي (/doctor & /usage)' : 'Doctor Diagnostics & Real Usage (/doctor, /usage, /info)'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'فحص البيئة والأدوات وسجل التكلفة والرموز الفعلي' : 'Real environment diagnostics, recon binary status, and token/cost ledger'}
                    </p>
                  </div>
                  <button
                    onClick={loadDiagnosticsAndUsage}
                    disabled={loadingDiag}
                    className="flex items-center gap-1.5 px-2.5 py-1 text-xs rounded-lg text-[var(--ac-text)] bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <RefreshCw size={13} className={cn(loadingDiag && 'animate-spin text-[var(--ac-gold)]')} />
                    <span>{isAr ? 'إعادة الفحص' : 'Run Check'}</span>
                  </button>
                </div>

                {/* Real Usage & Cost Breakdown */}
                <div className="p-4 rounded-xl border space-y-3" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div className="flex items-center gap-2 text-xs font-bold text-ac-gold">
                    <BarChart3 size={14} />
                    <span>{isAr ? 'الاستهلاك وحدود المزودين (/usage & /info)' : 'Session & Lifetime Usage Breakdown'}</span>
                  </div>

                  {usageData ? (
                    <div className="space-y-3">
                      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs font-mono">
                        <div className="p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)]">
                          <div className="text-[10px] text-[var(--ac-text-dim)]">SESSION TOKENS</div>
                          <div className="text-sm font-bold text-[var(--ac-text)] mt-0.5">
                            {usageData.session.total_tokens.toLocaleString()}
                          </div>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)]">
                          <div className="text-[10px] text-[var(--ac-text-dim)]">SESSION COST</div>
                          <div className="text-sm font-bold text-[var(--ac-success)] mt-0.5">
                            {typeof usageData.session.estimated_cost_usd === 'number'
                              ? `$${usageData.session.estimated_cost_usd.toFixed(4)}`
                              : '—'}
                          </div>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)]">
                          <div className="text-[10px] text-[var(--ac-text-dim)]">LIFETIME TOKENS</div>
                          <div className="text-sm font-bold text-[var(--ac-text)] mt-0.5">
                            {usageData.lifetime.total_tokens.toLocaleString()}
                          </div>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)]">
                          <div className="text-[10px] text-[var(--ac-text-dim)]">LIFETIME COST</div>
                          <div className="text-sm font-bold text-[var(--ac-success)] mt-0.5">
                            {typeof usageData.lifetime.estimated_cost_usd === 'number'
                              ? `$${usageData.lifetime.estimated_cost_usd.toFixed(4)}`
                              : '—'}
                          </div>
                        </div>
                      </div>

                      <div className="overflow-x-auto rounded-lg border border-[var(--ac-border-subtle)]">
                        <table className="w-full text-start text-xs tabular-nums">
                          <caption className="px-3 py-2 text-start font-semibold">{isAr ? 'الاستهلاك حسب المزود والنموذج' : 'Usage by provider and model'}</caption>
                          <thead className="bg-[var(--ac-bg-window)] text-[var(--ac-text-muted)]">
                            <tr>
                              {[isAr ? 'المزود' : 'Provider', isAr ? 'النموذج' : 'Model', isAr ? 'الطلبات' : 'Requests', isAr ? 'الرموز' : 'Tokens'].map(label => (
                                <th key={label} scope="col" className="px-3 py-2 text-start font-medium">{label}</th>
                              ))}
                            </tr>
                          </thead>
                          <tbody>
                            {usageData.lifetime.models?.map((row, index) => (
                              <tr key={`${row.provider ?? ''}:${row.model}:${index}`} className="border-t border-[var(--ac-border-subtle)]">
                                <td className="px-3 py-2">{row.provider || (isAr ? 'غير مسجل' : 'Unrecorded')}</td>
                                <td className="px-3 py-2 break-all">{row.model}</td>
                                <td className="px-3 py-2">{row.requests.toLocaleString()}</td>
                                <td className="px-3 py-2">{row.total_tokens.toLocaleString()}</td>
                              </tr>
                            ))}
                            {!usageData.lifetime.models?.length && (
                              <tr><td colSpan={4} className="px-3 py-2 text-[var(--ac-text-muted)]">{isAr ? 'لا يوجد استهلاك مسجل بعد.' : 'No requests recorded yet.'}</td></tr>
                            )}
                          </tbody>
                        </table>
                      </div>

                      {usageData.providers.length > 0 && (
                        <div className="space-y-2">
                          {usageData.providers.map((p, idx) => (
                            <div key={idx} className="p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)] text-xs space-y-1.5">
                              <div className="flex items-center justify-between font-semibold">
                                <span className="text-[var(--ac-text)]">{p.provider_name}</span>
                                {p.hard_limit_reached && (
                                  <span className="text-[10px] px-1.5 py-0.5 rounded bg-rose-500/20 text-[var(--ac-danger)]">Limit Reached</span>
                                )}
                              </div>
                              {p.error && <div className="text-[11px] text-[var(--ac-danger)]">{p.error}</div>}
                              {p.limits.map((lim, li) => (
                                <div key={li} className="space-y-1">
                                  <div className="flex justify-between text-[11px] font-mono text-[var(--ac-text-muted)]">
                                    <span>{lim.name}</span>
                                    <span>{lim.usage_percent.toFixed(1)}%</span>
                                  </div>
                                  <div className="w-full h-1.5 rounded-full bg-[var(--ac-control-hover)] overflow-hidden">
                                    <div
                                      className="h-full bg-ac-gold"
                                      style={{ width: `${Math.min(100, Math.max(0, lim.usage_percent))}%` }}
                                    />
                                  </div>
                                </div>
                              ))}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  ) : (
                    <div className="text-xs text-[var(--ac-text-dim)] font-mono">
                      {loadingDiag ? 'Loading usage…' : diagnosticsFailed.usage ? <span role="alert" className="text-[var(--ac-danger)]">{isAr ? 'تعذر تحميل بيانات الاستخدام.' : 'Could not load usage.'}</span> : 'No usage data returned yet.'}
                    </div>
                  )}
                </div>

                {/* Doctor Checks & Recon Binaries */}
                <div className="p-4 rounded-xl border space-y-3" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div className="flex items-center justify-between">
                    <div className="flex items-center gap-2 text-xs font-bold text-[var(--ac-success)]">
                      <Stethoscope size={14} />
                      <span>{isAr ? 'نتائج فحص /doctor' : 'Doctor Checks & Recon Binaries'}</span>
                    </div>
                    {doctorData?.version && (
                      <span className="text-[11px] font-mono text-[var(--ac-text-muted)]">{doctorData.version}</span>
                    )}
                  </div>

                  {doctorData ? (
                    <div className="space-y-3">
                      <div className="space-y-1.5">
                        {doctorData.checks.map((c, idx) => (
                          <div key={idx} className="flex items-start justify-between gap-3 p-2 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)] text-xs">
                            <span className="font-semibold text-[var(--ac-text)]">{c.label}</span>
                            <div className="flex items-center gap-2 text-right">
                              <span className="font-mono text-[var(--ac-text-muted)] text-[11px]">{c.detail}</span>
                              <span
                                className={cn(
                                  'px-1.5 py-0.5 rounded text-[10px] font-mono uppercase font-bold',
                                  c.status === 'ok'
                                    ? 'bg-emerald-500/15 text-[var(--ac-success)]'
                                    : c.status === 'warn'
                                      ? 'bg-amber-500/15 text-[var(--ac-warning)]'
                                      : 'bg-sky-500/15 text-[var(--ac-info)]',
                                )}
                              >
                                {c.status}
                              </span>
                            </div>
                          </div>
                        ))}
                      </div>

                      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                        {doctorData.recon_tools.map(rt => (
                          <div
                            key={rt.binary}
                            className={cn(
                              'p-2 rounded-lg border text-[11px] font-mono',
                              rt.present
                                ? 'bg-emerald-500/10 border-emerald-500/25 text-[var(--ac-success)]'
                                : 'bg-zinc-900 border-[var(--ac-border-subtle)] text-[var(--ac-text-dim)]',
                            )}
                            title={rt.path || rt.install_hint}
                          >
                            <div className="font-bold flex items-center justify-between">
                              <span>{rt.binary}</span>
                              <span>{rt.present ? '✓' : '✗'}</span>
                            </div>
                            <div className="text-[10px] opacity-80 truncate">{rt.purpose}</div>
                          </div>
                        ))}
                      </div>
                    </div>
                  ) : (
                    <div className="text-xs text-[var(--ac-text-dim)] font-mono">
                      {loadingDiag ? 'Running diagnostics…' : diagnosticsFailed.doctor ? <span role="alert" className="text-[var(--ac-danger)]">{isAr ? 'تعذر تشغيل التشخيص.' : 'Could not run diagnostics.'}</span> : 'No doctor output returned yet.'}
                    </div>
                  )}
                </div>
              </div>
            )}

            {/* ── Section: Memory & Schedule (/memory, /schedule) ── */}
            {section === 'memory' && (
              <div className="space-y-5">
                <div className="flex items-center justify-between">
                  <div>
                    <h3 className="text-sm font-bold text-[var(--ac-text)]">
                      {isAr ? 'ذاكرة المشروع والمهام المجدولة (/memory & /schedule)' : 'Project Memory Store & Scheduled Jobs'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'عرض وحفظ وحذف ذكريات المشروع ومتابعة المهام المجدولة' : 'Inspect, add, and remove persistent memories and scheduled jobs'}
                    </p>
                  </div>
                  <button
                    onClick={loadMemoryAndSchedule}
                    disabled={memoryBusy}
                    className="flex items-center gap-1.5 px-2.5 py-1 text-xs rounded-lg text-[var(--ac-text)] bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <RefreshCw size={13} className={cn(loadingMem && 'animate-spin text-[var(--ac-gold)]')} />
                    <span>{isAr ? 'تحديث' : 'Refresh'}</span>
                  </button>
                </div>

                {/* Add Memory Form */}
                <div className="p-4 rounded-xl border space-y-3" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div className="flex items-center gap-2 text-xs font-bold text-ac-gold">
                    <Brain size={14} />
                    <span>{isAr ? 'إضافة ذاكرة (/memory)' : 'Add Memory Entry'}</span>
                  </div>
                  {memoryError && <p role="alert" className="text-xs text-[var(--ac-danger)]">{memoryError}</p>}
                  <div className="grid grid-cols-1 sm:grid-cols-4 gap-2">
                    <input
                      type="text"
                      aria-label={isAr ? 'فئة الذاكرة' : 'Memory category'}
                      value={memCategory}
                      onChange={e => setMemCategory(e.target.value)}
                      placeholder="Category (e.g. convention)"
                      className="px-3 py-1.5 rounded-lg text-xs font-mono outline-none"
                      style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                    />
                    <input
                      type="text"
                      aria-label={isAr ? 'وسوم الذاكرة' : 'Memory tags'}
                      value={memTags}
                      onChange={e => setMemTags(e.target.value)}
                      placeholder="Tags (comma-sep)"
                      className="px-3 py-1.5 rounded-lg text-xs font-mono outline-none"
                      style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                    />
                    <select
                      aria-label={isAr ? 'نطاق الذاكرة' : 'Memory scope'}
                      value={memScope}
                      onChange={e => setMemScope(e.target.value as 'project' | 'global')}
                      className="px-3 py-1.5 rounded-lg text-xs font-mono outline-none"
                      style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                    >
                      <option value="project">project</option>
                      <option value="global">global</option>
                    </select>
                    <button
                      onClick={handleSaveMemory}
                      disabled={memoryBusy || !memContent.trim()}
                      className="flex items-center justify-center gap-1 px-3 py-1.5 rounded-lg text-xs font-bold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] disabled:opacity-40 cursor-pointer"
                    >
                      <Plus size={13} />
                      <span>{isAr ? 'حفظ' : 'Save'}</span>
                    </button>
                  </div>
                  <textarea
                    rows={2}
                    aria-label={isAr ? 'محتوى الذاكرة' : 'Memory content'}
                    value={memContent}
                    onChange={e => setMemContent(e.target.value)}
                    placeholder={isAr ? 'المحتوى المراد حفظه في الذاكرة…' : 'Memory fact or project convention…'}
                    className="w-full px-3 py-2 rounded-lg text-xs outline-none resize-none"
                    style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                  />

                  <div className="space-y-2 max-h-48 overflow-y-auto pt-1">
                    {memories.length === 0 ? (
                      <p className="text-xs text-[var(--ac-text-dim)] italic">{loadingMem ? (isAr ? 'جارٍ تحميل الذاكرة…' : 'Loading memories…') : !memoryError && (isAr ? 'لا توجد ذكريات محفوظة.' : 'No memory entries stored.')}</p>
                    ) : (
                      memories.map(m => (
                        <div key={m.id} className="flex items-start justify-between gap-2 p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)] text-xs">
                          <div className="min-w-0">
                            <div className="flex items-center gap-2">
                              <span className="font-mono font-bold text-ac-gold">{m.category}</span>
                              {m.tags?.map(tag => (
                                <span key={tag} className="text-[10px] px-1.5 py-0.2 rounded bg-[var(--ac-control)] text-[var(--ac-text-muted)] font-mono">
                                  #{tag}
                                </span>
                              ))}
                            </div>
                            <div className="text-[var(--ac-text)] mt-1 break-words">{m.content}</div>
                          </div>
                          <button
                            onClick={() => handleDeleteMemory(m.id)}
                            disabled={memoryBusy}
                            className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-danger)] cursor-pointer shrink-0"
                            title={isAr ? 'حذف' : 'Delete'}
                            aria-label={isAr ? 'حذف إدخال الذاكرة' : 'Delete memory entry'}
                          >
                            <Trash2 size={13} aria-hidden="true" />
                          </button>
                        </div>
                      ))
                    )}
                  </div>
                </div>

                {/* Scheduled Jobs (/schedule) */}
                <div className="p-4 rounded-xl border space-y-2.5" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div className="flex items-center justify-between">
                    <div className="flex items-center gap-2 text-xs font-bold text-purple-300">
                      <Calendar size={14} />
                      <span>{isAr ? 'المهام المجدولة (/schedule)' : 'Scheduled Jobs & Timers (/schedule)'}</span>
                    </div>
                    {scheduleData && (
                      <span className="text-[10px] font-mono px-2 py-0.5 rounded bg-[var(--ac-control)] text-[var(--ac-text)]">
                        {scheduleData.enabled === false
                          ? (isAr ? 'الجدولة معطلة' : 'Scheduling disabled')
                          : scheduleData.status}
                      </span>
                    )}
                  </div>

                  {scheduleError && <p role="alert" className="text-xs text-[var(--ac-danger)]">{scheduleError}</p>}
                  {!scheduleData?.items.length ? (
                    <p className="text-xs text-[var(--ac-text-dim)] italic">
                      {loadingMem ? (isAr ? 'جارٍ تحميل المهام…' : 'Loading schedules…') : !scheduleError && (isAr ? 'لا توجد مهام مجدولة.' : 'No scheduled jobs.')}
                    </p>
                  ) : (
                    <div className="space-y-2">
                      {scheduleData.items.map(item => {
                        const jobId = item.id;
                        const paused = item.paused === true;
                        const when = item.scheduled_for ? new Date(item.scheduled_for) : undefined;
                        const scheduledFor = when && Number.isFinite(when.getTime()) ? when.toLocaleString(lang) : '';
                        return (
                          <div key={jobId} className="flex flex-wrap items-center justify-between gap-2 p-2.5 rounded-lg bg-[var(--ac-bg-window)] border border-[var(--ac-border-subtle)] text-xs">
                            <div className="min-w-0 font-mono">
                              <div className="text-[var(--ac-text)] font-semibold break-words">{item.task_description || jobId}</div>
                              <div className="text-xs text-[var(--ac-text-muted)]">
                                {[
                                  scheduledFor,
                                  item.repeat_every_minutes && (isAr ? `كل ${item.repeat_every_minutes} دقيقة` : `Every ${item.repeat_every_minutes} min`),
                                  paused && (isAr ? 'متوقفة مؤقتًا' : 'Paused'),
                                ].filter(Boolean).join(' · ')}
                              </div>
                            </div>
                            <div className="flex items-center gap-1 shrink-0">
                              <button
                                onClick={() => handleScheduleOp(paused ? 'resume' : 'pause', jobId)}
                                className="p-1 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)]"
                                disabled={memoryBusy}
                                title={paused ? (isAr ? 'استئناف' : 'Resume') : (isAr ? 'إيقاف مؤقت' : 'Pause')}
                                aria-label={paused ? (isAr ? 'استئناف المهمة' : 'Resume job') : (isAr ? 'إيقاف المهمة مؤقتًا' : 'Pause job')}
                              >
                                {paused ? <Play size={12} aria-hidden="true" /> : <Pause size={12} aria-hidden="true" />}
                              </button>
                              <button
                                onClick={() => handleScheduleOp('cancel', jobId)}
                                className="p-1 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-danger)]"
                                disabled={memoryBusy}
                                title={isAr ? 'إلغاء المهمة' : 'Cancel job'}
                                aria-label={isAr ? 'إلغاء المهمة' : 'Cancel job'}
                              >
                                <Trash2 size={12} aria-hidden="true" />
                              </button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              </div>
            )}

            {/* ── Section: Workspace & Directory ── */}
            {section === 'workspace' && (
              <div className="space-y-6">
                <div>
                  <h3 className="text-sm font-bold text-[var(--ac-text)]">
                    {isAr ? 'بيئة العمل والمجلد النشط' : 'Workspace Directory'}
                  </h3>
                  <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                    {isAr ? 'المسار الذي تعمل فيه أدوات الفحص والتعديل' : 'Target repository path used by tools and editor'}
                  </p>
                </div>

                <div className="p-4 rounded-xl border space-y-4" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div>
                    <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                      {isAr ? 'مجلد العمل الحالي' : 'Active Working Directory'}
                    </label>
                    <div className="flex items-center gap-2">
                      <input
                        type="text"
                        readOnly
                        aria-label={isAr ? 'مجلد العمل الحالي' : 'Active working directory'}
                        value={workspaceDir}
                        placeholder={isAr ? 'لم يتم اختيار مجلد' : 'No folder selected'}
                        className="min-w-0 flex-1 px-3.5 py-2.5 rounded-xl text-xs font-mono outline-none text-[var(--ac-text)]"
                        style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)' }}
                      />
                      <button
                        onClick={handlePickNativeFolder}
                        disabled={pickingFolder}
                        className="flex items-center gap-1.5 px-3.5 py-2.5 rounded-xl text-xs font-semibold bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border)] hover:border-[var(--ac-gold)]/40 transition-all cursor-pointer shrink-0"
                      >
                        <FolderOpen size={14} className="text-[var(--ac-gold)]" />
                        <span>{isAr ? 'استعراض…' : 'Browse…'}</span>
                      </button>
                    </div>
                  </div>

                  <div>
                    <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-1.5 uppercase tracking-wider">
                      {isAr ? 'تبديل المسار يدوياً' : 'Switch to New Path'}
                    </label>
                    <div className="flex gap-2">
                      <input
                        type="text"
                        aria-label={isAr ? 'مسار المجلد الجديد' : 'New workspace path'}
                        dir="ltr"
                        spellCheck={false}
                        autoComplete="off"
                        value={customWorkspace}
                        onChange={e => setCustomWorkspace(e.target.value)}
                        onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleApplyWorkspace()}
                        placeholder="e.g. C:\Projects\repo"
                        className="min-w-0 flex-1 px-3.5 py-2 rounded-xl text-xs font-mono outline-none"
                        style={{ background: 'var(--ac-bg-canvas)', border: '1px solid var(--ac-border)', color: 'var(--ac-text)' }}
                      />
                      <button
                        onClick={handleApplyWorkspace}
                        disabled={pickingFolder || !customWorkspace.trim()}
                        className="px-4 py-2 rounded-xl text-xs font-bold cursor-pointer disabled:opacity-50"
                        style={{ background: 'var(--ac-gold)', color: 'var(--ac-gold-text)' }}
                      >
                        {isAr ? 'تبديل' : 'Switch'}
                      </button>
                    </div>
                  </div>
                  {(folderPickerError || workspaceError) && (
                    <p role="alert" className="text-sm text-[var(--ac-danger)] break-words">
                      {folderPickerError || workspaceError}
                    </p>
                  )}
                </div>
              </div>
            )}

            {/* ── Section: Appearance ── */}
            {section === 'appearance' && (
              <div className="space-y-6">
                <div>
                  <h3 className="text-sm font-bold text-[var(--ac-text)]">{isAr ? 'المظهر وتنسيق العرض' : 'Appearance & Typography'}</h3>
                  <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                    {isAr ? 'تخصيص السمة المرئية وحجم الخط' : 'Customize visual theme and editor font size'}
                  </p>
                </div>

                <div className="p-4 rounded-xl border space-y-5" style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}>
                  <div>
                    <label className="block text-xs font-semibold text-[var(--ac-text-muted)] mb-2 uppercase tracking-wider">
                      {isAr ? 'سمة الواجهة' : 'Visual Theme'}
                    </label>
                    <div className="grid grid-cols-2 gap-3">
                      {(['dark', 'light'] as const).map(th => {
                        const active = theme === th;
                        return (
                          <button
                            key={th}
                            onClick={() => theme !== th && toggleTheme()}
                            aria-pressed={active}
                            className={cn(
                              'flex items-center justify-center gap-2.5 py-3 rounded-xl text-xs font-bold transition-all border cursor-pointer',
                              active
                                ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border-[var(--ac-gold)]'
                                : 'bg-[var(--ac-bg-canvas)] text-[var(--ac-text-muted)] border-[var(--ac-border)]',
                            )}
                          >
                            {th === 'dark' ? <Moon size={15} /> : <Sun size={15} />}
                            <span>{th === 'dark' ? (isAr ? 'الوضع الداكن' : 'Dark') : (isAr ? 'الوضع الفاتح' : 'Light')}</span>
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div>
                    <label className="block text-xs font-semibold mb-2" htmlFor="settings-language">
                      {isAr ? 'اللغة' : 'Interface language'}
                    </label>
                    <select id="settings-language" value={lang} onChange={event => setLang(event.target.value === 'ar' ? 'ar' : 'en')}
                      className="rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-canvas)] p-2 text-sm">
                      <option value="en" lang="en">English</option>
                      <option value="ar" lang="ar">العربية</option>
                    </select>
                  </div>
                  <div>
                    <div className="flex items-center justify-between mb-2">
                      <label className="text-xs font-semibold text-[var(--ac-text-muted)] uppercase tracking-wider">
                        {isAr ? 'حجم الخط' : 'UI & Code Font Size'}
                      </label>
                      <span className="text-xs font-mono font-bold text-[var(--ac-gold)]">{fontSize}px</span>
                    </div>
                    <input
                      aria-label={isAr ? 'حجم الخط' : 'Font size'}
                      type="range"
                      min={10}
                      max={24}
                      step={1}
                      value={fontSize}
                      onChange={e => setFontSize(Number(e.target.value))}
                      className="w-full h-1.5 rounded-full cursor-pointer"
                      style={{ accentColor: 'var(--ac-gold)' }}
                    />
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>

        {/* Footer */}
        <div
          className="flex items-center justify-between px-6 py-3 border-t shrink-0"
          style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-surface)' }}
        >
          <div className="flex items-center gap-2 text-xs text-[var(--ac-text-muted)]">
            <span className="w-2 h-2 rounded-full bg-[var(--ac-success)] animate-pulse" />
            <span>
              {isAr
                ? `${providers.filter(p => p.configured).length} مزود جاهز`
                : `${providers.filter(p => p.configured).length} providers configured`}
            </span>
          </div>

          <button
            onClick={onClose}
            className="px-5 py-2 rounded-xl text-xs font-bold transition-all shadow-sm cursor-pointer"
            style={{ background: 'var(--ac-gold)', color: 'var(--ac-gold-text)' }}
          >
            {isAr ? 'إغلاق' : 'Done'}
          </button>
        </div>
      </div>
    </div>
  );
}
