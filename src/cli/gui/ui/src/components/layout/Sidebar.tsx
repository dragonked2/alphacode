import { useState, useCallback, useEffect, KeyboardEvent, useMemo, useRef } from 'react';
import {
  MessageSquarePlus,
  Search,
  FolderOpen,
  FolderPlus,
  FolderSync,
  Check,
  X,
  Zap,
  Clock,
  Trash2,
  FolderGit2,
  ChevronDown,
  ChevronRight,
  Plus,
  Star,
  Pin,
  PinOff,
  Copy,
  Edit2,
  ExternalLink,
  FolderMinus,
  FileDown,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { bridge } from '../../services/bridge';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { useResponsiveDialog } from '../../utils/useResponsiveDialog';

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
  savedWorkspaces?: string[];
  pinnedWorkspaces?: string[];
  collapsedWorkspaces?: Record<string, boolean>;
  onToggleCollapseWorkspace?: (wsPath: string) => void;
  onPinWorkspace?: (wsPath: string, pinned: boolean) => void;
  onRemoveWorkspace?: (wsPath: string) => void;
  onSelectWorkspace?: (wsPath: string) => void;
  onSelectChat: (id: string) => void;
  onNewChat: (workspaceDir?: string) => void;
  onDeleteChat: (id: string) => void;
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

type ContextMenuState =
  | { kind: 'workspace'; x: number; y: number; wsPath: string }
  | { kind: 'chat'; x: number; y: number; chat: Chat }
  | null;

export function Sidebar({
  onClose,
  chats,
  activeChatId,
  workingDir = '',
  savedWorkspaces = [],
  pinnedWorkspaces = [],
  collapsedWorkspaces: propCollapsed,
  onToggleCollapseWorkspace,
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
  const drawer = useResponsiveDialog('(max-width: 740px)', onClose);

  const [filter, setFilter] = useState<'all' | 'favorites' | 'live'>('all');
  const [query, setQuery] = useState('');
  const [isEditingWorkspace, setIsEditingWorkspace] = useState(false);
  const [workspaceInput, setWorkspaceInput] = useState('');
  const [localCollapsed, setLocalCollapsed] = useState<Record<string, boolean>>({});
  const collapsedWorkspaces = propCollapsed ?? localCollapsed;
  const [contextMenu, setContextMenu] = useState<ContextMenuState>(null);
  const contextMenuRef = usePopupMenu(contextMenu, () => setContextMenu(null));
  const [renamingChatId, setRenamingChatId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [unassignedCollapsed, setUnassignedCollapsed] = useState(true);
  const [isPickingFolder, setIsPickingFolder] = useState(false);

  const openKeyboardMenu = (
    event: KeyboardEvent<HTMLElement>,
    target: { kind: 'workspace'; wsPath: string } | { kind: 'chat'; chat: Chat },
  ) => {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    if (event.target instanceof Element && event.target.closest('input, textarea, [contenteditable="true"]')) return;
    event.preventDefault();
    event.stopPropagation();
    const rect = event.currentTarget.getBoundingClientRect();
    setContextMenu({ ...target, x: rect.left + 8, y: rect.top + Math.min(rect.height, 32) });
  };

  const handlePickFolder = async () => {
    if (isPickingFolder) return;
    setIsPickingFolder(true);
    try {
      const picked = await bridge.pickFolder();
      if (picked) await onSwitchWorkspace?.(picked);
    } catch {
      setWorkspaceInput(workingDir);
      setIsEditingWorkspace(true);
    } finally {
      setIsPickingFolder(false);
    }
  };

  // Extract folder name from a file path
  const getFolderName = useCallback((pathStr: string) => {
    const trimmed = (pathStr || '').trim();
    if (!trimmed) return isAr ? 'لا يوجد مجلد مفتوح' : 'No Folder Open';
    const clean = trimmed.replace(/[\\/]+$/, '');
    const name = clean.split(/[\\/]/).pop();
    return name || clean;
  }, [isAr]);

  const handleStartEditWorkspace = () => {
    setWorkspaceInput(workingDir);
    setIsEditingWorkspace(true);
  };

  const handleApplyWorkspace = async () => {
    const trimmed = workspaceInput.trim();
    if (trimmed && await onSwitchWorkspace?.(trimmed)) setIsEditingWorkspace(false);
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

  const toggleWorkspaceCollapse = (wsPath: string) => {
    if (onToggleCollapseWorkspace) {
      onToggleCollapseWorkspace(wsPath);
      return;
    }
    setLocalCollapsed(prev => ({
      ...prev,
      [wsPath]: !prev[wsPath],
    }));
  };

  const favoriteCount = useMemo(() => chats.filter(c => c.saved).length, [chats]);

  // Filter chats by All / Favorites / Live and search query
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return chats
      .filter(c => {
        const matchTab =
          filter === 'all'
            ? true
            : filter === 'favorites'
              ? Boolean(c.saved)
              : c.isLive;
        if (!matchTab) return false;
        if (!q) return true;
        return (
          c.title.toLowerCase().includes(q) ||
          c.preview.toLowerCase().includes(q) ||
          (c.workingDir && c.workingDir.toLowerCase().includes(q))
        );
      })
      .sort((a, b) => {
        if (Boolean(a.pinned) !== Boolean(b.pinned)) {
          return a.pinned ? -1 : 1;
        }
        return (b.timestamp || 0) - (a.timestamp || 0);
      });
  }, [chats, filter, query]);

  const activeWsKey = useMemo(() => normalizeWsKey(workingDir), [workingDir]);
  const pinnedKeySet = useMemo(
    () => new Set(pinnedWorkspaces.map(w => normalizeWsKey(w)).filter(Boolean)),
    [pinnedWorkspaces],
  );

  // Strictly group each chat ONLY under its own normalized workingDir (never fall back to activeDir)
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

    // Pinned workspaces stay at the top
    pinnedWorkspaces.forEach(ws => ensureBucket(ws));

    // Current active workspace folder (if any)
    if (workingDir) ensureBucket(workingDir);

    // Remembered workspaces
    savedWorkspaces.forEach(ws => ensureBucket(ws));

    const unassigned: Chat[] = [];

    filtered.forEach(chat => {
      const chatKey = normalizeWsKey(chat.workingDir);
      if (chatKey) {
        const bucket = ensureBucket(chat.workingDir);
        bucket?.chats.push(chat);
      } else if (chat.id !== '__companion__') {
        unassigned.push(chat);
      }
    });

    return {
      workspaceGroups: Array.from(map.entries()),
      unassignedChats: unassigned,
    };
  }, [filtered, workingDir, savedWorkspaces, pinnedWorkspaces]);

  const commitInlineRename = (chatId: string) => {
    const clean = renameDraft.trim();
    if (clean && onRenameChat) {
      onRenameChat(chatId, clean);
    }
    setRenamingChatId(null);
  };

  const handleKeyDown = useCallback((e: KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'Escape') setQuery('');
  }, []);

  return (
    <aside
      ref={drawer.ref}
      role={drawer.compact ? 'dialog' : undefined}
      aria-modal={drawer.compact || undefined}
      aria-label={isAr ? 'مساحات العمل والمحادثات' : 'Workspaces and conversations'}
      tabIndex={drawer.compact ? -1 : undefined}
      id="workspace-sidebar"
      className="ac-sidebar flex flex-col w-64 md:w-72 shrink-0 h-full select-none"
      style={{
        background: 'var(--ac-bg-sidebar)',
        borderInlineEnd: '1px solid var(--ac-border)',
      }}
    >
      {/* Workspaces & Add Workspace Header */}
      {drawer.compact && (
        <button type="button" onClick={onClose} aria-label={isAr ? 'إغلاق الشريط الجانبي' : 'Close sidebar'} className="self-end p-2 m-1 rounded-lg text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]">
          <X size={16} aria-hidden="true" />
        </button>
      )}
      <div className="p-3 border-b border-[var(--ac-border)] shrink-0">
        <div className="flex items-center justify-between mb-2">
          <div className="flex items-center gap-1.5">
            <FolderGit2 size={14} style={{ color: 'var(--ac-gold)' }} />
            <span className="text-[11px] font-bold uppercase tracking-wider text-[var(--ac-text-muted)]">
              {isAr ? 'بيئات العمل والمشاريع' : 'Workspaces'}
            </span>
          </div>

          <button
            onClick={handleStartEditWorkspace}
            className="flex items-center gap-1 px-2 py-0.5 rounded text-[11px] text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control)] transition-colors cursor-pointer"
            title={isAr ? 'إضافة أو تغيير مساحة العمل' : 'Add or Switch Workspace Folder'}
          >
            <Plus size={13} />
            <span className="font-semibold">{isAr ? 'جديد' : 'Add'}</span>
          </button>
        </div>

        {/* Prominent Native "Open Folder..." Button */}
        <button
          onClick={handlePickFolder}
          disabled={isPickingFolder}
          className="w-full flex items-center justify-center gap-2 py-2 px-3 rounded-md bg-[var(--ac-bg-surface)] border border-[var(--ac-border)] hover:border-[var(--ac-border-glow)] text-[var(--ac-text)] font-semibold text-xs transition-colors cursor-pointer mb-2.5 active:scale-98"
          title={isAr ? 'فتح مجلد من جهازك عبر مستكشف الملفات' : 'Open project folder from your PC using Explorer'}
        >
          <FolderPlus size={15} className="text-[var(--ac-gold)]" />
          <span>{isAr ? 'فتح مجلد مشروع…' : 'Open Folder…'}</span>
        </button>

        {/* Workspace Path Input Box if editing */}
        {isEditingWorkspace ? (
          <div className="flex flex-col gap-1.5 p-2 rounded-xl border border-[var(--ac-gold)] bg-[var(--ac-bg-surface)] mb-2 shadow-lg animate-scaleIn">
            <span className="text-[11px] font-medium text-[var(--ac-text)]">
              {isAr ? 'أدخل مسار المشروع:' : 'Enter repository or folder path:'}
            </span>
            <input
              autoFocus
              type="text"
              aria-label={isAr ? 'مسار المجلد' : 'Workspace folder path'}
              value={workspaceInput}
              onChange={e => setWorkspaceInput(e.target.value)}
              onKeyDown={handleWorkspaceKeyDown}
              placeholder={isAr ? 'C:\\Projects\\repo أو /home/user/project' : 'C:\\path\\to\\project'}
              className="w-full bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-2.5 py-1.5 text-xs text-[var(--ac-text)] outline-none font-mono focus:border-[var(--ac-gold)]"
            />
            <div className="flex items-center justify-end gap-1.5 pt-1">
              <button
                onClick={() => setIsEditingWorkspace(false)}
                className="px-2 py-1 rounded text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)]"
              >
                {isAr ? 'إلغاء' : 'Cancel'}
              </button>
              <button
                onClick={handleApplyWorkspace}
                className="flex items-center gap-1 px-3 py-1 rounded-lg text-xs font-bold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:brightness-110 transition-all cursor-pointer"
              >
                <Check size={12} />
                <span>{isAr ? 'فتح المجلد' : 'Open Workspace'}</span>
              </button>
            </div>
          </div>
        ) : (
          /* Active Workspace Card */
          <div
            role="button"
            tabIndex={0}
            onKeyDown={e => {
              if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                e.preventDefault();
                handleStartEditWorkspace();
              }
            }}
            onClick={handleStartEditWorkspace}
            className="group flex items-center justify-between px-2.5 py-2 rounded-xl border border-[var(--ac-border-subtle)] bg-[var(--ac-bg-surface)] hover:border-[var(--ac-gold)] transition-all cursor-pointer mb-2.5 shadow-sm"
            title={workingDir || (isAr ? 'اضغط لتحديد مجلد العمل' : 'Click to change workspace folder')}
          >
            <div className="flex items-center gap-2 min-w-0">
              <div className="w-6 h-6 rounded-lg bg-[var(--ac-gold-soft)] flex items-center justify-center shrink-0 text-[var(--ac-gold)]">
                <FolderOpen size={13} />
              </div>
              <div className="min-w-0">
                <div className="text-xs font-bold text-[var(--ac-text)] truncate group-hover:text-[var(--ac-gold)] transition-colors">
                  {getFolderName(workingDir)}
                </div>
                <div className="text-[10px] text-[var(--ac-text-muted)] font-mono truncate max-w-[170px]">
                  {workingDir || (isAr ? 'افتح مجلد مشروع للبدء' : 'Open a folder to start chatting')}
                </div>
              </div>
            </div>

            <FolderSync
              size={13}
              className="text-[var(--ac-text-dim)] group-hover:text-[var(--ac-gold)] shrink-0 transition-colors"
            />
          </div>
        )}

        {/* Global New Chat button */}
        <button
          onClick={() => onNewChat(workingDir || undefined)}
          className="w-full flex items-center justify-center gap-2 px-3 py-2 rounded-xl text-xs font-bold transition-all shadow-md cursor-pointer hover:brightness-110 active:scale-98"
          style={{
            background: 'var(--ac-gold-soft)',
            color: 'var(--ac-gold)',
            border: '1px solid rgba(241,200,106,0.3)',
          }}
        >
          <MessageSquarePlus size={15} />
          <span>{t('newChat')}</span>
        </button>
      </div>

      {/* Filter Tabs: All / Favorites / Live */}
      <div
        className="flex mx-3 mt-2.5 rounded-xl p-0.5 gap-0.5 border border-[var(--ac-border-subtle)] shrink-0"
        style={{ background: 'var(--ac-bg-elevated)' }}
      >
        {([
          { id: 'all' as const, label: isAr ? 'الكل' : 'All', icon: <Clock size={11} className="text-[var(--ac-gold)]" /> },
          {
            id: 'favorites' as const,
            label: favoriteCount > 0 ? `${isAr ? 'المفضلة' : 'Favorites'} (${favoriteCount})` : isAr ? 'المفضلة' : 'Favorites',
            icon: <Star size={11} className="text-[var(--ac-gold)]" />,
          },
          { id: 'live' as const, label: isAr ? 'النشطة' : 'Live', icon: <Zap size={11} className="text-[var(--ac-success)]" /> },
        ]).map(tab => (
          <button
            key={tab.id}
            onClick={() => setFilter(tab.id)}
            className={cn(
              'flex-1 flex items-center justify-center gap-1 py-1.5 px-1 rounded-lg text-[11px] font-semibold transition-all cursor-pointer truncate',
              filter === tab.id
                ? 'text-[var(--ac-text)] bg-[var(--ac-bg-surface)] shadow-sm'
                : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]'
            )}
          >
            {tab.icon}
            <span className="truncate">{tab.label}</span>
          </button>
        ))}
      </div>

      {/* Search Input */}
      <div className="px-3 mt-2 shrink-0">
        <div
          className="flex items-center gap-2 px-2.5 py-1.5 rounded-xl border border-[var(--ac-border-subtle)]"
          style={{ background: 'var(--ac-bg-surface)' }}
        >
          <Search size={13} style={{ color: 'var(--ac-text-dim)' }} />
          <input
            type="text"
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={handleKeyDown}
            aria-label={isAr ? 'بحث في المحادثات' : 'Search conversations'}
            placeholder={isAr ? 'بحث في المحادثات...' : 'Search conversations...'}
            className="flex-1 bg-transparent text-xs outline-none text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)]"
          />
          {query && (
            <button type="button" onClick={() => setQuery('')} aria-label={isAr ? 'مسح البحث' : 'Clear search'} className="text-xs text-[var(--ac-text-dim)] hover:text-[var(--ac-text)]">
              <X size={12} aria-hidden="true" />
            </button>
          )}
        </div>
      </div>

      {/* Conversations Grouped by Workspace */}
      <div className="flex-1 overflow-y-auto mt-2 px-2 pb-4 space-y-3">
        {workspaceGroups.map(([wsKey, group]) => {
          const wsPath = group.displayPath;
          const items = group.chats;
          const isCollapsed = Boolean(collapsedWorkspaces[wsPath] || collapsedWorkspaces[wsKey]);
          const isCurrentWs = Boolean(activeWsKey && wsKey === activeWsKey);
          const isPinnedWs = pinnedKeySet.has(wsKey);
          const folderTitle = getFolderName(wsPath);

          return (
            <div key={wsKey} className="rounded-xl border border-[var(--ac-border-subtle)] overflow-hidden bg-[var(--ac-bg-surface)]">
              {/* Workspace Group Header */}
              <div
                onKeyDown={event => openKeyboardMenu(event, { kind: 'workspace', wsPath })}
                onContextMenu={e => {
                  e.preventDefault();
                  e.stopPropagation();
                  setContextMenu({
                    kind: 'workspace',
                    x: Math.min(e.clientX, window.innerWidth - 220),
                    y: Math.min(e.clientY, window.innerHeight - 240),
                    wsPath,
                  });
                }}
                className={cn(
                  'flex items-center justify-between px-2.5 py-2 cursor-pointer transition-colors border-b border-[var(--ac-border-subtle)]',
                  isCurrentWs ? 'bg-[var(--ac-bg-elevated)] text-[var(--ac-text)]' : 'bg-[var(--ac-bg-surface)] text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]'
                )}
                onClick={() => {
                  if (wsKey !== activeWsKey) {
                    if (onSelectWorkspace) {
                      onSelectWorkspace(wsPath);
                    } else {
                      bridge.selectWorkspace(wsPath).catch(() => {});
                    }
                    if (isCollapsed) {
                      toggleWorkspaceCollapse(wsPath);
                    }
                  } else {
                    toggleWorkspaceCollapse(wsPath);
                  }
                }}
                title={
                  isAr
                    ? `${wsPath}\n(اضغط لاختيار المجلد أو كليك يمين للخيارات)`
                    : `${wsPath}\n(Click to select workspace, right-click for actions)`
                }
              >
                <div className="flex items-center gap-1.5 min-w-0">
                  <button
                    onClick={e => {
                      e.stopPropagation();
                      toggleWorkspaceCollapse(wsPath);
                    }}
                    className="p-0.5 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)]"
                    aria-expanded={!isCollapsed}
                    aria-label={isCollapsed ? (isAr ? `توسيع ${folderTitle}` : `Expand ${folderTitle}`) : (isAr ? `طي ${folderTitle}` : `Collapse ${folderTitle}`)}
                  >
                    {isCollapsed ? <ChevronRight size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
                  </button>

                  <FolderOpen
                    size={14}
                    className={cn(isCurrentWs ? 'text-[var(--ac-gold)]' : 'text-[var(--ac-text-muted)]')}
                  />

                  <span className="text-xs font-bold truncate max-w-[105px]">
                    {folderTitle}
                  </span>

                  {isPinnedWs && (
                    <Pin size={10} className="text-[var(--ac-gold)] shrink-0" />
                  )}

                  {isCurrentWs && (
                    <>
                      <span aria-hidden="true" className="w-1.5 h-1.5 rounded-full bg-emerald-400 animate-pulse" />
                      <span className="sr-only">{isAr ? 'مساحة العمل النشطة' : 'Active workspace'}</span>
                    </>
                  )}

                  <span className="text-[10px] font-mono text-[var(--ac-text-dim)] px-1 rounded bg-[var(--ac-control)]">
                    {items.length}
                  </span>
                </div>

                {/* + New Chat in this Workspace button */}
                <button
                  onClick={e => {
                    e.stopPropagation();
                    onNewChat(wsPath);
                  }}
                  className="p-1 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors"
                  title={isAr ? `بدء محادثة في ${folderTitle}` : `New chat in ${folderTitle}`}
                  aria-label={isAr ? `بدء محادثة في ${folderTitle}` : `New chat in ${folderTitle}`}
                >
                  <Plus size={13} aria-hidden="true" />
                </button>
              </div>

              {/* Workspace Chats List */}
              {!isCollapsed && (
                <div className="p-1 space-y-0.5">
                  {items.length === 0 ? (
                    <div className="px-3 py-2 text-center text-[11px] text-[var(--ac-text-dim)] italic">
                      {query.trim() || filter !== 'all'
                        ? (isAr ? 'لا توجد محادثات مطابقة لهذه المرشحات.' : 'No chats match these filters.')
                        : (isAr ? 'لا توجد محادثات في هذا المجلد' : 'No chats in this workspace')}
                    </div>
                  ) : (
                    items.map(chat => {
                      const isActive = activeChatId === chat.id;
                      const isRenaming = renamingChatId === chat.id;

                      return (
                        <div
                          key={chat.id}
                          role="group"
                          aria-label={chat.title}
                          onKeyDown={event => openKeyboardMenu(event, { kind: 'chat', chat })}
                          onClick={() => !isRenaming && onSelectChat(chat.id)}
                          onContextMenu={e => {
                            e.preventDefault();
                            e.stopPropagation();
                            setContextMenu({
                              kind: 'chat',
                              x: Math.min(e.clientX, window.innerWidth - 220),
                              y: Math.min(e.clientY, window.innerHeight - 280),
                              chat,
                            });
                          }}
                          className={cn(
                            'group relative flex items-start justify-between px-2.5 py-2 rounded-lg text-start transition-all cursor-pointer',
                            isActive
                              ? 'bg-[var(--ac-bg-elevated)] border border-[rgba(241,200,106,0.3)] text-[var(--ac-text)] font-semibold shadow-sm'
                              : 'border border-transparent text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] hover:text-[var(--ac-text)]'
                          )}
                        >
                          <div className="flex items-start gap-2 min-w-0 flex-1">
                            {chat.pinned ? (
                              <Pin size={12} className="text-[var(--ac-gold)] mt-0.5 shrink-0" />
                            ) : chat.saved ? (
                              <Star size={12} className="text-[var(--ac-warning)] fill-amber-400 mt-0.5 shrink-0" />
                            ) : chat.isLive ? (
                              <>
                                <span aria-hidden="true" className="w-2 h-2 rounded-full bg-emerald-400 mt-1 shrink-0" />
                                <span className="sr-only">{isAr ? 'محادثة نشطة' : 'Live chat'}</span>
                              </>
                            ) : (
                              <Clock size={12} className="text-[var(--ac-text-dim)] mt-0.5 shrink-0" />
                            )}
                            <div className="min-w-0 flex-1">
                              {isRenaming ? (
                                <input
                                  autoFocus
                                  type="text"
                                  aria-label={isAr ? 'اسم المحادثة الجديد' : 'New conversation name'}
                                  value={renameDraft}
                                  onClick={e => e.stopPropagation()}
                                  onChange={e => setRenameDraft(e.target.value)}
                                  onBlur={() => commitInlineRename(chat.id)}
                                  onKeyDown={e => {
                                    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
                                    if (e.key === 'Enter') {
                                      e.preventDefault();
                                      commitInlineRename(chat.id);
                                    } else if (e.key === 'Escape') {
                                      setRenamingChatId(null);
                                    }
                                  }}
                                  className="w-full px-1.5 py-0.5 rounded text-xs bg-[var(--ac-bg-canvas)] border border-[var(--ac-gold)] text-[var(--ac-text)] outline-none"
                                />
                              ) : (
                                <button type="button" aria-current={isActive ? 'true' : undefined}
                                  className="w-full text-start text-xs truncate flex items-center gap-1"
                                  onClick={event => { event.stopPropagation(); onSelectChat(chat.id); }}>
                                  <span className="truncate">{chat.title}</span>
                                  {chat.pinned && chat.saved && (
                                    <Star size={10} className="text-[var(--ac-warning)] fill-amber-400 shrink-0" />
                                  )}
                                </button>
                              )}
                              <div className="text-[11px] text-[var(--ac-text-dim)] truncate mt-0.5">
                                {chat.preview}
                              </div>
                            </div>
                          </div>

                          {/* Hover Actions: Rename, Pin, Bookmark & Delete */}
                          <div className="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition-opacity shrink-0">
                            {onRenameChat && (
                              <button
                                onClick={e => {
                                  e.stopPropagation();
                                  setRenameDraft(chat.title);
                                  setRenamingChatId(chat.id);
                                }}
                                className="p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] cursor-pointer"
                                title={isAr ? 'إعادة التسمية' : 'Rename'}
                                aria-label={isAr ? `إعادة تسمية ${chat.title}` : `Rename ${chat.title}`}
                              >
                                <Edit2 size={11} aria-hidden="true" />
                              </button>
                            )}
                            {onPinChat && (
                              <button
                                onClick={e => {
                                  e.stopPropagation();
                                  onPinChat(chat.id, !chat.pinned);
                                }}
                                className="p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] cursor-pointer"
                                title={chat.pinned ? (isAr ? 'إلغاء التثبيت' : 'Unpin') : (isAr ? 'تثبيت بالأعلى' : 'Pin chat')}
                                aria-label={chat.pinned ? (isAr ? `إلغاء تثبيت ${chat.title}` : `Unpin ${chat.title}`) : (isAr ? `تثبيت ${chat.title}` : `Pin ${chat.title}`)}
                                aria-pressed={Boolean(chat.pinned)}
                              >
                                <Pin size={11} aria-hidden="true" className={cn(chat.pinned && 'text-[var(--ac-gold)]')} />
                              </button>
                            )}
                            {onBookmarkChat && (
                              <button
                                onClick={e => {
                                  e.stopPropagation();
                                  onBookmarkChat(chat.id, !chat.saved);
                                }}
                                className="p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-warning)] cursor-pointer"
                                title={chat.saved ? (isAr ? 'إزالة من المفضلة' : 'Remove favorite') : (isAr ? 'إضافة للمفضلة' : 'Add to favorites')}
                                aria-label={chat.saved ? (isAr ? `إزالة ${chat.title} من المفضلة` : `Remove ${chat.title} from favorites`) : (isAr ? `إضافة ${chat.title} للمفضلة` : `Add ${chat.title} to favorites`)}
                                aria-pressed={Boolean(chat.saved)}
                              >
                                <Star size={11} aria-hidden="true" className={cn(chat.saved && 'fill-current text-[var(--ac-warning)]')} />
                              </button>
                            )}
                            <button
                              onClick={e => {
                                e.stopPropagation();
                                onDeleteChat(chat.id);
                              }}
                              className="p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] cursor-pointer"
                              title={isAr ? 'حذف المحادثة' : 'Delete Chat'}
                              aria-label={isAr ? `حذف ${chat.title}` : `Delete ${chat.title}`}
                            >
                              <Trash2 size={11} aria-hidden="true" />
                            </button>
                          </div>
                        </div>
                      );
                    })
                  )}
                </div>
              )}
            </div>
          );
        })}

        {unassignedChats.length > 0 && (
          <div className="rounded-xl border border-[var(--ac-border-subtle)] overflow-hidden bg-[var(--ac-bg-surface)]">
            <div
              onClick={() => setUnassignedCollapsed(v => !v)}
              className="flex items-center justify-between px-2.5 py-2 cursor-pointer transition-colors border-b border-[var(--ac-border-subtle)] bg-[var(--ac-bg-surface)] text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
              title={isAr ? 'محادثات تاريخية بدون مجلد مشروع' : 'Legacy chats without a workspace folder'}
            >
              <div className="flex items-center gap-1.5 min-w-0">
                {unassignedCollapsed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                <Clock size={13} className="text-[var(--ac-text-dim)] shrink-0" />
                <span className="text-xs font-semibold truncate">
                  {isAr ? 'سجل غير مرتبط بمجلد' : 'Unassigned History'}
                </span>
                <span className="text-[10px] font-mono text-[var(--ac-text-dim)] px-1 rounded bg-[var(--ac-control)]">
                  {unassignedChats.length}
                </span>
              </div>
            </div>
            {!unassignedCollapsed && (
              <div className="p-1 space-y-0.5">
                {unassignedChats.map(chat => {
                  const isActive = activeChatId === chat.id;
                  return (
                    <div
                      key={chat.id}
                      role="group"
                      aria-label={chat.title}
                      onKeyDown={event => openKeyboardMenu(event, { kind: 'chat', chat })}
                      onClick={() => onSelectChat(chat.id)}
                      onContextMenu={e => {
                        e.preventDefault();
                        e.stopPropagation();
                        setContextMenu({
                          kind: 'chat',
                          x: Math.min(e.clientX, window.innerWidth - 220),
                          y: Math.min(e.clientY, window.innerHeight - 280),
                          chat,
                        });
                      }}
                      className={cn(
                        'group relative flex items-start justify-between px-2.5 py-2 rounded-lg text-start transition-all cursor-pointer',
                        isActive
                          ? 'bg-[var(--ac-bg-elevated)] border border-[rgba(241,200,106,0.3)] text-[var(--ac-text)] font-semibold shadow-sm'
                          : 'border border-transparent text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] hover:text-[var(--ac-text)]'
                      )}
                    >
                      <div className="flex items-start gap-2 min-w-0 flex-1">
                        <Clock size={12} className="text-[var(--ac-text-dim)] mt-0.5 shrink-0" />
                        <div className="min-w-0 flex-1">
                          <button type="button" aria-current={isActive ? 'true' : undefined}
                            className="block w-full text-start text-xs truncate"
                            onClick={event => { event.stopPropagation(); onSelectChat(chat.id); }}>
                            {chat.title}
                          </button>
                          <div className="text-[11px] text-[var(--ac-text-dim)] truncate mt-0.5">
                            {chat.preview}
                          </div>
                        </div>
                      </div>
                      <button
                        onClick={e => {
                          e.stopPropagation();
                          onDeleteChat(chat.id);
                        }}
                        className="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 p-1 rounded text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] cursor-pointer shrink-0"
                        title={isAr ? 'حذف المحادثة' : 'Delete Chat'}
                        aria-label={isAr ? `حذف ${chat.title}` : `Delete ${chat.title}`}
                      >
                        <Trash2 size={11} aria-hidden="true" />
                      </button>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {filtered.length === 0 && workspaceGroups.length === 0 && (
          <div className="px-4 py-8 text-center text-xs text-[var(--ac-text-dim)]">
            {query.trim() || filter !== 'all'
              ? (isAr ? 'لا توجد محادثات مطابقة لهذه المرشحات.' : 'No chats match these filters.')
              : (isAr ? 'افتح مجلد مشروع من الأعلى لبدء العمل.' : 'Open a project folder above to start.')}
          </div>
        )}
      </div>

      {/* Right-Click Context Menu for Workspaces & Chats */}
      {contextMenu && (
        <div
          ref={contextMenuRef}
          role="menu"
          aria-label={isAr ? 'إجراءات' : 'Actions'}
          onMouseDown={e => e.stopPropagation()}
          className="fixed z-50 w-52 max-w-[calc(100vw-1rem)] max-h-[calc(100dvh-1rem)] overflow-y-auto rounded-xl border p-1.5 shadow-2xl text-xs"
          style={{
            left: contextMenu.x,
            top: contextMenu.y,
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
            boxShadow: '0 18px 40px rgba(0,0,0,0.65)',
          }}
        >
          {contextMenu.kind === 'workspace' && (() => {
            const wsPath = contextMenu.wsPath;
            const wsKey = normalizeWsKey(wsPath);
            const isPinned = pinnedKeySet.has(wsKey);
            return (
              <>
                <div className="px-2.5 py-1 text-[10px] font-mono text-[var(--ac-text-dim)] truncate border-b border-[var(--ac-border-subtle)] mb-1">
                  {getFolderName(wsPath)}
                </div>
                <button
                  type="button"
                  onClick={() => {
                    onNewChat(wsPath);
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                >
                  <MessageSquarePlus size={13} className="text-[var(--ac-gold)] shrink-0" />
                  <span>{isAr ? 'محادثة جديدة هنا' : 'New Chat Here'}</span>
                </button>
                {(onSelectWorkspace || onSwitchWorkspace) && wsKey !== activeWsKey && (
                  <button
                    type="button"
                    onClick={() => {
                      if (onSelectWorkspace) {
                        onSelectWorkspace(wsPath);
                      } else if (onSwitchWorkspace) {
                        onSwitchWorkspace(wsPath);
                      }
                      setContextMenu(null);
                    }}
                    className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <FolderSync size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                    <span>{isAr ? 'تفعيل مساحة العمل' : 'Select Workspace'}</span>
                  </button>
                )}
                {onPinWorkspace && (
                  <button
                    type="button"
                    onClick={() => {
                      onPinWorkspace(wsPath, !isPinned);
                      setContextMenu(null);
                    }}
                    className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    {isPinned ? <PinOff size={13} className="text-[var(--ac-text-muted)] shrink-0" /> : <Pin size={13} className="text-[var(--ac-gold)] shrink-0" />}
                    <span>{isPinned ? (isAr ? 'إلغاء التثبيت' : 'Unpin Workspace') : (isAr ? 'تثبيت بالأعلى' : 'Pin Workspace')}</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    bridge.revealPath(wsPath).catch(() => {});
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                >
                  <ExternalLink size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                  <span>{isAr ? 'فتح في مستكشف الملفات' : 'Open in Explorer'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    copyTextToClipboard(wsPath);
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                >
                  <Copy size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                  <span>{isAr ? 'نسخ مسار المجلد' : 'Copy Folder Path'}</span>
                </button>
                {onRemoveWorkspace && (
                  <>
                    <div className="my-1 border-t border-[var(--ac-border)]" />
                    <button
                      type="button"
                      onClick={() => {
                        onRemoveWorkspace(wsPath);
                        setContextMenu(null);
                      }}
                      className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-danger)] hover:bg-rose-500/15 cursor-pointer"
                    >
                      <FolderMinus size={13} className="shrink-0" />
                      <span>{isAr ? 'إزالة من القائمة' : 'Remove from List'}</span>
                    </button>
                  </>
                )}
              </>
            );
          })()}

          {contextMenu.kind === 'chat' && (() => {
            const chat = contextMenu.chat;
            return (
              <>
                <div className="px-2.5 py-1 text-[10px] font-medium text-[var(--ac-text-muted)] truncate border-b border-[var(--ac-border-subtle)] mb-1">
                  {chat.title}
                </div>
                <button
                  type="button"
                  onClick={() => {
                    onSelectChat(chat.id);
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                >
                  <FolderOpen size={13} className="text-[var(--ac-gold)] shrink-0" />
                  <span>{isAr ? 'فتح المحادثة' : 'Open Chat'}</span>
                </button>
                {onRenameChat && (
                  <button
                    type="button"
                    onClick={() => {
                      setRenameDraft(chat.title);
                      setRenamingChatId(chat.id);
                      setContextMenu(null);
                    }}
                    className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <Edit2 size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                    <span>{isAr ? 'إعادة التسمية' : 'Rename Chat'}</span>
                  </button>
                )}
                {onPinChat && (
                  <button
                    type="button"
                    onClick={() => {
                      onPinChat(chat.id, !chat.pinned);
                      setContextMenu(null);
                    }}
                    className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    {chat.pinned ? <PinOff size={13} className="text-[var(--ac-text-muted)] shrink-0" /> : <Pin size={13} className="text-[var(--ac-gold)] shrink-0" />}
                    <span>{chat.pinned ? (isAr ? 'إلغاء تثبيت المحادثة' : 'Unpin Chat') : (isAr ? 'تثبيت بالأعلى' : 'Pin Chat')}</span>
                  </button>
                )}
                {onBookmarkChat && (
                  <button
                    type="button"
                    onClick={() => {
                      onBookmarkChat(chat.id, !chat.saved);
                      setContextMenu(null);
                    }}
                    className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <Star size={13} className={cn(chat.saved ? 'text-[var(--ac-warning)] fill-amber-400' : 'text-[var(--ac-text-muted)]', 'shrink-0')} />
                    <span>{chat.saved ? (isAr ? 'إزالة من المفضلة' : 'Remove from Favorites') : (isAr ? 'إضافة للمفضلة' : 'Add to Favorites')}</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    copyTextToClipboard(chat.title);
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                >
                  <Copy size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                  <span>{isAr ? 'نسخ العنوان' : 'Copy Title'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    copyTextToClipboard(chat.id);
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                >
                  <FileDown size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                  <span>{isAr ? 'نسخ معرف الجلسة' : 'Copy Session ID'}</span>
                </button>
                {chat.workingDir && (
                  <button
                    type="button"
                    onClick={() => {
                      bridge.revealPath(chat.workingDir!).catch(() => {});
                      setContextMenu(null);
                    }}
                    className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] cursor-pointer"
                  >
                    <ExternalLink size={13} className="text-[var(--ac-text-muted)] shrink-0" />
                    <span>{isAr ? 'فتح مجلد المشروع' : 'Open Workspace Folder'}</span>
                  </button>
                )}
                <div className="my-1 border-t border-[var(--ac-border)]" />
                <button
                  type="button"
                  onClick={() => {
                    onDeleteChat(chat.id);
                    setContextMenu(null);
                  }}
                  className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start text-[var(--ac-danger)] hover:bg-rose-500/15 cursor-pointer"
                >
                  <Trash2 size={13} className="shrink-0" />
                  <span>{isAr ? 'حذف المحادثة نهائياً' : 'Delete Chat'}</span>
                </button>
              </>
            );
          })()}
        </div>
      )}
    </aside>
  );
}
