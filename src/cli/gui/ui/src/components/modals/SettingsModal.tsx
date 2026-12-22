import { Fragment, useState, useEffect, useCallback, useMemo, useRef, useId } from 'react';
import {
  X,
  Sun,
  Moon,
  FolderOpen,
  Key,
  Sliders,
  AlertCircle,
  Loader2,
  ShieldCheck,
  Cpu,
  Eye,
  EyeOff,
  RefreshCw,
  Send,
  Stethoscope,
  Brain,
  Trash2,
  Plus,
  Users,
  Pause,
  Play,
  LogOut,
  Search,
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
import { cn, copyTextToClipboard, errorMessage } from '../../utils/helpers';
import { OAUTH_URL_RE, connectionMatchesProvider, needsManualAuthInput } from '../../utils/providerAuth';
import { ProviderIcon } from './ProviderIcon';
import { ConnectorsHub } from './ConnectorsHub';
import { useDialogA11y } from '../../utils/useDialogA11y';
import { useRequestEpoch } from '../../utils/useRequestEpoch';
import { buildModelChoices } from '../../utils/modelChoices';
import { contextProgressPercent, contextUsagePercent } from '../../utils/contextUsage';

interface SettingsModalProps {
  onSelectWorkspace: (path: string) => Promise<boolean>;
  workspaceError: string;
  chatBusy: boolean;
  onClose: () => void;
  activeWorkspacePath?: string;
  initialSection?: SettingsSection;
}

function compactNumber(n: number): string {
  return new Intl.NumberFormat(undefined, { notation: 'compact', maximumFractionDigits: 1 }).format(n);
}

function meterLevel(pct: number): 'ok' | 'warn' | 'crit' {
  return pct >= 95 ? 'crit' : pct >= 80 ? 'warn' : 'ok';
}

export function SettingsModal({ onClose, initialSection, onSelectWorkspace, workspaceError, chatBusy, activeWorkspacePath }: SettingsModalProps) {
  const { lang, dir, setLang } = useTranslation();
  const dialogRef = useDialogA11y(onClose);
  const isAr = lang === 'ar';
  const { theme, toggleTheme, fontSize, setFontSize, settingsSection, setSettingsSection } = useApp();

  const section = initialSection ?? settingsSection;
  const [navQuery, setNavQuery] = useState('');
  const [providerQuery, setProviderQuery] = useState('');
  const [providerConnectedOnly, setProviderConnectedOnly] = useState(false);
  const providerSearchRef = useRef<HTMLInputElement>(null);
  const [diagView, setDiagView] = useState<'usage' | 'health'>('usage');
  const sectionContent = useRef<HTMLDivElement>(null);
  const sectionNav = useRef<HTMLElement>(null);
  const sectionSearch = useRef<HTMLInputElement>(null);
  const workspacePathInput = useRef<HTMLInputElement>(null);
  const workspaceErrorId = useId();
  useEffect(() => {
    if (sectionContent.current) sectionContent.current.scrollTop = 0;
  }, [section]);
  useEffect(() => {
    const nav = sectionNav.current;
    if (!nav) return;
    const revealSection = () => {
      const active = nav.querySelector<HTMLElement>('[aria-current="page"]');
      active?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    };
    revealSection();
    const observer = new ResizeObserver(revealSection);
    observer.observe(nav);
    return () => observer.disconnect();
  }, [section, navQuery, lang]);
  const setSection = (s: SettingsSection) => setSettingsSection(s);

  // Provider & Multi-Account Auth State
  const [providers, setProviders] = useState<ProviderDescriptor[]>(() => bridge.getProviders());
  const [accounts, setAccounts] = useState<AccountDescriptor[]>([]);
  // Providers connected with an API key aren't OAuth accounts, so the backend's account list omits them.
  // They still count as signed in, so list them next to the accounts.
  const keyConnections = useMemo(
    () => providers.filter(p => p.configured && p.api_key && !p.local && p.key_required !== false
      && !accounts.some(acc => acc.provider === p.id)),
    [providers, accounts],
  );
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
  const [accountNotice, setAccountNotice] = useState<
    { kind: 'text'; text: string } | { kind: 'switch' | 'logout'; target: string } | null
  >(null);
  const [switchingAccountKey, setSwitchingAccountKey] = useState<string | null>(null);
  const switchingAccount = switchingAccountKey !== null;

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
  const [installCopy, setInstallCopy] = useState<{ binary: string; status: 'copying' | 'copied' | 'failed' } | null>(null);
  const installCopyTimer = useRef<number | undefined>(undefined);
  const installCopyRequest = useRef(0);
  useEffect(() => () => {
    installCopyRequest.current++;
    window.clearTimeout(installCopyTimer.current);
  }, []);

  const copyInstallHint = async (binary: string, hint: string) => {
    const request = ++installCopyRequest.current;
    window.clearTimeout(installCopyTimer.current);
    setInstallCopy({ binary, status: 'copying' });
    let copied = false;
    try { copied = await copyTextToClipboard(hint); } catch { copied = false; }
    if (installCopyRequest.current !== request) return;
    setInstallCopy({ binary, status: copied ? 'copied' : 'failed' });
    installCopyTimer.current = window.setTimeout(() => {
      if (installCopyRequest.current === request) setInstallCopy(null);
    }, copied ? 1800 : 3000);
  };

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
    setAccountError('');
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
  const providerNeedle = providerQuery.trim().toLowerCase();
  const filteredProviders = providers.filter(p =>
    (!providerConnectedOnly || p.configured)
    && (!providerNeedle || p.name.toLowerCase().includes(providerNeedle) || p.id.toLowerCase().includes(providerNeedle)));

  const providerId = selectedProvider?.id;
  const selectedProviderHasSavedApiKey = selectedProvider
    ? keyConnections.some(provider => provider.id === selectedProvider.id)
    : false;
  const defaultAuthMethod = selectedProvider?.api_key ? 'api_key'
    : selectedProvider?.oauth ? 'oauth' : 'local';

  const selectAuthMethod = (method: typeof authMethod) => {
    setAuthMethod(method);
    setShowApiKey(false);
  };

  useEffect(() => {
    if (!providerId) return;
    setAuthMethod(defaultAuthMethod);
    setApiKey('');
    setShowApiKey(false);
    setApiBase('');
    setSetupValue('');
    setInteractiveInput('');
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
        detail: errorMessage(error, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'),
      });
    } finally {
      pendingMutations.current.delete('accounts');
    }
  }, [selectedProvider, isSubmitting, switchingAccount, loggingOutKey, authMethod, apiKey, apiBase, setupValue, beginMutation, isAr]);

  const handleSwitchAccount = async (acc: AccountDescriptor) => {
    if (isSubmitting || !beginMutation('accounts')) return;
    setSwitchingAccountKey(`${acc.provider}:${acc.label ?? ''}`);
    setAccountError('');
    setAccountNotice(null);
    try {
      await bridge.switchAccount(acc.provider, acc.label);
      await loadAccounts();
      bridge.fetchProviders();
      const identity = acc.email || (acc.username ? `@${acc.username}` : undefined) || acc.label || acc.account_id || acc.provider;
      setAccountNotice({ kind: 'switch', target: identity });
    } catch (err) {
      setAccountError(errorMessage(err, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
    } finally {
      pendingMutations.current.delete('accounts');
      setSwitchingAccountKey(null);
    }
  };

  const handleLogoutProvider = async (providerId: string, label?: string, accountName?: string) => {
    if (isSubmitting || !beginMutation('accounts')) return;
    const busyKey = label ? `${providerId}:${label}` : providerId;
    setLoggingOutKey(busyKey);
    setAccountError('');
    setAccountNotice(null);
    try {
      const res = await bridge.logoutProvider(providerId, label);
      await loadAccounts();
      bridge.fetchProviders();
      const target = accountName || providerId;
      setAccountNotice(res?.message
        ? { kind: 'text', text: res.message }
        : { kind: 'logout', target });
    } catch (err) {
      setAccountError(errorMessage(err, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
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
      setConfigMsg({ text: errorMessage(err, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'), error: true });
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
      setMemoryError(errorMessage(err, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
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
      setMemoryError(errorMessage(err, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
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
      setScheduleError(errorMessage(err, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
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
      setModelError(errorMessage(error, isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.'));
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
      } else {
        setFolderPickerError(isAr
          ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.'
          : 'Could not open that workspace. Check the path and try again.');
        workspacePathInput.current?.focus({ preventScroll: true });
      }
    } catch (error) {
      const detail = error instanceof Error ? error.message.trim() : '';
      setFolderPickerError(detail || (isAr
        ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.'
        : 'Could not open that workspace. Check the path and try again.'));
      workspacePathInput.current?.focus({ preventScroll: true });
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
      const picked = await bridge.pickFolder(activeWorkspacePath);
      if (picked && !(await onSelectWorkspace(picked))) {
        setFolderPickerError(isAr
          ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.'
          : 'Could not open that workspace. Check the path and try again.');
        workspacePathInput.current?.focus({ preventScroll: true });
      }
    } catch (error) {
      const detail = error instanceof Error ? error.message.trim() : '';
      setFolderPickerError(detail
        ? `${isAr ? 'تعذر اختيار مساحة العمل أو فتحها' : 'Workspace selection failed'}: ${detail}`
        : (isAr ? 'تعذر فتح نافذة المجلد. أدخل المسار أدناه.' : 'The folder picker could not open. Enter the path below.'));
      workspacePathInput.current?.focus({ preventScroll: true });
    } finally {
      pendingMutations.current.delete('workspace');
      setPickingFolder(false);
    }
  };

  const sections: { id: SettingsSection; group: 'connect' | 'engine' | 'project' | 'interface'; labelEn: string; labelAr: string; keywords: string; icon: React.ReactNode }[] = [
    { id: 'providers', group: 'connect', labelEn: 'Providers', labelAr: 'المزودات والحسابات', keywords: 'account login sign in api key oauth anthropic openai gemini ollama endpoint token', icon: <Key size={15} /> },
    { id: 'models', group: 'connect', labelEn: 'Models', labelAr: 'النماذج وأدوار الوكلاء', keywords: 'model reasoning effort agent role swarm review judge', icon: <Cpu size={15} /> },
    { id: 'connectors', group: 'connect', labelEn: 'Connectors', labelAr: 'الموصلات', keywords: 'mcp server connectors tools probe status', icon: <Plug size={15} /> },
    { id: 'config', group: 'engine', labelEn: 'Engine', labelAr: 'الإعدادات والعربية', keywords: 'config arabic shaping alignment diff transport fast mode failover tool calls', icon: <Sliders size={15} /> },
    { id: 'doctor', group: 'engine', labelEn: 'Usage & health', labelAr: 'التشخيص والاستهلاك', keywords: 'doctor diagnostics usage cost tokens limits recon tools', icon: <Stethoscope size={15} /> },
    { id: 'memory', group: 'project', labelEn: 'Memory & schedule', labelAr: 'الذاكرة والجدولة', keywords: 'memory convention schedule jobs timer cron', icon: <Brain size={15} /> },
    { id: 'workspace', group: 'project', labelEn: 'Workspace', labelAr: 'بيئة العمل', keywords: 'workspace folder directory repo path project', icon: <FolderOpen size={15} /> },
    { id: 'appearance', group: 'interface', labelEn: 'Appearance', labelAr: 'المظهر والخطوط', keywords: 'theme dark light font size language arabic english', icon: <Sun size={15} /> },

  ];
  const groupLabels = {
    connect: { en: 'Connect', ar: 'الاتصال' },
    engine: { en: 'Engine', ar: 'المحرك' },
    project: { en: 'Project', ar: 'المشروع' },
    interface: { en: 'Interface', ar: 'الواجهة' },
  } as const;
  const navNeedle = navQuery.trim().toLowerCase();
  const visibleSections = navNeedle
    ? sections.filter(x => `${x.labelEn} ${x.labelAr} ${x.keywords}`.toLowerCase().includes(navNeedle))
    : sections;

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
        aria-labelledby="ac-settings-title"
        tabIndex={-1}
        className="ac-dialog ac-settings-dialog w-full max-w-4xl max-h-[88dvh] overflow-hidden flex flex-col"
      >
        {/* Header */}
        <div className="ac-dialog-header flex items-center justify-between gap-4 shrink-0">
          <div className="min-w-0">
            <h2 id="ac-settings-title" className="text-base font-semibold text-[var(--ac-text)]">
              {isAr ? 'الإعدادات' : 'Settings'}
            </h2>
            {configState.config_path && (
              <p className="mt-0.5 truncate font-mono text-xs text-[var(--ac-text-dim)]" title={configState.config_path}>
                {configState.config_path}
              </p>
            )}
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label={lang === 'ar' ? 'إغلاق' : 'Close'}
            title={lang === 'ar' ? 'إغلاق (Esc)' : 'Close (Esc)'}
            className="ac-mbtn ac-mbtn--icon"
          >
            <X size={16} aria-hidden="true" />
          </button>
        </div>

        {/* Body */}
        <div className="ac-settings-body flex min-h-0 flex-1 overflow-hidden">
          <nav
            ref={sectionNav}
            aria-label={isAr ? 'أقسام الإعدادات' : 'Settings sections'}
            className="ac-settings-nav w-52 shrink-0 py-3 px-2 border-e overflow-y-auto"
            style={{ borderColor: 'var(--ac-border-subtle)', background: 'var(--ac-bg-sidebar)' }}
          >
            <div className="ac-msearch ac-snav-search relative">
              <Search size={14} aria-hidden="true" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-[var(--ac-text-dim)]" />
              <input
                ref={sectionSearch}
                type="search"
                value={navQuery}
                onChange={e => setNavQuery(e.target.value)}
                onKeyDown={e => {
                  if (e.key === 'Enter' && !e.nativeEvent.isComposing && visibleSections[0]) setSection(visibleSections[0].id);
                }}
                // Capture phase: the dialog's own Escape handler runs on the DOM node, so a clear-first
                // Escape has to claim the event before it gets there.
                onKeyDownCapture={e => {
                  if (e.key === 'Escape' && navQuery) { e.preventDefault(); e.stopPropagation(); setNavQuery(''); }
                }}
                aria-label={isAr ? 'بحث في الإعدادات' : 'Search settings'}
                aria-controls="ac-settings-section-results"
                aria-describedby="ac-settings-search-status"
                placeholder={isAr ? 'بحث في الإعدادات' : 'Search settings'}
                className="w-full bg-transparent py-1.5 ps-8 pe-2 text-xs outline-none"
                style={{ color: 'var(--ac-text)' }}
              />
            </div>
            <p id="ac-settings-search-status" role="status" aria-live="polite" className="sr-only">
              {navNeedle
                ? (isAr ? `${visibleSections.length} نتيجة` : `${visibleSections.length} matching settings sections`)
                : ''}
            </p>
            <div id="ac-settings-section-results">
              {visibleSections.length === 0 && (
                <div className="ac-snav-empty">
                  <p>{isAr ? 'لا توجد نتائج' : 'No matching settings'}</p>
                  <button type="button" onClick={() => {
                    setNavQuery('');
                    sectionSearch.current?.focus();
                  }} className="mt-1 rounded px-2 py-1 font-medium text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                    {isAr ? 'مسح البحث' : 'Clear search'}
                  </button>
                </div>
              )}
              {visibleSections.map((x, i) => {
                const active = section === x.id;
                const newGroup = !navNeedle && (i === 0 || visibleSections[i - 1].group !== x.group);
                return (
                  <Fragment key={x.id}>
                    {newGroup && <div className="ac-snav-group">{isAr ? groupLabels[x.group].ar : groupLabels[x.group].en}</div>}
                    <button
                      type="button"
                      onClick={() => setSection(x.id)}
                      aria-current={active ? 'page' : undefined}
                      className="ac-snav w-full flex items-center gap-2.5 px-3 text-start cursor-pointer"
                    >
                      <span className="ac-snav-icon">{x.icon}</span>
                      <span className="truncate">{isAr ? x.labelAr : x.labelEn}</span>
                    </button>
                  </Fragment>
                );
              })}
            </div>
          </nav>

          {/* Section Content */}
          <div ref={sectionContent} className="ac-settings-content min-w-0 flex-1 overflow-auto p-4 sm:p-6 space-y-6 bg-[var(--ac-bg-canvas)]">
            {/* ── Section: Providers & Multi-Account Auth ── */}
            {section === 'providers' && (
              <div className="space-y-7">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0">
                    <h3 className="text-sm font-semibold text-[var(--ac-text)]">
                      {isAr ? 'المزودات والحسابات' : 'Providers & accounts'}
                    </h3>
                    <p className="mt-0.5 text-xs text-[var(--ac-text-muted)]">
                      {isAr ? 'ربط المزودات وتبديل الحسابات المسجلة' : 'Connect a provider, then switch between signed-in accounts.'}
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center justify-end gap-1">
                    {providers.some(provider => provider.configured) && (
                      <button type="button" onClick={() => setSection('models')} className="ac-mbtn">
                        <Cpu size={14} aria-hidden="true" />
                        {isAr ? 'اختيار نموذج' : 'Choose model'}
                      </button>
                    )}
                    <button type="button" onClick={() => { loadProviders(); loadAccounts(); }} className="ac-mbtn" aria-label={isAr ? 'تحديث المزودات والحسابات' : 'Refresh providers and accounts'} aria-busy={providersStatus === 'loading' || accountsStatus === 'loading'} disabled={providersStatus === 'loading' || accountsStatus === 'loading'}>
                      <RefreshCw size={14} aria-hidden="true" className={providersStatus === 'loading' || accountsStatus === 'loading' ? 'animate-spin' : undefined} />
                      <span>{providersStatus === 'loading' || accountsStatus === 'loading' ? (isAr ? 'جارٍ التحديث…' : 'Refreshing…') : (isAr ? 'تحديث' : 'Refresh')}</span>
                    </button>
                  </div>
                </div>

                {/* Accounts */}
                <section aria-labelledby="ac-accounts-title" className="space-y-2">
                  <div className="flex items-baseline justify-between gap-2">
                    <h4 id="ac-accounts-title" className="text-xs font-medium text-[var(--ac-text-muted)]">
                      {isAr ? 'الحسابات المتصلة' : 'Signed-in accounts'}
                    </h4>
                    {accounts.length + keyConnections.length > 0 && (
                      <span className="text-xs text-[var(--ac-text-dim)]">{accounts.length + keyConnections.length}</span>
                    )}
                  </div>
                  {accountError && <p role="alert" className="text-xs text-[var(--ac-danger)]">{accountError}</p>}
                  {accountNotice && (
                    <p role="status" aria-live="polite" className="text-xs text-[var(--ac-text-muted)]">
                      {accountNotice.kind === 'text' ? accountNotice.text : accountNotice.kind === 'switch'
                        ? isAr ? <>تم التبديل إلى الحساب <bdi>{accountNotice.target}</bdi>.</> : <>Switched to account <bdi>{accountNotice.target}</bdi>.</>
                        : isAr ? <>تم تسجيل الخروج من <bdi>{accountNotice.target}</bdi>.</> : <>Signed out of <bdi>{accountNotice.target}</bdi>.</>}
                    </p>
                  )}
                  {switchingAccount ? (
                    <p role="status" aria-live="polite" className="text-xs text-[var(--ac-text-muted)]">
                      {isAr ? 'جارٍ تبديل الحساب…' : 'Switching account…'}
                    </p>
                  ) : bridgeStatus !== 'connected' ? (
                    <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                      {isAr ? 'أعد الاتصال بالمحرك لربط المزوّدات أو تبديل الحسابات أو تسجيل الخروج.' : 'Reconnect the engine to connect providers, switch accounts, or sign out.'}
                    </p>
                  ) : chatBusy ? (
                    <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                      {isAr ? 'انتظر انتهاء الرد الجاري قبل تبديل الحساب.' : 'Wait for the current response to finish before switching accounts.'}
                    </p>
                  ) : null}
                  {accountsStatus === 'loading' && accounts.length === 0 && keyConnections.length === 0 ? (
                    <p className="ac-notice" role="status">{isAr ? 'جاري تحميل الحسابات…' : 'Loading accounts…'}</p>
                  ) : accountsStatus === 'error' ? (
                    <div className="ac-inline-error">
                      <span role="alert">{isAr ? 'تعذر تحميل الحسابات' : 'Could not load accounts.'}</span>
                      <button type="button" onClick={loadAccounts}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
                    </div>
                  ) : accounts.length === 0 && keyConnections.length === 0 ? (
                    <p className="ac-notice">
                      {isAr
                        ? 'لا توجد حسابات مسجلة. اختر مزودًا بالأسفل وسجّل الدخول ليظهر حسابك هنا.'
                        : 'No accounts yet. Pick a provider below and sign in to see it here.'}
                    </p>
                  ) : (
                    <ul className="ac-list">
                      {keyConnections.map(p => (
                        <li key={`key-${p.id}`} className="ac-acct-row">
                          <ProviderIcon id={p.id} name={p.name} />
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-[13px] font-medium text-[var(--ac-text)]" title={p.name}><bdi>{p.name}</bdi></div>
                            <div className="truncate text-xs text-[var(--ac-text-dim)]" title={p.account ? `${isAr ? 'مفتاح API' : 'API key'} · ${p.account}` : (isAr ? 'مفتاح API' : 'API key')}>{isAr ? 'مفتاح API' : 'API key'}{p.account ? ` · ${p.account}` : ''}</div>
                          </div>
                          <div className="flex shrink-0 items-center gap-1">
                            <span className="ac-status ac-status--ok">{isAr ? 'متصل' : 'Connected'}</span>
                            <button
                              type="button"
                              onClick={() => handleLogoutProvider(p.id, undefined, p.name)}
                              disabled={loggingOutKey !== null || switchingAccount || isSubmitting || bridgeStatus !== 'connected'}
                              aria-busy={loggingOutKey === p.id || undefined}
                              title={isAr ? 'إزالة المفتاح' : 'Remove the API key'}
                              aria-label={`${loggingOutKey === p.id ? (isAr ? 'جارٍ إزالة المفتاح' : 'Removing key') : (isAr ? 'إزالة المفتاح' : 'Remove key')}: ${p.name}`}
                              className="ac-mbtn ac-mbtn--icon ac-mbtn--danger"
                            >
                              {loggingOutKey === p.id ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : <LogOut size={14} aria-hidden="true" />}
                            </button>
                          </div>
                        </li>
                      ))}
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
                        const signingOut = loggingOutKey === (acc.switchable ? `${acc.provider}:${acc.label}` : acc.provider);
                        const switchKey = `${acc.provider}:${acc.label ?? ''}`;
                        const switchingThisAccount = switchingAccountKey === switchKey;
                        return (
                          <li key={`${acc.provider}-${acc.label}-${idx}`} className="ac-acct-row" data-active={acc.active || undefined}>
                            <ProviderIcon id={acc.provider} name={primaryIdentity} active={acc.active} />
                            <div className="min-w-0 flex-1">
                              <div className="truncate text-[13px] font-medium text-[var(--ac-text)]" title={primaryIdentity}><bdi>{primaryIdentity}</bdi></div>
                              <div className="truncate text-xs text-[var(--ac-text-dim)]" title={subMeta}>{subMeta}</div>
                            </div>
                            <div className="flex shrink-0 items-center gap-1">
                              {acc.valid === false && (
                                <span className="ac-status ac-status--warn">{isAr ? 'منتهي' : 'Expired'}</span>
                              )}
                              {acc.active ? (
                                <span className="ac-status ac-status--ok">{isAr ? 'نشط' : 'Active'}</span>
                              ) : acc.switchable ? (
                                <button
                                  type="button"
                                  disabled={switchingAccount || loggingOutKey !== null || isSubmitting || chatBusy || bridgeStatus !== 'connected'}
                                  onClick={() => handleSwitchAccount(acc)}
                                  aria-label={switchingThisAccount
                                    ? (isAr ? `جارٍ التبديل إلى الحساب ${primaryIdentity}` : `Switching to account ${primaryIdentity}`)
                                    : (isAr ? `التبديل إلى الحساب ${primaryIdentity}` : `Switch to account ${primaryIdentity}`)}
                                  aria-busy={switchingThisAccount || undefined}
                                  className="ac-mbtn gap-1"
                                >
                                  {switchingThisAccount && <Loader2 size={12} className="animate-spin" aria-hidden="true" />}
                                  {switchingThisAccount ? (isAr ? 'جارٍ التبديل…' : 'Switching…') : (isAr ? 'تبديل' : 'Switch')}
                                </button>
                              ) : (
                                <span className="text-xs text-[var(--ac-text-dim)]">{isAr ? 'محفوظ' : 'Saved'}</span>
                              )}
                              <button
                                type="button"
                                onClick={() => handleLogoutProvider(acc.provider, acc.switchable ? acc.label : undefined, primaryIdentity)}
                                disabled={loggingOutKey !== null || switchingAccount || isSubmitting || bridgeStatus !== 'connected'}
                                aria-busy={signingOut || undefined}
                                title={isAr ? 'تسجيل الخروج من هذا الحساب' : 'Sign out of this account'}
                                aria-label={`${signingOut ? (isAr ? 'جارٍ تسجيل الخروج' : 'Signing out') : (isAr ? 'تسجيل الخروج' : 'Sign out')}: ${primaryIdentity}`}
                                className="ac-mbtn ac-mbtn--icon ac-mbtn--danger"
                              >
                                {signingOut ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : <LogOut size={14} aria-hidden="true" />}
                              </button>
                            </div>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </section>

                {/* Providers */}
                <section aria-labelledby="ac-providers-title" className="ac-provider-controls space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <h4 id="ac-providers-title" className="text-xs font-medium text-[var(--ac-text-muted)]">
                      {isAr ? 'المزودات' : 'Providers'}
                      {providers.length > 0 && (
                        <span role="status" aria-live="polite" className="ms-1.5 text-[var(--ac-text-dim)]">
                          {filteredProviders.length === providers.length ? providers.length : `${filteredProviders.length}/${providers.length}`}
                        </span>
                      )}
                    </h4>
                    <button type="button" className="ac-chip" aria-pressed={providerConnectedOnly} onClick={() => setProviderConnectedOnly(v => !v)}>
                      {isAr ? 'المفعّلة فقط' : 'Connected only'}
                    </button>
                  </div>
                  <div className="ac-msearch relative">
                    <Search size={15} aria-hidden="true" className="pointer-events-none absolute start-3 top-1/2 -translate-y-1/2 text-[var(--ac-text-dim)]" />
                    <input
                      ref={providerSearchRef}
                      type="search"
                      value={providerQuery}
                      onChange={e => setProviderQuery(e.target.value)}
                      onKeyDownCapture={e => {
                        if (e.key === 'Escape' && providerQuery) { e.preventDefault(); e.stopPropagation(); setProviderQuery(''); }
                      }}
                      placeholder={isAr ? 'ابحث في المزودات' : 'Filter providers'}
                      aria-label={isAr ? 'ابحث في المزودات' : 'Filter providers'}
                      autoComplete="off"
                      spellCheck={false}
                      className="w-full bg-transparent py-2 ps-9 pe-8 text-[13px] outline-none placeholder:text-[var(--ac-text-dim)]"
                      style={{ color: 'var(--ac-text)' }}
                    />
                    {providerQuery && (
                      <button
                        type="button"
                        onClick={() => {
                          setProviderQuery('');
                          providerSearchRef.current?.focus({ preventScroll: true });
                        }}
                        aria-label={isAr ? 'مسح البحث' : 'Clear filter'}
                        className="ac-provider-clear-filter absolute end-1.5 top-1/2 grid size-6 -translate-y-1/2 place-items-center rounded-md text-[var(--ac-text-dim)] hover:text-[var(--ac-text)]"
                      >
                        <X size={13} aria-hidden="true" />
                      </button>
                    )}
                  </div>
                  {providersStatus === 'loading' && providers.length === 0 && (
                    <p role="status" className="ac-notice">{isAr ? 'جاري تحميل المزودات…' : 'Loading providers…'}</p>
                  )}
                  {providersStatus === 'error' && (
                    <div className="ac-inline-error">
                      <span role="alert">{isAr ? 'تعذر تحميل المزودات' : 'Could not refresh providers.'}</span>
                      <button type="button" onClick={loadProviders}>{isAr ? 'إعادة المحاولة' : 'Retry'}</button>
                    </div>
                  )}
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 max-h-72 overflow-y-auto pe-1">
                    {providersStatus === 'ready' && providers.length === 0 && (
                      <p role="status" className="ac-notice sm:col-span-2">{isAr ? 'لا توجد مزودات متاحة حاليًا.' : 'No providers are available right now.'}</p>
                    )}
                    {filteredProviders.length === 0 && providers.length > 0 && (
                      <div className="ac-notice sm:col-span-2 flex flex-wrap items-center justify-between gap-2">
                        <span role="status">{isAr ? 'لا يوجد مزود مطابق' : 'No matching providers'}</span>
                        {(providerQuery || providerConnectedOnly) && (
                          <button
                            type="button"
                            className="ac-mbtn"
                            onClick={() => {
                              setProviderQuery('');
                              setProviderConnectedOnly(false);
                              providerSearchRef.current?.focus({ preventScroll: true });
                            }}
                          >
                            {isAr ? 'مسح عوامل التصفية' : 'Clear filters'}
                          </button>
                        )}
                      </div>
                    )}
                    {filteredProviders.map(p => {
                      const isSelected = selectedProvider?.id === p.id;
                      return (
                        <button
                          key={p.id}
                          type="button"
                          onClick={() => {
                            setApiKey('');
                            setShowApiKey(false);
                            setApiBase('');
                            setSetupValue('');
                            setInteractiveInput('');
                            setSelectedProviderId(p.id);
                          }}
                          aria-pressed={isSelected}
                          className="ac-prov-row text-start cursor-pointer"
                        >
                          <ProviderIcon id={p.id} name={p.name} />
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-[13px] font-medium text-[var(--ac-text)]">{p.name}</span>
                            <span className="block truncate text-xs text-[var(--ac-text-dim)]" title={p.account || p.detail}>
                              {p.configured
                                ? (p.account || (isAr ? 'مفعّل' : 'Configured'))
                                : (isAr ? 'غير مفعّل' : 'Not set up')}
                            </span>
                          </span>
                          <span className="ac-dot" data-on={p.configured || undefined} title={p.configured ? (isAr ? 'مفعّل' : 'Configured') : (isAr ? 'غير مفعّل' : 'Not set up')} aria-hidden="true" />
                        </button>
                      );
                    })}
                  </div>
                </section>

                {selectedProvider && (
                  <section aria-label={selectedProvider.name} className="ac-panel space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <h4 className="flex items-center gap-2.5 text-sm font-semibold text-[var(--ac-text)]"><ProviderIcon id={selectedProvider.id} name={selectedProvider.name} />{selectedProvider.name}</h4>
                      <div role="group" aria-label={isAr ? 'طريقة المصادقة' : 'Authentication method'} className="ac-segmented max-w-full flex-wrap">
                        {selectedProvider.api_key && (
                          <button type="button" aria-pressed={authMethod === 'api_key'} onClick={() => selectAuthMethod('api_key')}>API key</button>
                        )}
                        {selectedProvider.oauth && (
                          <button type="button" aria-pressed={authMethod === 'oauth'} onClick={() => selectAuthMethod('oauth')}>
                            {isAr ? 'تسجيل عبر المتصفح' : 'Browser sign-in'}
                          </button>
                        )}
                        {selectedProvider.local && (
                          <button type="button" aria-pressed={authMethod === 'local'} onClick={() => selectAuthMethod('local')}>
                            {isAr ? 'نقطة محلية' : 'Local endpoint'}
                          </button>
                        )}
                      </div>
                    </div>

                    {authMethod === 'api_key' && (
                      <div className="space-y-1.5">
                        <label htmlFor="ac-api-key" className="block text-xs font-medium text-[var(--ac-text-muted)]">
                          {isAr ? 'مفتاح الـ API' : 'API key'}
                          {selectedProvider.key_required === false && (
                            <span className="ms-2 font-normal text-[var(--ac-text-dim)]">
                              {isAr ? '(اختياري لهذا المزوّد)' : '(optional for this provider)'}
                            </span>
                          )}
                        </label>
                        <div className="relative">
                          <input
                            id="ac-api-key"
                            type={showApiKey ? 'text' : 'password'}
                            autoComplete="off"
                            spellCheck={false}
                            value={apiKey}
                            onChange={e => setApiKey(e.target.value)}
                            placeholder={selectedProviderHasSavedApiKey
                              ? (isAr ? 'المفتاح محفوظ (اتركه فارغاً للإبقاء عليه)' : 'Key saved — leave blank to keep it')
                              : selectedProvider.key_required === false
                                ? (isAr ? 'لا يلزم مفتاح — اتركه فارغاً للاتصال' : 'No key needed — leave blank to connect')
                                : 'sk-…'}
                            className="ac-field w-full pe-10 font-mono"
                          />
                          <button
                            type="button"
                            onClick={() => setShowApiKey(!showApiKey)}
                            aria-label={showApiKey ? (isAr ? 'إخفاء مفتاح الـ API' : 'Hide API key') : (isAr ? 'إظهار مفتاح الـ API' : 'Show API key')}
                            aria-pressed={showApiKey}
                            className="ac-mbtn ac-mbtn--icon absolute end-1 top-1/2 -translate-y-1/2"
                          >
                            {showApiKey ? <EyeOff size={15} aria-hidden="true" /> : <Eye size={15} aria-hidden="true" />}
                          </button>
                        </div>
                      </div>
                    )}

                    {authMethod === 'oauth' && (
                      <div className="ac-notice space-y-1">
                        <p className="font-medium text-[var(--ac-text)]">
                          {isAr ? 'تسجيل الدخول عبر المتصفح' : 'Sign in with your browser'}
                        </p>
                        {selectedProvider.account && (
                          <p>
                            {isAr ? 'متصل حالياً بحساب:' : 'Signed in as'}{' '}
                            <span className="font-mono text-[var(--ac-text)]">{selectedProvider.account}</span>
                          </p>
                        )}
                        <p>{isAr ? 'سيفتح المحرك تدفق المصادقة الرسمي في المتصفح.' : 'Connect opens the provider’s authorization page.'}</p>
                      </div>
                    )}

                    {(selectedProvider.endpoint || authMethod === 'local') && (
                      <div className="space-y-1.5">
                        <label htmlFor="ac-api-endpoint" className="block text-xs font-medium text-[var(--ac-text-muted)]">
                          {isAr ? 'نقطة النهاية' : 'Endpoint URL'}
                        </label>
                        <input
                          id="ac-api-endpoint"
                          type="text"
                          spellCheck={false}
                          value={apiBase}
                          onChange={e => setApiBase(e.target.value)}
                          placeholder={isAr ? 'عنوان المزود الافتراضي' : 'Use provider default'}
                          className="ac-field w-full font-mono"
                        />
                      </div>
                    )}

                    {selectedProvider.setup_label && (
                      <div className="space-y-1.5">
                        <label htmlFor="ac-setup-value" className="block text-xs font-medium text-[var(--ac-text-muted)]">
                          {selectedProvider.setup_label}
                        </label>
                        <input
                          id="ac-setup-value"
                          type="text"
                          value={setupValue}
                          onChange={e => setSetupValue(e.target.value)}
                          className="ac-field w-full font-mono"
                        />
                      </div>
                    )}

                    {connectionStatus && connectionStatus.phase !== 'idle'
                      && connectionMatchesProvider(connectionStatus, providerId) && (() => {
                      const urlMatch = (connectionStatus.detail || '').match(OAUTH_URL_RE);
                      const authUrl = urlMatch ? urlMatch[0] : null;
                      const needsManualInput = needsManualAuthInput(connectionStatus.detail, connectionStatus.phase);
                      const active = connectionStatus.phase === 'connecting' || connectionStatus.phase === 'waiting_input';
                      const phaseLabel = connectionStatus.phase === 'waiting_input'
                        ? (isAr ? 'بانتظار الإدخال' : 'Waiting for input')
                        : connectionStatus.phase === 'connecting'
                        ? (isAr ? 'جارٍ الربط…' : 'Connecting…')
                        : connectionStatus.phase === 'completed' || connectionStatus.phase === 'succeeded'
                          ? (isAr ? 'تم الاتصال' : 'Connected')
                          : connectionStatus.phase === 'cancelled'
                            ? (isAr ? 'أُلغي' : 'Cancelled')
                            : connectionStatus.phase === 'failed'
                              ? (isAr ? 'فشل الربط' : 'Connection failed')
                              : connectionStatus.phase;
                      return (
                        <div className="ac-notice ac-provider-connection space-y-2">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span role="status" aria-live="polite" className="flex items-center gap-2 font-medium text-[var(--ac-text)]">
                              {connectionStatus.phase === 'connecting' && <Loader2 size={13} className="animate-spin" aria-hidden="true" />}
                              {phaseLabel}
                            </span>
                            <div className="flex flex-wrap items-center justify-end gap-1">
                              {authUrl && active && (
                                <button type="button" onClick={() => window.open(authUrl, '_blank', 'noopener')} className="ac-mbtn">
                                  {isAr ? 'فتح رابط الدخول' : 'Open login page'}
                                </button>
                              )}
                              {active && (
                                <button type="button" onClick={handleCancelProvider} className="ac-mbtn">
                                  {isAr ? 'إلغاء' : 'Cancel'}
                                </button>
                              )}
                            </div>
                          </div>
                          {connectionStatus.detail && (
                            <div className="max-h-48 overflow-y-auto whitespace-pre-wrap break-all font-mono text-[11px] text-[var(--ac-text)]">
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
                                placeholder={isAr ? 'أدخل الرمز أو رابط الاستجابة…' : 'Paste the callback URL or verification code…'}
                                className="ac-field min-w-0 flex-1"
                              />
                              <button type="button" onClick={handleSendInteractiveInput} disabled={!interactiveInput.trim()} aria-label={isAr ? 'إرسال الرمز' : 'Submit code'} className="ac-pbtn">
                                <Send size={14} aria-hidden="true" />
                              </button>
                            </div>
                          )}
                        </div>
                      );
                    })()}

                    <div className="flex justify-end gap-2 pt-1">
                      {selectedProvider.configured && (
                        <button
                          type="button"
                          onClick={() => handleLogoutProvider(selectedProvider.id, undefined, selectedProvider.name)}
                          disabled={isSubmitting || loggingOutKey !== null || switchingAccount || bridgeStatus !== 'connected'}
                          className="ac-mbtn ac-mbtn--danger"
                        >
                          {loggingOutKey === selectedProvider.id ? (
                            <Loader2 size={14} className="animate-spin" aria-hidden="true" />
                          ) : (
                            <LogOut size={14} aria-hidden="true" />
                          )}
                          <span>{isAr ? 'تسجيل الخروج' : 'Sign out'}</span>
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={handleConnectProvider}
                        disabled={isSubmitting || loggingOutKey !== null || switchingAccount || bridgeStatus !== 'connected'}
                        className="ac-pbtn"
                      >
                        {isSubmitting ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : <ShieldCheck size={14} aria-hidden="true" />}
                        <span>{isSubmitting ? (isAr ? 'جارٍ الربط…' : 'Connecting…') : (isAr ? 'حفظ وربط' : 'Save & connect')}</span>
                      </button>
                    </div>
                  </section>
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
                    <h3 className="text-sm font-semibold text-[var(--ac-text)]">
                      {isAr ? 'النماذج وأدوار الوكلاء' : 'Models'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'اختر النموذج الأساسي ومستوى التفكير ونماذج الأدوار المتخصصة' : 'Choose the main model, how hard it thinks, and which model each agent role uses.'}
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
                                ? 'ac-seg-on'
                                : 'bg-[var(--ac-bg-canvas)] text-[var(--ac-text-muted)] border-[var(--ac-border)] hover:border-[var(--ac-border-glow)]',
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
                    ? <>{isAr ? 'اربط مزوداً لتفعيل نماذجه.' : 'Connect a provider to enable its models.'}{' '}
                        <button type="button" onClick={() => setSection('providers')} className="font-semibold text-[var(--ac-gold)] underline underline-offset-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-focus)]">
                          {isAr ? 'إعداد المزود' : 'Set up a provider'}
                        </button>
                      </>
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
                        <span className="text-xs text-[var(--ac-text)] w-48 truncate">{role.label}</span>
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
                    <h3 className="text-sm font-semibold text-[var(--ac-text)]">
                      {isAr ? 'إعدادات المحرك وتشكيل العربية' : 'Engine'}
                    </h3>
                    <p className="text-xs text-[var(--ac-text-muted)] mt-0.5">
                      {isAr ? 'حفظ التفضيلات مباشرة في ملف إعدادات AlphaCode' : 'Display, transport and behaviour preferences, saved to your config file.'}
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
              <div className="space-y-6">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0">
                    <h3 className="text-sm font-semibold text-[var(--ac-text)]">
                      {isAr ? 'الاستهلاك والصحة' : 'Usage & health'}
                    </h3>
                    <p className="mt-0.5 text-xs text-[var(--ac-text-muted)]">
                      {isAr ? 'استهلاك الرموز والتكلفة وفحص البيئة' : 'Token and cost usage, plan limits, and an environment check.'}
                    </p>
                  </div>
                  <button type="button" onClick={loadDiagnosticsAndUsage} disabled={loadingDiag} className="ac-mbtn">
                    <RefreshCw size={14} className={cn(loadingDiag && 'animate-spin')} aria-hidden="true" />
                    <span>{isAr ? 'إعادة الفحص' : 'Re-run'}</span>
                  </button>
                </div>

                {(() => {
                  const warnCount = doctorData ? doctorData.checks.filter(c => c.status === 'warn').length : 0;
                  const missing = doctorData ? doctorData.recon_tools.filter(t => !t.present).length : 0;
                  return (
                    <div role="group" aria-label={isAr ? 'عرض الاستهلاك والصحة' : 'Usage and health view'} className="ac-segmented">
                      <button type="button" aria-pressed={diagView === 'usage'} onClick={() => setDiagView('usage')}>
                        {isAr ? 'الاستهلاك' : 'Usage'}
                      </button>
                      <button type="button" aria-pressed={diagView === 'health'} onClick={() => setDiagView('health')}>
                        {isAr ? 'الصحة' : 'Health'}
                        {warnCount > 0 && <span className="ac-count-badge" aria-label={`${warnCount} ${isAr ? 'تحذير' : 'warnings'}`}>{warnCount}</span>}
                        {warnCount === 0 && missing > 0 && <span className="ac-count-badge ac-count-badge--muted" aria-label={`${missing} ${isAr ? 'أدوات مفقودة' : 'missing tools'}`}>{missing}</span>}
                      </button>
                    </div>
                  );
                })()}

                {diagView === 'usage' && (
                  usageData ? (
                    <div className="space-y-6">
                      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                        {[
                          { label: isAr ? 'رموز الجلسة' : 'This session', value: compactNumber(usageData.session.total_tokens), hint: usageData.session.total_tokens.toLocaleString() },
                          { label: isAr ? 'تكلفة الجلسة' : 'Session cost', value: typeof usageData.session.estimated_cost_usd === 'number' ? `$${usageData.session.estimated_cost_usd.toFixed(2)}` : '—' },
                          { label: isAr ? 'إجمالي الرموز' : 'All time', value: compactNumber(usageData.lifetime.total_tokens), hint: usageData.lifetime.total_tokens.toLocaleString() },
                          { label: isAr ? 'إجمالي التكلفة' : 'All-time cost', value: typeof usageData.lifetime.estimated_cost_usd === 'number' ? `$${usageData.lifetime.estimated_cost_usd.toFixed(2)}` : '—' },
                        ].map(t => (
                          <div key={t.label} className="ac-stat" title={t.hint}>
                            <div className="ac-stat-value">{t.value}</div>
                            <div className="ac-stat-label">{t.label}</div>
                          </div>
                        ))}
                      </div>

                      {typeof usageData.session.context_max === 'number' && usageData.session.context_max > 0 && (() => {
                        const pct = contextUsagePercent(usageData.session.context_size, usageData.session.context_max);
                        const progressPct = contextProgressPercent(pct);
                        return (
                          <section className="space-y-1.5" aria-label={isAr ? 'نافذة السياق' : 'Context window'}>
                            <div className="flex items-baseline justify-between text-xs">
                              <span className="font-medium text-[var(--ac-text-muted)]">{isAr ? 'نافذة السياق' : 'Context window'}</span>
                              <span className="tabular-nums text-[var(--ac-text-dim)]">
                                {compactNumber(usageData.session.context_size)} / {compactNumber(usageData.session.context_max)}
                              </span>
                            </div>
                            <div
                              className="ac-meter"
                              data-level={meterLevel(pct)}
                              role="progressbar"
                              aria-label={isAr ? 'استخدام نافذة السياق' : 'Context window usage'}
                              aria-valuemin={0}
                              aria-valuemax={100}
                              aria-valuenow={progressPct}
                              aria-valuetext={isAr
                                ? `${compactNumber(usageData.session.context_size)} من ${compactNumber(usageData.session.context_max)}، ${Math.round(pct)}٪`
                                : `${compactNumber(usageData.session.context_size)} of ${compactNumber(usageData.session.context_max)}, ${Math.round(pct)}%`}
                            >
                              <i style={{ inlineSize: `${progressPct}%` }} />
                            </div>
                          </section>
                        );
                      })()}
                      {(!Number.isFinite(usageData.session.context_max) || (usageData.session.context_max ?? 0) <= 0)
                        && usageData.session.context_size > 0 && (
                          <section className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 rounded-lg border border-[var(--ac-border-subtle)] bg-[var(--ac-bg-elevated)] px-3 py-2 text-xs" aria-label={isAr ? 'استخدام السياق' : 'Context usage'}>
                            <span className="font-medium text-[var(--ac-text-muted)]">{isAr ? 'الرموز المستخدمة في السياق' : 'Context tokens used'}</span>
                            <span className="tabular-nums font-semibold text-[var(--ac-text)]">{usageData.session.context_size.toLocaleString()}</span>
                            <span className="w-full text-[11px] text-[var(--ac-text-dim)]">{isAr ? 'حد نافذة السياق غير متاح؛ لم تُعرض نسبة مئوية.' : 'Context window limit unavailable; no percentage is shown.'}</span>
                          </section>
                        )}

                      {usageData.providers.length > 0 && (
                        <section className="space-y-3" aria-label={isAr ? 'حدود الخطة' : 'Plan limits'}>
                          <h4 className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'حدود الخطة' : 'Plan limits'}</h4>
                          {usageData.providers.map((p, idx) => (
                            <div key={idx} className="ac-panel space-y-3">
                              <div className="flex items-center justify-between gap-2">
                                <span className="text-[13px] font-semibold text-[var(--ac-text)]">{p.provider_name}</span>
                                {p.hard_limit_reached && <span className="ac-status ac-status--danger">{isAr ? 'بلغت الحد' : 'Limit reached'}</span>}
                              </div>
                              {p.error && <p role="alert" className="text-xs text-[var(--ac-danger)]">{p.error}</p>}
                              {p.limits.map((lim, li) => {
                                const pct = Math.min(100, Math.max(0, lim.usage_percent));
                                return (
                                  <div key={li} className="space-y-1.5">
                                    <div className="flex items-baseline justify-between text-xs">
                                      <span className="text-[var(--ac-text-muted)]"><bdi>{lim.name}</bdi></span>
                                      <span className="tabular-nums text-[var(--ac-text)]">{Math.round(lim.usage_percent)}%</span>
                                    </div>
                                    <div
                                      className="ac-meter"
                                      data-level={meterLevel(pct)}
                                      role="progressbar"
                                      aria-label={lim.name}
                                      aria-valuemin={0}
                                      aria-valuemax={100}
                                      aria-valuenow={Math.round(pct)}
                                      aria-valuetext={isAr ? `${Math.round(pct)}٪` : `${Math.round(pct)}%`}
                                    >
                                      <i style={{ inlineSize: `${pct}%` }} />
                                    </div>
                                    {lim.resets_at && (
                                      <div className="text-[11px] text-[var(--ac-text-dim)]">
                                        {isAr ? 'يُعاد الضبط' : 'Resets'} {new Date(lim.resets_at).toLocaleString(undefined, { weekday: 'short', hour: 'numeric', minute: '2-digit' })}
                                      </div>
                                    )}
                                  </div>
                                );
                              })}
                            </div>
                          ))}
                        </section>
                      )}

                      {!!usageData.lifetime.models?.length && (
                        <section className="space-y-2">
                          <h4 className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'الاستهلاك حسب النموذج' : 'By model'}</h4>
                          <div className="overflow-x-auto ac-list">
                            <table className="w-full text-start text-xs tabular-nums">
                              <thead className="text-[var(--ac-text-dim)]">
                                <tr>
                                  {[isAr ? 'النموذج' : 'Model', isAr ? 'الطلبات' : 'Requests', isAr ? 'الرموز' : 'Tokens'].map(label => (
                                    <th key={label} scope="col" className="px-3 py-2 text-start font-medium">{label}</th>
                                  ))}
                                </tr>
                              </thead>
                              <tbody>
                                {usageData.lifetime.models.map((row, index) => (
                                  <tr key={`${row.provider ?? ''}:${row.model}:${index}`} className="border-t border-[var(--ac-border-subtle)]">
                                    <td className="px-3 py-2 break-all text-[var(--ac-text)]">
                                      {row.model}
                                      <span className="ms-2 text-[var(--ac-text-dim)]">{row.provider || ''}</span>
                                    </td>
                                    <td className="px-3 py-2">{row.requests.toLocaleString()}</td>
                                    <td className="px-3 py-2">{compactNumber(row.total_tokens)}</td>
                                  </tr>
                                ))}
                              </tbody>
                            </table>
                          </div>
                        </section>
                      )}
                    </div>
                  ) : (
                    <p className="ac-notice" role={diagnosticsFailed.usage ? 'alert' : 'status'}>
                      {loadingDiag
                        ? (isAr ? 'جارٍ تحميل الاستهلاك…' : 'Loading usage…')
                        : diagnosticsFailed.usage
                          ? (isAr ? 'تعذر تحميل بيانات الاستخدام.' : 'Could not load usage.')
                          : (isAr ? 'لا توجد بيانات استهلاك بعد.' : 'No usage data yet.')}
                    </p>
                  )
                )}

                {diagView === 'health' && (
                  doctorData ? (() => {
                    const warns = doctorData.checks.filter(c => c.status === 'warn').length;
                    const missing = doctorData.recon_tools.filter(t => !t.present);
                    return (
                      <div className="space-y-6">
                        <div className="ac-panel flex items-center gap-3" role="status">
                          <span className={`ac-health-icon ac-health-icon--${warns > 0 ? 'warn' : 'ok'}`} aria-hidden="true">
                            {warns > 0 ? <AlertCircle size={18} /> : <ShieldCheck size={18} />}
                          </span>
                          <div className="min-w-0 flex-1">
                            <div className="text-sm font-semibold text-[var(--ac-text)]">
                              {warns > 0
                                ? (isAr ? `${warns} تحتاج انتباهك` : `${warns} ${warns === 1 ? 'check needs' : 'checks need'} attention`)
                                : (isAr ? 'كل الفحوصات سليمة' : 'Everything looks good')}
                            </div>
                            <div className="text-xs text-[var(--ac-text-dim)]">
                              {doctorData.checks.length} {isAr ? 'فحوصات' : 'checks'}
                              {doctorData.version && ` · v${doctorData.version}`}
                            </div>
                          </div>
                        </div>

                        <ul className="ac-list">
                          {doctorData.checks.map((c, idx) => (
                            <li key={idx} className="ac-acct-row items-start">
                              <span className={`ac-check-icon ac-check-icon--${c.status === 'ok' ? 'ok' : c.status === 'warn' ? 'warn' : 'info'}`} aria-hidden="true" />
                              <div className="min-w-0 flex-1">
                                <div className="text-[13px] font-medium text-[var(--ac-text)]">
                                  {c.label}
                                  <span className="sr-only"> — {c.status}</span>
                                </div>
                                <div className="break-words text-xs text-[var(--ac-text-dim)]" dir="auto">{c.detail}</div>
                              </div>
                            </li>
                          ))}
                        </ul>

                        <section className="space-y-2" aria-label={isAr ? 'أدوات الاستطلاع' : 'Recon tools'}>
                          <div className="flex items-baseline justify-between">
                            <h4 className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'أدوات الاستطلاع' : 'Recon tools'}</h4>
                            <span className="text-xs text-[var(--ac-text-dim)]">
                              {doctorData.recon_tools.length - missing.length}/{doctorData.recon_tools.length} {isAr ? 'مثبتة' : 'installed'}
                            </span>
                          </div>
                          <ul className="ac-list">
                            {doctorData.recon_tools.map(rt => (
                              <li key={rt.binary} className="ac-acct-row">
                                <span className="ac-dot" data-on={rt.present || undefined} aria-hidden="true" />
                                <div className="min-w-0 flex-1">
                                  <div className="text-[13px] font-medium text-[var(--ac-text)]">
                                    {rt.binary}
                                    <span className="sr-only"> — {rt.present ? 'installed' : 'missing'}</span>
                                  </div>
                                  <div className="truncate text-xs text-[var(--ac-text-dim)]" title={rt.path || rt.install_hint}>{rt.purpose}</div>
                                </div>
                                {!rt.present && rt.install_hint && (
                                  <button
                                    type="button"
                                    className="ac-mbtn"
                                    onClick={() => void copyInstallHint(rt.binary, rt.install_hint!)}
                                    disabled={installCopy?.binary === rt.binary && installCopy.status === 'copying'}
                                    aria-busy={installCopy?.binary === rt.binary && installCopy.status === 'copying'}
                                    aria-label={installCopy?.binary === rt.binary && installCopy.status === 'failed'
                                      ? (isAr ? 'تعذر نسخ أمر التثبيت' : 'Could not copy install command')
                                      : (isAr ? `نسخ أمر تثبيت ${rt.binary}` : `Copy ${rt.binary} install command`)}
                                    title={rt.install_hint}
                                  >
                                    {installCopy?.binary === rt.binary
                                      ? installCopy.status === 'copying'
                                        ? (isAr ? 'جارٍ النسخ…' : 'Copying…')
                                        : installCopy.status === 'copied'
                                          ? (isAr ? 'تم النسخ' : 'Copied')
                                          : (isAr ? 'تعذر النسخ' : 'Copy failed')
                                      : (isAr ? 'نسخ أمر التثبيت' : 'Copy install command')}
                                  </button>
                                )}
                              </li>
                            ))}
                          </ul>
                        </section>
                      </div>
                    );
                  })() : (
                    <p className="ac-notice" role={diagnosticsFailed.doctor ? 'alert' : 'status'}>
                      {loadingDiag
                        ? (isAr ? 'جارٍ تشغيل الفحص…' : 'Running checks…')
                        : diagnosticsFailed.doctor
                          ? (isAr ? 'تعذر تشغيل التشخيص.' : 'Could not run diagnostics.')
                          : (isAr ? 'لا توجد نتائج فحص بعد.' : 'No check results yet.')}
                    </p>
                  )
                )}
              </div>
            )}

            {/* ── Section: Memory & Schedule (/memory, /schedule) ── */}
            {section === 'memory' && (
              <div className="space-y-7">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0">
                    <h3 className="text-sm font-semibold text-[var(--ac-text)]">
                      {isAr ? 'الذاكرة والمهام المجدولة' : 'Memory & schedule'}
                    </h3>
                    <p className="mt-0.5 text-xs text-[var(--ac-text-muted)]">
                      {isAr ? 'عرض وحفظ وحذف ذكريات المشروع ومتابعة المهام المجدولة' : 'Facts the agent remembers about this project, and jobs it runs on a timer.'}
                    </p>
                  </div>
                  <button type="button" onClick={loadMemoryAndSchedule} disabled={memoryBusy} className="ac-mbtn">
                    <RefreshCw size={14} className={cn(loadingMem && 'animate-spin')} aria-hidden="true" />
                    <span>{isAr ? 'تحديث' : 'Refresh'}</span>
                  </button>
                </div>

                {/* Remembered */}
                <section aria-labelledby="ac-mem-title" className="space-y-2">
                  <div className="flex items-baseline justify-between">
                    <h4 id="ac-mem-title" className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'المحفوظ' : 'Remembered'}</h4>
                    {memories.length > 0 && <span className="text-xs text-[var(--ac-text-dim)]">{memories.length}</span>}
                  </div>
                  {memoryError && <p role="alert" className="text-xs text-[var(--ac-danger)]">{memoryError}</p>}
                  {memories.length === 0 ? (
                    !memoryError && (
                      <p className="ac-notice" role="status">
                        {loadingMem
                          ? (isAr ? 'جارٍ تحميل الذاكرة…' : 'Loading memories…')
                          : (isAr ? 'لا توجد ذكريات محفوظة بعد.' : 'Nothing remembered yet. Add a fact below.')}
                      </p>
                    )
                  ) : (
                    <ul className="ac-list max-h-72 overflow-y-auto">
                      {memories.map(m => (
                        <li key={m.id} className="ac-acct-row group items-start">
                          <div className="min-w-0 flex-1 space-y-1">
                            <p className="break-words text-[13px] leading-snug text-[var(--ac-text)]" dir="auto">{m.content}</p>
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="ac-tag">{m.category}</span>
                              {m.tags?.map(tag => <bdi key={tag} className="text-xs text-[var(--ac-text-dim)]">#{tag}</bdi>)}
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => handleDeleteMemory(m.id)}
                            disabled={memoryBusy}
                            className="ac-mbtn ac-mbtn--icon ac-mbtn--danger shrink-0"
                            title={isAr ? 'حذف' : 'Delete'}
                            aria-label={isAr ? 'حذف إدخال الذاكرة' : 'Delete memory entry'}
                          >
                            <Trash2 size={14} aria-hidden="true" />
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                </section>

                {/* Add */}
                <section aria-labelledby="ac-mem-add-title" className="ac-panel space-y-3">
                  <h4 id="ac-mem-add-title" className="text-sm font-semibold text-[var(--ac-text)]">{isAr ? 'إضافة ذاكرة' : 'Add a memory'}</h4>
                  <datalist id="ac-mem-cats">
                    <option value="convention" /><option value="decision" /><option value="preference" /><option value="fact" />
                  </datalist>
                  <textarea
                    rows={2}
                    aria-label={isAr ? 'محتوى الذاكرة' : 'Memory content'}
                    value={memContent}
                    onChange={e => setMemContent(e.target.value)}
                    placeholder={isAr ? 'المحتوى المراد حفظه في الذاكرة…' : 'e.g. We use pnpm, never npm, in this repo.'}
                    className="ac-field w-full resize-none py-2"
                    style={{ blockSize: 'auto' }}
                  />
                  <div className="flex flex-wrap items-end gap-2">
                    <div className="space-y-1">
                      <label htmlFor="ac-mem-cat" className="block text-xs text-[var(--ac-text-dim)]">{isAr ? 'الفئة' : 'Category'}</label>
                      <input id="ac-mem-cat" list="ac-mem-cats" type="text" value={memCategory} onChange={e => setMemCategory(e.target.value)} className="ac-field w-40" />
                    </div>
                    <div className="min-w-[10rem] flex-1 space-y-1">
                      <label htmlFor="ac-mem-tags" className="block text-xs text-[var(--ac-text-dim)]">{isAr ? 'وسوم' : 'Tags'}</label>
                      <input id="ac-mem-tags" type="text" value={memTags} onChange={e => setMemTags(e.target.value)} placeholder={isAr ? 'مفصولة بفاصلة' : 'comma separated'} className="ac-field w-full" />
                    </div>
                    <div className="space-y-1">
                      <span id="ac-mem-scope" className="block text-xs text-[var(--ac-text-dim)]">{isAr ? 'النطاق' : 'Scope'}</span>
                      <div role="group" aria-labelledby="ac-mem-scope" className="ac-segmented" style={{ blockSize: '2.5rem', alignItems: 'center' }}>
                        <button type="button" aria-pressed={memScope === 'project'} onClick={() => setMemScope('project')}>{isAr ? 'المشروع' : 'Project'}</button>
                        <button type="button" aria-pressed={memScope === 'global'} onClick={() => setMemScope('global')}>{isAr ? 'عام' : 'Global'}</button>
                      </div>
                    </div>
                    <button type="button" onClick={handleSaveMemory} disabled={memoryBusy || !memContent.trim()} className="ac-pbtn" style={{ blockSize: '2.5rem' }}>
                      <Plus size={14} aria-hidden="true" />
                      <span>{isAr ? 'حفظ' : 'Save'}</span>
                    </button>
                  </div>
                </section>

                {/* Schedule */}
                <section aria-labelledby="ac-sched-title" className="space-y-2">
                  <div className="flex items-baseline justify-between">
                    <h4 id="ac-sched-title" className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'المهام المجدولة' : 'Scheduled jobs'}</h4>
                    {scheduleData?.enabled === false && <span className="ac-status ac-status--warn">{isAr ? 'الجدولة معطلة' : 'Scheduling disabled'}</span>}
                  </div>
                  {scheduleError && (
                    <div className="flex flex-wrap items-center gap-2">
                      <p role="alert" className="min-w-0 flex-1 text-xs text-[var(--ac-danger)]">{scheduleError}</p>
                      <button type="button" onClick={loadMemoryAndSchedule} disabled={memoryBusy} className="ac-mbtn min-h-11 px-3">
                        {isAr ? 'إعادة المحاولة' : 'Retry'}
                      </button>
                    </div>
                  )}
                  {!scheduleData?.items.length ? (
                    !scheduleError && (
                      <p className="ac-notice" role="status">
                        {loadingMem ? (isAr ? 'جارٍ تحميل المهام…' : 'Loading schedules…') : (isAr ? 'لا توجد مهام مجدولة.' : 'No scheduled jobs.')}
                      </p>
                    )
                  ) : (
                    <ul className="ac-list">
                      {scheduleData.items.map(item => {
                        const jobId = item.id;
                        const paused = item.paused === true;
                        const when = item.scheduled_for ? new Date(item.scheduled_for) : undefined;
                        const scheduledFor = when && Number.isFinite(when.getTime()) ? when.toLocaleString(lang) : '';
                        const every = item.repeat_every_minutes
                          ? (item.repeat_every_minutes % 1440 === 0
                            ? (isAr ? `كل ${item.repeat_every_minutes / 1440} يوم` : item.repeat_every_minutes === 1440 ? 'Daily' : `Every ${item.repeat_every_minutes / 1440} days`)
                            : (isAr ? `كل ${item.repeat_every_minutes} دقيقة` : `Every ${item.repeat_every_minutes} min`))
                          : '';
                        return (
                          <li key={jobId} className="ac-acct-row">
                            <span className="ac-dot" data-on={!paused || undefined} aria-hidden="true" />
                            <div className="min-w-0 flex-1">
                              <div className="break-words text-[13px] font-medium text-[var(--ac-text)]" dir="auto">{item.task_description || jobId}</div>
                              <div className="text-xs text-[var(--ac-text-dim)]">
                                {[scheduledFor, every, paused && (isAr ? 'متوقفة مؤقتًا' : 'Paused')].filter(Boolean).join(' · ')}
                              </div>
                            </div>
                            <div className="flex shrink-0 items-center gap-1">
                              <button
                                type="button"
                                onClick={() => handleScheduleOp(paused ? 'resume' : 'pause', jobId)}
                                className="ac-mbtn ac-mbtn--icon"
                                disabled={memoryBusy}
                                title={paused ? (isAr ? 'استئناف' : 'Resume') : (isAr ? 'إيقاف مؤقت' : 'Pause')}
                                aria-label={paused ? (isAr ? 'استئناف المهمة' : 'Resume job') : (isAr ? 'إيقاف المهمة مؤقتًا' : 'Pause job')}
                              >
                                {paused ? <Play size={14} aria-hidden="true" /> : <Pause size={14} aria-hidden="true" />}
                              </button>
                              <button
                                type="button"
                                onClick={() => handleScheduleOp('cancel', jobId)}
                                className="ac-mbtn ac-mbtn--icon ac-mbtn--danger"
                                disabled={memoryBusy}
                                title={isAr ? 'إلغاء المهمة' : 'Cancel job'}
                                aria-label={isAr ? 'إلغاء المهمة' : 'Cancel job'}
                              >
                                <Trash2 size={14} aria-hidden="true" />
                              </button>
                            </div>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </section>
              </div>
            )}

            {/* ── Section: Workspace & Directory ── */}
            {section === 'workspace' && (
              <div className="space-y-6">
                <div>
                  <h3 className="text-sm font-semibold text-[var(--ac-text)]">
                    {isAr ? 'بيئة العمل' : 'Workspace'}
                  </h3>
                  <p className="mt-0.5 text-xs text-[var(--ac-text-muted)]">
                    {isAr ? 'المجلد الذي تعمل فيه أدوات الفحص والتعديل' : 'The folder the agent reads, searches and edits.'}
                  </p>
                </div>

                <section aria-label={isAr ? 'مجلد العمل الحالي' : 'Current workspace'} className="ac-panel flex items-center gap-3">
                  <span className="ac-avatar ac-avatar--square" aria-hidden="true"><FolderOpen size={18} /></span>
                  <div className="min-w-0 flex-1">
                    {workspaceDir ? (
                      <>
                        <div className="truncate text-sm font-semibold text-[var(--ac-text)]">
                          <bdi>{workspaceDir.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || workspaceDir}</bdi>
                        </div>
                        <div className="truncate font-mono text-xs text-[var(--ac-text-dim)]" dir="ltr" title={workspaceDir}>{workspaceDir}</div>
                      </>
                    ) : (
                      <div className="text-sm text-[var(--ac-text-muted)]">{isAr ? 'لم يتم اختيار مجلد' : 'No folder selected'}</div>
                    )}
                  </div>
                  <button type="button" onClick={handlePickNativeFolder} disabled={pickingFolder} className="ac-mbtn ac-mbtn--outline">
                    {pickingFolder ? <Loader2 size={14} className="animate-spin" aria-hidden="true" /> : <FolderOpen size={14} aria-hidden="true" />}
                    <span>{isAr ? 'استعراض…' : 'Browse…'}</span>
                  </button>
                </section>

                <section className="space-y-1.5">
                  <label htmlFor="ac-ws-path" className="block text-xs font-medium text-[var(--ac-text-muted)]">
                    {isAr ? 'أو اكتب مسارًا' : 'Or type a path'}
                  </label>
                  <div className="flex gap-2">
                    <input
                      ref={workspacePathInput}
                      id="ac-ws-path"
                      type="text"
                      dir="ltr"
                      spellCheck={false}
                      autoComplete="off"
                      aria-invalid={Boolean(folderPickerError || workspaceError)}
                      aria-describedby={folderPickerError || workspaceError ? workspaceErrorId : undefined}
                      value={customWorkspace}
                      onChange={e => setCustomWorkspace(e.target.value)}
                      onKeyDown={e => e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229 && handleApplyWorkspace()}
                      placeholder="C:\Projects\repo"
                      className="ac-field min-w-0 flex-1 font-mono"
                    />
                    <button type="button" onClick={handleApplyWorkspace} disabled={pickingFolder || !customWorkspace.trim()} className="ac-pbtn">
                      {isAr ? 'تبديل' : 'Switch'}
                    </button>
                  </div>
                  {(folderPickerError || workspaceError) && (
                    <p id={workspaceErrorId} role="alert" className="break-words text-xs text-[var(--ac-danger)]">
                      {folderPickerError || workspaceError}
                    </p>
                  )}
                </section>
              </div>
            )}

            {/* ── Section: Appearance ── */}
            {section === 'appearance' && (
              <div className="space-y-7">
                <div>
                  <h3 className="text-sm font-semibold text-[var(--ac-text)]">{isAr ? 'المظهر' : 'Appearance'}</h3>
                  <p className="mt-0.5 text-xs text-[var(--ac-text-muted)]">
                    {isAr ? 'السمة واللغة وحجم الخط' : 'Theme, language and text size.'}
                  </p>
                </div>

                <section aria-labelledby="ac-theme-title" className="space-y-2">
                  <h4 id="ac-theme-title" className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'السمة' : 'Theme'}</h4>
                  <div role="group" aria-labelledby="ac-theme-title" className="grid grid-cols-2 gap-3">
                    {(['dark', 'light'] as const).map(th => {
                      const active = theme === th;
                      return (
                        <button
                          key={th}
                          type="button"
                          onClick={() => theme !== th && toggleTheme()}
                          aria-pressed={active}
                          className="ac-theme-card text-start cursor-pointer"
                        >
                          <span className={`ac-theme-preview ac-theme-preview--${th}`} aria-hidden="true">
                            <i className="ac-tp-side" />
                            <span className="ac-tp-main">
                              <i className="ac-tp-line" style={{ width: '70%' }} />
                              <i className="ac-tp-line" style={{ width: '48%' }} />
                              <i className="ac-tp-bubble" />
                            </span>
                          </span>
                          <span className="flex items-center justify-between gap-2 px-1 pt-2 text-[13px] font-medium text-[var(--ac-text)]">
                            <span className="flex items-center gap-2">
                              {th === 'dark' ? <Moon size={14} aria-hidden="true" /> : <Sun size={14} aria-hidden="true" />}
                              {th === 'dark' ? (isAr ? 'داكن' : 'Dark') : (isAr ? 'فاتح' : 'Light')}
                            </span>
                            {active && <span className="ac-dot" data-on aria-hidden="true" />}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </section>

                <section aria-labelledby="ac-lang-title" className="space-y-2">
                  <h4 id="ac-lang-title" className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'اللغة' : 'Language'}</h4>
                  <div role="group" aria-labelledby="ac-lang-title" className="ac-segmented">
                    <button type="button" lang="en" aria-pressed={lang === 'en'} onClick={() => setLang('en')}>English</button>
                    <button type="button" lang="ar" aria-pressed={lang === 'ar'} onClick={() => setLang('ar')}>العربية</button>
                  </div>
                </section>

                <section aria-labelledby="ac-font-title" className="space-y-3">
                  <div className="flex items-center justify-between">
                    <h4 id="ac-font-title" className="text-xs font-medium text-[var(--ac-text-muted)]">{isAr ? 'حجم الخط' : 'Text size'}</h4>
                    <div className="flex items-center gap-2">
                      <span className="text-xs tabular-nums text-[var(--ac-text-muted)]">{fontSize}px</span>
                      {fontSize !== 14 && (
                        <button type="button" onClick={() => setFontSize(14)} className="ac-mbtn">{isAr ? 'إعادة ضبط' : 'Reset'}</button>
                      )}
                    </div>
                  </div>
                  <input
                    aria-labelledby="ac-font-title"
                    type="range"
                    min={10}
                    max={24}
                    step={1}
                    value={fontSize}
                    onChange={e => setFontSize(Number(e.target.value))}
                    className="w-full cursor-pointer"
                    style={{ accentColor: 'var(--ac-gold)' }}
                  />
                  <div className="ac-panel space-y-2" aria-hidden="true">
                    <p style={{ fontSize: `${fontSize}px`, lineHeight: 1.55 }} className="text-[var(--ac-text)]">
                      {isAr ? 'هذا مثال على شكل النص في المحادثة.' : 'This is how conversation text will look.'}
                    </p>
                    <code className="block font-mono text-[var(--ac-text-muted)]" dir="ltr" style={{ fontSize: `${Math.max(10, fontSize - 1)}px` }}>
                      const answer = await agent.run(task);
                    </code>
                  </div>
                </section>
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
            {(() => {
              const ready = providers.filter(p => p.configured).length;
              return (
                <>
                  <span className="ac-dot" data-on={ready > 0 || undefined} aria-hidden="true" />
                  <span>
                    {isAr
                      ? `${ready} مزود جاهز`
                      : ready === 0 ? 'No provider connected' : `${ready} provider${ready === 1 ? '' : 's'} connected`}
                  </span>
                </>
              );
            })()}
          </div>

          <button type="button" onClick={onClose} className="ac-pbtn">
            {isAr ? 'إغلاق' : 'Done'}
          </button>
        </div>
      </div>
    </div>
  );
}
