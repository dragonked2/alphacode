import { memo, useState, useCallback, useEffect, useRef, useId, KeyboardEvent, MouseEvent, ReactNode, useMemo, useDeferredValue } from 'react';
import {
  MessageSquarePlus,
  Loader2,
  Search,
  FolderPlus,
  FolderSync,
  Check,
  X,
  Trash2,
  ChevronDown,
  ChevronRight,
  ChevronsUpDown,
  ChevronsDownUp,
  Plus,
  Folder,
  FolderOpen,
  Star,
  Pin,
  PinOff,
  Pencil,
  ExternalLink,
  FolderMinus,
  MoreHorizontal,
  MessageSquare,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import type { TranslationKey } from '../../i18n/en';
import { cn, errorMessage } from '../../utils/helpers';
import { bridge } from '../../services/bridge';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { groupChatsByRecency, isValidChatTimestamp, type ChatBucket } from '../../utils/chatGroups';
import { useResponsiveDialog } from '../../utils/useResponsiveDialog';
import { useSidebarResize } from '../../utils/useSidebarResize';
import { SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH } from '../../utils/sidebarWidth';
import { createUndoDelete, type UndoDelete, type UndoDeleteState } from '../../utils/undoDelete';
import {
  normalizeWorkspaceKey,
  workspaceActivityCounts,
} from '../../utils/workspaceNavigation';

export interface Chat {
  id: string;
  title: string;
  preview: string;
  timestamp: number;
  isLive: boolean;
  workingDir?: string;
  saved?: boolean;
  pinned?: boolean;
  /** What the agent is doing in this chat right now: running a turn, or waiting on you. */
  activity?: 'working' | 'attention';
}

interface SidebarProps {
  onClose: () => void;
  focusSearchRequest?: number;
  chats: Chat[];
  activeChatId: string | null;
  workingDir?: string;
  /** True while the engine is still connecting and nothing has loaded yet. */
  loading?: boolean;
  savedWorkspaces?: string[];
  /** Folders removed from the list: not shown (with their chats) unless they are the active folder. */
  hiddenWorkspaces?: string[];
  pinnedWorkspaces?: string[];
  collapsedWorkspaces?: string[];
  onToggleWorkspaceCollapse?: (wsPath: string, collapsed: boolean) => void;
  onSetAllWorkspacesCollapsed?: (paths: string[], collapsed: boolean) => void;
  onPinWorkspace?: (wsPath: string, pinned: boolean) => void;
  onRemoveWorkspace?: (wsPath: string) => void;
  onSelectWorkspace?: (wsPath: string) => void | boolean | Promise<void | boolean>;
  onSelectChat: (id: string) => void;
  onNewChat: (workspaceDir?: string) => void;
  /** May return a promise so the sidebar can keep the row hidden until the delete settles. */
  onDeleteChat: (id: string, options?: { confirmed?: boolean }) => void | Promise<void>;
  onRenameChat?: (id: string, newTitle: string) => void;
  onPinChat?: (id: string, pinned: boolean) => void;
  onSwitchWorkspace?: (newDir: string) => Promise<boolean>;
  onBookmarkChat?: (id: string, saved: boolean) => void;
}

export const normalizeWsKey = normalizeWorkspaceKey;

type MenuTarget = { kind: 'workspace'; wsPath: string } | { kind: 'chat'; chat: Chat };
type ContextMenuState = (MenuTarget & { x: number; y: number }) | null;

const MENU_WIDTH = 208;
const UNDO_WINDOW_MS = 5000;

/** Keeps a popup anchored near (x, y) without spilling off the viewport. */
function clampToViewport(x: number, y: number, height = 280) {
  return {
    x: Math.max(8, Math.min(x, window.innerWidth - MENU_WIDTH - 8)),
    y: Math.max(8, Math.min(y, window.innerHeight - height)),
  };
}

const chatDate = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' });
const arabicChatDate = new Intl.DateTimeFormat('ar', { month: 'short', day: 'numeric' });

/** Compact "5m / 3h / 2d / Mar 4" label for a millisecond timestamp. */
function compactTime(ts: number, t: (key: TranslationKey, vars?: Record<string, string | number>) => string, isAr: boolean): string {
  if (!isValidChatTimestamp(ts)) return '';
  const age = Math.max(0, Date.now() - ts);
  const minutes = Math.floor(age / 60_000);
  if (minutes < 1) return t('timeNow');
  if (minutes < 60) return `${minutes}${t('timeMinSuffix')}`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}${t('timeHourSuffix')}`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days}${t('timeDaySuffix')}`;
  return (isAr ? arabicChatDate : chatDate).format(ts);
}

function folderName(pathStr: string, emptyLabel: string): string {
  const clean = (pathStr || '').trim().replace(/[\\/]+$/, '');
  if (!clean) return emptyLabel;
  return clean.split(/[\\/]/).pop() || clean;
}

interface MenuItemProps {
  icon: ReactNode;
  label: string;
  onClick: () => void;
  danger?: boolean;
}

function MenuItem({ icon, label, onClick, danger }: MenuItemProps) {
  return (
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      className={cn(
        'w-full flex items-center gap-2 px-2.5 py-1.5 rounded-md text-start cursor-pointer',
        danger
          ? 'text-[var(--ac-danger)] hover:bg-[var(--ac-danger-bg)]'
          : 'text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]',
      )}
    >
      <span className={cn('shrink-0', !danger && 'text-[var(--ac-text-muted)]')} aria-hidden="true">
        {icon}
      </span>
      <span className="truncate">{label}</span>
    </button>
  );
}

interface ChatRowProps {
  chat: Chat;
  active: boolean;
  renaming: boolean;
  draft: string;
  isAr: boolean;
  t: (key: TranslationKey, vars?: Record<string, string | number>) => string;
  onSelect: (id: string) => void;
  onRename: (chat: Chat) => void;
  onDraftChange: (value: string) => void;
  onCommitRename: (id: string) => void;
  onCancelRename: () => void;
  onKeyDown: (event: KeyboardEvent<HTMLElement>, chat: Chat) => void;
  onContextMenu: (event: MouseEvent<HTMLElement>, chat: Chat) => void;
  onMore: (event: MouseEvent<HTMLButtonElement>, chat: Chat) => void;
}

const ChatRow = memo(function ChatRow({
  chat,
  active,
  renaming,
  draft,
  isAr,
  t,
  onSelect,
  onRename,
  onDraftChange,
  onCommitRename,
  onCancelRename,
  onKeyDown,
  onContextMenu,
  onMore,
}: ChatRowProps) {
  const timeLabel = compactTime(chat.timestamp, t, isAr);
  const chatDescription = [
    chat.activity === 'working' ? (isAr ? 'جارٍ العمل' : 'Working')
      : chat.activity === 'attention' ? (isAr ? 'يتطلب الانتباه' : 'Needs attention')
        : undefined,
    chat.preview && chat.preview !== chat.title
      ? (isAr ? `آخر رسالة: ${chat.preview}` : `Latest message: ${chat.preview}`)
      : undefined,
  ].filter(Boolean).join('. ');

  return (
    <div
      data-active={active || undefined}
      onKeyDown={event => onKeyDown(event, chat)}
      onContextMenu={event => onContextMenu(event, chat)}
      className={cn(
        'ac-conv-row flex items-center ps-2 pe-0.5',
        active ? 'text-[var(--ac-text)]' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
      )}
    >
      {renaming ? (
        <input
          autoFocus
          type="text"
          aria-label={t('sidebarRenameChatAria')}
          value={draft}
          onChange={e => onDraftChange(e.target.value)}
          onBlur={e => {
            if (e.currentTarget.dataset.cancelled !== '1') onCommitRename(chat.id);
          }}
          onKeyDown={e => {
            if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter') {
              e.preventDefault();
              onCommitRename(chat.id);
            } else if (e.key === 'Escape') {
              e.currentTarget.dataset.cancelled = '1';
              onCancelRename();
            }
          }}
          className="flex-1 min-w-0 my-1 px-1.5 py-0.5 rounded text-xs bg-[var(--ac-bg-canvas)] text-[var(--ac-text)] outline-none ring-1 ring-[var(--ac-gold)]"
        />
      ) : (
        <>
          <button
            type="button"
            onClick={() => onSelect(chat.id)}
            onDoubleClick={() => onRename(chat)}
            data-nav
            aria-current={active ? 'true' : undefined}
            title={chat.preview ? `${chat.title}\n${chat.preview}` : chat.title}
            aria-description={chatDescription || undefined}
            className="flex-1 min-w-0 flex items-center gap-2 py-[7px] text-start text-[13px] cursor-pointer"
          >
            <span className="w-4 shrink-0 flex items-center justify-center" aria-hidden="true">
              {chat.activity === 'working' ? (
                <Loader2 size={14} className="animate-spin text-[var(--ac-gold)]" />
              ) : chat.activity === 'attention' ? (
                <span className="size-2 rounded-full bg-[var(--ac-warning)]" />
              ) : chat.pinned ? (
                <Pin size={14} className="text-[var(--ac-gold)]" />
              ) : chat.saved ? (
                <Star size={14} className="text-[var(--ac-warning)] fill-current" />
              ) : (
                <MessageSquare
                  size={14}
                  className={chat.isLive ? 'text-[var(--ac-success)]' : 'text-[var(--ac-text-dim)]'}
                />
              )}
            </span>
            <span dir="auto" className={cn('truncate', active && 'font-semibold')}>{chat.title}</span>
            {chat.activity === 'working' ? (
              <span className="sr-only">{isAr ? 'يعمل' : 'Working'}</span>
            ) : chat.activity === 'attention' ? (
              <span className="sr-only">{isAr ? 'يحتاج إلى انتباهك' : 'Needs your attention'}</span>
            ) : (
              chat.isLive && <span className="sr-only">{t('sidebarLiveBadge')}</span>
            )}
            {timeLabel && <span className="sr-only">{t('sidebarChatTimeDescription', { time: timeLabel })}</span>}
          </button>
          <div className="ac-conv-trail">
            <span className="ac-conv-time" aria-hidden="true">
              {chat.activity === 'working'
                ? (isAr ? 'يعمل…' : 'working…')
                : timeLabel}
            </span>
            <button
              type="button"
              onClick={event => onMore(event, chat)}
              aria-haspopup="menu"
              aria-label={t('sidebarActionsFor', { name: chat.title })}
              title={t('sidebarMore')}
              className="ac-conv-more rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              <MoreHorizontal size={14} aria-hidden="true" />
            </button>
          </div>
        </>
      )}
    </div>
  );
});

export const Sidebar = memo(function Sidebar({
  onClose,
  focusSearchRequest = 0,
  chats,
  activeChatId,
  workingDir = '',
  loading = false,
  savedWorkspaces = [],
  hiddenWorkspaces = [],
  pinnedWorkspaces = [],
  collapsedWorkspaces = [],
  onToggleWorkspaceCollapse,
  onSetAllWorkspacesCollapsed,
  onPinWorkspace,
  onRemoveWorkspace,
  onSelectWorkspace,
  onSelectChat,
  onNewChat,
  onDeleteChat,
  onRenameChat,
  onPinChat,
  onSwitchWorkspace,
  onBookmarkChat,
}: SidebarProps) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const resize = useSidebarResize(isAr);
  const drawer = useResponsiveDialog('(max-width: 960px)', onClose);

  const [favoritesOnly, setFavoritesOnly] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const deferredQuery = useDeferredValue(query);
  useEffect(() => {
    if (focusSearchRequest > 0) {
      searchRef.current?.focus({ preventScroll: true });
      searchRef.current?.select();
    }
  }, [focusSearchRequest]);
  const searchTextCache = useRef(new WeakMap<Chat, string>());
  const [isEditingWorkspace, setIsEditingWorkspace] = useState(false);
  const [isApplyingWorkspace, setIsApplyingWorkspace] = useState(false);
  const [selectingWorkspacePath, setSelectingWorkspacePath] = useState('');
  const selectingWorkspace = useRef(false);
  const [workspaceInput, setWorkspaceInput] = useState('');
  const workspacePathInput = useRef<HTMLInputElement>(null);
  const workspaceErrorId = useId();
  const [contextMenu, setContextMenu] = useState<ContextMenuState>(null);
  const closeMenu = useCallback(() => setContextMenu(null), []);
  const contextMenuRef = usePopupMenu(contextMenu, closeMenu);
  const [renamingChatId, setRenamingChatId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const renameDraftRef = useRef(renameDraft);
  renameDraftRef.current = renameDraft;
  const onRenameChatRef = useRef(onRenameChat);
  onRenameChatRef.current = onRenameChat;
  const onSelectChatRef = useRef(onSelectChat);
  onSelectChatRef.current = onSelectChat;
  const isArRef = useRef(isAr);
  isArRef.current = isAr;
  const [unassignedCollapsed, setUnassignedCollapsed] = useState(true);
  const [isPickingFolder, setIsPickingFolder] = useState(false);
  const [workspaceActionError, setWorkspaceActionError] = useState('');

  // Delete is deferred for a few seconds so it can be undone. The behaviour lives in
  // utils/undoDelete (tested on its own); this just connects it to the list and toast.
  const [undoState, setUndoState] = useState<UndoDeleteState<Chat>>({ pending: null, hiddenIds: new Set() });
  const onDeleteChatRef = useRef(onDeleteChat);
  onDeleteChatRef.current = onDeleteChat;
  const undoRef = useRef<UndoDelete<Chat> | null>(null);
  if (!undoRef.current) {
    undoRef.current = createUndoDelete<Chat>({
      delayMs: UNDO_WINDOW_MS,
      commit: chat => onDeleteChatRef.current(chat.id, { confirmed: true }),
      onChange: setUndoState,
    });
  }
  const pendingDelete = undoState.pending;
  const requestDelete = (chat: Chat) => {
    // Deleting the chat that is open moves you on right away, instead of leaving the deleted chat on screen
    // for the whole undo window: to the next chat in the same folder as listed (the previous one when it was
    // last), and to a fresh chat only when nothing else is left. Undo restores the row; it does not reopen it.
    if (chat.id === activeChatId && chat.id !== '__companion__') {
      const group = workspaceGroups.find(([, value]) => value.chats.some(c => c.id === chat.id));
      const ordered = group
        ? groupChatsByRecency(group[1].chats).flatMap(section => section.chats)
        : [];
      const at = ordered.findIndex(c => c.id === chat.id);
      const neighbour = [...ordered.slice(at + 1), ...ordered.slice(0, at).reverse()]
        .find(c => c.id !== chat.id && c.id !== '__companion__');
      if (neighbour) onSelectChat(neighbour.id);
      else onNewChat(workingDir || undefined);
    }
    undoRef.current?.request(chat);
  };
  const undoDelete = () => undoRef.current?.undo();

  // Closing the sidebar means the user moved on: finish the delete rather than drop it.
  useEffect(() => () => undoRef.current?.flush(), []);

  const noFolderLabel = t('sidebarNoFolderOpen');
  const getFolderName = (pathStr: string) => folderName(pathStr, noFolderLabel);

  const openMenuAt = useCallback((target: MenuTarget, x: number, y: number, height?: number) =>
    setContextMenu({ ...target, ...clampToViewport(x, y, height) }), []);

  const openKeyboardMenu = useCallback((event: KeyboardEvent<HTMLElement>, target: MenuTarget) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    if (event.target instanceof Element && event.target.closest('input, textarea, [contenteditable="true"]')) return;
    event.preventDefault();
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    openMenuAt(target, rect.left + 8, rect.top + Math.min(rect.height, 32));
  }, [openMenuAt]);

  const openPointerMenu = useCallback((event: MouseEvent<HTMLElement>, target: MenuTarget) => {
    event.preventDefault();
    event.stopPropagation();
    openMenuAt(target, event.clientX, event.clientY);
  }, [openMenuAt]);

  const openMenuFromButton = useCallback((event: MouseEvent<HTMLButtonElement>, target: MenuTarget) => {
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    openMenuAt(target, isArRef.current ? rect.right - MENU_WIDTH : rect.left, rect.bottom + 4);
  }, [openMenuAt]);
  const handleChatKeyDown = useCallback((event: KeyboardEvent<HTMLElement>, chat: Chat) => {
    openKeyboardMenu(event, { kind: 'chat', chat });
  }, [openKeyboardMenu]);
  const handleChatContextMenu = useCallback((event: MouseEvent<HTMLElement>, chat: Chat) => {
    openPointerMenu(event, { kind: 'chat', chat });
  }, [openPointerMenu]);
  const handleChatMore = useCallback((event: MouseEvent<HTMLButtonElement>, chat: Chat) => {
    openMenuFromButton(event, { kind: 'chat', chat });
  }, [openMenuFromButton]);

  const handlePickFolder = async () => {
    if (isPickingFolder || isApplyingWorkspace || selectingWorkspace.current) return;
    setIsPickingFolder(true);
    setWorkspaceActionError('');
    let picked: string | null = null;
    try {
      picked = await bridge.pickFolder(workingDir);
    } catch {
      // No native picker (browser mode): fall back to typing a path.
      setWorkspaceInput(workingDir);
      setIsEditingWorkspace(true);
      setIsPickingFolder(false);
      return;
    }
    try {
      if (picked && onSwitchWorkspace && !(await onSwitchWorkspace(picked))) {
        setWorkspaceInput(picked);
        setIsEditingWorkspace(true);
        setWorkspaceActionError(isAr ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.' : 'Could not open that workspace. Check the path and try again.');
      }
    } catch (error) {
      if (picked) {
        setWorkspaceInput(picked);
        setIsEditingWorkspace(true);
      }
      setWorkspaceActionError(errorMessage(error, isAr ? 'تعذر تغيير مساحة العمل.' : 'Could not change workspace.'));
    } finally {
      setIsPickingFolder(false);
    }
  };

  const handleApplyWorkspace = async () => {
    if (isApplyingWorkspace || isPickingFolder || selectingWorkspace.current) return;
    const trimmed = workspaceInput.trim();
    if (!trimmed) {
      setWorkspaceActionError(isAr ? 'أدخل مسار مجلد أولًا.' : 'Enter a folder path first.');
      workspacePathInput.current?.focus({ preventScroll: true });
      return;
    }
    setWorkspaceActionError('');
    setIsApplyingWorkspace(true);
    try {
      const opened = onSwitchWorkspace
        ? await onSwitchWorkspace(trimmed)
        : await bridge.selectWorkspace(trimmed).then(() => true);
      if (opened) setIsEditingWorkspace(false);
      else {
        setWorkspaceActionError(isAr ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.' : 'Could not open that workspace. Check the path and try again.');
        workspacePathInput.current?.focus({ preventScroll: true });
      }
    } catch (error) {
      setWorkspaceActionError(errorMessage(error, isAr ? 'تعذر تغيير مساحة العمل.' : 'Could not change workspace.'));
      workspacePathInput.current?.focus({ preventScroll: true });
    } finally {
      setIsApplyingWorkspace(false);
    }
  };

  const handleWorkspaceKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      handleApplyWorkspace();
    } else if (e.key === 'Escape') {
      setIsEditingWorkspace(false);
      setWorkspaceActionError('');
    }
  };

  const selectWorkspace = async (wsPath: string) => {
    if (selectingWorkspace.current) return;
    selectingWorkspace.current = true;
    setSelectingWorkspacePath(wsPath);
    setWorkspaceActionError('');
    try {
      if (onSelectWorkspace) {
        const selected = await onSelectWorkspace(wsPath);
        if (selected === false) {
          setWorkspaceActionError(isAr ? 'تعذر فتح مساحة العمل المحددة. حاول مجددًا.' : 'Could not open that workspace. Try again.');
        }
      } else if (onSwitchWorkspace) {
        if (!(await onSwitchWorkspace(wsPath))) {
          setWorkspaceActionError(isAr ? 'تعذر فتح مساحة العمل المحددة. حاول مجددًا.' : 'Could not open that workspace. Try again.');
        }
      } else await bridge.selectWorkspace(wsPath);
    } catch (error) {
      setWorkspaceActionError(errorMessage(error, isAr ? 'تعذر تحديث مساحة العمل.' : 'Could not update workspace.'));
    } finally {
      selectingWorkspace.current = false;
      setSelectingWorkspacePath('');
    }
  };

  const filtered = useMemo(() => {
    const q = deferredQuery.trim().toLowerCase();
    return chats
      .filter(c => {
        if (undoState.hiddenIds.has(c.id)) return false;
        if (favoritesOnly && !c.saved) return false;
        if (!q) return true;
        let searchable = searchTextCache.current.get(c);
        if (searchable === undefined) {
          searchable = `${c.title}\n${c.preview}\n${c.workingDir || ''}\n${c.activity || ''}`.toLowerCase();
          searchTextCache.current.set(c, searchable);
        }
        return searchable.includes(q);
      })
      .sort((a, b) => {
        if (Boolean(a.pinned) !== Boolean(b.pinned)) return a.pinned ? -1 : 1;
        return (b.timestamp || 0) - (a.timestamp || 0);
      });
  }, [chats, favoritesOnly, deferredQuery, undoState.hiddenIds]);

  const activeWsKey = useMemo(() => normalizeWsKey(workingDir), [workingDir]);
  const pinnedKeySet = useMemo(
    () => new Set(pinnedWorkspaces.map(w => normalizeWsKey(w)).filter(Boolean)),
    [pinnedWorkspaces],
  );
  const collapsedKeySet = useMemo(
    () => new Set(collapsedWorkspaces.map(w => normalizeWsKey(w)).filter(Boolean)),
    [collapsedWorkspaces],
  );

  // Each chat is grouped only under its own normalized workingDir, never the active one.
  const { workspaceGroups, unassignedChats } = useMemo(() => {
    const map = new Map<string, { displayPath: string; chats: Chat[] }>();
    const hiddenKeys = new Set(hiddenWorkspaces.map(w => normalizeWsKey(w)));
    const activeKey = normalizeWsKey(workingDir);

    const ensureBucket = (rawPath?: string) => {
      const trimmed = (rawPath || '').trim();
      const key = normalizeWsKey(trimmed);
      if (!key) return null;
      if (hiddenKeys.has(key) && key !== activeKey) return null;
      let bucket = map.get(key);
      if (!bucket) {
        bucket = { displayPath: trimmed, chats: [] };
        map.set(key, bucket);
      }
      return bucket;
    };

    pinnedWorkspaces.forEach(ws => ensureBucket(ws));
    if (workingDir) ensureBucket(workingDir);
    savedWorkspaces.forEach(ws => ensureBucket(ws));

    const unassigned: Chat[] = [];
    filtered.forEach(chat => {
      if (normalizeWsKey(chat.workingDir)) ensureBucket(chat.workingDir)?.chats.push(chat);
      else if (chat.id !== '__companion__') unassigned.push(chat);
    });

    return { workspaceGroups: Array.from(map.entries()), unassignedChats: unassigned };
  }, [filtered, workingDir, savedWorkspaces, hiddenWorkspaces, pinnedWorkspaces]);

  const selectChat = useCallback((chatId: string) => onSelectChatRef.current(chatId), []);
  const commitInlineRename = useCallback((chatId: string) => {
    const clean = renameDraftRef.current.trim();
    if (clean) onRenameChatRef.current?.(chatId, clean);
    setRenamingChatId(null);
  }, []);

  const startRename = useCallback((chat: Chat) => {
    if (!onRenameChatRef.current) return;
    setRenameDraft(chat.title);
    setRenamingChatId(chat.id);
  }, []);
  const cancelRename = useCallback(() => setRenamingChatId(null), []);

  const renderChat = (chat: Chat) => {
    return (
      <ChatRow
        key={chat.id}
        chat={chat}
        active={activeChatId === chat.id}
        renaming={renamingChatId === chat.id}
        draft={renamingChatId === chat.id ? renameDraft : ''}
        isAr={isAr}
        t={t}
        onSelect={selectChat}
        onRename={startRename}
        onDraftChange={setRenameDraft}
        onCommitRename={commitInlineRename}
        onCancelRename={cancelRename}
        onKeyDown={handleChatKeyDown}
        onContextMenu={handleChatContextMenu}
        onMore={handleChatMore}
      />
    );
  };

  const listRef = useRef<HTMLDivElement>(null);
  const filtersActive = Boolean(deferredQuery.trim()) || favoritesOnly;
  // Refresh relative times even during idle sessions, without waking hidden windows.
  const [, refreshTime] = useState(() => Math.floor(Date.now() / 60_000));
  useEffect(() => {
    let timer: number | undefined;
    const schedule = () => {
      window.clearTimeout(timer);
      if (document.hidden) return;
      refreshTime(Math.floor(Date.now() / 60_000));
      timer = window.setTimeout(schedule, 60_000 - Date.now() % 60_000);
    };
    schedule();
    document.addEventListener('visibilitychange', schedule);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', schedule);
    };
  }, []);

  // Keep the open chat visible when it changes (new chat, search clears, etc.).
  useEffect(() => {
    const list = listRef.current;
    const active = list?.querySelector<HTMLElement>('.ac-conv-row[data-active="true"]');
    if (!list || !active) return;
    // scrollIntoView can scroll the whole application when the selected row is
    // outside this nested history pane. Adjust only the sidebar's own viewport.
    const rowRect = active.getBoundingClientRect();
    const listRect = list.getBoundingClientRect();
    if (rowRect.top < listRect.top) list.scrollTop -= listRect.top - rowRect.top;
    else if (rowRect.bottom > listRect.bottom) list.scrollTop += rowRect.bottom - listRect.bottom;
  }, [activeChatId, filtersActive, activeWsKey, loading]);

  // Up/Down move focus between workspace and chat rows.
  const handleListKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    if (query !== deferredQuery) {
      event.preventDefault();
      return;
    }
    if (event.target instanceof Element && event.target.closest('input, textarea')) return;
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[data-nav]'));
    if (!items.length) return;
    const index = items.indexOf(document.activeElement as HTMLElement);
    if (index < 0 && event.target !== event.currentTarget) return;
    event.preventDefault();
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1
      : index < 0 ? (event.key === 'ArrowDown' ? 0 : items.length - 1)
      : Math.max(0, Math.min(items.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)));
    items[next]?.focus();
  };

  // Outside search/filters, show every saved workspace as a collapsible project tree (with its own
  // "+ New chat" entry and live background activity badge). Searching or filtering shows only folders
  // with matching chats, expanded automatically.
  const visibleGroups = filtersActive
    ? workspaceGroups.filter(([, group]) => group.chats.length > 0)
    : workspaceGroups;
  const noMatchLabel = t('sidebarNoChatsMatch');
  const sectionLabels: Record<ChatBucket, string> = {
    pinned: t('sidebarBucketPinned'),
    today: t('today'),
    yesterday: t('yesterday'),
    week: t('sidebarBucketWeek'),
    older: t('older'),
  };
  const anyWorkspaceExpanded = workspaceGroups.some(([wsKey]) => !collapsedKeySet.has(wsKey));
  const toggleAllWorkspaces = () => {
    const allPaths = workspaceGroups.map(([, group]) => group.displayPath);
    if (!allPaths.length) return;
    if (onSetAllWorkspacesCollapsed) {
      onSetAllWorkspacesCollapsed(allPaths, anyWorkspaceExpanded);
    } else if (onToggleWorkspaceCollapse) {
      for (const wsPath of allPaths) onToggleWorkspaceCollapse(wsPath, anyWorkspaceExpanded);
    }
  };
  const hasAnyContent = visibleGroups.length > 0 || unassignedChats.length > 0;


  return (
    <aside
      ref={drawer.ref}
      role={drawer.compact ? 'dialog' : undefined}
      aria-modal={drawer.compact || undefined}
      aria-label={t('sidebarAriaWorkspaces')}
      tabIndex={drawer.compact ? -1 : undefined}
      id="workspace-sidebar"
      className="ac-sidebar relative flex flex-col shrink-0 h-full select-none"
      style={{
        background: 'var(--ac-bg-sidebar)',
        borderInlineEnd: '1px solid var(--ac-border)',
        ...(drawer.compact ? null : { inlineSize: resize.width }),
      }}
    >
      {!drawer.compact && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label={isAr ? 'تغيير عرض الشريط الجانبي' : 'Resize sidebar'}
          aria-valuemin={SIDEBAR_MIN_WIDTH}
          aria-valuemax={SIDEBAR_MAX_WIDTH}
          aria-valuenow={resize.width}
          tabIndex={0}
          data-dragging={resize.dragging || undefined}
          className="ac-sidebar-resizer"
          {...resize.handleProps}
        />
      )}
      {drawer.compact && (
        <button
          type="button"
          onClick={onClose}
          aria-label={t('sidebarClose')}
          className="m-1 grid size-11 shrink-0 place-items-center self-end rounded-lg text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
        >
          <X size={16} aria-hidden="true" />
        </button>
      )}

      <div className="p-3 pb-2 space-y-2 shrink-0">
        <button
          type="button"
          onClick={() => onNewChat(workingDir || undefined)}
          className="w-full min-h-11 flex items-center justify-center gap-2 px-3 py-2 rounded-lg text-xs font-semibold cursor-pointer bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] hover:bg-[var(--ac-gold)] hover:text-[var(--ac-gold-text)] transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
        >
          <MessageSquarePlus size={14} aria-hidden="true" />
          <span className="truncate">{t('newChat')}</span>
        </button>

        <div className="ac-search flex items-center gap-2 ps-2.5 pe-1 py-1 rounded-lg">
          <Search size={13} aria-hidden="true" className="text-[var(--ac-text-dim)] shrink-0" />
          <input
            type="text"
            ref={searchRef}
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => {
              if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === 'ArrowDown') {
                if (query !== deferredQuery) {
                  e.preventDefault();
                  return;
                }
                const first = listRef.current?.querySelector<HTMLElement>('.ac-conv-row [data-nav]');
                if (first) {
                  e.preventDefault();
                  first.focus();
                }
                return;
              }
              if (e.key === 'Escape' && (query || favoritesOnly)) {
                e.preventDefault();
                e.stopPropagation();
                if (query) setQuery('');
                else setFavoritesOnly(false);
              }
            }}
            aria-label={t('sidebarAriaSearch')}
            aria-describedby="sidebar-search-shortcut"
            aria-keyshortcuts="Control+K Meta+K"
            placeholder={t('sidebarSearchShort')}
            title={t('sidebarSearchShortcut')}
            className="flex-1 min-w-0 py-0.5 bg-transparent text-xs outline-none text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)]"
          />
          <span id="sidebar-search-shortcut" className="sr-only">{t('sidebarSearchShortcut')}</span>
          <kbd aria-hidden="true" className="hidden shrink-0 rounded border border-[var(--ac-border-subtle)] px-1 py-0.5 font-mono text-[9px] text-[var(--ac-text-dim)] sm:inline-flex">Ctrl/⌘ K</kbd>
          {query && (
            <button
              type="button"
              onClick={() => { setQuery(''); searchRef.current?.focus(); }}
              aria-label={t('sidebarClearSearch')}
              className="grid size-11 shrink-0 place-items-center rounded-md text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] cursor-pointer"
            >
              <X size={12} aria-hidden="true" />
            </button>
          )}
          <button
            type="button"
            onClick={() => setFavoritesOnly(v => !v)}
            aria-pressed={favoritesOnly}
            title={t('sidebarFavoritesOnly')}
            aria-label={t('sidebarFavoritesOnly')}
            className={cn(
              'grid size-11 shrink-0 place-items-center rounded-md cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]',
              favoritesOnly
                ? 'text-[var(--ac-warning)] bg-[var(--ac-control-hover)]'
                : 'text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]',
            )}
          >
            <Star size={14} aria-hidden="true" className={cn(favoritesOnly && 'fill-current')} />
          </button>
        </div>
      </div>

      {isEditingWorkspace && (
        <div className="mx-3 mb-2 p-2 space-y-1.5 rounded-lg bg-[var(--ac-bg-surface)] shrink-0">
          <input
            ref={workspacePathInput}
            autoFocus
            type="text"
            aria-label={t('sidebarWorkspacePath')}
            aria-invalid={Boolean(workspaceActionError)}
            aria-describedby={workspaceActionError ? workspaceErrorId : undefined}
            value={workspaceInput}
            onChange={e => { setWorkspaceInput(e.target.value); setWorkspaceActionError(''); }}
            onKeyDown={handleWorkspaceKeyDown}
            placeholder={t('sidebarWorkspacePathPlaceholder')}
            className="min-h-11 w-full bg-[var(--ac-bg-elevated)] rounded-md px-2.5 py-2 text-xs text-[var(--ac-text)] outline-none font-mono focus:ring-1 focus:ring-[var(--ac-gold)]"
          />
          {workspaceActionError && <p id={workspaceErrorId} role="alert" className="text-xs text-[var(--ac-danger)] break-words">{workspaceActionError}</p>}
          <div className="flex items-center justify-end gap-1.5">
            <button
              type="button"
              onClick={() => { setIsEditingWorkspace(false); setWorkspaceActionError(''); }}
              disabled={isApplyingWorkspace || Boolean(selectingWorkspacePath)}
              className="min-h-11 rounded px-3 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] cursor-pointer disabled:cursor-wait disabled:opacity-60"
            >
              {t('cancel')}
            </button>
            <button
              type="button"
              onClick={handleApplyWorkspace}
              disabled={isApplyingWorkspace || isPickingFolder || Boolean(selectingWorkspacePath)}
              aria-busy={isApplyingWorkspace}
              className="flex min-h-11 items-center gap-1 rounded-md px-3 text-xs font-semibold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:bg-[var(--ac-gold-bright)] cursor-pointer disabled:cursor-wait disabled:opacity-60"
            >
              {isApplyingWorkspace ? <Loader2 size={12} className="animate-spin" aria-hidden="true" /> : <Check size={12} aria-hidden="true" />}
              <span>{isApplyingWorkspace ? (isAr ? 'جارٍ الفتح…' : 'Opening…') : t('open')}</span>
            </button>
          </div>
        </div>
      )}

      {!isEditingWorkspace && workspaceActionError && (
        <div role="alert" className="mx-3 mb-2 flex items-start gap-2 rounded-md border border-[var(--ac-danger)]/30 bg-[var(--ac-danger-bg)] px-2.5 py-2 text-xs text-[var(--ac-danger)]">
          <span className="min-w-0 flex-1 break-words">{workspaceActionError}</span>
          <button
            type="button"
            onClick={() => setWorkspaceActionError('')}
            aria-label={isAr ? 'إغلاق خطأ مساحة العمل' : 'Dismiss workspace error'}
            className="grid size-11 shrink-0 place-items-center rounded hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      )}

      {!filtersActive && (
        <div className="mx-2 mb-1 px-1.5 py-1 shrink-0 flex items-center justify-between gap-1">
          <span className="text-[10px] font-semibold uppercase tracking-wider text-[var(--ac-text-muted)]">
            {t('workspaces')}
          </span>
          <div className="flex items-center gap-0.5">
            {workspaceGroups.length > 0 && (
              <button
                type="button"
                onClick={toggleAllWorkspaces}
                title={anyWorkspaceExpanded ? t('sidebarCollapseAll') : t('sidebarExpandAll')}
                aria-label={anyWorkspaceExpanded ? t('sidebarCollapseAll') : t('sidebarExpandAll')}
                className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
              >
                {anyWorkspaceExpanded
                  ? <ChevronsDownUp size={13} aria-hidden="true" />
                  : <ChevronsUpDown size={13} aria-hidden="true" />}
              </button>
            )}
            <button
              type="button"
              onClick={handlePickFolder}
              disabled={isPickingFolder || isApplyingWorkspace || Boolean(selectingWorkspacePath)}
              title={t('sidebarOpenFolder')}
              aria-label={t('sidebarAddFolder')}
              className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] disabled:opacity-50 cursor-pointer"
            >
              <FolderPlus size={13} aria-hidden="true" />
            </button>
          </div>
        </div>
      )}

      <div
        ref={listRef}
        role={hasAnyContent ? 'region' : undefined}
        aria-label={hasAnyContent ? t('sidebarHistoryList') : undefined}
        tabIndex={hasAnyContent ? 0 : undefined}
        onKeyDown={handleListKeyDown}
        aria-busy={query !== deferredQuery || undefined}
        className="ac-history-list flex-1 overflow-y-auto px-2 pb-4"
      >
        {visibleGroups.map(([wsKey, group]) => {
          const wsPath = group.displayPath;
          const name = getFolderName(wsPath);
          const isCurrentWs = Boolean(activeWsKey && wsKey === activeWsKey);
          const isCollapsed = !filtersActive && collapsedKeySet.has(wsKey);
          const activity = workspaceActivityCounts(group.chats);
          const target: MenuTarget = { kind: 'workspace', wsPath };

          return (
            <section key={wsKey} className="mb-1.5">
              <div
                onKeyDown={event => openKeyboardMenu(event, target)}
                onContextMenu={event => openPointerMenu(event, target)}
                className={cn(
                  'group flex items-center gap-0.5 rounded-lg px-1 py-0.5 transition-colors',
                  isCurrentWs
                    ? 'bg-[var(--ac-bg-surface)]'
                    : 'hover:bg-[var(--ac-control-hover)]',
                )}
              >
                {!filtersActive && (
                  <button
                    type="button"
                    onClick={() => onToggleWorkspaceCollapse?.(wsPath, !isCollapsed)}
                    aria-expanded={!isCollapsed}
                    aria-label={isCollapsed
                      ? t('sidebarExpandFolder', { name })
                      : t('sidebarCollapseFolder', { name })}
                    className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] cursor-pointer shrink-0"
                  >
                    {isCollapsed
                      ? <ChevronRight size={13} aria-hidden="true" />
                      : <ChevronDown size={13} aria-hidden="true" />}
                  </button>
                )}
                <button
                  type="button"
                  disabled={Boolean(selectingWorkspacePath)}
                  onClick={() => {
                    if (isCollapsed) onToggleWorkspaceCollapse?.(wsPath, false);
                    selectWorkspace(wsPath);
                  }}
                  aria-current={isCurrentWs ? 'true' : undefined}
                  aria-busy={selectingWorkspacePath === wsPath || undefined}
                  data-nav
                  title={wsPath}
                  className={cn(
                    'flex-1 min-w-0 flex items-center gap-1.5 py-1.5 ps-0.5 pe-1 text-start text-[12px] cursor-pointer disabled:cursor-wait disabled:opacity-65',
                    isCurrentWs ? 'font-semibold text-[var(--ac-text)]' : 'font-medium text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                  )}
                >
                  {selectingWorkspacePath === wsPath
                    ? <Loader2 size={14} aria-hidden="true" className="shrink-0 animate-spin text-[var(--ac-gold)]" />
                    : isCurrentWs
                    ? <FolderOpen size={14} aria-hidden="true" className="shrink-0 text-[var(--ac-gold)]" />
                    : <Folder size={14} aria-hidden="true" className="shrink-0 text-[var(--ac-text-dim)]" />}
                  <span className="truncate">{name}</span>
                  {pinnedKeySet.has(wsKey) && <Pin size={10} aria-hidden="true" className="shrink-0 text-[var(--ac-gold)]" />}
                  {activity.attention > 0 && (
                    <span
                      className="size-2 rounded-full bg-[var(--ac-warning)] shrink-0"
                      title={t('sidebarAttentionBadge', { count: activity.attention })}
                    >
                      <span className="sr-only">{t('sidebarAttentionBadge', { count: activity.attention })}</span>
                    </span>
                  )}
                  {activity.working > 0 && (
                    <span
                      className="shrink-0 flex items-center text-[var(--ac-gold)]"
                      title={t('sidebarWorkingBadge', { count: activity.working })}
                    >
                      <Loader2 size={12} aria-hidden="true" className="animate-spin" />
                      <span className="sr-only">{t('sidebarWorkingBadge', { count: activity.working })}</span>
                    </span>
                  )}
                  {group.chats.length > 0 && (
                    <span className="ms-auto shrink-0 text-[10px] font-normal text-[var(--ac-text-dim)]">
                      {group.chats.length}
                    </span>
                  )}
                </button>
                <button
                  type="button"
                  onClick={event => {
                    event.stopPropagation();
                    if (isCollapsed) onToggleWorkspaceCollapse?.(wsPath, false);
                    onNewChat(wsPath);
                  }}
                  title={t('sidebarNewChatInFolder', { name })}
                  aria-label={t('sidebarNewChatInFolder', { name })}
                  className={cn(
                    'p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] cursor-pointer shrink-0 transition-opacity',
                    isCurrentWs ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 group-focus-within:opacity-100',
                  )}
                >
                  <Plus size={13} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  onClick={event => openMenuFromButton(event, target)}
                  aria-haspopup="menu"
                  title={t('sidebarMore')}
                  aria-label={t('sidebarActionsFor', { name })}
                  className={cn(
                    'p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer shrink-0 transition-opacity',
                    isCurrentWs ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 group-focus-within:opacity-100',
                  )}
                >
                  <MoreHorizontal size={13} aria-hidden="true" />
                </button>
              </div>

              {!isCollapsed && (
                group.chats.length === 0 ? (
                  <div className="ms-5 px-2.5 py-2 text-[11px] text-[var(--ac-text-dim)]">
                    {t('sidebarNoChatsInFolder')}
                  </div>
                ) : isCurrentWs && !filtersActive ? (
                  <div className="ms-2.5 mt-0.5 ps-1.5 border-s border-[var(--ac-border-subtle)]">
                    {groupChatsByRecency(group.chats).map(section => (
                      <section key={section.bucket} aria-label={sectionLabels[section.bucket]} className="mb-1">
                        <h3 className="ac-history-heading px-2 pt-1.5 pb-0.5 text-[10px] font-semibold uppercase tracking-wide text-[var(--ac-text-muted)]">
                          {sectionLabels[section.bucket]}
                        </h3>
                        <div className="space-y-px">{section.chats.map(renderChat)}</div>
                      </section>
                    ))}
                  </div>
                ) : (
                  <div className="ms-2.5 mt-0.5 ps-1.5 border-s border-[var(--ac-border-subtle)] space-y-px">
                    {group.chats.map(renderChat)}
                  </div>
                )
              )}
            </section>
          );
        })}

        {unassignedChats.length > 0 && (
          <section className="mb-2">
            <button
              type="button"
              onClick={() => setUnassignedCollapsed(v => !v)}
              aria-expanded={!unassignedCollapsed}
              title={t('sidebarLegacyChats')}
              className="w-full flex items-center gap-1.5 ps-1.5 pe-2 py-1.5 rounded-md text-start text-xs font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              {unassignedCollapsed ? <ChevronRight size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
              <span className="truncate">{t('sidebarOtherChats')}</span>
              <span className="text-[10px] font-normal text-[var(--ac-text-dim)]">{unassignedChats.length}</span>
            </button>
            {!unassignedCollapsed && (
              <div className="ms-4 mt-0.5 space-y-px">
                {unassignedChats.map(renderChat)}
              </div>
            )}
          </section>
        )}

        {!hasAnyContent && loading && (
          <div aria-busy="true" className="space-y-4 px-1 pt-2">
            <span role="status" className="sr-only">{t('sidebarLoading')}</span>
            {[3, 2].map((rows, group) => (
              <div key={group} aria-hidden="true" className="space-y-2">
                <div className="ac-skeleton h-3 w-24" />
                <div className="ms-4 space-y-2.5">
                  {Array.from({ length: rows }, (_, row) => (
                    <div key={row} className="ac-skeleton h-3" style={{ width: `${88 - ((group * 3 + row) % 4) * 14}%` }} />
                  ))}
                </div>
              </div>
            ))}
          </div>
        )}

        {!hasAnyContent && !loading && (
          <div className="px-3 py-8 text-center text-xs text-[var(--ac-text-muted)] space-y-3">
            <p role="status">{filtersActive ? noMatchLabel : t('sidebarOpenProject')}</p>
            {filtersActive && (
              <button
                type="button"
                className="ac-mbtn min-h-11"
                onClick={() => {
                  setQuery('');
                  setFavoritesOnly(false);
                  searchRef.current?.focus();
                }}
              >
                {isAr ? 'مسح الفلاتر' : 'Clear filters'}
              </button>
            )}
            {!filtersActive && (
              <button
                type="button"
                onClick={handlePickFolder}
                disabled={isPickingFolder || isApplyingWorkspace || Boolean(selectingWorkspacePath)}
                className="inline-flex min-h-11 items-center gap-1.5 rounded-lg px-3 py-2 text-[var(--ac-text)] bg-[var(--ac-bg-surface)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-wait disabled:opacity-50 cursor-pointer"
              >
                <FolderPlus size={14} aria-hidden="true" />
                <span>{t('sidebarOpenFolder')}</span>
              </button>
            )}
          </div>
        )}
      </div>

      {contextMenu && (
        <div
          ref={contextMenuRef}
          role="menu"
          aria-label={t('sidebarActions')}
          onMouseDown={e => e.stopPropagation()}
          style={{
            left: contextMenu.x,
            top: contextMenu.y,
            width: MENU_WIDTH,
            background: 'var(--ac-bg-elevated)',
            boxShadow: 'var(--ac-shadow-lg)',
          }}
          className="fixed z-50 max-w-[calc(100vw-1rem)] max-h-[calc(100dvh-1rem)] overflow-y-auto rounded-xl p-1.5 text-xs"
        >
          {contextMenu.kind === 'workspace' && (() => {
            const wsPath = contextMenu.wsPath;
            const wsKey = normalizeWsKey(wsPath);
            const isPinned = pinnedKeySet.has(wsKey);
            const run = (action: () => void) => () => {
              action();
              closeMenu();
            };
            return (
              <>
                <div className="px-2.5 py-1 mb-0.5 text-[11px] text-[var(--ac-text-dim)] truncate">
                  {getFolderName(wsPath)}
                </div>
                <MenuItem
                  icon={<MessageSquarePlus size={14} />}
                  label={t('newChat')}
                  onClick={run(() => {
                    if (collapsedKeySet.has(wsKey)) onToggleWorkspaceCollapse?.(wsPath, false);
                    onNewChat(wsPath);
                  })}
                />
                {(onSelectWorkspace || onSwitchWorkspace) && wsKey !== activeWsKey && (
                  <MenuItem
                    icon={<FolderSync size={14} />}
                    label={t('sidebarSwitchWorkspace')}
                    onClick={run(() => selectWorkspace(wsPath))}
                  />
                )}
                {onPinWorkspace && (
                  <MenuItem
                    icon={isPinned ? <PinOff size={14} /> : <Pin size={14} />}
                    label={isPinned ? t('sidebarUnpin') : t('sidebarPin')}
                    onClick={run(() => onPinWorkspace(wsPath, !isPinned))}
                  />
                )}
                <MenuItem
                  icon={<ExternalLink size={14} />}
                  label={t('sidebarShowInFileManager')}
                  onClick={run(() => {
                    bridge.revealPath(wsPath).catch(error => {
                      setWorkspaceActionError(errorMessage(
                        error,
                        isAr ? 'تعذر إظهار المجلد في مدير الملفات.' : 'Could not show the workspace in the file manager.',
                      ));
                    });
                  })}
                />
                {onRemoveWorkspace && (
                  <>
                    <div className="my-1 h-px bg-[var(--ac-border-subtle)]" />
                    <MenuItem
                      danger
                      icon={<FolderMinus size={14} />}
                      label={t('sidebarRemoveFromList')}
                      onClick={run(() => onRemoveWorkspace(wsPath))}
                    />
                  </>
                )}
              </>
            );
          })()}

          {contextMenu.kind === 'chat' && (() => {
            const chat = contextMenu.chat;
            const run = (action: () => void) => () => {
              action();
              closeMenu();
            };
            return (
              <>
                <div className="px-2.5 py-1 mb-0.5 text-[11px] text-[var(--ac-text-dim)] truncate">
                  {chat.title}
                </div>
                {onRenameChat && (
                  <MenuItem icon={<Pencil size={14} />} label={t('sidebarRename')} onClick={run(() => startRename(chat))} />
                )}
                {onPinChat && (
                  <MenuItem
                    icon={chat.pinned ? <PinOff size={14} /> : <Pin size={14} />}
                    label={chat.pinned ? t('sidebarUnpin') : t('sidebarPin')}
                    onClick={run(() => onPinChat(chat.id, !chat.pinned))}
                  />
                )}
                {onBookmarkChat && (
                  <MenuItem
                    icon={<Star size={14} className={cn(chat.saved && 'fill-current')} />}
                    label={chat.saved ? t('sidebarRemoveFavorite') : t('sidebarAddFavorite')}
                    onClick={run(() => onBookmarkChat(chat.id, !chat.saved))}
                  />
                )}
                <div className="my-1 h-px bg-[var(--ac-border-subtle)]" />
                <MenuItem
                  danger
                  icon={<Trash2 size={14} />}
                  label={t('sidebarDeleteChat')}
                  onClick={run(() => requestDelete(chat))}
                />
              </>
            );
          })()}
        </div>
      )}
      {pendingDelete && (
        <div
          role="status"
          className="ac-undo-toast absolute inset-x-3 bottom-3 z-40 overflow-hidden rounded-lg text-xs"
        >
          <div className="flex items-center gap-3 ps-3 pe-2 py-2">
            <span className="flex-1 min-w-0 truncate text-[var(--ac-text)]">
              {t('sidebarChatDeleted')}
            </span>
            <button
              type="button"
              onClick={undoDelete}
              className="shrink-0 px-2 py-1 rounded-md font-semibold text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              {t('sidebarUndo')}
            </button>
          </div>
          <div className="ac-undo-bar" style={{ animationDuration: `${UNDO_WINDOW_MS}ms` }} aria-hidden="true" />
        </div>
      )}
    </aside>
  );
});
