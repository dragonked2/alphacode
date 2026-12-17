import { lazy, Suspense, useState, useEffect, useLayoutEffect, useCallback, useRef, useMemo } from 'react';
import { PanelBoundary } from './components/layout/PanelBoundary';
import { HeaderBar } from './components/layout/HeaderBar';
import { Sidebar, normalizeWsKey, type Chat as SidebarChat } from './components/layout/Sidebar';
import { loadHiddenWorkspaces, saveHiddenWorkspaces } from './utils/hiddenWorkspaces';
import { sameImageSources } from './utils/imageSource';
import { resolveReadableChatTitle } from './utils/chatTitle';
import { ErrorDismissCache } from './utils/errorRecovery';
import {
  getLastChatForWorkspace,
  needsBackendResume,
  removeChatIdFromLastChatMap,
  removeWorkspaceFromLastChatMap,
  selectChatForWorkspace,
  setLastChatForWorkspace,
} from './utils/workspaceNavigation';
import { ConversationView } from './components/views/ConversationView';
import { Composer } from './components/composer/Composer';
import { TelemetryBar } from './components/workbench/TelemetryBar';
import { useApp } from './context/AppContext';
import { useTranslation } from './i18n/useTranslation';
import { WifiOff } from 'lucide-react';
import { bridge, reconcileToolCalls } from './services/bridge';
import { needsManualAuthInput, parseProviderConnectionBanner } from './utils/providerAuth';
import { handleDesktopClose } from './utils/windowLifecycle';
import { shouldAutoOpenWorkflow, taskFocus, todoProgress } from './utils/workflowState';
import { mergeTranscriptMessages, messageIndex, updateChat } from './utils/transcriptMerge';
import type {
  ChatMessage,
  PromptImage,
  WorkflowState,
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
    lastSessionIdRef.current = id;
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
  // Restore the saved chat for the selected workspace at launch, while keeping
  // an empty draft when there is no saved chat to resume.
  const startupRestoreRef = useRef(true);
  const lastSessionIdRef = useRef<string | null>(null);
  // Ids that exist in the saved-chat list. A live session that is not in it has no history yet (the session the
  // backend warms while the app opens is one), so it is not listed as a chat until it does.
  const storedIdsRef = useRef<Set<string>>(new Set());
  const chatsRef = useRef<Chat[]>([]);
  const hasMessagesRef = useRef((id: string) => {
    const chat = chatsRef.current.find(c => c.id === id);
    return Boolean(chat && (chat.messages.length > 0 || storedIdsRef.current.has(chat.id)));
  });
  const initialDirRef = useRef('');
  const [startupChatId, setStartupChatId] = useState<string | null>(null);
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
  const taskSummary = useMemo(() => ({
    ...todoProgress(workflow.todos),
    focus: taskFocus(workflow.todos),
    waiting: workflow.todos.find(todo => todo.status === 'failed' || todo.status === 'blocked'),
  }), [workflow.todos]);
  const [isStreaming, setIsStreaming] = useState(false);
  const wasStreamingRef = useRef(false);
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
  const [quickOpen, setQuickOpen] = useState(false);
  const [selectedExplorerFile, setSelectedExplorerFile] = useState<{ path: string; workingDir: string }>();
  const [terminalVisited, setTerminalVisited] = useState(false);
  const [filesVisited, setFilesVisited] = useState(false);
  const [reconVisited, setReconVisited] = useState(false);
  const [commandInput, setCommandInput] = useState<InputRequest | null>(null);
  const [rewindSessionId, setRewindSessionId] = useState<string>();
  const [sessionActionError, setSessionActionError] = useState('');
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
  const closeSidebar = useCallback(() => setSidebarOpen(false), [setSidebarOpen]);
  const activeWorkspacePath = (activeChat?.workingDir || workingDir || '').trim();
  const hasWorkspace = Boolean(activeWorkspacePath);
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
           lastSessionIdRef.current = st.last_session_id || null;
           initialDirRef.current = initialDir;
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
            : chat.messages.findIndex(m => m.id === msg.id);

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
            const lastMsg = chat.messages[chat.messages.length - 1];
            // Empty captions and repeated progress text are common across
            // distinct tool runs. Only deduplicate equivalent completed payloads.
            if (
              isAssistant && lastMsg?.role === 'assistant' && !msg.isStreaming &&
              lastMsg.content === msg.content &&
              lastMsg.thinking === msg.thinking &&
              lastMsg.failureDetail === msg.failureDetail &&
              sameImageSources(lastMsg.images, msg.images) &&
              (lastMsg.toolCalls?.length ?? 0) === (msg.toolCalls?.length ?? 0) &&
              (!lastMsg.toolCalls?.length || lastMsg.toolCalls.every((call, index) => {
                const incoming = msg.toolCalls?.[index];
                return incoming && call.id === incoming.id && call.name === incoming.name &&
                  call.status === incoming.status && call.result === incoming.result;
              }))
            ) {
              newMessages = [...chat.messages];
              newMessages[newMessages.length - 1] = msg;
            } else if (isAssistant) {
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
        storedList.length > 0 &&
        !hasMessagesRef.current(activeChatIdRef.current ?? '')
      ) {
        const candidates = storedList.filter(s => !deletedChatIds.current.has(s.id));
        const normalizedDir = normalizeWsKey(initialDirRef.current);
        const newest = (list: StoredSession[]) =>
          list.reduce<StoredSession | null>((best, s) => (!best || (s.modified ?? 0) > (best.modified ?? 0) ? s : best), null);
        const workspaceChats = normalizedDir
          ? candidates.filter(s => s.working_dir && normalizeWsKey(s.working_dir) === normalizedDir)
          : [];
        const wsRememberedId = normalizedDir
          ? getLastChatForWorkspace(lastChatByWorkspaceRef.current, initialDirRef.current)
          : null;
        const target =
          (wsRememberedId ? workspaceChats.find(s => s.id === wsRememberedId) : null) ??
          (normalizedDir
            ? workspaceChats.find(s => s.id === lastSessionIdRef.current) ?? newest(workspaceChats)
            : candidates.find(s => s.id === lastSessionIdRef.current) ?? newest(candidates));
        if (target) {
          startupRestoreRef.current = false;
          setStartupChatId(target.id);
        } else {
          setStartupSettling(false);
        }
      } else if (startupRestoreRef.current && storedList.length === 0) {
        // Nothing saved: the blank draft is the right place to start.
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
  }, [setCommandPaletteOpen, setToolsCatalogOpen, toolsCatalogOpen, setActiveTab, activeTab,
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
        wasStreaming: wasStreamingRef.current,
        isStreaming,
        closedForTurnStart: workflowClosedForTurnRef.current,
        turnStartedAt,
      })
    ) {
      setWorkflowOpen(true);
    }
    if (!isStreaming && wasStreamingRef.current) {
      workflowClosedForTurnRef.current = null;
    }
    wasStreamingRef.current = isStreaming;
  }, [isStreaming, setWorkflowOpen]);

  const closeWorkflowPanel = useCallback(() => {
    if (isStreaming) {
      workflowClosedForTurnRef.current = bridge.getTurnTiming().startedAt;
    }
    setWorkflowOpen(false);
  }, [isStreaming, setWorkflowOpen]);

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
      setWorkspaceError('');
      try {
        selectedPath = await bridge.selectWorkspace(trimmed);
        unhideWorkspace(selectedPath);
      } catch (error) {
        setWorkspaceError(error instanceof Error ? error.message : String(error));
        return false;
      } finally {
        workspaceSwitchPending.current = false;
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

  const handleNewChat = useCallback(
    async (targetWorkspaceDir?: string, opts?: { skipWorkspaceSelect?: boolean }) => {
      if (newChatPending.current) return;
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
      setActiveTab('chat');
      if (window.matchMedia('(max-width: 740px)').matches) setSidebarOpen(false);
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
    [chatError?.id, expandWorkspaceIfCollapsed, isAr, rememberWorkspaceChat, setActiveTab, setSidebarOpen, unhideWorkspace],
  );
  useLayoutEffect(() => { handleSelectChatRef.current = handleSelectChat; }, [handleSelectChat]);

  // Opens the chat chosen at startup once it is in the list (the list update and this render are separate).
  useEffect(() => {
    if (!startupChatId || !chats.some(c => c.id === startupChatId)) return;
    setStartupChatId(null);
    // The backend warms a real session while the app opens, so the untouched draft may already carry a real
    // id. Either way it is only a draft while it has no messages and the user has not acted.
    const draft = chats.find(c => c.id === activeChatIdRef.current);
    const isUntouchedDraft = Boolean(draft) && draft!.messages.length === 0 &&
      (draft!.id === '__companion__' || !storedIdsRef.current.has(draft!.id));
    if (userInteractedRef.current || !isUntouchedDraft || draft!.id === startupChatId) {
      setStartupSettling(false);
      return;
    }
    void handleSelectChat(startupChatId).then(() => {
      // Leave no empty "New chat" row behind. An empty session is not saved, and ignoring its id keeps the
      // live-session list from adding it back.
      setChats(prev => prev.filter(c => {
        const emptyDraft = c.messages.length === 0 && c.id !== startupChatId &&
          (c.id === '__companion__' || (c.id !== activeChatIdRef.current && !storedIdsRef.current.has(c.id)));
        if (emptyDraft && c.id !== '__companion__') deletedChatIds.current.add(c.id);
        return !emptyDraft;
      }));
      setStartupSettling(false);
    });
  }, [startupChatId, chats, handleSelectChat]);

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
    if (normalizeWsKey(bridge.getActiveWorkingDir()) === key && !allowWorkspaceChange()) return;
    workspaceSwitchPending.current = true;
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
    }
  }, [allowWorkspaceChange]);

  const handleSend = useCallback(
    (content: string, model: string, effort: string, images?: PromptImage[]) => {
      if (loadingChatIdRef.current && loadingChatIdRef.current === activeChatIdRef.current) return false;
      if (!images?.length && content.trim().toLowerCase() === '/clear') {
        void handleNewChat();
        return true;
      }
      const modelCmdMatch = content.trim().match(/^\/model(?:\s+(.+))?$/i);
      if (modelCmdMatch) {
        const requested = modelCmdMatch[1]?.trim();
        if (requested) {
          void bridge.switchModel(requested).catch(error => setSessionActionError(String(error)));
        } else {
          window.dispatchEvent(new CustomEvent('alphacode:open-model-picker'));
        }
        return true;
      }

      const currentChat = chatsRef.current.find(c => c.id === activeChatIdRef.current);
      const effectiveWorkspace = (currentChat?.workingDir || workingDir || '').trim();
      if (!effectiveWorkspace) return false;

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
      setIsStreaming(true);
      bridge.sendMessage(content, model, effort, images);
      return true;
    },
    [createChat, handleNewChat, workingDir],
  );

  const handleStop = useCallback(() => {
    bridge.cancel();
  }, []);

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
        activeProvider={modelInfo.provider}
        providers={providers}
      />

      {connectionStatus === 'disconnected' && (
        <div className="ac-inline-error">
          <span role="alert" className="flex items-center gap-2">
            <WifiOff size={15} aria-hidden="true" className="shrink-0" />
            <span>
              <strong>{isAr ? 'انقطع الاتصال. ' : 'Disconnected. '}</strong>
              {isAr ? 'انقطع الاتصال بالمحرك. يمكنك متابعة كتابة المسودة.' : 'The engine disconnected. Your draft stays available while it reconnects.'}
            </span>
          </span>
          <button type="button" onClick={() => bridge.connect()}>
            {isAr ? 'إعادة الاتصال' : 'Reconnect'}
          </button>
        </div>
      )}

      {connectionStatus === 'connecting' && (
        <div className="ac-inline-error" style={{ background: 'var(--ac-gold-soft)', borderBlockEndColor: 'var(--ac-border-glow)' }}>
          <span role="status">{isAr ? 'جارٍ الاتصال بالمحرك…' : 'Connecting to the engine…'}</span>
        </div>
      )}

      {newChatError && (
        <div className="ac-inline-error">
          <span role="alert">{newChatError}</span>
          <button type="button" onClick={() => setNewChatError('')}>{isAr ? 'إغلاق' : 'Dismiss'}</button>
        </div>
      )}

      {sessionActionError && (
        <div className="ac-inline-error">
          <span role="alert">{sessionActionError}</span>
          <button type="button" onClick={() => setSessionActionError('')}>{isAr ? 'إغلاق' : 'Dismiss'}</button>
        </div>
      )}

      {workspaceError && !settingsOpen && (
        <div className="ac-inline-error">
          <span role="alert">{workspaceError}</span>
          <button type="button" onClick={() => setWorkspaceError('')}>{isAr ? 'إغلاق' : 'Dismiss'}</button>
        </div>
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
                    onClick={() => window.open(authUrl, '_blank', 'noopener')}
                    className="px-2.5 py-0.5 rounded bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] hover:border-[var(--ac-gold)] text-[var(--ac-gold)] transition text-xs cursor-pointer"
                  >
                    {isAr ? 'فتح رابط الدخول' : 'Open Login'}
                  </button>
                  <button
                    type="button"
                    onClick={() => navigator.clipboard?.writeText(authUrl).catch(() => {})}
                    className="px-2 py-0.5 rounded bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] transition text-xs cursor-pointer"
                  >
                    {isAr ? 'نسخ الرابط' : 'Copy Link'}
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
              aria-label={dir === 'rtl' ? 'إغلاق الشريط الجانبي' : 'Close sidebar'}
              onClick={() => setSidebarOpen(false)}
            />
            <Sidebar
              onClose={closeSidebar}
              chats={sidebarChats}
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
                <ConversationView
                  messages={activeChat?.messages ?? []}
                  chatId={activeChat?.id}
                  viewKey={activeChat?.draftKey || activeChat?.id}
                  chatTitle={activeChat?.title}
                  isBookmarked={activeChat?.saved}
                  isLoadingChat={(activeChat?.id === loadingChatId || startupSettling) && !activeChat?.messages.length}
                  hasWorkspace={hasWorkspace}
                  activeWorkspacePath={activeWorkspacePath}
                  onOpenWorkspace={handleSelectWorkspace}
                  onRenameChat={handleRenameChat}
                  onBookmarkChat={handleBookmarkChat}
                  onRunSessionCommand={handleRunSessionCommand}
                  onNewChat={handleNewChat}
                  sessionActionsDisabled={isStreaming || compacting || connectionStatus !== 'connected'}
                />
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
                isLoadingChat={Boolean(activeChatId && activeChatId === loadingChatId)}
                hasWorkspace={hasWorkspace}
                showWorkspacePrompt={(activeChat?.messages.length ?? 0) > 0}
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
                <TerminalPane className="h-full" active={activeTab === 'terminal'} onOpenChat={() => setActiveTab('chat')} onOpenFolder={handleSelectWorkspace} />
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
                  openRequest={selectedExplorerFile?.workingDir === workingDir ? selectedExplorerFile : undefined}
                  onDirtyChange={setFileDirty}
                  onAskAgent={filePath => {
                    setActiveTab('chat');
                    window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', {
                      detail: { prompt: isAr ? `اشرح الملف @${filePath}` : `Explain @${filePath}`, focus: true, append: true },
                    }));
                  }}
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
                  onAddToChat={prompt => {
                    setActiveTab('chat');
                    window.dispatchEvent(new CustomEvent('alphacode:prefill-prompt', {
                      detail: { prompt, focus: true, append: true },
                    }));
                  }}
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
                  onLaunchSwarm={task => handleSend(`/swarm ${task}`, modelInfo.model, modelInfo.effort)}
                />
              </PanelBoundary>
            </div>
          )}
          </Suspense>
        </main>

        {workflowOpen && (
          <>
            <button type="button" className="ac-workflow-backdrop" aria-label={isAr ? 'إغلاق سير العمل' : 'Close workflow'} onClick={closeWorkflowPanel} />
            <Suspense fallback={null}>
              <WorkflowPanel workflow={workflow} onClose={closeWorkflowPanel} />
            </Suspense>
          </>
        )}
      </div>

      <TelemetryBar
        key={activeChat?.draftKey || activeChatId}
        activeToolCount={capabilities.tools.length}
        activeModel={modelInfo.model}
        workingDir={workingDir}
        compactDisabled={isStreaming || compacting || Boolean(loadingChatId) || connectionStatus !== 'connected' || !activeChat?.messages.length}
        onCompactContext={() => handleRunSessionCommand('/compact')}
      />

      </div>

      <div className="contents" inert={Boolean(commandInput)}>
      {toolsCatalogOpen && (
        <Suspense fallback={<DialogLoadingFallback label={isAr ? 'جاري فتح الأدوات…' : 'Opening tools…'} />}>
        <ToolsCatalogModal
        isOpen={toolsCatalogOpen}
        onClose={() => setToolsCatalogOpen(false)}
        onExecuteTool={(tool, params) => {
          const cmd = `/${tool.id} ${JSON.stringify(params)}`;
          handleSend(cmd, modelInfo.model, modelInfo.effort);
          setToolsCatalogOpen(false);
        }}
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
              setCommandInput(current => current?.request_id === id ? null : current);
            }}
          />
        </Suspense>
      )}
    </div>
  );
}
