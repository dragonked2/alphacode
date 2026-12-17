import { memo, useState, useCallback, useEffect, useRef, KeyboardEvent, MouseEvent, ReactNode, useMemo } from 'react';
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
import { cn } from '../../utils/helpers';
import { bridge } from '../../services/bridge';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { groupChatsByRecency, type ChatBucket } from '../../utils/chatGroups';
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
  onSelectWorkspace?: (wsPath: string) => void;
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
  if (!ts) return '';
  const minutes = Math.floor((Date.now() - ts) / 60_000);
  if (minutes < 1) return t('timeNow');
  if (minutes < 60) return `${minutes}${t('timeMinSuffix')}`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}${t('timeHourSuffix')}`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days}${t('timeDaySuffix')}`;
  if (!Number.isFinite(ts) || Math.abs(ts) > 8.64e15) return '';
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
          ? 'text-[var(--ac-danger)] hover:bg-rose-500/15'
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
  onSelect: () => void;
  onRename?: () => void;
  onDraftChange: (value: string) => void;
  onCommitRename: () => void;
  onCancelRename: () => void;
  onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
  onContextMenu: (event: MouseEvent<HTMLElement>) => void;
  onMore: (event: MouseEvent<HTMLButtonElement>) => void;
}

function ChatRow({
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
  return (
    <div
      data-active={active || undefined}
      onKeyDown={onKeyDown}
      onContextMenu={onContextMenu}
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
            if (e.currentTarget.dataset.cancelled !== '1') onCommitRename();
          }}
          onKeyDown={e => {
            if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.key === 'Enter') {
              e.preventDefault();
              onCommitRename();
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
            onClick={onSelect}
            onDoubleClick={onRename}
            data-nav
            aria-current={active ? 'true' : undefined}
            title={chat.preview ? `${chat.title}\n${chat.preview}` : chat.title}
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
          </button>
          <div className="ac-conv-trail">
            <span className="ac-conv-time" aria-hidden="true">
              {chat.activity === 'working'
                ? (isAr ? 'يعمل…' : 'working…')
                : compactTime(chat.timestamp, t, isAr)}
            </span>
            <button
              type="button"
              onClick={onMore}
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
}

export const Sidebar = memo(function Sidebar({
  onClose,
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
  const drawer = useResponsiveDialog('(max-width: 740px)', onClose);

  const [favoritesOnly, setFavoritesOnly] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const [isEditingWorkspace, setIsEditingWorkspace] = useState(false);
  const [workspaceInput, setWorkspaceInput] = useState('');
  const [contextMenu, setContextMenu] = useState<ContextMenuState>(null);
  const closeMenu = useCallback(() => setContextMenu(null), []);
  const contextMenuRef = usePopupMenu(contextMenu, closeMenu);
  const [renamingChatId, setRenamingChatId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [unassignedCollapsed, setUnassignedCollapsed] = useState(true);
  const [isPickingFolder, setIsPickingFolder] = useState(false);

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

  const openMenuAt = (target: MenuTarget, x: number, y: number, height?: number) =>
    setContextMenu({ ...target, ...clampToViewport(x, y, height) });

  const openKeyboardMenu = (event: KeyboardEvent<HTMLElement>, target: MenuTarget) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    if (event.target instanceof Element && event.target.closest('input, textarea, [contenteditable="true"]')) return;
    event.preventDefault();
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    openMenuAt(target, rect.left + 8, rect.top + Math.min(rect.height, 32));
  };

  const openPointerMenu = (event: MouseEvent<HTMLElement>, target: MenuTarget) => {
    event.preventDefault();
    event.stopPropagation();
    openMenuAt(target, event.clientX, event.clientY);
  };

  const openMenuFromButton = (event: MouseEvent<HTMLButtonElement>, target: MenuTarget) => {
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    openMenuAt(target, isAr ? rect.right - MENU_WIDTH : rect.left, rect.bottom + 4);
  };

  const handlePickFolder = async () => {
    if (isPickingFolder) return;
    setIsPickingFolder(true);
    try {
      const picked = await bridge.pickFolder(workingDir);
      if (picked) await onSwitchWorkspace?.(picked);
    } catch {
      // No native picker (browser mode): fall back to typing a path.
      setWorkspaceInput(workingDir);
      setIsEditingWorkspace(true);
    } finally {
      setIsPickingFolder(false);
    }
  };

  const handleApplyWorkspace = async () => {
    const trimmed = workspaceInput.trim();
    if (trimmed && (await onSwitchWorkspace?.(trimmed))) setIsEditingWorkspace(false);
  };

  const handleWorkspaceKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      handleApplyWorkspace();
    } else if (e.key === 'Escape') {
      setIsEditingWorkspace(false);
    }
  };

  const selectWorkspace = (wsPath: string) => {
    if (onSelectWorkspace) onSelectWorkspace(wsPath);
    else if (onSwitchWorkspace) onSwitchWorkspace(wsPath);
    else bridge.selectWorkspace(wsPath).catch(() => {});
  };

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return chats
      .filter(c => {
        if (undoState.hiddenIds.has(c.id)) return false;
        if (favoritesOnly && !c.saved) return false;
        if (!q) return true;
        return (
          c.title.toLowerCase().includes(q) ||
          c.preview.toLowerCase().includes(q) ||
          Boolean(c.workingDir && c.workingDir.toLowerCase().includes(q))
        );
      })
      .sort((a, b) => {
        if (Boolean(a.pinned) !== Boolean(b.pinned)) return a.pinned ? -1 : 1;
        return (b.timestamp || 0) - (a.timestamp || 0);
      });
  }, [chats, favoritesOnly, query, undoState.hiddenIds]);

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

  const commitInlineRename = (chatId: string) => {
    const clean = renameDraft.trim();
    if (clean && onRenameChat) onRenameChat(chatId, clean);
    setRenamingChatId(null);
  };

  const startRename = (chat: Chat) => {
    setRenameDraft(chat.title);
    setRenamingChatId(chat.id);
  };

  const renderChat = (chat: Chat) => {
    const target: MenuTarget = { kind: 'chat', chat };
    return (
      <ChatRow
        key={chat.id}
        chat={chat}
        active={activeChatId === chat.id}
        renaming={renamingChatId === chat.id}
        draft={renameDraft}
        isAr={isAr}
        t={t}
        onSelect={() => onSelectChat(chat.id)}
        onRename={onRenameChat ? () => startRename(chat) : undefined}
        onDraftChange={setRenameDraft}
        onCommitRename={() => commitInlineRename(chat.id)}
        onCancelRename={() => setRenamingChatId(null)}
        onKeyDown={event => openKeyboardMenu(event, target)}
        onContextMenu={event => openPointerMenu(event, target)}
        onMore={event => openMenuFromButton(event, target)}
      />
    );
  };

  const listRef = useRef<HTMLDivElement>(null);
  const filtersActive = Boolean(query.trim()) || favoritesOnly;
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
    listRef.current?.querySelector('.ac-conv-row[data-active="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [activeChatId, filtersActive, activeWsKey, loading]);

  // Up/Down move focus between workspace and chat rows.
  const handleListKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    if (event.target instanceof Element && event.target.closest('input, textarea')) return;
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[data-nav]'));
    const index = items.indexOf(document.activeElement as HTMLElement);
    if (index < 0) return;
    event.preventDefault();
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1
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
          className="self-end p-2 m-1 rounded-lg text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
        >
          <X size={16} aria-hidden="true" />
        </button>
      )}

      <div className="p-3 pb-2 space-y-2 shrink-0">
        <button
          type="button"
          onClick={() => onNewChat(workingDir || undefined)}
          className="w-full flex items-center justify-center gap-2 px-3 py-2 rounded-lg text-xs font-semibold cursor-pointer bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] hover:bg-[var(--ac-gold)] hover:text-[var(--ac-gold-text)] transition-colors"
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
            placeholder={t('sidebarSearchShort')}
            className="flex-1 min-w-0 py-0.5 bg-transparent text-xs outline-none text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)]"
          />
          {query && (
            <button
              type="button"
              onClick={() => { setQuery(''); searchRef.current?.focus(); }}
              aria-label={t('sidebarClearSearch')}
              className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] cursor-pointer"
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
              'p-1 rounded cursor-pointer',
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
            autoFocus
            type="text"
            aria-label={t('sidebarWorkspacePath')}
            value={workspaceInput}
            onChange={e => setWorkspaceInput(e.target.value)}
            onKeyDown={handleWorkspaceKeyDown}
            placeholder={t('sidebarWorkspacePathPlaceholder')}
            className="w-full bg-[var(--ac-bg-elevated)] rounded-md px-2 py-1.5 text-xs text-[var(--ac-text)] outline-none font-mono focus:ring-1 focus:ring-[var(--ac-gold)]"
          />
          <div className="flex items-center justify-end gap-1.5">
            <button
              type="button"
              onClick={() => setIsEditingWorkspace(false)}
              className="px-2 py-1 rounded text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] cursor-pointer"
            >
              {t('cancel')}
            </button>
            <button
              type="button"
              onClick={handleApplyWorkspace}
              className="flex items-center gap-1 px-2.5 py-1 rounded-md text-xs font-semibold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:bg-[var(--ac-gold-bright)] cursor-pointer"
            >
              <Check size={12} aria-hidden="true" />
              <span>{t('open')}</span>
            </button>
          </div>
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
              disabled={isPickingFolder}
              title={t('sidebarOpenFolder')}
              aria-label={t('sidebarAddFolder')}
              className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] disabled:opacity-50 cursor-pointer"
            >
              <FolderPlus size={13} aria-hidden="true" />
            </button>
          </div>
        </div>
      )}

      <div ref={listRef} onKeyDown={handleListKeyDown} className="ac-history-list flex-1 overflow-y-auto px-2 pb-4">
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
                  onClick={() => {
                    if (isCollapsed) onToggleWorkspaceCollapse?.(wsPath, false);
                    selectWorkspace(wsPath);
                  }}
                  aria-current={isCurrentWs ? 'true' : undefined}
                  data-nav
                  title={wsPath}
                  className={cn(
                    'flex-1 min-w-0 flex items-center gap-1.5 py-1.5 ps-0.5 pe-1 text-start text-[12px] cursor-pointer',
                    isCurrentWs ? 'font-semibold text-[var(--ac-text)]' : 'font-medium text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                  )}
                >
                  {isCurrentWs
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
                className="ac-mbtn"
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
                disabled={isPickingFolder}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--ac-bg-surface)] text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:opacity-50 cursor-pointer"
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
            boxShadow: '0 12px 32px rgba(0, 0, 0, 0.32)',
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
                    bridge.revealPath(wsPath).catch(() => {});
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
