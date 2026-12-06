import { useState, useCallback, useEffect, useRef, KeyboardEvent, MouseEvent, ReactNode, useMemo } from 'react';
import {
  MessageSquarePlus,
  Search,
  FolderPlus,
  FolderSync,
  Check,
  X,
  Trash2,
  ChevronDown,
  ChevronRight,
  ChevronsUpDown,
  Folder,
  FolderOpen,
  Plus,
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
import { cn } from '../../utils/helpers';
import { bridge } from '../../services/bridge';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { useResponsiveDialog } from '../../utils/useResponsiveDialog';
import { createUndoDelete, type UndoDelete, type UndoDeleteState } from '../../utils/undoDelete';

export interface Chat {
  id: string;
  title: string;
  preview: string;
  timestamp: number;
  isLive: boolean;
  workingDir?: string;
  saved?: boolean;
  pinned?: boolean;
}

interface SidebarProps {
  onClose: () => void;
  chats: Chat[];
  activeChatId: string | null;
  workingDir?: string;
  /** True while the engine is still connecting and nothing has loaded yet. */
  loading?: boolean;
  savedWorkspaces?: string[];
  pinnedWorkspaces?: string[];
  collapsedWorkspaces?: Record<string, boolean>;
  onToggleCollapseWorkspace?: (wsPath: string) => void;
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

export function normalizeWsKey(pathStr?: string | null): string {
  const trimmed = (pathStr || '').trim();
  if (!trimmed) return '';
  let clean = trimmed.replace(/[\\/]+$/, '');
  if (/^[a-zA-Z]:$/.test(clean)) {
    clean = `${clean}\\`;
  } else if (!clean && /^[\\/]+$/.test(trimmed)) {
    clean = '/';
  }
  const isWindowsPath =
    /^[a-zA-Z]:[\\/]/.test(clean) ||
    clean.includes('\\') ||
    (typeof navigator !== 'undefined' && /win/i.test(navigator.platform || navigator.userAgent));
  if (isWindowsPath) {
    clean = clean.replace(/\//g, '\\').toLowerCase();
  }
  return clean;
}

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

/** Compact "5m / 3h / 2d / Mar 4" label for a millisecond timestamp. */
function compactTime(ts: number, isAr: boolean): string {
  if (!ts) return '';
  const minutes = Math.floor((Date.now() - ts) / 60_000);
  if (minutes < 1) return isAr ? 'الآن' : 'now';
  if (minutes < 60) return isAr ? `${minutes} د` : `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return isAr ? `${hours} س` : `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 7) return isAr ? `${days} ي` : `${days}d`;
  return new Date(ts).toLocaleDateString(isAr ? 'ar' : undefined, { month: 'short', day: 'numeric' });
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
          aria-label={isAr ? 'اسم المحادثة الجديد' : 'New conversation name'}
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
              {chat.pinned ? (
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
            {chat.isLive && <span className="sr-only">{isAr ? 'نشطة' : 'Live'}</span>}
          </button>
          <div className="ac-conv-trail">
            <span className="ac-conv-time" aria-hidden="true">
              {compactTime(chat.timestamp, isAr)}
            </span>
            <button
              type="button"
              onClick={onMore}
              aria-haspopup="menu"
              aria-label={isAr ? `خيارات ${chat.title}` : `Actions for ${chat.title}`}
              title={isAr ? 'المزيد' : 'More'}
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

export function Sidebar({
  onClose,
  chats,
  activeChatId,
  workingDir = '',
  loading = false,
  savedWorkspaces = [],
  pinnedWorkspaces = [],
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
  const tr = (en: string, ar: string) => (isAr ? ar : en);
  const drawer = useResponsiveDialog('(max-width: 740px)', onClose);

  const [favoritesOnly, setFavoritesOnly] = useState(false);
  const [query, setQuery] = useState('');
  const [isEditingWorkspace, setIsEditingWorkspace] = useState(false);
  const [workspaceInput, setWorkspaceInput] = useState('');
  // Only the current workspace starts open; the rest stay collapsed until used.
  const [expanded, setExpanded] = useState<Record<string, boolean>>(() => {
    const key = normalizeWsKey(workingDir);
    return key ? { [key]: true } : {};
  });
  const [contextMenu, setContextMenu] = useState<ContextMenuState>(null);
  const closeMenu = useCallback(() => setContextMenu(null), []);
  const contextMenuRef = usePopupMenu(contextMenu, closeMenu);
  // The folder switcher: a small popover anchored under the current-folder header.
  const [switcher, setSwitcher] = useState<{ x: number; y: number; width: number } | null>(null);
  const closeSwitcher = useCallback(() => setSwitcher(null), []);
  const switcherRef = usePopupMenu(switcher, closeSwitcher);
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
  const requestDelete = (chat: Chat) => undoRef.current?.request(chat);
  const undoDelete = () => undoRef.current?.undo();

  // Closing the sidebar means the user moved on: finish the delete rather than drop it.
  useEffect(() => () => undoRef.current?.flush(), []);

  const noFolderLabel = tr('No folder open', 'لا يوجد مجلد مفتوح');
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
      const picked = await bridge.pickFolder();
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

  const toggleExpanded = (wsKey: string) => setExpanded(prev => ({ ...prev, [wsKey]: !prev[wsKey] }));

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

  // Each chat is grouped only under its own normalized workingDir, never the active one.
  const { workspaceGroups, unassignedChats } = useMemo(() => {
    const map = new Map<string, { displayPath: string; chats: Chat[] }>();

    const ensureBucket = (rawPath?: string) => {
      const trimmed = (rawPath || '').trim();
      const key = normalizeWsKey(trimmed);
      if (!key) return null;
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
  }, [filtered, workingDir, savedWorkspaces, pinnedWorkspaces]);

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

  // Keep the open chat visible when it changes (new chat, search clears, etc.).
  useEffect(() => {
    listRef.current?.querySelector('.ac-conv-row[data-active="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [activeChatId]);

  // Up/Down move focus between workspace and chat rows.
  const handleListKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    if (event.target instanceof Element && event.target.closest('input, textarea')) return;
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('[data-nav]'));
    const index = items.indexOf(document.activeElement as HTMLElement);
    if (index < 0) return;
    event.preventDefault();
    const next = Math.max(0, Math.min(items.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)));
    items[next]?.focus();
  };

  const filtersActive = Boolean(query.trim()) || favoritesOnly;

  useEffect(() => {
    if (activeWsKey) setExpanded({ [activeWsKey]: true });
  }, [activeWsKey]);

  // While searching or filtering, hide groups with no matches instead of listing empty folders.
  const visibleGroups = filtersActive ? workspaceGroups.filter(([, group]) => group.chats.length > 0) : workspaceGroups;
  const noMatchLabel = tr('No chats match.', 'لا توجد محادثات مطابقة.');
  // Normally the sidebar is about the current folder only: its chats fill the list and the other
  // folders sit behind the switcher. Searching or filtering shows matches from every folder instead.
  const currentGroup = workspaceGroups.find(([key]) => key === activeWsKey);
  const otherGroups = workspaceGroups.filter(([key]) => key !== activeWsKey);
  const focusMode = !filtersActive && Boolean(currentGroup);
  const hasAnyContent = focusMode || visibleGroups.length > 0 || unassignedChats.length > 0;


  return (
    <aside
      ref={drawer.ref}
      role={drawer.compact ? 'dialog' : undefined}
      aria-modal={drawer.compact || undefined}
      aria-label={tr('Workspaces and conversations', 'مساحات العمل والمحادثات')}
      tabIndex={drawer.compact ? -1 : undefined}
      id="workspace-sidebar"
      className="ac-sidebar relative flex flex-col w-64 md:w-72 shrink-0 h-full select-none"
      style={{
        background: 'var(--ac-bg-sidebar)',
        borderInlineEnd: '1px solid var(--ac-border)',
      }}
    >
      {drawer.compact && (
        <button
          type="button"
          onClick={onClose}
          aria-label={tr('Close sidebar', 'إغلاق الشريط الجانبي')}
          className="self-end p-2 m-1 rounded-lg text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
        >
          <X size={16} aria-hidden="true" />
        </button>
      )}

      <div className="p-3 pb-2 space-y-2 shrink-0">
        <div className="flex gap-2">
          <button
            type="button"
            onClick={() => onNewChat(workingDir || undefined)}
            className="flex-1 min-w-0 flex items-center justify-center gap-2 px-3 py-2 rounded-lg text-xs font-semibold cursor-pointer bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] hover:bg-[var(--ac-gold)] hover:text-[var(--ac-gold-text)] transition-colors"
          >
            <MessageSquarePlus size={14} aria-hidden="true" />
            <span className="truncate">{t('newChat')}</span>
          </button>
          <button
            type="button"
            onClick={handlePickFolder}
            disabled={isPickingFolder}
            title={tr('Open folder…', 'فتح مجلد…')}
            aria-label={tr('Open folder', 'فتح مجلد')}
            className="shrink-0 px-2.5 rounded-lg bg-[var(--ac-bg-surface)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:opacity-50 cursor-pointer"
          >
            <FolderPlus size={15} aria-hidden="true" />
          </button>
        </div>

        <div className="ac-search flex items-center gap-2 ps-2.5 pe-1 py-1 rounded-lg">
          <Search size={13} aria-hidden="true" className="text-[var(--ac-text-dim)] shrink-0" />
          <input
            type="text"
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => {
              if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === 'Escape') setQuery('');
            }}
            aria-label={tr('Search conversations', 'بحث في المحادثات')}
            placeholder={tr('Search', 'بحث')}
            className="flex-1 min-w-0 py-0.5 bg-transparent text-xs outline-none text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)]"
          />
          {query && (
            <button
              type="button"
              onClick={() => setQuery('')}
              aria-label={tr('Clear search', 'مسح البحث')}
              className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] cursor-pointer"
            >
              <X size={12} aria-hidden="true" />
            </button>
          )}
          <button
            type="button"
            onClick={() => setFavoritesOnly(v => !v)}
            aria-pressed={favoritesOnly}
            title={tr('Favorites only', 'المفضلة فقط')}
            aria-label={tr('Favorites only', 'المفضلة فقط')}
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
            aria-label={tr('Workspace folder path', 'مسار المجلد')}
            value={workspaceInput}
            onChange={e => setWorkspaceInput(e.target.value)}
            onKeyDown={handleWorkspaceKeyDown}
            placeholder={tr('C:\\path\\to\\project', 'C:\\Projects\\repo أو /home/user/project')}
            className="w-full bg-[var(--ac-bg-elevated)] rounded-md px-2 py-1.5 text-xs text-[var(--ac-text)] outline-none font-mono focus:ring-1 focus:ring-[var(--ac-gold)]"
          />
          <div className="flex items-center justify-end gap-1.5">
            <button
              type="button"
              onClick={() => setIsEditingWorkspace(false)}
              className="px-2 py-1 rounded text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] cursor-pointer"
            >
              {tr('Cancel', 'إلغاء')}
            </button>
            <button
              type="button"
              onClick={handleApplyWorkspace}
              className="flex items-center gap-1 px-2.5 py-1 rounded-md text-xs font-semibold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:bg-[var(--ac-gold-bright)] cursor-pointer"
            >
              <Check size={12} aria-hidden="true" />
              <span>{tr('Open', 'فتح')}</span>
            </button>
          </div>
        </div>
      )}

      {focusMode && currentGroup && (() => {
        const wsPath = currentGroup[1].displayPath;
        const name = getFolderName(wsPath);
        const target: MenuTarget = { kind: 'workspace', wsPath };
        return (
          <div
            onContextMenu={event => openPointerMenu(event, target)}
            className="ac-ws-head mx-2 mb-1 shrink-0 flex items-center gap-0.5 rounded-lg bg-[var(--ac-bg-surface)] ps-1 pe-1"
          >
            <button
              type="button"
              onPointerDown={event => event.stopPropagation()}
              onClick={event => {
                if (switcher) return closeSwitcher();
                const rect = event.currentTarget.parentElement?.getBoundingClientRect() ?? event.currentTarget.getBoundingClientRect();
                setSwitcher({ x: rect.left, y: rect.bottom + 4, width: rect.width });
              }}
              aria-haspopup="menu"
              aria-expanded={Boolean(switcher)}
              aria-label={tr(`Current folder ${name}. Switch folder`, `المجلد الحالي ${name}. تبديل المجلد`)}
              data-nav
              title={wsPath}
              className="flex-1 min-w-0 flex items-center gap-2 py-2 ps-1.5 text-start cursor-pointer"
            >
              <FolderOpen size={16} aria-hidden="true" className="shrink-0 text-[var(--ac-gold)]" />
              <span className="flex-1 min-w-0">
                <span className="block truncate text-[13px] font-semibold text-[var(--ac-text)]">{name}</span>
                <span className="block truncate text-[10px] text-[var(--ac-text-dim)]" dir="ltr">{wsPath}</span>
              </span>
              {otherGroups.length > 0 && (
                <span className="shrink-0 text-[10px] text-[var(--ac-text-dim)]">{otherGroups.length}</span>
              )}
              <ChevronsUpDown size={13} aria-hidden="true" className="shrink-0 text-[var(--ac-text-dim)]" />
            </button>
            <button
              type="button"
              onClick={() => onNewChat(wsPath)}
              title={tr(`New chat in ${name}`, `بدء محادثة في ${name}`)}
              aria-label={tr(`New chat in ${name}`, `بدء محادثة في ${name}`)}
              className="p-1.5 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              <Plus size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              onClick={event => openMenuFromButton(event, target)}
              aria-haspopup="menu"
              title={tr('More', 'المزيد')}
              aria-label={tr(`Actions for ${name}`, `خيارات ${name}`)}
              className="p-1.5 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              <MoreHorizontal size={14} aria-hidden="true" />
            </button>
          </div>
        );
      })()}

      <div ref={listRef} onKeyDown={handleListKeyDown} className="flex-1 overflow-y-auto px-2 pb-4">
        {focusMode && currentGroup && (
          <div className="mt-1 space-y-px">
            {currentGroup[1].chats.length === 0 ? (
              <div className="px-3 py-8 text-center text-xs text-[var(--ac-text-muted)]">
                {tr('No chats in this folder yet.', 'لا توجد محادثات في هذا المجلد بعد.')}
              </div>
            ) : (
              currentGroup[1].chats.map(renderChat)
            )}
          </div>
        )}

        {!focusMode && visibleGroups.map(([wsKey, group]) => {
          const wsPath = group.displayPath;
          const items = group.chats;
          const isCollapsed = !filtersActive && !expanded[wsKey];
          const isCurrentWs = Boolean(activeWsKey && wsKey === activeWsKey);
          const isPinnedWs = pinnedKeySet.has(wsKey);
          const name = getFolderName(wsPath);
          const target: MenuTarget = { kind: 'workspace', wsPath };

          return (
            <section key={wsKey} className="mb-1.5">
              <div
                onKeyDown={event => openKeyboardMenu(event, target)}
                onContextMenu={event => openPointerMenu(event, target)}
                className="ac-ws-head flex items-center gap-0.5 ps-0.5 pe-1 rounded-md hover:bg-[var(--ac-control-hover)]"
              >
                <button
                  type="button"
                  onClick={() => toggleExpanded(wsKey)}
                  aria-expanded={!isCollapsed}
                  aria-label={isCollapsed ? tr(`Expand ${name}`, `توسيع ${name}`) : tr(`Collapse ${name}`, `طي ${name}`)}
                  className={cn('p-1 rounded hover:text-[var(--ac-text)] cursor-pointer', isCurrentWs ? 'text-[var(--ac-gold)]' : 'text-[var(--ac-text-dim)]')}
                >
                  {isCollapsed ? <Folder size={15} aria-hidden="true" /> : <FolderOpen size={15} aria-hidden="true" />}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    if (isCurrentWs) {
                      toggleExpanded(wsKey);
                    } else {
                      // Selecting a workspace opens it and folds the previous one.
                      setExpanded({ [wsKey]: true });
                      selectWorkspace(wsPath);
                    }
                  }}
                  aria-current={isCurrentWs ? 'true' : undefined}
                  data-nav
                  title={wsPath}
                  className={cn(
                    'flex-1 min-w-0 flex items-center gap-1.5 py-1.5 text-start text-[13px] cursor-pointer',
                    isCurrentWs ? 'font-semibold text-[var(--ac-text)]' : 'font-medium text-[var(--ac-text-muted)]',
                  )}
                >
                  <span className="truncate">{name}</span>
                  {isPinnedWs && <Pin size={10} aria-hidden="true" className="shrink-0 text-[var(--ac-gold)]" />}
                  {isCurrentWs && <span className="sr-only">{tr('Active workspace', 'مساحة العمل النشطة')}</span>}
                  {isCollapsed && items.length > 0 && (
                    <span className="shrink-0 text-[10px] font-normal text-[var(--ac-text-dim)]">{items.length}</span>
                  )}
                </button>
                <div className="ac-ws-actions flex items-center">
                  <button
                    type="button"
                    onClick={() => onNewChat(wsPath)}
                    title={tr(`New chat in ${name}`, `بدء محادثة في ${name}`)}
                    aria-label={tr(`New chat in ${name}`, `بدء محادثة في ${name}`)}
                    className="p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <Plus size={13} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    onClick={event => openMenuFromButton(event, target)}
                    aria-haspopup="menu"
                    title={tr('More', 'المزيد')}
                    aria-label={tr(`Actions for ${name}`, `خيارات ${name}`)}
                    className="p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <MoreHorizontal size={13} aria-hidden="true" />
                  </button>
                </div>
              </div>

              {!isCollapsed && (
                <div className="ms-4 mt-0.5 space-y-px">
                  {items.length === 0 ? (
                    <div className="px-2 py-1.5 text-[11px] text-[var(--ac-text-dim)]">
                      {filtersActive ? noMatchLabel : tr('No chats yet', 'لا توجد محادثات في هذا المجلد')}
                    </div>
                  ) : (
                    items.map(renderChat)
                  )}
                </div>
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
              title={tr('Chats that were not started in a folder', 'محادثات تاريخية بدون مجلد مشروع')}
              className="w-full flex items-center gap-1.5 ps-1.5 pe-2 py-1.5 rounded-md text-start text-xs font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              {unassignedCollapsed ? <ChevronRight size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
              <span className="truncate">{tr('Other chats', 'سجل غير مرتبط بمجلد')}</span>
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
            <span role="status" className="sr-only">{tr('Loading conversations…', 'جارٍ تحميل المحادثات…')}</span>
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
            <p>{filtersActive ? noMatchLabel : tr('Open a project folder to start.', 'افتح مجلد مشروع لبدء العمل.')}</p>
            {!filtersActive && (
              <button
                type="button"
                onClick={handlePickFolder}
                disabled={isPickingFolder}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-[var(--ac-bg-surface)] text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:opacity-50 cursor-pointer"
              >
                <FolderPlus size={14} aria-hidden="true" />
                <span>{tr('Open folder…', 'فتح مجلد…')}</span>
              </button>
            )}
          </div>
        )}
      </div>

      {switcher && (
        <div
          ref={switcherRef}
          role="menu"
          aria-label={tr('Switch folder', 'تبديل المجلد')}
          style={{
            left: switcher.x,
            top: switcher.y,
            width: Math.max(switcher.width, 240),
            background: 'var(--ac-bg-elevated)',
            boxShadow: '0 12px 32px rgba(0, 0, 0, 0.32)',
          }}
          className="fixed z-50 max-w-[calc(100vw-1rem)] max-h-[min(70dvh,26rem)] overflow-y-auto rounded-xl p-1.5 text-xs"
        >
          {otherGroups.length === 0 ? (
            <div className="px-2.5 py-2 text-[11px] text-[var(--ac-text-dim)]">
              {tr('No other folders yet.', 'لا توجد مجلدات أخرى بعد.')}
            </div>
          ) : (
            otherGroups.map(([wsKey, group]) => (
              <button
                key={wsKey}
                type="button"
                title={group.displayPath}
                onClick={() => {
                  closeSwitcher();
                  selectWorkspace(group.displayPath);
                }}
                className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-lg text-start hover:bg-[var(--ac-control-hover)] cursor-pointer"
              >
                <Folder size={15} aria-hidden="true" className="shrink-0 text-[var(--ac-text-dim)]" />
                <span className="flex-1 min-w-0">
                  <span className="flex items-center gap-1.5">
                    <span className="truncate text-[13px] font-medium text-[var(--ac-text)]">{getFolderName(group.displayPath)}</span>
                    {pinnedKeySet.has(wsKey) && <Pin size={10} aria-hidden="true" className="shrink-0 text-[var(--ac-gold)]" />}
                  </span>
                  <span className="block truncate text-[10px] text-[var(--ac-text-dim)]" dir="ltr">{group.displayPath}</span>
                </span>
                {group.chats.length > 0 && (
                  <span className="shrink-0 rounded-full bg-[var(--ac-control)] px-1.5 py-0.5 text-[10px] text-[var(--ac-text-muted)]">
                    {group.chats.length}
                  </span>
                )}
              </button>
            ))
          )}
          <div className="my-1 h-px bg-[var(--ac-border-subtle)]" />
          <button
            type="button"
            onClick={() => {
              closeSwitcher();
              void handlePickFolder();
            }}
            className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-lg text-start text-[13px] text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] cursor-pointer"
          >
            <FolderPlus size={15} aria-hidden="true" />
            <span>{tr('Open folder…', 'فتح مجلد…')}</span>
          </button>
        </div>
      )}

      {contextMenu && (
        <div
          ref={contextMenuRef}
          role="menu"
          aria-label={tr('Actions', 'إجراءات')}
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
                {(onSelectWorkspace || onSwitchWorkspace) && wsKey !== activeWsKey && (
                  <MenuItem
                    icon={<FolderSync size={14} />}
                    label={tr('Switch to this workspace', 'تفعيل مساحة العمل')}
                    onClick={run(() => selectWorkspace(wsPath))}
                  />
                )}
                {onPinWorkspace && (
                  <MenuItem
                    icon={isPinned ? <PinOff size={14} /> : <Pin size={14} />}
                    label={isPinned ? tr('Unpin', 'إلغاء التثبيت') : tr('Pin to top', 'تثبيت بالأعلى')}
                    onClick={run(() => onPinWorkspace(wsPath, !isPinned))}
                  />
                )}
                <MenuItem
                  icon={<ExternalLink size={14} />}
                  label={tr('Show in file manager', 'فتح في مستكشف الملفات')}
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
                      label={tr('Remove from list', 'إزالة من القائمة')}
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
                  <MenuItem icon={<Pencil size={14} />} label={tr('Rename', 'إعادة التسمية')} onClick={run(() => startRename(chat))} />
                )}
                {onPinChat && (
                  <MenuItem
                    icon={chat.pinned ? <PinOff size={14} /> : <Pin size={14} />}
                    label={chat.pinned ? tr('Unpin', 'إلغاء التثبيت') : tr('Pin to top', 'تثبيت بالأعلى')}
                    onClick={run(() => onPinChat(chat.id, !chat.pinned))}
                  />
                )}
                {onBookmarkChat && (
                  <MenuItem
                    icon={<Star size={14} className={cn(chat.saved && 'fill-current')} />}
                    label={chat.saved ? tr('Remove from favorites', 'إزالة من المفضلة') : tr('Add to favorites', 'إضافة للمفضلة')}
                    onClick={run(() => onBookmarkChat(chat.id, !chat.saved))}
                  />
                )}
                <div className="my-1 h-px bg-[var(--ac-border-subtle)]" />
                <MenuItem
                  danger
                  icon={<Trash2 size={14} />}
                  label={tr('Delete chat', 'حذف المحادثة نهائياً')}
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
              {tr('Chat deleted', 'تم حذف المحادثة')}
            </span>
            <button
              type="button"
              onClick={undoDelete}
              className="shrink-0 px-2 py-1 rounded-md font-semibold text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
            >
              {tr('Undo', 'تراجع')}
            </button>
          </div>
          <div className="ac-undo-bar" style={{ animationDuration: `${UNDO_WINDOW_MS}ms` }} aria-hidden="true" />
        </div>
      )}
    </aside>
  );
}
