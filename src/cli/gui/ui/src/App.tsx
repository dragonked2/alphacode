import { lazy, Suspense, useState, useEffect, useLayoutEffect, useCallback, useRef, useMemo, useDeferredValue } from 'react';
import { PanelBoundary } from './components/layout/PanelBoundary';
import type { ToolDefinition } from './data/toolsRegistry';
import { HeaderBar } from './components/layout/HeaderBar';
import type { Chat as SidebarChat } from './components/layout/Sidebar';
import { loadHiddenWorkspaces, saveHiddenWorkspaces } from './utils/hiddenWorkspaces';
import { sameImageSources } from './utils/imageSource';
import { directAppCloseTarget, directAppLaunchTarget, directAppSwitchTarget, directDesktopShortcut } from './utils/desktopCommands';
import { resolveReadableChatTitle } from './utils/chatTitle';
import { ErrorDismissCache } from './utils/errorRecovery';
import { artifactIdentityKey, artifactsForChat, loadWorkspaceArtifacts, saveWorkspaceArtifacts, workspaceRelativeArtifactPath } from './utils/artifactShelf';
// Install focus tracking before lazy dialogs can make the page inert and blur
// their opener; the first dialog must restore focus just as reliably as later ones.
import './utils/useDialogA11y';
import {
  needsBackendResume,
  removeChatIdFromLastChatMap,
  removeWorkspaceFromLastChatMap,
  selectChatForWorkspace,
  setLastChatForWorkspace,
  normalizeWorkspaceKey as normalizeWsKey,
} from './utils/workspaceNavigation';
import { Composer } from './components/composer/Composer';
import { ErrorNotice } from './components/ErrorNotice';
import { useApp } from './context/AppContext';
import { useTranslation } from './i18n/useTranslation';
import { Loader2, WifiOff } from 'lucide-react';
import { bridge, reconcileToolCalls } from './services/bridge';
import { needsManualAuthInput, parseProviderConnectionBanner } from './utils/providerAuth';
import { handleDesktopClose } from './utils/windowLifecycle';
import { copyTextToClipboard, errorMessage } from './utils/helpers';
import { openExternalLink } from './utils/externalLinks';
import { hasAgentWorkflow, shouldAutoOpenWorkflow, taskFocus, todoProgress } from './utils/workflowState';
import { assistantImageArtifactPaths, deliverablePathsFromText, savedItemPaths, toolTouchedFilePaths } from './utils/toolView';
import { mergeTranscriptMessages, messageIndex, updateChat } from './utils/transcriptMerge';
import type {
  ChatMessage,
  PromptImage,
  WorkflowState,
  WorkspaceArtifact,
  ConnectionStatus,
  BackendSession,
  StoredSession,
  CapabilitiesInfo,
  ProviderDescriptor,
  ProviderConnectionStatus,
  TranscriptPayload,
  InputRequest,
  ModelInfo,
} from './services/bridge';

const CommandPalette = lazy(() => import('./components/modals/CommandPalette').then(module => ({ default: module.CommandPalette })));
const Sidebar = lazy(() => import('./components/layout/Sidebar').then(module => ({ default: module.Sidebar })));
const TelemetryBar = lazy(() => import('./components/workbench/TelemetryBar').then(module => ({ default: module.TelemetryBar })));
const ConversationView = lazy(() => import('./components/views/ConversationView').then(module => ({ default: module.ConversationView })));
const SettingsModal = lazy(() =>
  import('./components/modals/SettingsModal').then(module => ({ default: module.SettingsModal })),
);
const ToolsCatalogModal = lazy(() => import('./components/tools/ToolsCatalogModal').then(module => ({ default: module.ToolsCatalogModal })));
const TerminalPane = lazy(() => import('./components/workbench/TerminalPane').then(module => ({ default: module.TerminalPane })));
const DiffViewer = lazy(() => import('./components/workbench/DiffViewer').then(module => ({ default: module.DiffViewer })));
const FileExplorer = lazy(() => import('./components/workbench/FileExplorer').then(module => ({ default: module.FileExplorer })));
const ReconDashboard = lazy(() => import('./components/workbench/ReconDashboard').then(module => ({ default: module.ReconDashboard })));
const SwarmVisualizer = lazy(() => import('./components/workbench/SwarmVisualizer').then(module => ({ default: module.SwarmVisualizer })));
const WorkflowPanel = lazy(() => import('./components/workflow/WorkflowPanel').then(module => ({ default: module.WorkflowPanel })));
const QuickOpenModal = lazy(() => import('./components/modals/QuickOpenModal').then(module => ({ default: module.QuickOpenModal })));
const CommandInputModal = lazy(() => import('./components/modals/CommandInputModal').then(module => ({ default: module.CommandInputModal })));
const RewindModal = lazy(() => import('./components/modals/RewindModal').then(module => ({ default: module.RewindModal })));

interface Chat {
  id: string;
  draftKey?: string;
  title: string;
  preview: string;
  timestamp: number;
  isLive: boolean;
  messages: ChatMessage[];
  workingDir?: string;
  saved?: boolean;
  pinned?: boolean;
  activity?: 'working' | 'attention';
}

// Stable identity for "no chat selected yet": a fresh [] per render would
// re-render the whole conversation view on every App render.
const EMPTY_MESSAGES: ChatMessage[] = [];

/** Suspense fallback for lazily loaded dialogs: a skeleton card in the shared
 *  dialog shell so the loading state has the same shape as the dialog it
 *  precedes, with the status text kept for assistive technology. */
function DialogLoadingFallback({ label }: { label: string }) {
  return (
    <div className="ac-dialog-loading" role="status">
      <div
        className="ac-dialog ac-dialog-pad"
        style={{ inlineSize: 'min(24rem, 90vw)' }}
        aria-hidden="true"
      >
        <div
          className="ac-skeleton ac-skeleton--shimmer"
          style={{ blockSize: '1rem', inlineSize: '55%' }}
        />
        <div
          className="ac-skeleton"
          style={{ blockSize: '0.75rem', inlineSize: '85%', marginTop: 'var(--ac-space-3)' }}
        />
        <div
          className="ac-skeleton"
          style={{ blockSize: '0.75rem', inlineSize: '70%', marginTop: 'var(--ac-space-2)' }}
        />
      </div>
      <div
        style={{
          marginTop: 'var(--ac-space-4)',
          color: 'var(--ac-text-muted)',
          fontSize: 'var(--ac-text-body)',
        }}
      >
        {label}
      </div>
    </div>
  );
}

export default function App() {
  const {
    sidebarOpen,
    setSidebarOpen,
    restoreSidebarPreference,
    setTheme,
    setFontSize,
    workflowOpen,
    setWorkflowOpen,
    commandPaletteOpen,
    setCommandPaletteOpen,
    settingsOpen,
    setSettingsOpen,
    toolsCatalogOpen,
    setToolsCatalogOpen,
    activeTab,
    setActiveTab,
    fontSize,
    openSettingsSection,
  } = useApp();
  const { dir, lang, setLang } = useTranslation();
  const isAr = lang === 'ar';

  const [connectionStatus, setConnectionStatus] = useState<ConnectionStatus>(() => bridge.getStatus());
  const [chats, setChats] = useState<Chat[]>([]);
  const [activeChatId, setActiveChatId] = useState<string | null>(null);
  const activeChatIdRef = useRef<string | null>(null);
  activeChatIdRef.current = activeChatId;
  const [chatError, setChatError] = useState<{ id: string; message: string; retryId?: string } | null>(null);
  const [loadingChatId, setLoadingChatId] = useState<string | null>(null);
  const loadingChatIdRef = useRef<string | null>(null);
  loadingChatIdRef.current = loadingChatId;

  const [workingDir, setWorkingDir] = useState<string>('');
  const workingDirRef = useRef<string>('');
  workingDirRef.current = workingDir;
  const [savedWorkspaces, setSavedWorkspaces] = useState<string[]>([]);
  const [pinnedWorkspaces, setPinnedWorkspaces] = useState<string[]>([]);
  const [collapsedWorkspaces, setCollapsedWorkspaces] = useState<string[]>([]);
  const collapsedWorkspacesRef = useRef<string[]>([]);
  collapsedWorkspacesRef.current = collapsedWorkspaces;
  const lastChatByWorkspaceRef = useRef<Record<string, string>>({});
  const dismissedChatErrorsRef = useRef<ErrorDismissCache>(new ErrorDismissCache(20));
  // Folders the user removed from the sidebar. Their chats still exist; the folder just stops being listed
  // until it is opened or used again.
  const [hiddenWorkspaces, setHiddenWorkspaces] = useState<string[]>(loadHiddenWorkspaces);
  const unhideWorkspace = useCallback((path: string) => {
    const key = normalizeWsKey(path);
    if (!key) return;
    setHiddenWorkspaces(prev => (prev.some(w => normalizeWsKey(w) === key) ? prev.filter(w => normalizeWsKey(w) !== key) : prev));
  }, []);
  const expandWorkspaceIfCollapsed = useCallback((path: string) => {
    const key = normalizeWsKey(path);
    if (!key) return;
    if (!collapsedWorkspacesRef.current.some(w => normalizeWsKey(w) === key)) return;
    setCollapsedWorkspaces(prev => prev.filter(w => normalizeWsKey(w) !== key));
    bridge.collapseWorkspace(path, false).catch(() => {});
  }, []);
  const rememberWorkspaceChat = useCallback((wsDir: string | undefined, chatId: string) => {
    const id = chatId.trim();
    if (!id || id === '__companion__') return;
    const trimmedWs = (wsDir || '').trim();
    if (trimmedWs) {
      lastChatByWorkspaceRef.current = setLastChatForWorkspace(lastChatByWorkspaceRef.current, trimmedWs, id);
      bridge.saveGuiState({
        last_session_id: id,
        last_chat_by_workspace: { [trimmedWs]: id },
      }).catch(() => {});
    } else {
      bridge.saveGuiState({ last_session_id: id }).catch(() => {});
    }
  }, []);
  const rememberWorkspaceChatRef = useRef(rememberWorkspaceChat);
  useLayoutEffect(() => { rememberWorkspaceChatRef.current = rememberWorkspaceChat; }, [rememberWorkspaceChat]);
  useEffect(() => { saveHiddenWorkspaces(hiddenWorkspaces); }, [hiddenWorkspaces]);
  const pinnedChatsRef = useRef<string[]>([]);
  const pinnedDraftKey = useRef<string | null>(null);
  const userInteractedRef = useRef(false);
  const directDesktopPending = useRef(0);
  const desktopModeArmed = useRef(false);
  const directDesktopWatchId = useRef<number | null>(null);
  const directLiveMonitorId = useRef<number | null>(null);
  const desktopWatchSequence = useRef(0);
  const lastDesktopStopEscapeAt = useRef(0);
  // Restore the saved chat for the selected workspace at launch, while keeping
  // an empty draft when there is no saved chat to resume.
  const startupRestoreRef = useRef(true);
  // Ids that exist in the saved-chat list. A live session that is not in it has no history yet (the session the
  // backend warms while the app opens is one), so it is not listed as a chat until it does.
  const storedIdsRef = useRef<Set<string>>(new Set());
  const chatsRef = useRef<Chat[]>([]);
  const hasMessagesRef = useRef((id: string) => {
    const chat = chatsRef.current.find(c => c.id === id);
    return Boolean(chat && (chat.messages.length > 0 || storedIdsRef.current.has(chat.id)));
  });
  // During restoration, keep the blank draft hidden until the saved chat opens.
  const [startupSettling, setStartupSettling] = useState(true);
  useEffect(() => {
    const timer = window.setTimeout(() => setStartupSettling(false), 3000);
    return () => window.clearTimeout(timer);
  }, []);
  useEffect(() => {
    if (connectionStatus === 'disconnected') setStartupSettling(false);
  }, [connectionStatus]);
  const ownedSessionIdRef = useRef<string>('');
  const guiStateHydratedRef = useRef(false);
  const [workflow, setWorkflow] = useState<WorkflowState>({ todos: [], agents: [], plan: '', swarmMessages: [] });
  const [artifacts, setArtifacts] = useState<WorkspaceArtifact[]>(loadWorkspaceArtifacts);
  const [artifactStorageUnavailable, setArtifactStorageUnavailable] = useState(false);
  const taskSummary = useMemo(() => ({
    ...todoProgress(workflow.todos),
    focus: taskFocus(workflow.todos),
    waiting: workflow.todos.find(todo => todo.status === 'failed' || todo.status === 'blocked'),
  }), [workflow.todos]);
  const [isStreaming, setIsStreaming] = useState(false);
  const [isStopping, setIsStopping] = useState(false);
  const [stopFailed, setStopFailed] = useState(false);
  const [desktopModeArmedUi, setDesktopModeArmedUi] = useState(false);
  const workflowClosedForTurnRef = useRef<number | null>(null);
  const [modelInfo, setModelInfo] = useState<ModelInfo>(bridge.getModelInfo());

  const [capabilities, setCapabilities] = useState<CapabilitiesInfo>({
    tools: [],
    skills: [],
    mcpServers: [],
  });
  const [providers, setProviders] = useState<ProviderDescriptor[]>([]);
  const [providerConnection, setProviderConnection] = useState<ProviderConnectionStatus | null>(null);
  const [providerInputText, setProviderInputText] = useState('');
  const [providerLinkCopied, setProviderLinkCopied] = useState(false);
  const [quickOpen, setQuickOpen] = useState(false);
  const [sidebarSearchRequest, setSidebarSearchRequest] = useState(0);
  const [selectedExplorerFile, setSelectedExplorerFile] = useState<{ path: string; workingDir: string }>();
  useEffect(() => {
    if (selectedExplorerFile && normalizeWsKey(selectedExplorerFile.workingDir) !== normalizeWsKey(workingDir)) {
      setSelectedExplorerFile(undefined);
    }
  }, [selectedExplorerFile, workingDir]);
  const [terminalVisited, setTerminalVisited] = useState(false);
  const [filesVisited, setFilesVisited] = useState(false);
  const [reconVisited, setReconVisited] = useState(false);
  const [commandInput, setCommandInput] = useState<InputRequest | null>(null);
  const [rewindSessionId, setRewindSessionId] = useState<string>();
  const [sessionActionError, setSessionActionErrorState] = useState('');
  const [sessionErrorHistory, setSessionErrorHistory] = useState<string[]>([]);
  // Keep the last few errors so a second failure cannot silently overwrite
  // the first unseen; the banner shows the latest with Copy + history count.
  const setSessionActionError = useCallback((message: string) => {
    setSessionActionErrorState(message);
    if (message) {
      setSessionErrorHistory(prev => (prev[prev.length - 1] === message ? prev : [...prev.slice(-4), message]));
    }
  }, []);
  const persistPins = useCallback((next: string[]) => {
    pinnedChatsRef.current = next;
    // Never persist the reusable draft ID. Publish only the latest failure.
    void bridge.saveGuiState({ pinned_chats: next }).then(result => {
      if (!result.ok && pinnedChatsRef.current === next) {
        setSessionActionError(isAr ? 'تعذر حفظ تثبيت المحادثات.' : 'Could not save pinned conversations.');
      }
    }).catch(error => {
      if (pinnedChatsRef.current === next) setSessionActionError(String(error));
    });
  }, [isAr]);
  const persistPinsRef = useRef(persistPins);
  useLayoutEffect(() => { persistPinsRef.current = persistPins; }, [persistPins]);
  const [compacting, setCompacting] = useState(false);
  const compactPending = useRef(false);
  const [workspaceError, setWorkspaceError] = useState('');
  const [newChatError, setNewChatError] = useState('');
  const newChatPending = useRef(false);
  const pendingChatDeletes = useRef(new Set<string>());
  const deletedChatIds = useRef(new Set<string>());
  const workspaceSwitchPending = useRef(false);
  const [workspaceSwitching, setWorkspaceSwitching] = useState(false);
  const fileDirty = useRef(false);
  const setFileDirty = useCallback((dirty: boolean) => { fileDirty.current = dirty; }, []);

  useEffect(() => {
    const requestClose = (event: Event) => {
      event.preventDefault();
      const ipc = (window as Window & { ipc?: { postMessage(message: string): void } }).ipc;
      if (!ipc) return;
      try {
        handleDesktopClose({
          hasUnsavedEdits: fileDirty.current,
          confirmDiscard: () => window.confirm(isAr
            ? 'هل تريد إغلاق النافذة وتجاهل تعديلات الملف غير المحفوظة؟'
            : 'Close this window and discard your unsaved file edits?'),
          flushDrafts: () => { window.dispatchEvent(new Event('alphacode:flush-drafts')); },
          postMessage: message => ipc.postMessage(message),
        });
      } catch (error) {
        console.error('Could not prepare the desktop window to close:', error);
      }
    };
    window.addEventListener('alphacode:request-close', requestClose);
    return () => window.removeEventListener('alphacode:request-close', requestClose);
  }, [isAr]);

  useEffect(() => {
    if (activeTab === 'terminal') setTerminalVisited(true);
    if (activeTab === 'explorer') setFilesVisited(true);
    if (activeTab === 'recon') setReconVisited(true);
  }, [activeTab]);


  chatsRef.current = chats;
  const activeChat = chats.find(c => c.id === activeChatId) ?? chats[0] ?? null;
  const activeChatArtifacts = useMemo(
    () => artifactsForChat(artifacts, activeChat?.id),
    [artifacts, activeChat?.id],
  );
  const activeDeliveredArtifacts = useMemo(
    () => activeChatArtifacts.filter(item => item.source === 'assistant-deliverable' || Boolean(item.messageId)),
    [activeChatArtifacts],
  );
  // An empty chat that is not saved is a draft, not a conversation. It is listed only while it is the chat you
  // have open (and not at all while the app is still settling at launch), so a warmed or abandoned draft never
  // appears as a row that later disappears.
  // Sidebar rows never retain transcripts. Only rebuild the array from the
  // first changed row, even when the open message receives many text deltas.
  const committedRows = useRef<SidebarChat[]>([]);
  const sidebarChats = useMemo(() => {
    const previous = committedRows.current;
    let changed: SidebarChat[] | undefined;
    let index = 0;
    for (const chat of chats) {
      if (!chat.messages.length && !storedIdsRef.current.has(chat.id) &&
          (startupSettling || chat.id !== activeChatId)) continue;
      const { id, title, preview, timestamp, isLive, workingDir, saved, pinned } = chat;
      const activity = isStreaming && id === activeChatId ? 'working' : chat.activity;
      const old = previous[index];
      if (old && old.id === id && old.title === title && old.preview === preview &&
          old.timestamp === timestamp && old.isLive === isLive && old.activity === activity &&
          old.workingDir === workingDir && old.saved === saved && old.pinned === pinned) {
        changed?.push(old);
      } else {
        changed ??= previous.slice(0, index);
        changed.push({ id, title, preview, timestamp, isLive, workingDir, saved, pinned, activity });
      }
      index++;
    }
    return changed ?? (index === previous.length ? previous : previous.slice(0, index));
  }, [chats, startupSettling, activeChatId, isStreaming]);
  useLayoutEffect(() => { committedRows.current = sidebarChats; }, [sidebarChats]);
  // Keep navigation updates at background priority while the transcript is
  // receiving token deltas; React can coalesce intermediate preview changes.
  const deferredSidebarChats = useDeferredValue(sidebarChats);
  const closeSidebar = useCallback(() => setSidebarOpen(false), [setSidebarOpen]);
  const activeWorkspacePath = (activeChat?.workingDir || workingDir || '').trim();
  const hasWorkspace = Boolean(activeWorkspacePath);
  useEffect(() => {
    setArtifactStorageUnavailable(!saveWorkspaceArtifacts(artifacts));
  }, [artifacts]);
  const recordArtifact = useCallback((
    path: string,
    workspace = workingDirRef.current,
    allowExternal = false,
    source: WorkspaceArtifact['source'] = 'saved-output',
    chatId?: string,
    messageId?: string,
  ) => {
    const trimmed = path.trim();
    if (!trimmed || !workspace) return;
    const relativePath = workspaceRelativeArtifactPath(trimmed, workspace);
    if (relativePath === null && !allowExternal) return;
    const relative = relativePath ?? trimmed;
    if (!relative || relative.split(/[\\/]/).includes('..')) return;
    const kind: WorkspaceArtifact['kind'] = /\.(?:png|jpe?g|gif|webp|avif|bmp|svg)$/i.test(relative) ? 'image'
      : /(^|[/\\])reports?([/\\]|$)|\.(?:md|markdown|rst|html?|pdf)$/i.test(relative) ? 'report' : 'file';
    setArtifacts(previous => {
      const key = artifactIdentityKey(chatId, workspace, relative);
      const existing = previous.find(item => artifactIdentityKey(item.chatId, item.workingDir, item.path) === key);
      const item: WorkspaceArtifact = { path: relative, workingDir: workspace, chatId, messageId, updatedAt: Date.now(), kind, source };
      const next = [item, ...previous.filter(candidate => candidate !== existing)].slice(0, 250);
      return next;
    });
  }, []);
  // Keep these IDs for as long as the app is mounted. Clearing a size cap here
  // would make every completed historical tool result eligible for processing
  // again on the next streaming update.
  const observedArtifactCalls = useRef(new Set<string>());
  // Message objects are immutable replacements, so one already scanned for
  // a workspace can never gain new deliverables or finished tool calls
  // under the same identity; skip it without walking its tool calls.
  const scannedArtifactMessages = useRef(new WeakMap<ChatMessage, Set<string>>());
  // Gate the observer effect: it used to loop every chat, message, and
  // tool call on every streamed token. Something processable can only
  // appear when a chat gains a message, its tail completes or stops
  // streaming, a tail tool call finishes, or its workspace changes, so
  // key the effect on exactly those per-chat tail facts. Computing the
  // key touches chats and their tails only, never the full history.
  const artifactScanKey = useMemo(() => chats.map(chat => {
    const tail = chat.messages[chat.messages.length - 1];
    let doneTools = 0;
    for (const call of tail?.toolCalls ?? []) if (call.status === 'done') doneTools++;
    return JSON.stringify([
      chat.id, chat.workingDir ?? '', chat.messages.length,
      chat.messages[0]?.id ?? '', tail?.id ?? '',
      tail?.completed ? 1 : 0, tail?.isStreaming ? 1 : 0, doneTools,
    ]);
  }).join('|'), [chats]);
  useEffect(() => {
    const observerKey = normalizeWsKey(workingDir);
    if (!observerKey) return;
    for (const chat of chatsRef.current) {
      if (normalizeWsKey(chat.workingDir || workingDir) !== observerKey) continue;
      for (const message of chat.messages) {
        if (scannedArtifactMessages.current.get(message)?.has(observerKey)) continue;
        if (message.role === 'assistant' && message.completed && !message.isStreaming) {
          const identity = `${observerKey}\nassistant\n${message.id}`;
          if (!observedArtifactCalls.current.has(identity)) {
            observedArtifactCalls.current.add(identity);
            deliverablePathsFromText(message.content).forEach(path => recordArtifact(path, chat.workingDir || workingDir, true, 'assistant-deliverable', chat.id, message.id));
            assistantImageArtifactPaths(message.images).forEach(path =>
              recordArtifact(path, chat.workingDir || workingDir, true, 'assistant-deliverable', chat.id, message.id));
            const toolPaths = new Set<string>();
            for (const call of message.toolCalls ?? []) {
              if (call.status !== 'done') continue;
              toolTouchedFilePaths(call.args, call.result).forEach(path => toolPaths.add(path));
            }
            if (toolPaths.size && chat.workingDir) {
              void bridge.listWorkspaceEntries(chat.workingDir, true).then(entries => {
                const normalizedTouched = new Set([...toolPaths].map(path => path.replace(/\\/g, '/').toLowerCase()));
                entries.files.filter(path => normalizedTouched.has(path.replace(/\\/g, '/').toLowerCase()))
                  .slice(0, 30).forEach(path => recordArtifact(path, chat.workingDir, true, 'workflow-output', chat.id, message.id));
              }).catch(() => { /* File indexing can fail while a workspace is closing. */ });
            }
          }
        }
        for (const call of message.toolCalls ?? []) {
          if (call.status !== 'done') continue;
          const identity = `${observerKey}\n${message.id}\n${call.id}`;
          if (observedArtifactCalls.current.has(identity)) continue;
          observedArtifactCalls.current.add(identity);
          const artifactWorkspace = chat.workingDir || workingDir;
          const saved = savedItemPaths(call.result, call.name);
          saved.forEach(path => recordArtifact(path, artifactWorkspace, true, 'saved-output', chat.id, message.id));
        }
        const scannedFor = scannedArtifactMessages.current.get(message);
        if (scannedFor) scannedFor.add(observerKey);
        else scannedArtifactMessages.current.set(message, new Set([observerKey]));
      }
    }
    // chatsRef carries the current chats; artifactScanKey is the gate that
    // decides whether a rescan could find anything new (see above).
  }, [artifactScanKey, workingDir, recordArtifact]);
  useEffect(() => {
    const openFile = (event: Event) => {
      const path = (event as CustomEvent<{ path?: unknown }>).detail?.path;
      if (typeof path !== 'string' || !path.trim()) return;
      if (!workingDir) {
        setSessionActionError(isAr ? 'افتح مساحة عمل أولًا لعرض هذا الملف.' : 'Open a workspace to view this file.');
        return;
      }
      setSelectedExplorerFile({ path, workingDir });
      setActiveTab('explorer');
    };
    window.addEventListener('alphacode:open-workspace-file', openFile);
    return () => window.removeEventListener('alphacode:open-workspace-file', openFile);
  }, [workingDir, isAr, setActiveTab]);
  const streamingMsgIdRef = useRef<string | null>(null);

  const createChat = useCallback((live = true, id?: string, title?: string, dirPath?: string, saved?: boolean): Chat => ({
    id: id || crypto.randomUUID(),
    draftKey: id === '__companion__' ? crypto.randomUUID() : undefined,
    title: title || 'New Conversation',
    preview: 'Start a new conversation…',
    timestamp: Date.now(),
    isLive: live,
    messages: [],
    workingDir: dirPath,
    saved: saved ?? !live,
  }), []);

  useEffect(() => {
    const offStatus = bridge.onStatus(status => {
      setConnectionStatus(status);
      if (status === 'connected' && !guiStateHydratedRef.current) {
        guiStateHydratedRef.current = true;
        bridge.getGuiState().then(res => {
          const st = res?.state;
          if (!st) {
            guiStateHydratedRef.current = false;
            return;
          }
          if (st.theme === 'dark' || st.theme === 'light') {
            setTheme(st.theme);
          }
          if (st.lang === 'en' || st.lang === 'ar') setLang(st.lang);
          if (typeof st.font_size === 'number') setFontSize(st.font_size);
          if (typeof st.sidebar_open === 'boolean') restoreSidebarPreference(st.sidebar_open);
          if (Array.isArray(st.workspaces)) {
            setSavedWorkspaces(st.workspaces);
          }
          if (Array.isArray(st.pinned_workspaces)) {
            setPinnedWorkspaces(st.pinned_workspaces);
          }
          if (Array.isArray(st.collapsed_workspaces)) {
            setCollapsedWorkspaces(st.collapsed_workspaces);
          }
          if (st.last_chat_by_workspace && typeof st.last_chat_by_workspace === 'object') {
            const restoredMap: Record<string, string> = {};
            for (const [ws, cid] of Object.entries(st.last_chat_by_workspace)) {
              if (typeof cid === 'string' && cid.trim() && cid.trim() !== '__companion__') {
                restoredMap[ws] = cid.trim();
              }
            }
            lastChatByWorkspaceRef.current = restoredMap;
          }
          if (Array.isArray(st.pinned_chats)) {
            pinnedChatsRef.current = st.pinned_chats.filter(id => id !== '__companion__');
            const pinSet = new Set(pinnedChatsRef.current);
            setChats(prev => prev.map(c => ({ ...c, pinned: pinSet.has(c.id) })));
          }
          // The daemon has already validated its startup directory. Prefer
          // it over a potentially stale GUI preference so a deleted workspace
          // cannot poison first-chat resume.
          const initialDir = res.active_working_dir || st.active_workspace || st.last_working_dir || '';
          if (initialDir && !userInteractedRef.current) {
            // The bridge has already normalized this path against the current
            // filesystem. Do not let a stale renderer-side value keep the UI
            // and the newly subscribed chat attached to different folders.
            setWorkingDir(initialDir);
            bridge.setActiveWorkingDir(initialDir);
            // Re-bind the backend chat now that a workspace is known. The
            // WebSocket opened before hydration, so its initial Subscribe
            // carried no working_dir; without this the backend rejects the
            // first prompt with "Open a project folder first".
            bridge.subscribe(initialDir).then(result => {
              if (result.needs_workspace) {
                setWorkingDir('');
                bridge.setActiveWorkingDir('');
                setWorkspaceError('The saved workspace is unavailable. Open a project folder to resume this chat.');
              }
            }).catch(error => {
              setWorkspaceError(error instanceof Error ? error.message : String(error));
            });
            setChats(prev =>
              prev.map(c =>
                (c.id === '__companion__' || (ownedSessionIdRef.current && c.id === ownedSessionIdRef.current)) &&
                c.messages.length === 0 &&
                !c.workingDir
                  ? {
                      ...c,
                      workingDir: initialDir,
                      title: resolveReadableChatTitle({
                        existingTitle: c.title,
                        messages: c.messages,
                        id: c.id,
                        workingDir: initialDir,
                      }),
                    }
                  : c,
              ),
            );
          }
        }).catch(() => { guiStateHydratedRef.current = false; });
      }
    });

    const offMsg = bridge.onMessage((msg: ChatMessage) => {
      setChats(prev => {
        const msgSessionId = msg.sessionId;
        const ownedId = ownedSessionIdRef.current;
        // Prefer the exact session. During draft promotion either ID may arrive first.
        const requestedId = msgSessionId || activeChatIdRef.current;
        if (!requestedId) return prev;
        // Only the owned chat may be in transition between placeholder and real ID.
        const fallbackId = msgSessionId === '__companion__'
          ? ownedId || undefined
          : msgSessionId && msgSessionId === ownedId ? '__companion__' : undefined;
        return updateChat(prev, requestedId, chat => {
          const isActiveTarget =
            chat.id === activeChatIdRef.current ||
            (activeChatIdRef.current === '__companion__' && chat.id === ownedId);

          const isAssistant = msg.role === 'assistant';
          const isEmptyDoneAssistant =
            isAssistant &&
            !msg.isStreaming &&
            !msg.failureDetail &&
            !msg.content.trim() &&
            !msg.thinking &&
            !(msg.toolCalls && msg.toolCalls.length > 0) &&
            !(msg.images && msg.images.length > 0);
          const tail = chat.messages.length - 1;
          const existingIdx = chat.messages[tail]?.id === msg.id
            ? tail
            : messageIndex(chat.messages, msg.id);

          let newMessages: ChatMessage[];
          if (isEmptyDoneAssistant) {
            if (existingIdx < 0) {
              if (isActiveTarget && (!streamingMsgIdRef.current || streamingMsgIdRef.current === msg.id)) {
                setIsStreaming(false);
                streamingMsgIdRef.current = null;
              }
              return chat;
            }
            newMessages = chat.messages.slice();
            newMessages.splice(existingIdx, 1);
          } else if (existingIdx >= 0) {
            const existing = chat.messages[existingIdx];
            const toolCalls = reconcileToolCalls(existing.toolCalls, msg.toolCalls);
            if (
              existing.content === msg.content &&
              existing.failureDetail === msg.failureDetail &&
              existing.isStreaming === msg.isStreaming &&
              existing.completed === msg.completed &&
              existing.workDurationMs === msg.workDurationMs &&
              existing.workOutcome === msg.workOutcome &&
              existing.delivery === msg.delivery &&
              (msg.thinking ?? existing.thinking) === existing.thinking &&
              msg.thinkingActive === existing.thinkingActive &&
              msg.statusDetail === existing.statusDetail &&
              (toolCalls === existing.toolCalls || (!toolCalls?.length && !existing.toolCalls?.length)) &&
              sameImageSources(existing.images, msg.images)
            ) {
            return chat;
            }
            newMessages = [...chat.messages];
            newMessages[existingIdx] = {
              ...msg,
              toolCalls,
              workDurationMs: msg.isStreaming ? undefined : msg.workDurationMs ?? existing.workDurationMs,
              workOutcome: msg.isStreaming ? undefined : msg.workOutcome ?? existing.workOutcome,
              thinking: msg.thinking ?? existing.thinking,
            };
          } else {
            if (isAssistant) {
              // Every new assistant ID is a new reply, even when the words
              // match an earlier reply. Same-ID updates are handled above.
              // A reconnect or rekey can give the same turn a new stream ID.
              // Retire only the superseded assistant bubble after the last prompt.
              let lastPrompt = chat.messages.length - 1;
              while (lastPrompt >= 0 && chat.messages[lastPrompt].role !== 'user') lastPrompt--;
              newMessages = chat.messages.slice(0, lastPrompt + 1);
              for (let i = lastPrompt + 1; i < chat.messages.length; i++) {
                const previous = chat.messages[i];
                if (previous.role !== 'assistant' || !previous.isStreaming) newMessages.push(previous);
              }
              newMessages.push(msg);
            } else {
              newMessages = [...chat.messages, msg];
            }
          }

          if (isActiveTarget) {
            // A delayed completion for an earlier bubble must not stop a newer stream.
            const currentStream = streamingMsgIdRef.current;
            if (isAssistant && !msg.isStreaming &&
                (!currentStream || currentStream === msg.id ||
                 !newMessages.some(item => item.id === currentStream && item.isStreaming))) {
              setIsStreaming(false);
              streamingMsgIdRef.current = null;
            } else if (isAssistant && msg.isStreaming) {
              setIsStreaming(true);
              streamingMsgIdRef.current = msg.id;
            }
          }

          const lastMsg = newMessages[newMessages.length - 1];
          return {
            ...chat,
            messages: newMessages,
            preview: lastMsg?.content.slice(0, 60) ?? '',
            title: resolveReadableChatTitle({
              existingTitle: chat.title,
              messages: newMessages,
              id: chat.id,
              workingDir: chat.workingDir,
            }),
          };
        }, fallbackId);
        });
      });

    const offWorkflow = bridge.onWorkflow(setWorkflow);
    const offWorkingDir = bridge.onWorkingDir(dirPath => {
      const trimmed = (dirPath || '').trim();
      setWorkingDir(trimmed);
      if (trimmed) {
        const key = normalizeWsKey(trimmed);
        setSavedWorkspaces(prev =>
          prev.some(w => normalizeWsKey(w) === key) ? prev : [trimmed, ...prev].slice(0, 24),
        );
        setChats(prev =>
          prev.map(c =>
            (c.id === '__companion__' || (ownedSessionIdRef.current && c.id === ownedSessionIdRef.current)) &&
            c.messages.length === 0
              ? {
                  ...c,
                  workingDir: trimmed,
                  title: resolveReadableChatTitle({
                    existingTitle: c.title,
                    messages: c.messages,
                    id: c.id,
                    workingDir: trimmed,
                  }),
                }
              : c,
          ),
        );
      }
    });
    const offModel = bridge.onModelInfo(setModelInfo);
    const offCap = bridge.onCapabilities(setCapabilities);
    const offProv = bridge.onProviders(setProviders);
    const offConn = bridge.onProviderConnection(setProviderConnection);

    const offSessions = bridge.onSessions((backendSessions: BackendSession[]) => {
      setChats(prev => {
        const ownedId = ownedSessionIdRef.current;
        const liveIds = new Set<string>();
        for (const session of backendSessions) {
          if (session.state !== 'offline') {
            liveIds.add(session.id === '__companion__' && ownedId ? ownedId : session.id);
          }
        }
        // Idle status polls should preserve both the list and each unchanged row.
        const indices = new Map<string, number>();
        let updated = prev;
        for (let i = 0; i < prev.length; i++) {
          const chat = prev[i];
          indices.set(chat.id, i);
          if (chat.isLive && !liveIds.has(chat.id)) {
            if (updated === prev) updated = prev.slice();
            updated[i] = { ...chat, isLive: false, activity: undefined };
          }
        }
        for (const s of backendSessions) {
          const targetId =
            s.id === '__companion__' && ownedSessionIdRef.current ? ownedSessionIdRef.current : s.id;
          if (deletedChatIds.current.has(targetId)) continue;
          const idx = indices.get(targetId);
          if (idx !== undefined) {
            const chat = updated[idx];
            const workingDir = s.working_dir || chat.workingDir;
            const title = resolveReadableChatTitle({
              backendTitle: s.title,
              existingTitle: chat.title,
              messages: chat.messages,
              id: targetId,
              workingDir,
            });
            const preview = s.detail || chat.preview;
            const activity = s.state === 'working' ? 'working' : s.state === 'attention' ? 'attention' : undefined;
            const isLive = liveIds.has(targetId);
            const saved = Boolean(s.saved);
            if (chat.title === title && chat.preview === preview && chat.activity === activity &&
                chat.isLive === isLive && chat.saved === saved && chat.workingDir === workingDir) continue;
            if (updated === prev) updated = prev.slice();
            updated[idx] = { ...chat, title, preview, activity, isLive, saved, workingDir };
          } else if (s.id !== '__companion__' && storedIdsRef.current.has(s.id)) {
            if (updated === prev) updated = prev.slice();
            indices.set(s.id, updated.length);
            updated.push({
              id: s.id,
              title: resolveReadableChatTitle({
                backendTitle: s.title,
                id: s.id,
                workingDir: s.working_dir,
              }),
              preview: s.detail || 'Live session',
              timestamp: Date.now(),
              activity: s.state === 'working' ? 'working' : s.state === 'attention' ? 'attention' : undefined,
              isLive: liveIds.has(s.id),
              saved: Boolean(s.saved),
              messages: [],
              workingDir: s.working_dir,
            });
          }
        }
        return updated;
      });
    });

    const offOwnedId = bridge.onOwnedSessionId((realId, promotedDraft) => {
      ownedSessionIdRef.current = realId;
      // Resuming an existing chat changes ownership too. It must never
      // inherit the unrelated draft's messages, pin, or composer key.
      if (!promotedDraft) return;
      if (pinnedDraftKey.current) {
        const draft = chatsRef.current.find(chat => chat.id === '__companion__');
        if (draft?.draftKey === pinnedDraftKey.current) {
          persistPinsRef.current([realId, ...pinnedChatsRef.current.filter(id => id !== realId)]);
        }
        pinnedDraftKey.current = null;
      }
      setChats(prev => {
        const placeholderIdx = prev.findIndex(c => c.id === '__companion__');
        const existingRealIdx = prev.findIndex(c => c.id === realId);
        if (placeholderIdx < 0 && existingRealIdx >= 0) {
          return prev;
        }
        if (placeholderIdx >= 0 && existingRealIdx >= 0 && placeholderIdx !== existingRealIdx) {
          const placeholder = prev[placeholderIdx];
          const existingReal = prev[existingRealIdx];
          const merged: Chat = {
            ...existingReal,
            draftKey: placeholder.draftKey ?? existingReal.draftKey,
            messages: placeholder.messages.length >= existingReal.messages.length ? placeholder.messages : existingReal.messages,
            title: resolveReadableChatTitle({
              backendTitle: existingReal.title,
              existingTitle: placeholder.title,
              messages: placeholder.messages.length >= existingReal.messages.length ? placeholder.messages : existingReal.messages,
              id: realId,
              workingDir: existingReal.workingDir || placeholder.workingDir,
            }),
            pinned: existingReal.pinned || pinnedChatsRef.current.includes(realId),
            isLive: true,
          };
          const next = prev.filter((_, idx) => idx !== placeholderIdx);
          const nextRealIdx = next.findIndex(c => c.id === realId);
          if (nextRealIdx >= 0) next[nextRealIdx] = merged;
          return next;
        }
        if (placeholderIdx >= 0) {
          const next = [...prev];
          next[placeholderIdx] = {
            ...next[placeholderIdx],
            id: realId,
            pinned: next[placeholderIdx].pinned || pinnedChatsRef.current.includes(realId),
          };
          return next;
        }
        return prev;
      });
      if (
        activeChatIdRef.current === '__companion__' ||
        activeChatIdRef.current === realId
      ) {
        setActiveChatId(realId);
        activeChatIdRef.current = realId;
        bridge.setActiveSessionId(realId);
        const promotedChat = chatsRef.current.find(c => c.id === '__companion__' || c.id === realId);
        rememberWorkspaceChatRef.current(promotedChat?.workingDir || workingDirRef.current, realId);
      }
    });

    const offStored = bridge.onStoredSessions((storedList: StoredSession[]) => {
      const pinSet = new Set(pinnedChatsRef.current);
      storedIdsRef.current = new Set(storedList.map(s => s.id));
      if (
        startupRestoreRef.current &&
        !userInteractedRef.current &&
        !hasMessagesRef.current(activeChatIdRef.current ?? '')
      ) {
        // Launch always starts a fresh conversation. Previously the app picked
        // a saved chat on its own (the workspace's last chat, else the newest),
        // which dropped the user into unrelated old history before they asked
        // for it. History stays one click away in the sidebar; the draft is the
        // default landing state.
        startupRestoreRef.current = false;
        setStartupSettling(false);
      }
      setChats(prev => {
        const updated = [...prev];
        const indices = new Map(updated.map((chat, index) => [chat.id, index]));
        for (const s of storedList) {
          if (deletedChatIds.current.has(s.id)) continue;
          const idx = indices.get(s.id);
          if (idx !== undefined) {
            const nextDir = s.working_dir || updated[idx].workingDir;
            updated[idx] = {
              ...updated[idx],
              title: resolveReadableChatTitle({
                backendTitle: s.title,
                existingTitle: updated[idx].title,
                messages: updated[idx].messages,
                id: s.id,
                workingDir: nextDir,
              }),
              preview: s.preview || updated[idx].preview,
              timestamp: s.modified ? s.modified * 1000 : updated[idx].timestamp,
              saved: Boolean(s.saved),
              pinned: pinSet.has(s.id) || Boolean(updated[idx].pinned),
              workingDir: nextDir,
            };
          } else {
            indices.set(s.id, updated.length);
            updated.push({
              id: s.id,
              title: resolveReadableChatTitle({
                backendTitle: s.title,
                id: s.id,
                workingDir: s.working_dir,
              }),
              preview: s.preview || (s.working_dir ? `Workspace: ${s.working_dir}` : 'Saved chat'),
              timestamp: s.modified ? s.modified * 1000 : Date.now(),
              isLive: false,
              saved: Boolean(s.saved),
              pinned: pinSet.has(s.id),
              messages: [],
              workingDir: s.working_dir,
            });
          }
        }
        return updated;
      });
    });

    const offTranscript = bridge.onTranscript((t: TranscriptPayload) => {
      setChats(prev =>
        updateChat(prev, t.sessionId, c => {
          // Merge, never blindly replace: the payload is a truncated tail
          // window of the history, while the chat may already hold the full
          // live record (and its in-flight turn). The merge keeps local
          // messages the window merely echoes, fills in what completed while
          // the chat was in the background, and only lets the payload take
          // over when the history shrank. Returning the same chat preserves
          // the outer list too, so an unchanged poll invalidates nothing.
          const nextMessages = mergeTranscriptMessages(c.messages, t);
          if (nextMessages === c.messages) return c;
          const lastMsg = nextMessages[nextMessages.length - 1];
          return {
            ...c,
            title: resolveReadableChatTitle({
              existingTitle: c.title,
              messages: nextMessages,
              id: c.id,
              workingDir: c.workingDir,
            }),
            messages: nextMessages,
            preview: lastMsg?.content.slice(0, 60) || c.preview,
          };
        }),
      );
    });

    const offInputReq = bridge.onInputRequest(setCommandInput);

    const initChat = createChat(true, '__companion__', 'New Conversation');
    initChat.messages = [];
    setChats([initChat]);
    setActiveChatId('__companion__');
    activeChatIdRef.current = '__companion__';

    bridge.connect();

    return () => {
      offStatus();
      offMsg();
      offWorkflow();
      offWorkingDir();
      offModel();
      offCap();
      offProv();
      offConn();
      offSessions();
      offOwnedId();
      offStored();
      offTranscript();
      offInputReq();
      bridge.disconnect();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229 ||
          settingsOpen || commandPaletteOpen || toolsCatalogOpen || quickOpen || commandInput || rewindSessionId) return;
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === 'p') {
        e.preventDefault();
        setCommandPaletteOpen(true);
      } else if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === 'p') {
        e.preventDefault();
        setQuickOpen(true);
      } else if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setSidebarOpen(true);
        setSidebarSearchRequest(request => request + 1);
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 't') {
        e.preventDefault();
        setToolsCatalogOpen(!toolsCatalogOpen);
      } else if ((e.ctrlKey || e.metaKey) && e.key === '`') {
        e.preventDefault();
        setActiveTab(activeTab === 'terminal' ? 'chat' : 'terminal');
      }
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [setCommandPaletteOpen, setToolsCatalogOpen, toolsCatalogOpen, setActiveTab, activeTab, setSidebarOpen,
    settingsOpen, commandPaletteOpen, quickOpen, commandInput, rewindSessionId]);

  useEffect(() => {
    const detailed = workflowOpen || activeTab === 'swarm';
    bridge.setWorkflowRequested(detailed || activeTab === 'chat', detailed);
  }, [workflowOpen, activeTab]);

  // W-1: open the workflow panel when a turn starts. This is deliberately
  // edge-triggered, not level-triggered: later activity in the same turn
  // never re-opens it after the user closes it. The manual-close record is
  // keyed by the turn's real start timestamp, so the next turn can open it
  // again without confusing the two.
  useEffect(() => {
    const turnStartedAt = bridge.getTurnTiming().startedAt;
    if (
      shouldAutoOpenWorkflow({
        isStreaming,
        agentHasWork: hasAgentWorkflow(workflow),
        closedForTurnStart: workflowClosedForTurnRef.current,
        turnStartedAt,
      })
    ) {
      setWorkflowOpen(true);
    }
    if (!isStreaming) workflowClosedForTurnRef.current = null;
  }, [isStreaming, setWorkflowOpen, workflow.todos.length, workflow.plan]);

  const closeWorkflowPanel = useCallback(() => {
    if (isStreaming) {
      workflowClosedForTurnRef.current = bridge.getTurnTiming().startedAt ?? -1;
    }
    setWorkflowOpen(false);
  }, [isStreaming, setWorkflowOpen]);
  const prepareWorkflowRecovery = useCallback((prompt: string) => {
    closeWorkflowPanel();
    setActiveTab('chat');
    window.requestAnimationFrame(() => {
      window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', { detail: { prompt, focus: true } }));
    });
  }, [closeWorkflowPanel, setActiveTab]);
  const handleAskAboutFile = useCallback((filePath: string) => {
    setActiveTab('chat');
    window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', {
      detail: { prompt: isAr ? `اشرح الملف @${filePath}` : `Explain @${filePath}`, focus: true, append: true },
    }));
  }, [isAr, setActiveTab]);
  const handleAddReconToChat = useCallback((prompt: string) => {
    setActiveTab('chat');
    window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', {
      detail: { prompt, focus: true, append: true },
    }));
  }, [setActiveTab]);
  const handleOpenChatFromTerminal = useCallback(() => setActiveTab('chat'), [setActiveTab]);

  const allowWorkspaceChange = useCallback(() => !fileDirty.current || window.confirm(
    isAr ? 'هل تريد تجاهل تعديلات الملف غير المحفوظة؟' : 'Discard your unsaved file edits?',
  ), [isAr]);

  const handleSelectChatRef = useRef<(id: string, opts?: { skipWorkspaceSync?: boolean }) => Promise<void>>(async () => {});
  const handleNewChatRef = useRef<(targetWorkspaceDir?: string, opts?: { skipWorkspaceSelect?: boolean }) => Promise<void>>(async () => {});

  const handleSelectWorkspace = useCallback(async (
    path: string,
    opts?: { skipAutoSwitchChat?: boolean },
  ): Promise<boolean> => {
    const trimmed = path.trim();
    if (!trimmed || workspaceSwitchPending.current) return false;
    const targetKey = normalizeWsKey(trimmed);
    const sameWorkspace = targetKey === normalizeWsKey(workingDirRef.current);
    if (!sameWorkspace && !allowWorkspaceChange()) return false;
    userInteractedRef.current = true;
    expandWorkspaceIfCollapsed(trimmed);
    let selectedPath = trimmed;
    if (!sameWorkspace) {
      workspaceSwitchPending.current = true;
      setWorkspaceSwitching(true);
      setWorkspaceError('');
      try {
        selectedPath = await bridge.selectWorkspace(trimmed);
        unhideWorkspace(selectedPath);
      } catch (error) {
        setWorkspaceError(error instanceof Error ? error.message : String(error));
        return false;
      } finally {
        workspaceSwitchPending.current = false;
        setWorkspaceSwitching(false);
      }
    }
    if (!opts?.skipAutoSwitchChat) {
      const currentChat = chatsRef.current.find(c => c.id === activeChatIdRef.current);
      const currentChatMatches = Boolean(
        currentChat &&
        normalizeWsKey(currentChat.workingDir) === normalizeWsKey(selectedPath),
      );
      if (!currentChatMatches) {
        const nextChatId = selectChatForWorkspace({
          workspaceDir: selectedPath,
          chats: chatsRef.current,
          lastChatByWorkspace: lastChatByWorkspaceRef.current,
          deletedIds: deletedChatIds.current,
          storedIds: storedIdsRef.current,
        });
        if (nextChatId) {
          void handleSelectChatRef.current(nextChatId, { skipWorkspaceSync: true });
        } else {
          void handleNewChatRef.current(selectedPath, { skipWorkspaceSelect: true });
        }
      }
    }
    return true;
  }, [allowWorkspaceChange, expandWorkspaceIfCollapsed, unhideWorkspace]);

  const handlePickWorkspace = useCallback(async () => {
    setSessionActionError('');
    try {
      const path = await bridge.pickFolder(workingDirRef.current || undefined);
      if (path) await handleSelectWorkspace(path);
    } catch (error) {
      setSessionActionError(errorMessage(error, isAr ? 'تعذر فتح محدد المجلدات.' : 'Could not open the folder picker.'));
    }
  }, [handleSelectWorkspace, isAr]);

  const handleOpenArtifact = useCallback(async (path: string, artifactWorkspace: string) => {
    const absolute = /^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path) || path.startsWith('/');
    const separator = artifactWorkspace.includes('\\') ? '\\' : '/';
    const fullPath = absolute ? path : `${artifactWorkspace.replace(/[\\/]+$/, '')}${separator}${path}`;
    if (/\.(?:zip|gz|tgz|tar|7z|rar|bz2|xz|zst|dxf|ifc|stl|obj|svg|docx?|docm|dotx|dotm|xlsx?|xlsm|xltx|xltm|pptx?|pptm|potx|potm|ppsx|ppsm|odt|ods|odp)$/i.test(path)) {
      try {
        await bridge.openPath(fullPath);
      } catch (error) {
        setSessionActionError(errorMessage(error, isAr ? 'تعذر فتح الملف في التطبيق الافتراضي.' : 'Could not open the file in its default app.'));
        throw error;
      }
      return;
    }
    const selected = await handleSelectWorkspace(artifactWorkspace);
    if (!selected) throw new Error(isAr ? 'تعذر فتح مساحة عمل الملف.' : 'Could not open the file workspace.');
    setSelectedExplorerFile({ path, workingDir: artifactWorkspace });
    setActiveTab('explorer');
  }, [handleSelectWorkspace, isAr, setActiveTab]);

  const handleRevealArtifact = useCallback(async (path: string, artifactWorkspace: string) => {
    const absolute = /^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path) || path.startsWith('/');
    const separator = artifactWorkspace.includes('\\') ? '\\' : '/';
    const fullPath = absolute ? path : `${artifactWorkspace.replace(/[\\/]+$/, '')}${separator}${path}`;
    try {
      await bridge.revealPath(fullPath);
    } catch (error) {
      setSessionActionError(errorMessage(error, isAr ? 'تعذر إظهار الملف في المجلد.' : 'Could not show the file in its folder.'));
      throw error;
    }
  }, [isAr]);

  const handleNewChat = useCallback(
    async (targetWorkspaceDir?: string, opts?: { skipWorkspaceSelect?: boolean }) => {
      if (newChatPending.current) return;
      desktopModeArmed.current = false;
      setDesktopModeArmedUi(false);
      newChatPending.current = true;
      setNewChatError('');
      const explicitDir = targetWorkspaceDir?.trim();
      let dirToUse: string | undefined;
      try {
        if (explicitDir && !opts?.skipWorkspaceSelect) {
          if (!await handleSelectWorkspace(explicitDir, { skipAutoSwitchChat: true })) return;
        }
        const targetDir = explicitDir || bridge.getActiveWorkingDir() || workingDirRef.current || undefined;
        const created = await bridge.newChat(targetDir);
        if (created === null) return;
        dirToUse = created;
      } catch (error) {
        setNewChatError(error instanceof Error ? error.message : String(error));
        return;
      } finally {
        newChatPending.current = false;
      }
      setActiveTab('chat');
      if (window.matchMedia('(max-width: 740px)').matches) setSidebarOpen(false);
      userInteractedRef.current = true;
      setLoadingChatId(null);
      ownedSessionIdRef.current = '';
      setIsStreaming(false);
      streamingMsgIdRef.current = null;
      const chat = createChat(true, '__companion__', 'New Conversation', dirToUse);
      setChats(prev => [chat, ...prev.filter(c => c.id !== '__companion__')]);
      setActiveChatId('__companion__');
      activeChatIdRef.current = '__companion__';
    },
    [createChat, handleSelectWorkspace, setActiveTab, setSidebarOpen],
  );
  useLayoutEffect(() => { handleNewChatRef.current = handleNewChat; }, [handleNewChat]);

  // A -> B -> A can leave two requests for A in flight. Only the latest
  // selection may clear its spinner or restore a previous session on failure.
  const selectionVersion = useRef(0);
  const handleSelectChat = useCallback(
    async (id: string, opts?: { skipWorkspaceSync?: boolean }) => {
      if (!opts?.skipWorkspaceSync && id !== activeChatIdRef.current) {
        const targetChat = chatsRef.current.find(chat => chat.id === id);
        const targetWorkspace = targetChat?.workingDir?.trim();
        if (
          targetWorkspace &&
          normalizeWsKey(targetWorkspace) !== normalizeWsKey(workingDirRef.current) &&
          !allowWorkspaceChange()
        ) return;
      }
      setActiveTab('chat');
      if (window.matchMedia('(max-width: 740px)').matches) setSidebarOpen(false);
      if (id !== activeChatIdRef.current) {
        desktopModeArmed.current = false;
        setDesktopModeArmedUi(false);
      }
      if (id === activeChatIdRef.current && chatError?.id !== id) return;
      const version = ++selectionVersion.current;
      loadingChatIdRef.current = null;
      const previousChatId = activeChatIdRef.current;
      userInteractedRef.current = true;
      setIsStreaming(false);
      streamingMsgIdRef.current = null;
      setChatError(null);
      setActiveChatId(id);
      activeChatIdRef.current = id;

      if (id === '__companion__') {
        const draft = chatsRef.current.find(c => c.id === id);
        if (!draft || draft.messages.length > 0) {
          setLoadingChatId(null);
          bridge.setActiveSessionId(id);
          return;
        }
        loadingChatIdRef.current = id;
        setLoadingChatId(id);
        try {
          const created = await bridge.newChat(draft.workingDir || workingDirRef.current || undefined);
          if (created !== null && selectionVersion.current === version) ownedSessionIdRef.current = '';
        } catch (error) {
          if (selectionVersion.current !== version || activeChatIdRef.current !== id) return;
          const message = error instanceof Error ? error.message : String(error);
          const restore = previousChatId && chatsRef.current.some(c => c.id === previousChatId)
            ? previousChatId : id;
          activeChatIdRef.current = restore;
          setActiveChatId(restore);
          if (!dismissedChatErrorsRef.current.isDismissed(restore, message)) {
            setChatError({ id: restore, message, retryId: id });
          }
        } finally {
          if (selectionVersion.current === version && loadingChatIdRef.current === id) {
            loadingChatIdRef.current = null;
            setLoadingChatId(null);
          }
        }
        return;
      }

      const targetChat = chatsRef.current.find(c => c.id === id);
      if (!targetChat) {
        rememberWorkspaceChat(workingDirRef.current, id);
        setLoadingChatId(null);
        bridge.setActiveSessionId(id);
        return;
      }

      const targetWs = targetChat.workingDir?.trim();
      if (!opts?.skipWorkspaceSync && targetWs) {
        unhideWorkspace(targetWs);
        expandWorkspaceIfCollapsed(targetWs);
        if (normalizeWsKey(targetWs) !== normalizeWsKey(workingDirRef.current)) {
          setWorkingDir(targetWs);
          bridge.setActiveWorkingDir(targetWs);
        }
      }
      rememberWorkspaceChat(targetWs || workingDirRef.current, id);

      const mustResume = needsBackendResume({
        chatId: id,
        ownedSessionId: ownedSessionIdRef.current,
      });

      // Keep cached messages visible, but gate sends until the backend
      // has attached to the selected conversation.
      loadingChatIdRef.current = mustResume || targetChat.messages.length === 0 ? id : null;
      setLoadingChatId(loadingChatIdRef.current);
      try {
        if (mustResume) {
          // Always go through `resume_chat` when switching away from the owned
          // session: parked chats are re-adopted live on the backend without
          // reloading from disk, and cold chats load + return their transcript.
          const resumedDir = await bridge.resumeChat(id);
          if (selectionVersion.current === version && activeChatIdRef.current === id) {
            setChats(prev => prev.map(c => (
              c.id === id ? { ...c, isLive: true, workingDir: resumedDir || c.workingDir } : c
            )));
            if (resumedDir) {
              unhideWorkspace(resumedDir);
              expandWorkspaceIfCollapsed(resumedDir);
              rememberWorkspaceChat(resumedDir, id);
            }
          }
        } else {
          bridge.setActiveSessionId(id);
          if (targetChat.messages.length === 0) await bridge.fetchTranscript(id);
        }
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        if (selectionVersion.current === version && activeChatIdRef.current === id) {
          if (mustResume && previousChatId && previousChatId !== id && chatsRef.current.some(c => c.id === previousChatId)) {
            // The backend is still attached to the chat we came from. Showing the chat that failed to open while
            // it stays attached sends every message to the wrong conversation, so go back to the one it has.
            const prevChat = chatsRef.current.find(c => c.id === previousChatId);
            setActiveChatId(previousChatId);
            activeChatIdRef.current = previousChatId;
            bridge.setActiveSessionId(previousChatId);
            if (prevChat?.workingDir) {
              setWorkingDir(prevChat.workingDir);
              bridge.setActiveWorkingDir(prevChat.workingDir);
            }
            rememberWorkspaceChat(prevChat?.workingDir || workingDirRef.current, previousChatId);
            const displayMessage = isAr ? `تعذر فتح المحادثة: ${message}` : `Could not open that chat: ${message}`;
            if (!dismissedChatErrorsRef.current.isDismissed(previousChatId, displayMessage)) {
              setChatError({ id: previousChatId, message: displayMessage, retryId: id });
            }
          } else if (!dismissedChatErrorsRef.current.isDismissed(id, message)) {
            setChatError({ id, message });
          }
        }
      } finally {
        if (selectionVersion.current === version && loadingChatIdRef.current === id) {
          loadingChatIdRef.current = null;
          setLoadingChatId(null);
        }
      }
    },
    [allowWorkspaceChange, chatError?.id, expandWorkspaceIfCollapsed, isAr, rememberWorkspaceChat, setActiveTab, setSidebarOpen, unhideWorkspace],
  );
  useLayoutEffect(() => { handleSelectChatRef.current = handleSelectChat; }, [handleSelectChat]);

  const handleToggleWorkspaceCollapse = useCallback((wsPath: string, collapsed: boolean) => {
    const key = normalizeWsKey(wsPath);
    if (!key) return;
    setCollapsedWorkspaces(prev =>
      collapsed
        ? (prev.some(path => normalizeWsKey(path) === key) ? prev : [...prev, wsPath])
        : prev.filter(path => normalizeWsKey(path) !== key),
    );
    bridge.collapseWorkspace(wsPath, collapsed).catch(() => {});
  }, []);

  const handleSetAllWorkspacesCollapsed = useCallback((paths: string[], collapsed: boolean) => {
    const next = collapsed ? paths : [];
    setCollapsedWorkspaces(next);
    bridge.saveGuiState({ collapsed_workspaces: next }).catch(() => {});
  }, []);

  const handlePinWorkspace = useCallback(async (wsPath: string, pin: boolean) => {
    const key = normalizeWsKey(wsPath);
    setWorkspaceError('');
    try {
      await bridge.pinWorkspace(wsPath, pin);
      setPinnedWorkspaces(prev => pin
        ? [wsPath, ...prev.filter(path => normalizeWsKey(path) !== key)]
        : prev.filter(path => normalizeWsKey(path) !== key));
    } catch (error) {
      setWorkspaceError(error instanceof Error ? error.message : String(error));
    }
  }, []);

  const handleRemoveWorkspace = useCallback(async (wsPath: string) => {
    const key = normalizeWsKey(wsPath);
    if (workspaceSwitchPending.current) return;
    const removingActiveWorkspace = normalizeWsKey(bridge.getActiveWorkingDir()) === key;
    if (removingActiveWorkspace && !allowWorkspaceChange()) return;
    workspaceSwitchPending.current = true;
    if (removingActiveWorkspace) setWorkspaceSwitching(true);
    setWorkspaceError('');
    try {
      await bridge.removeWorkspace(wsPath);
      setHiddenWorkspaces(prev => (prev.some(w => normalizeWsKey(w) === key) ? prev : [...prev, wsPath]));
      setSavedWorkspaces(prev => prev.filter(path => normalizeWsKey(path) !== key));
      setPinnedWorkspaces(prev => prev.filter(path => normalizeWsKey(path) !== key));
      setCollapsedWorkspaces(prev => prev.filter(path => normalizeWsKey(path) !== key));
      lastChatByWorkspaceRef.current = removeWorkspaceFromLastChatMap(lastChatByWorkspaceRef.current, wsPath);
      if (normalizeWsKey(bridge.getActiveWorkingDir()) === key) bridge.setActiveWorkingDir('');
    } catch (error) {
      setWorkspaceError(error instanceof Error ? error.message : String(error));
    } finally {
      workspaceSwitchPending.current = false;
      if (removingActiveWorkspace) setWorkspaceSwitching(false);
    }
  }, [allowWorkspaceChange]);

  const handleSend = useCallback(
    (content: string, model: string, effort: string, images?: PromptImage[]) => {
      if (loadingChatIdRef.current && loadingChatIdRef.current === activeChatIdRef.current) return false;
      setSessionActionError('');
      if (!images?.length && content.trim().toLowerCase() === '/clear') {
        const current = chatsRef.current.find(c => c.id === activeChatIdRef.current);
        const hasContent = Boolean(current && current.messages.length > 0);
        if ((hasContent || isStreaming) && !window.confirm(isAr
          ? 'مسح هذه المحادثة وبدء محادثة جديدة؟ لا يمكن التراجع عن ذلك من هنا.'
          : 'Clear this conversation and start a new one? This cannot be undone from here.')) {
          return true;
        }
        void handleNewChat();
        return true;
      }
      // Slash-command truth: only commands the GUI backend implements are
      // routed to it; anything else gets a clear in-GUI message instead of
      // being sent to the model as plain prompt text. /desktop and /model
      // are handled below/above; prompt_template commands are dispatched
      // by the backend on purpose and labelled as such in the menu.
      const slashMatch = !images?.length
        ? content.trim().match(/^\/([a-z][a-z0-9-]*)(?:\s[\s\S]*)?$/i)
        : null;
      if (slashMatch) {
        const slashName = `/${slashMatch[1].toLowerCase()}`;
        const guiSlashCommands = new Set([
          '/compact', '/cls', '/rewind', '/copy', '/context', '/info', '/usage',
          '/memory', '/doctor', '/config', '/git', '/agents', '/skills',
          '/schedule', '/fork', '/split', '/transfer',
          '/improve', '/refactor', '/plan', '/test', '/fix', '/poke',
        ]);
        const maintainerCommands = new Set([
          '/commit-push', '/commit-and-push', '/fast-release', '/cut-release',
          '/commit-push-release', '/remote-release',
        ]);
        if (maintainerCommands.has(slashName)) {
          setSessionActionError(isAr
            ? `${slashName} أمر إصدار خاص بالمشرفين وغير متاح في الواجهة الرسومية. لم يُرسل إلى النموذج.`
            : `${slashName} is a maintainer release command and is not available in the GUI. It was not sent to the model.`);
          return true;
        }
        if (slashName === '/undo') {
          setSessionActionError(isAr
            ? '/undo غير متاح في الواجهة الرسومية ولم يُرسل إلى النموذج. استخدم /rewind للرجوع في المحادثة، أو اطلب التراجع عن تعديلات محددة كرسالة عادية.'
            : '/undo is not available in the GUI and was not sent to the model. Use /rewind to step back in the conversation, or ask for specific edits to be reverted as a normal message.');
          return true;
        }
        if (guiSlashCommands.has(slashName)) {
          if (slashName === '/rewind' && !/\s/.test(content.trim())) {
            setRewindSessionId(activeChatIdRef.current || undefined);
            return true;
          }
          void bridge.executeSlashCommand(content.trim(), undefined, activeChatIdRef.current || undefined)
            .then(result => {
              if (!result.ok) {
                setSessionActionError(result.error || (isAr ? 'تعذر تنفيذ الأمر.' : 'The command could not be run.'));
              } else if (result.kind === 'prompt_dispatched') {
                setIsStreaming(true);
              } else if (typeof result.data === 'string' && result.data.trim()) {
                setSessionActionError(result.data.slice(0, 1000));
              } else if (result.data && typeof result.data === 'object') {
                setSessionActionError(`${slashName}: ${JSON.stringify(result.data).slice(0, 1000)}`);
              } else {
                setSessionActionError(isAr ? `تم تنفيذ ${slashName}.` : `${slashName} completed.`);
              }
            })
            .catch(error => setSessionActionError(error instanceof Error ? error.message : String(error)));
          return true;
        }
        if (slashName !== '/model' && slashName !== '/desktop') {
          setSessionActionError(isAr
            ? `${slashName} غير متاح في الواجهة الرسومية، لذلك لم يُرسل إلى النموذج. استخدم أمرًا مدعومًا، أو شغّله في الطرفية، أو أعد صياغته كرسالة عادية.`
            : `${slashName} is not available in the GUI, so it was not sent to the model. Use a supported GUI command, run it in the TUI, or rephrase it as a normal message.`);
          return true;
        }
      }
      const modelCmdMatch = content.trim().match(/^\/model(?:\s+(.+))?$/i);
      if (modelCmdMatch) {
        const requested = modelCmdMatch[1]?.trim();
        if (requested) {
          void bridge.switchModel(requested).catch(error => setSessionActionError(String(error)));
        } else {
          openSettingsSection('models');
        }
        return true;
      }
      const directDesktopText = content.trim();
      if (!images?.length && /^\/desktop$/i.test(directDesktopText)) {
        desktopModeArmed.current = true;
        setDesktopModeArmedUi(true);
        setSessionActionError('Desktop mode ready. Send a computer task to run it directly.');
        return true;
      }
      const implicitAppTarget = !images?.length && !directDesktopText.startsWith('/')
        ? directAppLaunchTarget(directDesktopText)
        : null;
      const implicitCloseTarget = !images?.length && !directDesktopText.startsWith('/')
        ? directAppCloseTarget(directDesktopText)
        : null;
      const implicitSwitchTarget = !images?.length && !directDesktopText.startsWith('/')
        ? directAppSwitchTarget(directDesktopText)
        : null;
      const implicitDesktopShortcut = !images?.length && !directDesktopText.startsWith('/')
        ? directDesktopShortcut(directDesktopText)
        : null;
      const routedDesktopText = desktopModeArmed.current && !images?.length && !directDesktopText.startsWith('/')
        ? implicitSwitchTarget
          ? `computer drive switch to ${implicitSwitchTarget}`
          : `computer ${directDesktopText}`
        : implicitAppTarget
          ? `computer open ${implicitAppTarget}`
          : implicitCloseTarget
            ? `computer close ${implicitCloseTarget}`
            : implicitSwitchTarget
              ? `computer drive switch to ${implicitSwitchTarget}`
              : implicitDesktopShortcut
                ? `computer ${implicitDesktopShortcut}`
                : directDesktopText;
      const desktopQuickMatch = !images?.length
        ? routedDesktopText.match(/^(?:\/desktop(?:\s+quick)?)(?:\s+(drive))?\s+(.+)$/i)
          ?? routedDesktopText.match(/^computer[,:]?\s+(?:(drive)\s+)?(.+)$/i)
        : null;

      const currentChat = chatsRef.current.find(c => c.id === activeChatIdRef.current);
      const effectiveWorkspace = (currentChat?.workingDir || workingDir || '').trim();
      // Native desktop control is independent of a code workspace. Keep the
      // workspace requirement for model turns, but let /desktop and computer
      // quick commands work from a fresh GUI with no project folder open.
      if (!effectiveWorkspace && !desktopQuickMatch) return false;

      userInteractedRef.current = true;
      let targetId = activeChatIdRef.current;
      if (!targetId || !currentChat) {
        const newChat = createChat(true, '__companion__', 'New Conversation', effectiveWorkspace);
        setChats(prev => [newChat, ...prev.filter(c => c.id !== '__companion__')]);
        targetId = '__companion__';
        setActiveChatId('__companion__');
        activeChatIdRef.current = '__companion__';
      }
      if (bridge.getActiveSessionId() !== targetId) {
        bridge.setActiveSessionId(targetId);
      }
      if (desktopQuickMatch) {
        const isComputerCommand = /^computer[,:]?\s/i.test(routedDesktopText);
        desktopModeArmed.current = false;
        setDesktopModeArmedUi(false);
        const mode = desktopQuickMatch[1]?.toLowerCase();
        const command = desktopQuickMatch[2].trim().replace(/^("|')(.*)\1$/, '$2');
        if (/^stop desktop$/i.test(command)
          && (directDesktopPending.current > 0 || directLiveMonitorId.current !== null)) {
          const watchId = directLiveMonitorId.current !== null && directDesktopPending.current === 0
            ? directLiveMonitorId.current
            : directLiveMonitorId.current === null ? directDesktopWatchId.current : null;
          const stopRequest = watchId !== null ? bridge.stopDesktopWatch(watchId) : bridge.stopDesktop();
          void stopRequest.then(result => {
            if (result.ok) window.dispatchEvent(new Event('alphacode-desktop-monitor-stop'));
            else setSessionActionError(result.error || 'Could not stop desktop control.');
          }).catch(error => {
            setSessionActionError(error instanceof Error ? error.message : String(error));
          });
          return true;
        }
        if (directDesktopPending.current > 0) {
          return false;
        }
        const scopedCapture = command.match(/^in\s+(.+?)\s+(inspect|screenshot|watch)$/i);
        const scopedMonitor = command.match(/^in\s+(.+?)\s+(?:live|monitor)$/i);
        const liveMonitor = /^(?:live|monitor)$/i.test(command) || Boolean(scopedMonitor);
        const scopedFind = command.match(/^in\s+(.+?)\s+find\s+(.+)$/i);
        const directRolePattern = '(radio button|text field|text area|combo box|list item|menu item|tab group|table row|table cell|scroll bar|spin button|web area|button|link|tab|checkbox|list|menu|window|dialog|switch|slider|toolbar|table|group|alert|heading|image)';
        const directFind = isComputerCommand ? command.match(new RegExp(`^find\\s+(?:${directRolePattern}\\s+)?(.+)$`, 'i')) : null;
        const directGuide = command.match(/^guide\s+(?:element_id\s+)?(desk_[0-9a-f]{16})$/i);
        const waitStatePattern = '(visible|hidden|enabled|disabled|focused|unfocused|selected|unselected|checked|unchecked|expanded|collapsed)';
        const directWait = isComputerCommand ? command.match(new RegExp(`^wait for\\s+(?:${directRolePattern}\\s+)?(.+?)(?:\\s+to be\\s+${waitStatePattern})?$`, 'i')) : null;
        const scopedWait = isComputerCommand ? command.match(new RegExp(`^in\\s+(.+?)\\s+wait for\\s+(?:${directRolePattern}\\s+)?(.+?)(?:\\s+to be\\s+${waitStatePattern})?$`, 'i')) : null;
        const application = (scopedCapture?.[1] ?? scopedMonitor?.[1] ?? scopedFind?.[1] ?? scopedWait?.[1])?.trim().replace(/^(["'])(.*)\1$/, '$2');
        const name = scopedFind?.[2].trim() ?? directFind?.[2].trim() ?? directWait?.[2].trim() ?? scopedWait?.[3].trim();
        const action = (liveMonitor ? 'watch' : scopedCapture?.[2] ?? (directGuide ? 'guide' : (scopedFind || directFind) ? 'find' : (directWait || scopedWait) ? 'wait_for' : undefined))?.toLowerCase()
          ?? (['inspect', 'screenshot', 'watch'].includes(command.toLowerCase()) ? command.toLowerCase() : 'quick');
        const watchId = action === 'watch'
          ? Date.now() * 1000 + (++desktopWatchSequence.current % 1000)
          : undefined;
        const requestId = `desktop-quick-${Date.now()}`;
        const userMessage: ChatMessage = {
          id: `${requestId}-user`, role: 'user', content: content.trim(), timestamp: Date.now(), completed: true,
        };
        const findRole = (directFind?.[1] ?? directWait?.[1] ?? scopedWait?.[2])?.toLowerCase();
        const waitState = directWait?.[3] ?? scopedWait?.[4];
        const role = findRole === 'button' ? 'Button'
          : findRole === 'link' ? 'Link'
            : findRole === 'tab' ? 'Tab'
              : findRole === 'checkbox' ? 'CheckBox'
                : findRole === 'menu item' ? 'MenuItem'
                  : findRole === 'window' ? 'Window'
                    : findRole === 'radio button' ? 'RadioButton'
                      : findRole === 'text field' ? 'TextField'
                        : findRole === 'text area' ? 'TextArea'
                          : findRole === 'combo box' ? 'ComboBox'
                            : findRole === 'list' ? 'List'
                              : findRole === 'list item' ? 'ListItem'
                                : findRole === 'menu' ? 'Menu'
                                  : findRole === 'tab group' ? 'TabGroup'
                                    : findRole === 'table' ? 'Table'
                                      : findRole === 'table row' ? 'TableRow'
                                        : findRole === 'table cell' ? 'TableCell'
                                          : findRole === 'toolbar' ? 'Toolbar'
                                            : findRole === 'scroll bar' ? 'ScrollBar'
                                              : findRole === 'slider' ? 'Slider'
                                                : findRole === 'image' ? 'Image'
                                                  : findRole === 'dialog' ? 'Dialog'
                                                    : findRole === 'alert' ? 'Alert'
                                                      : findRole === 'web area' ? 'WebArea'
                                                        : findRole === 'heading' ? 'Heading'
                                                          : findRole === 'switch' ? 'Switch'
                                                            : findRole === 'spin button' ? 'SpinButton'
                                                              : findRole === 'group' ? 'Group' : undefined;
        const args = action === 'quick'
          ? { action, command, ...(mode ? { mode } : {}) }
          : { action, ...(application ? { application } : {}), ...(directGuide ? { element_id: directGuide[1] } : {}), ...(name ? { name } : {}), ...(role ? { role } : {}), ...(waitState ? { state: waitState.toLowerCase() } : {}), ...(liveMonitor ? { frame_count: 1 } : {}), ...(watchId ? { watch_id: watchId } : {}) };
        const assistantId = `${requestId}-assistant`;
        const pendingAssistantMessage: ChatMessage = {
          id: assistantId,
          role: 'assistant',
          content: isAr ? 'جارٍ تنفيذ أمر سطح المكتب…' : 'Executing desktop command…',
          timestamp: Date.now(),
          completed: false,
          toolCalls: [{ id: requestId, name: 'desktop', args, guiDirect: true, result: '', status: 'running' }],
        };
        setChats(prev => prev.map(chat => chat.id === targetId
          ? { ...chat, timestamp: userMessage.timestamp, preview: userMessage.content, messages: [...chat.messages, userMessage, pendingAssistantMessage] }
          : chat));
        if (!liveMonitor) directDesktopPending.current += 1;
        if (watchId !== undefined) directDesktopWatchId.current = watchId;
        if (liveMonitor) directLiveMonitorId.current = watchId ?? null;
        void (async () => {
          // A direct user desktop request takes control from an agent turn
          // before touching the same OS session. Otherwise the shared native
          // action slot can reject the user's command while the agent is busy.
          if (isStreaming) {
            await bridge.cancelTurn(targetId);
            setIsStreaming(false);
          }
          if (!liveMonitor) return bridge.runTool('desktop', args);
          let frameNumber = 0;
          let unchangedFrames = 0;
          let lastImages: { media_type: string; data: string; label?: string }[] | undefined;
          let lastSignature: string | undefined;
          const monitorArgs: Record<string, unknown> = { ...args };
          let stoppedByUser = false;
          const monitorStopHandler = () => { stoppedByUser = true; };
          window.addEventListener('alphacode-desktop-monitor-stop', monitorStopHandler);
          try {
            while (true) {
              if (stoppedByUser) return { ok: true, action: 'watch', tool: 'desktop', output: 'Live desktop monitor stopped.', images: lastImages, metadata: { watch_stopped: true, captured_frames: 0 }, duration_ms: 0 };
              const actionWasPending = directDesktopPending.current > 0;
              if (actionWasPending) {
                setChats(prev => prev.map(chat => chat.id === targetId
                  ? { ...chat, messages: chat.messages.map(message => message.id === assistantId
                    ? { ...message, content: isAr ? 'المراقبة المباشرة · بانتظار أمر سطح المكتب' : 'Live desktop monitor · waiting for desktop command' }
                    : message) }
                  : chat));
              }
              while (directDesktopPending.current > 0 && !stoppedByUser) {
                await new Promise(resolve => window.setTimeout(resolve, 50));
              }
              if (stoppedByUser) return { ok: true, action: 'watch', tool: 'desktop', output: 'Live desktop monitor stopped.', images: lastImages, metadata: { watch_stopped: true, captured_frames: 0 }, duration_ms: 0 };
              if (actionWasPending) {
                setChats(prev => prev.map(chat => chat.id === targetId
                  ? { ...chat, messages: chat.messages.map(message => message.id === assistantId
                    ? { ...message, content: isAr ? 'المراقبة المباشرة · جارٍ تحديث الشاشة بعد الأمر' : 'Live desktop monitor · checking screen after command' }
                    : message) }
                  : chat));
              }
              if (lastSignature) monitorArgs.previous_signature = lastSignature;
              const result = await bridge.runTool('desktop', monitorArgs);
              if (!result.ok) {
                if (stoppedByUser) {
                  return { ...result, ok: true, error: undefined, output: 'Live desktop monitor stopped.', images: lastImages, metadata: { ...result.metadata, watch_stopped: true } };
                }
                return { ...result, images: lastImages };
              }
              if (stoppedByUser || result.metadata?.watch_stopped === true) {
                return { ...result, output: 'Live desktop monitor stopped.', images: lastImages, metadata: { ...result.metadata, watch_stopped: true } };
              }
              const frame = Array.isArray(result.metadata?.frames)
                ? result.metadata.frames[0] as Record<string, unknown> | undefined
                : undefined;
              const signature = typeof frame?.visual_signature === 'string' ? frame.visual_signature : undefined;
              const changed = !lastSignature || (signature ? signature !== lastSignature : Boolean(result.images?.length));
              if (signature) lastSignature = signature;
              unchangedFrames = changed ? 0 : unchangedFrames + 1;
              if (result.images?.length) lastImages = result.images;
              if (changed && lastImages?.length) {
                frameNumber += 1;
                const frameImages = lastImages.map(image => `data:${image.media_type};base64,${image.data}`);
                setChats(prev => prev.map(chat => chat.id === targetId
                  ? { ...chat, messages: chat.messages.map(message => message.id === assistantId
                    ? { ...message, content: `Live desktop monitor · frame ${frameNumber}`, images: frameImages, workDurationMs: result.duration_ms,
                        toolCalls: message.toolCalls?.map(call => call.id === requestId
                          ? { ...call, result: result.output, durationMs: result.duration_ms, metadata: result.metadata, status: 'running' }
                          : call) }
                    : message) }
                  : chat));
              } else if (actionWasPending) {
                setChats(prev => prev.map(chat => chat.id === targetId
                  ? { ...chat, messages: chat.messages.map(message => message.id === assistantId
                    ? { ...message, content: isAr ? 'المراقبة المباشرة · تم فحص الشاشة بعد الأمر' : 'Live desktop monitor · screen checked after command',
                        workDurationMs: result.duration_ms }
                    : message) }
                  : chat));
              }
              if (result.metadata?.emergency_stopped === true) {
                return { ...result, output: 'Live desktop monitor stopped.', images: lastImages };
              }
              if (result.metadata?.captured_frames === 0) return { ...result, images: lastImages };
              await new Promise<void>(resolve => {
                let timer = 0;
                const finish = () => {
                  window.clearTimeout(timer);
                  window.removeEventListener('alphacode-desktop-monitor-stop', finish);
                  window.removeEventListener('alphacode-desktop-command-finished', finish);
                  resolve();
                };
                // Keep the monitor responsive when the desktop is moving, then
                // back off quickly once it settles to limit needless captures.
                const nextCaptureDelay = changed ? 120 : unchangedFrames >= 3 ? 800 : 300;
                timer = window.setTimeout(finish, nextCaptureDelay);
                window.addEventListener('alphacode-desktop-monitor-stop', finish, { once: true });
                window.addEventListener('alphacode-desktop-command-finished', finish, { once: true });
              });
            }
          } finally {
            window.removeEventListener('alphacode-desktop-monitor-stop', monitorStopHandler);
          }
        })().then(result => {
          const assistantMessage: ChatMessage = {
            id: assistantId,
            role: 'assistant',
            content: result.ok ? (result.output || 'Desktop command completed.') : (result.error || 'Desktop command failed.'),
            timestamp: Date.now(),
            completed: true,
            workDurationMs: result.duration_ms,
            images: result.images?.map(image => `data:${image.media_type};base64,${image.data}`),
            toolCalls: [{
              id: requestId,
              name: 'desktop',
              args,
              guiDirect: true,
              result: result.output || result.error || '',
              status: result.ok ? 'done' : 'error',
              durationMs: result.duration_ms,
              metadata: result.metadata,
            }],
          };
          setChats(prev => prev.map(chat => chat.id === targetId
            ? { ...chat, timestamp: assistantMessage.timestamp, preview: assistantMessage.content, messages: chat.messages.map(message => message.id === assistantId ? assistantMessage : message) }
            : chat));
        }).catch(error => {
          const assistantMessage: ChatMessage = {
            id: assistantId, role: 'assistant',
            content: error instanceof Error ? error.message : String(error), timestamp: Date.now(), completed: true,
            toolCalls: [{ id: requestId, name: 'desktop', args, guiDirect: true, result: error instanceof Error ? error.message : String(error), status: 'error' }],
          };
          setChats(prev => prev.map(chat => chat.id === targetId
            ? { ...chat, timestamp: assistantMessage.timestamp, preview: assistantMessage.content, messages: chat.messages.map(message => message.id === assistantId ? assistantMessage : message) }
            : chat));
        }).finally(() => {
          if (!liveMonitor) {
            directDesktopPending.current = Math.max(0, directDesktopPending.current - 1);
            window.dispatchEvent(new Event('alphacode-desktop-command-finished'));
          }
          if (watchId !== undefined && directDesktopWatchId.current === watchId) directDesktopWatchId.current = null;
          if (liveMonitor && directLiveMonitorId.current === watchId) directLiveMonitorId.current = null;
        });
        return true;
      }
      setIsStopping(false);
      setIsStreaming(true);
      try {
        bridge.sendMessage(content, model, effort, images);
      } catch (error) {
        // The bridge can reject synchronously when its socket closes between
        // the composer readiness check and dispatch. Do not leave the UI in a
        // phantom streaming state; returning false keeps the user's draft.
        setIsStreaming(false);
        setSessionActionError(error instanceof Error ? error.message : String(error));
        return false;
      }
      return true;
    },
    [createChat, handleNewChat, isAr, isStreaming, setIsStreaming, openSettingsSection, workingDir],
  );

  const closeToolsCatalog = useCallback(() => setToolsCatalogOpen(false), []);
  const executeCatalogTool = useCallback((tool: ToolDefinition, params: Record<string, unknown>) => {
    // Explicit prompt template (not a slash command): the model invokes
    // the named tool with these parameters.
    const cmd = `Run the \`${tool.id}\` tool with these parameters: ${JSON.stringify(params)}`;
    const sent = handleSend(cmd, modelInfo.model, modelInfo.effort);
    if (sent) setToolsCatalogOpen(false);
    return sent;
  }, [handleSend, modelInfo.effort, modelInfo.model]);

  const handleStop = useCallback(() => {
    setIsStopping(true);
    setStopFailed(false);
    void bridge.cancelTurn(activeChatIdRef.current || undefined).catch(error => {
      // Cancellation is the most trust-critical control in a long run:
      // surface the failure instead of silently re-arming the button
      // while the turn may still be mutating files.
      setStopFailed(true);
      setSessionActionError(isAr
        ? `لم يصل طلب الإيقاف إلى المحرك، وقد تكون المهمة ما زالت تعمل. (${error instanceof Error ? error.message : String(error)})`
        : `Stop didn't reach the engine — the turn may still be running. (${error instanceof Error ? error.message : String(error)})`);
    });
  }, [isAr, setSessionActionError]);

  const handleForceStop = useCallback(() => {
    void bridge.cancelTurn(activeChatIdRef.current || undefined).catch(() => {});
    setStopFailed(false);
    setIsStopping(false);
    setIsStreaming(false);
    setSessionActionError(isAr
      ? 'تم إيقاف العرض محليًا. تحقق من حالة الملفات قبل المتابعة، فقد تكون المهمة أكملت عملها في الخلفية.'
      : 'Stopped locally. Check the state of your files before continuing — the turn may have finished work in the background.');
  }, [isAr, setSessionActionError]);

  useEffect(() => {
    if (!isStreaming) {
      setIsStopping(false);
      setStopFailed(false);
      return;
    }
    if (!isStopping || stopFailed) return;
    // If the backend never confirms the stop, say so and offer
    // retry/force-stop instead of quietly resetting after 15s.
    const timeout = window.setTimeout(() => {
      setStopFailed(true);
      setSessionActionError(isAr
        ? 'لم يؤكد المحرك الإيقاف بعد، وقد تكون المهمة ما زالت تعمل.'
        : "The engine hasn't confirmed the stop yet — the turn may still be running.");
    }, 15000);
    return () => window.clearTimeout(timeout);
  }, [isStreaming, isStopping, stopFailed, isAr, setSessionActionError]);

  useEffect(() => {
    const stopOnDoubleEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (event.defaultPrevented || event.isComposing || event.repeat) {
        lastDesktopStopEscapeAt.current = 0;
        return;
      }
      const desktopWatchId = directLiveMonitorId.current;
      const desktopActionPending = directDesktopPending.current > 0;
      if (!isStreaming && desktopWatchId === null && !desktopActionPending) {
        lastDesktopStopEscapeAt.current = 0;
        return;
      }

      const now = Date.now();
      if (now - lastDesktopStopEscapeAt.current > 900) {
        lastDesktopStopEscapeAt.current = now;
        return;
      }
      lastDesktopStopEscapeAt.current = 0;
      event.preventDefault();

      if (desktopWatchId !== null) {
        void bridge.stopDesktopWatch(desktopWatchId).then(result => {
          if (result.ok) window.dispatchEvent(new Event('alphacode-desktop-monitor-stop'));
          else setSessionActionError(result.error || 'Could not stop desktop monitoring.');
        }).catch(error => {
          setSessionActionError(error instanceof Error ? error.message : String(error));
        });
      } else if (desktopActionPending) {
        void bridge.stopDesktop().then(result => {
          if (!result.ok) setSessionActionError(result.error || 'Could not stop desktop control.');
        }).catch(error => {
          setSessionActionError(error instanceof Error ? error.message : String(error));
        });
      }
      if (isStreaming) handleStop();
    };
    document.addEventListener('keydown', stopOnDoubleEscape);
    return () => document.removeEventListener('keydown', stopOnDoubleEscape);
  }, [handleStop, isStreaming]);

  const handleDeleteChat = useCallback(async (id: string, options?: { confirmed?: boolean }) => {
    const chat = chatsRef.current.find(item => item.id === id);
    if (!chat || pendingChatDeletes.current.has(id)) return;
    const shouldConfirm = id !== '__companion__' || chat.messages.length > 0;
    if (shouldConfirm && !options?.confirmed && !window.confirm(isAr
      ? 'هل تريد حذف هذه المحادثة نهائيًا؟'
      : 'Permanently delete this conversation?')) return;

    userInteractedRef.current = true;
    pendingChatDeletes.current.add(id);
    setSessionActionError('');
    try {
      const result = await bridge.deleteChat(id);
      if (id !== '__companion__') {
        deletedChatIds.current.add(id);
        lastChatByWorkspaceRef.current = removeChatIdFromLastChatMap(lastChatByWorkspaceRef.current, id);
      }
      const previousOwned = ownedSessionIdRef.current;
      if (result.reset_owned) ownedSessionIdRef.current = '';
      if (pinnedChatsRef.current.includes(id)) {
        persistPins(pinnedChatsRef.current.filter(pinned => pinned !== id));
      }

      const deletingActive = activeChatIdRef.current === id;
      const remainingOwned = !result.reset_owned && previousOwned && previousOwned !== id
        && !deletedChatIds.current.has(previousOwned);
      const replacementId = remainingOwned ? previousOwned : '__companion__';
      const addDraft = result.reset_owned || (deletingActive && !remainingOwned);
      const draftDir = result.reset_owned ? result.working_dir || undefined : bridge.getActiveWorkingDir() || undefined;
      setChats(prev => {
        const remaining = prev.filter(item => item.id !== id && (!result.reset_owned || item.id !== '__companion__'));
        if (addDraft && !remaining.some(item => item.id === '__companion__')) {
          return [createChat(true, '__companion__', undefined, draftDir), ...remaining];
        }
        return remaining;
      });

      if (deletingActive) {
        activeChatIdRef.current = replacementId;
        setActiveChatId(replacementId);
        setChatError(null);
        setLoadingChatId(null);
        loadingChatIdRef.current = null;
        setIsStreaming(false);
        streamingMsgIdRef.current = null;
        bridge.setActiveSessionId(replacementId);
      }
    } catch (error) {
      setSessionActionError(error instanceof Error ? error.message : String(error));
    } finally {
      pendingChatDeletes.current.delete(id);
    }
  }, [createChat, isAr, persistPins]);

  const handleBookmarkChat = useCallback(async (id: string, saved: boolean, label?: string) => {
    setSessionActionError('');
    try {
      await bridge.bookmarkChat(id, saved, label);
      setChats(prev => prev.map(chat => (chat.id === id ? { ...chat, saved } : chat)));
    } catch (error) {
      setSessionActionError(error instanceof Error ? error.message : String(error));
    }
  }, []);

  const handlePinChat = useCallback((id: string, pinned: boolean) => {
    const pins = pinnedChatsRef.current;
    if (pinned && !pins.includes(id) && pins.length >= 64) {
      setSessionActionError(isAr ? 'يمكن تثبيت 64 محادثة كحد أقصى.' : 'Unpin a conversation first. You can pin up to 64.');
      return;
    }
    setSessionActionError('');
    setChats(prev => prev.map(c => (c.id === id ? { ...c, pinned } : c)));
    if (id === '__companion__') {
      pinnedDraftKey.current = pinned ? chatsRef.current.find(c => c.id === id)?.draftKey ?? null : null;
      return;
    }
    const others = pins.filter(item => item !== id);
    persistPins(pinned ? [id, ...others] : others);
  }, [isAr, persistPins]);

  const handleRenameChat = useCallback(async (id: string, newTitle: string) => {
    setSessionActionError('');
    try {
      const title = await bridge.renameChat(id, newTitle);
      setChats(prev => prev.map(chat => (chat.id === id ? { ...chat, title } : chat)));
    } catch (error) {
      setSessionActionError(error instanceof Error ? error.message : String(error));
    }
  }, []);

  const handleRunSessionCommand = useCallback(
    async (command: '/rewind' | '/compact') => {
      const id = activeChatIdRef.current;
      if (!id || compactPending.current || isStreaming || loadingChatIdRef.current === id) return false;
      setSessionActionError('');
      if (command === '/rewind') {
        setRewindSessionId(id);
        return true;
      }

      compactPending.current = true;
      setCompacting(true);
      try {
        await bridge.compactSession(id);
        return true;
      } catch (error) {
        setSessionActionError(error instanceof Error ? error.message : String(error));
        return false;
      } finally {
        compactPending.current = false;
        setCompacting(false);
      }
    },
    [isStreaming],
  );
  const handleCompactContext = useCallback(
    () => handleRunSessionCommand('/compact'),
    [handleRunSessionCommand],
  );

  return (
    <div
      className="flex flex-col h-full w-full overflow-hidden bg-[var(--ac-bg-window)] text-[var(--ac-text)]"
      dir={dir}
      style={{ fontSize: `${fontSize}px` }}
    >
      <div className="contents" inert={Boolean(commandInput || toolsCatalogOpen || settingsOpen || commandPaletteOpen || quickOpen || rewindSessionId)}>
      <a href="#workspace-content" className="ac-skip-link">
        {isAr ? 'انتقل إلى مساحة العمل' : 'Skip to workspace'}
      </a>
      <HeaderBar
        connectionStatus={connectionStatus}
        toolCount={capabilities.tools.length}
        artifactCount={activeChatArtifacts.length}
        activeProvider={modelInfo.provider}
        providers={providers}
      />

      {connectionStatus !== 'connected' && (
        <div
          className="ac-inline-error"
          aria-busy={connectionStatus === 'connecting' || undefined}
          style={connectionStatus === 'connecting'
            ? { background: 'var(--ac-bg-surface)', borderBlockEndColor: 'var(--ac-border)' }
            : undefined}
        >
          <span
            role={connectionStatus === 'connecting' ? 'status' : 'alert'}
            aria-live={connectionStatus === 'connecting' ? 'polite' : undefined}
            className="flex items-center gap-2"
          >
            {connectionStatus === 'connecting'
              ? <Loader2 size={14} className="spin shrink-0" style={{ color: 'var(--ac-info)' }} aria-hidden="true" />
              : <WifiOff size={15} aria-hidden="true" className="shrink-0" />}
            <span>
              <strong>{connectionStatus === 'connecting'
                ? (isAr ? 'جارٍ الاتصال. ' : 'Reconnecting. ')
                : (isAr ? 'انقطع الاتصال. ' : 'Disconnected. ')}</strong>
              {connectionStatus === 'connecting'
                ? (isAr ? 'مسودتك محفوظة أثناء الاتصال.' : 'Your draft stays available while the engine reconnects.')
                : (isAr ? 'انقطع الاتصال بالمحرك. يمكنك متابعة كتابة المسودة.' : 'The engine disconnected. Your draft stays available while it reconnects.')}
            </span>
          </span>
          {connectionStatus === 'disconnected' && (
            <button type="button" onClick={() => bridge.connect()}>
              {isAr ? 'إعادة الاتصال' : 'Reconnect'}
            </button>
          )}
        </div>
      )}

      {newChatError && (
        <ErrorNotice message={newChatError} onDismiss={() => setNewChatError('')} />
      )}

      {sessionActionError && (
        <ErrorNotice
          message={sessionActionError}
          history={sessionErrorHistory}
          onDismiss={() => { setSessionActionError(''); setSessionErrorHistory([]); setStopFailed(false); setIsStopping(false); }}
        >
          {stopFailed && (
            <>
              <button type="button" onClick={handleStop}>{isAr ? 'إعادة محاولة الإيقاف' : 'Retry stop'}</button>
              <button type="button" onClick={handleForceStop}>{isAr ? 'إيقاف قسري' : 'Force stop'}</button>
            </>
          )}
        </ErrorNotice>
      )}

      {workspaceError && !settingsOpen && (
        <ErrorNotice message={workspaceError} onDismiss={() => setWorkspaceError('')} />
      )}

      {providerConnection && (providerConnection.phase === 'connecting' || providerConnection.phase === 'waiting_input') && (() => {
        const { authUrl, summary } = parseProviderConnectionBanner(providerConnection.detail);
        const needsManualInput = needsManualAuthInput(providerConnection.detail, providerConnection.phase);
        return (
          <div className="bg-[var(--ac-gold-soft)] border-b border-[var(--ac-gold)]/30 px-4 py-2 flex items-center justify-between gap-3 text-xs animate-fadeIn z-30">
            <div className="flex items-center gap-2 min-w-0 flex-1 text-[var(--ac-gold)]">
              <div className="w-2 h-2 rounded-full bg-[var(--ac-gold)] animate-pulse shrink-0" />
              <span className="font-semibold uppercase tracking-wider shrink-0">{providerConnection.provider || 'Provider'}:</span>
              <span className="text-[var(--ac-text)] truncate">{summary}</span>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              {authUrl && (
                <>
                  <button
                    type="button"
                    onClick={() => openExternalLink(authUrl)}
                    className="px-2.5 py-0.5 rounded bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] hover:border-[var(--ac-gold)] text-[var(--ac-gold)] transition text-xs cursor-pointer"
                  >
                    {isAr ? 'فتح رابط الدخول' : 'Open Login'}
                  </button>
                  <button
                    type="button"
                    onClick={async () => {
                      if (await copyTextToClipboard(authUrl)) {
                        setProviderLinkCopied(true);
                        window.setTimeout(() => setProviderLinkCopied(false), 1600);
                      }
                    }}
                    className="px-2 py-0.5 rounded bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] transition text-xs cursor-pointer"
                  >
                    {providerLinkCopied ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ الرابط' : 'Copy Link')}
                  </button>
                </>
              )}
              {needsManualInput && (
                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    aria-label={isAr ? 'رابط الاستجابة أو رمز الدخول' : 'Callback URL or sign-in code'}
                    value={providerInputText}
                    onChange={e => setProviderInputText(e.target.value)}
                    onKeyDown={e => {
                      if (e.key === 'Enter' && !e.nativeEvent.isComposing && providerInputText.trim()) {
                        bridge.sendProviderInput(providerInputText.trim());
                        setProviderInputText('');
                      }
                    }}
                    placeholder={isAr ? 'الصق الرابط أو الرمز…' : 'Paste callback URL or code…'}
                    className="px-2 py-0.5 rounded bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] text-xs text-[var(--ac-text)] outline-none focus:border-[var(--ac-gold)]"
                  />
                  <button
                    onClick={() => {
                      if (providerInputText.trim()) {
                        bridge.sendProviderInput(providerInputText.trim());
                        setProviderInputText('');
                      }
                    }}
                    className="px-2.5 py-0.5 rounded bg-[var(--ac-gold)] text-[var(--ac-gold-text)] font-medium hover:opacity-90 transition text-xs cursor-pointer"
                  >
                    {isAr ? 'إرسال' : 'Submit'}
                  </button>
                </div>
              )}
              <button
                onClick={() => bridge.cancelProviderConnect()}
                className="px-2.5 py-0.5 rounded bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] transition text-xs cursor-pointer"
              >
                {isAr ? 'إلغاء' : 'Cancel'}
              </button>
            </div>
          </div>
        );
      })()}

      <div className="flex flex-1 overflow-hidden relative">
        {sidebarOpen && (
          <>
            <button
              type="button"
              className="ac-sidebar-backdrop"
              aria-hidden="true"
              tabIndex={-1}
              aria-label={dir === 'rtl' ? 'إغلاق الشريط الجانبي' : 'Close sidebar'}
              onClick={() => setSidebarOpen(false)}
            />
            <Suspense fallback={
              <aside className="ac-sidebar flex min-h-0 shrink-0 flex-col gap-3 overflow-hidden p-3" role="status" aria-label={isAr ? 'تحميل المحادثات' : 'Loading conversations'}>
                <div className="ac-skeleton h-8 rounded-lg" aria-hidden="true" />
                <div className="ac-skeleton h-8 rounded-lg" aria-hidden="true" />
                <div className="ac-skeleton h-10 rounded-lg" aria-hidden="true" />
              </aside>
            }>
              <Sidebar
                onClose={closeSidebar}
                focusSearchRequest={sidebarSearchRequest}
                chats={deferredSidebarChats}
                activeChatId={activeChatId}
                workingDir={workingDir}
                loading={connectionStatus === 'connecting'}
                savedWorkspaces={savedWorkspaces}
                hiddenWorkspaces={hiddenWorkspaces}
                pinnedWorkspaces={pinnedWorkspaces}
                collapsedWorkspaces={collapsedWorkspaces}
                onToggleWorkspaceCollapse={handleToggleWorkspaceCollapse}
                onSetAllWorkspacesCollapsed={handleSetAllWorkspacesCollapsed}
                onPinWorkspace={handlePinWorkspace}
                onRemoveWorkspace={handleRemoveWorkspace}
                onSelectWorkspace={handleSelectWorkspace}
                onSelectChat={handleSelectChat}
                onNewChat={handleNewChat}
                onDeleteChat={handleDeleteChat}
                onRenameChat={handleRenameChat}
                onPinChat={handlePinChat}
                onSwitchWorkspace={handleSelectWorkspace}
                onBookmarkChat={handleBookmarkChat}
              />
            </Suspense>
          </>
        )}

        <main id="workspace-content" tabIndex={-1} className="ac-workbench-main flex flex-col flex-1 min-w-0 min-h-0 overflow-hidden relative">
            <div hidden={activeTab !== 'chat'} className="ac-chat-workspace flex flex-col flex-1 min-h-0 overflow-hidden">
              {chatError?.id === activeChatId && (
                <div className="ac-inline-error">
                  <span role="alert">{chatError.message}</span>
                  <div className="flex items-center gap-2 shrink-0">
                    <button
                      type="button"
                      onClick={() => {
                        dismissedChatErrorsRef.current.clear();
                        void handleSelectChat(chatError.retryId ?? chatError.id);
                      }}
                    >
                      {isAr ? 'إعادة المحاولة' : 'Retry'}
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        dismissedChatErrorsRef.current.dismiss(chatError.id, chatError.message);
                        setChatError(null);
                      }}
                    >
                      {isAr ? 'إغلاق' : 'Dismiss'}
                    </button>
                  </div>
                </div>
              )}
              <PanelBoundary resetKey={activeChat?.draftKey || activeChat?.id || activeChatId} label={isAr ? 'المحادثة' : 'Conversation'}>
                <Suspense fallback={
                  <div className="flex min-h-0 flex-1 flex-col overflow-hidden px-4" role="status" aria-label={isAr ? 'تحميل المحادثة' : 'Loading conversation'}>
                    <span className="sr-only">{isAr ? 'جارٍ تحميل المحادثة…' : 'Loading conversation…'}</span>
                    <div aria-hidden="true" className="fade-in mx-auto flex w-full max-w-[68rem] flex-col gap-8 py-6">
                      <div className="flex justify-end"><div className="ac-skeleton ac-skeleton--shimmer h-10 w-[34%] rounded-2xl" /></div>
                      <div className="flex gap-3"><div className="ac-skeleton size-7 shrink-0 rounded-full" /><div className="flex-1 space-y-2.5 pt-1"><div className="ac-skeleton ac-skeleton--shimmer h-3 w-1/4 rounded" /><div className="ac-skeleton h-3 w-full rounded" /><div className="ac-skeleton h-3 w-2/3 rounded" /></div></div>
                      <div className="flex justify-end"><div className="ac-skeleton ac-skeleton--shimmer h-10 w-[22%] rounded-2xl" /></div>
                    </div>
                  </div>
                }>
                  <ConversationView
                    renderEnabled={activeTab === 'chat'}
                    messages={activeChat?.messages ?? EMPTY_MESSAGES}
                    chatId={activeChat?.id}
                    viewKey={activeChat?.draftKey || activeChat?.id}
                    chatTitle={activeChat?.title}
                    isBookmarked={activeChat?.saved}
                    isLoadingChat={(activeChat?.id === loadingChatId || startupSettling) && !activeChat?.messages.length}
                    hasWorkspace={hasWorkspace}
                    canAttachImages={!activeChat || activeChat.id === '__companion__' || activeChat.id === ownedSessionIdRef.current}
                    activeWorkspacePath={activeWorkspacePath}
                    onOpenWorkspace={handleSelectWorkspace}
                    deliveredFiles={activeDeliveredArtifacts}
                    onOpenArtifact={handleOpenArtifact}
                    onRevealArtifact={handleRevealArtifact}
                    onRenameChat={handleRenameChat}
                    onBookmarkChat={handleBookmarkChat}
                    onRunSessionCommand={handleRunSessionCommand}
                    onNewChat={handleNewChat}
                    sessionActionsDisabled={isStreaming || compacting || connectionStatus !== 'connected'}
                    contextCompacting={compacting}
                  />
                </Suspense>
              </PanelBoundary>
              {!workflowOpen && workflow.available && workflow.todos.length > 0 && (
                <button
                  type="button"
                  className="ac-task-summary"
                  aria-expanded={workflowOpen}
                  onClick={() => setWorkflowOpen(true)}
                >
                  <span>{isAr ? 'المهام' : 'Tasks'}</span>
                  {taskSummary.total > 0 ? (
                    <>
                      <progress value={taskSummary.done} max={taskSummary.total}
                        aria-label={isAr ? 'المهام المكتملة' : 'Completed tasks'} />
                      <bdi dir="ltr">{taskSummary.done}/{taskSummary.total}</bdi>
                      <bdi className="truncate text-[var(--ac-text-muted)]">
                        {taskSummary.focus?.title ?? (taskSummary.waiting
                          ? (isAr ? 'تحتاج انتباهك · ' : 'Needs attention · ') + taskSummary.waiting.title
                          : isAr ? 'اكتملت جميع المهام' : 'All tasks complete')}
                      </bdi>
                    </>
                  ) : (
                    <span>{isAr ? 'أُلغيت جميع المهام' : 'All tasks cancelled'}</span>
                  )}
                </button>
              )}
              <Composer
                chatId={activeChat?.draftKey || activeChat?.id || activeChatId}
                canAttachImages={!activeChat || activeChat.id === '__companion__' || activeChat.id === ownedSessionIdRef.current}
                isStreaming={isStreaming}
                isStopping={isStopping}
                isLoadingChat={Boolean(activeChatId && activeChatId === loadingChatId)}
                hasWorkspace={hasWorkspace}
                desktopModeArmed={desktopModeArmedUi}
                latestDurationMs={activeChat?.messages.at(-1)?.workDurationMs}
                showWorkspaceBlockedNotice={Boolean(activeChat?.messages.length)}
                activeWorkspacePath={activeWorkspacePath}
                onOpenWorkspace={handleSelectWorkspace}
                onSend={handleSend}
                onStop={handleStop}
              />
            </div>

          <Suspense fallback={<div className="ac-pane-loading" role="status">{isAr ? 'جاري تحميل العرض…' : 'Loading view…'}</div>}>
          {(terminalVisited || activeTab === 'terminal') && (
            <div hidden={activeTab !== 'terminal'} className="ac-workbench-pane">
              <PanelBoundary label={isAr ? 'الطرفية' : 'Terminal'}>
                <TerminalPane className="h-full" active={activeTab === 'terminal'} onOpenChat={handleOpenChatFromTerminal} onOpenFolder={handleSelectWorkspace} />
              </PanelBoundary>
            </div>
          )}

          {activeTab === 'diff' && (
            <div className="ac-workbench-pane">
              <PanelBoundary key={workingDir} label={isAr ? 'التغييرات' : 'Changes'}>
                <DiffViewer key={workingDir} className="h-full" workspaceDir={workingDir} connectionStatus={connectionStatus} />
              </PanelBoundary>
            </div>
          )}

          {(filesVisited || activeTab === 'explorer') && (
            <div hidden={activeTab !== 'explorer'} className="ac-workbench-pane">
              <PanelBoundary key={workingDir} label={isAr ? 'الملفات' : 'Files'}>
                <FileExplorer
                  key={workingDir}
                  className="h-full"
                  active={activeTab === 'explorer'}
                  workingDir={workingDir}
                  connectionStatus={connectionStatus}
                  workspaceSwitching={workspaceSwitching}
                  onPickWorkspace={handlePickWorkspace}
                  openRequest={selectedExplorerFile && normalizeWsKey(selectedExplorerFile.workingDir) === normalizeWsKey(workingDir)
                    ? selectedExplorerFile : undefined}
                  onDirtyChange={setFileDirty}
                  onAskAgent={handleAskAboutFile}
                  onOpenArtifact={handleOpenArtifact}
                />
              </PanelBoundary>
            </div>
          )}

          {(reconVisited || activeTab === 'recon') && (
            <div hidden={activeTab !== 'recon'} className="ac-workbench-pane">
              <PanelBoundary key={normalizeWsKey(activeWorkspacePath)} label={isAr ? 'الاستطلاع' : 'Recon'}>
                <ReconDashboard
                  className="h-full"
                  active={activeTab === 'recon'}
                  onAddToChat={handleAddReconToChat}
                />
              </PanelBoundary>
            </div>
          )}

          {activeTab === 'swarm' && (
            <div className="ac-workbench-pane">
              <PanelBoundary label={isAr ? 'الوكلاء' : 'Agents'}>
                <SwarmVisualizer
                  className="h-full"
                  workflow={workflow}
                  connected={connectionStatus === 'connected'}
                  onPostMessage={text => handleSend(text, modelInfo.model, modelInfo.effort)}
                  onLaunchSwarm={task => handleSend(`Launch a swarm of agents to work on: ${task}`, modelInfo.model, modelInfo.effort)}
                />
              </PanelBoundary>
            </div>
          )}
          </Suspense>
        </main>

        {workflowOpen && (
          <>
            <button type="button" className="ac-workflow-backdrop" aria-hidden="true" tabIndex={-1} onClick={closeWorkflowPanel} />
            <Suspense fallback={
              <aside className="ac-workflow-panel ac-workflow-loading" role="status" aria-label={isAr ? 'تحميل سير العمل' : 'Loading workflow'}>
                <Loader2 size={16} aria-hidden="true" className="spin" />
                <span>{isAr ? 'جارٍ تحميل المهام…' : 'Loading tasks…'}</span>
              </aside>
            }>
              <WorkflowPanel workflow={workflow} artifacts={activeChatArtifacts} artifactStorageUnavailable={artifactStorageUnavailable}
                onOpenArtifact={handleOpenArtifact} onRevealArtifact={handleRevealArtifact}
                onClose={closeWorkflowPanel} onPrepareRecovery={prepareWorkflowRecovery} />
            </Suspense>
          </>
        )}
      </div>

      <Suspense fallback={
        <footer className="ac-statusbar relative flex flex-wrap items-center justify-between gap-x-4 gap-y-1 px-3 py-1.5 bg-[var(--ac-bg-window)] border-t border-[var(--ac-border)] text-xs select-none z-20" role="status" aria-label={isAr ? 'تحميل معلومات الجلسة' : 'Loading session details'}>
          <div className="ac-skeleton h-3 w-36 rounded" aria-hidden="true" />
          <div className="ac-skeleton h-3 w-24 rounded" aria-hidden="true" />
        </footer>
      }>
        <TelemetryBar
          key={activeChat?.draftKey || activeChatId}
          activeToolCount={capabilities.tools.length}
          activeModel={modelInfo.model}
          workingDir={workingDir}
          compactDisabled={isStreaming || compacting || Boolean(loadingChatId) || connectionStatus !== 'connected' || !activeChat?.messages.length}
          onCompactContext={handleCompactContext}
        />
      </Suspense>

      </div>

      <div className="contents" inert={Boolean(commandInput)}>
      {toolsCatalogOpen && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح الأدوات…' : 'Opening tools…'} />}>
        <ToolsCatalogModal
        isOpen={toolsCatalogOpen}
        onClose={closeToolsCatalog}
        onExecuteTool={executeCatalogTool}
        />
        </Suspense>
      )}

      {settingsOpen && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح الإعدادات…' : 'Opening settings…'} />}>
          <PanelBoundary label={isAr ? 'الإعدادات' : 'Settings'} onClose={() => setSettingsOpen(false)}>
            <SettingsModal
              onClose={() => setSettingsOpen(false)}
              activeWorkspacePath={workingDir}
              onSelectWorkspace={handleSelectWorkspace}
              workspaceError={workspaceError}
              chatBusy={isStreaming || Boolean(loadingChatId)}
            />
          </PanelBoundary>
        </Suspense>
      )}
      {commandPaletteOpen && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح الأوامر…' : 'Opening commands…'} />}>
        <CommandPalette
          onClose={() => setCommandPaletteOpen(false)}
          onNewChat={handleNewChat}
          onQuickOpen={() => setQuickOpen(true)}
          onError={setSessionActionError}
          onSessionCommand={handleRunSessionCommand}
          onBookmarkChat={handleBookmarkChat}
          onRenameChat={handleRenameChat}
        />
        </Suspense>
      )}
      {quickOpen && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح الملفات…' : 'Opening files…'} />}>
          <QuickOpenModal
            isOpen={quickOpen}
            workingDir={workingDir}
            onClose={() => setQuickOpen(false)}
            onOpenFile={filePath => {
              setSelectedExplorerFile({ path: filePath, workingDir });
              setActiveTab('explorer');
            }}
          />
        </Suspense>
      )}
      {rewindSessionId && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح المحادثة…' : 'Opening conversation…'} />}>
          <RewindModal
            key={rewindSessionId}
            sessionId={rewindSessionId}
            onClose={() => setRewindSessionId(undefined)}
            onRefreshError={setSessionActionError}
          />
        </Suspense>
      )}
      </div>
      {commandInput && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح الطلب…' : 'Opening request…'} />}>
          <CommandInputModal
            key={commandInput.request_id}
            request={commandInput}
            onSubmit={async response => {
              const id = commandInput.request_id;
              await bridge.sendInput(id, response);
              setCommandInput(current => current?.request_id === id ? null : current);
            }}
            onCancel={async () => {
              const id = commandInput.request_id;
              await bridge.cancelTurn('__companion__');
              setCommandInput(current => current?.request_id === id ? null : current);
            }}
          />
        </Suspense>
      )}
    </div>
  );
}
