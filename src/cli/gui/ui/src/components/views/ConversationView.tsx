import React, { useEffect, useLayoutEffect, useRef, useState, useCallback, useMemo } from 'react';
import {
  Copy,
  Check,
  Search,
  ChevronUp,
  ChevronDown,
  X,
  Star,
  Edit2,
  Sparkles,
  Brain,
  ChevronRight,
  RotateCcw,
  Minimize2,
  Plus,
  FileDown,
  AlertTriangle,
  FolderOpen,
  FolderGit2,
  Cpu,
  Code2,
  Bug,
  ListChecks,
  Wrench,
  SlidersHorizontal,
  ArrowUpRight,
  Loader2,
  Clock,
  XCircle,
  FileText,
  Image as ImageIcon,
  Play,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { cn, formatTime, copyTextToClipboard } from '../../utils/helpers';
import { copySessionMarkdown } from '../../utils/sessionExport';
import { bridge, type ChatMessage, type ModelInfo } from '../../services/bridge';
import { HtmlPreview, WorkspaceMedia, isMediaFile } from '../workbench/WorkspacePreview';
import { BrandMark } from '../layout/BrandMark';
import { parseMarkdownParts, sanitizeMarkdown } from '../../utils/markdown';
import { textDirection } from '../../utils/textDirection';
import { isRunnableLang, commandToRun, formatRunDuration, CODE_COLLAPSE_LINES, CODE_COLLAPSED_PREVIEW_LINES } from '../../utils/codeRun';
import { splitUserMessage, isLongMessage, type SentAttachment } from '../../utils/userMessage';
import { openExternalLink } from '../../utils/externalLinks';
import { usePopupMenu } from '../../utils/usePopupMenu';
import { useDelayedFlag } from '../../utils/useDelayedFlag';
import { ScrollFollower } from '../../utils/scrollFollow';
import { ToolCallsCard } from '../tools';

interface ConversationViewProps {
  messages: ChatMessage[];
  chatId?: string;
  /** Stable across a draft becoming a real session; changes only when a different chat is shown. */
  viewKey?: string;
  chatTitle?: string;
  isBookmarked?: boolean;
  isLoadingChat?: boolean;
  hasWorkspace?: boolean;
  activeWorkspacePath?: string;
  onOpenWorkspace: (path: string) => Promise<boolean>;
  onRenameChat?: (id: string, newTitle: string) => void;
  onBookmarkChat?: (id: string, saved: boolean) => void;
  onRunSessionCommand?: (command: '/rewind' | '/compact') => void;
  onNewChat?: () => void;
  sessionActionsDisabled?: boolean;
}

function dispatchPrefillPrompt(prompt: string, images?: string[]) {
  window.dispatchEvent(
    new CustomEvent('alphacode:prefill-prompt', {
      detail: { prompt, focus: true, images },
    })
  );
}

function dispatchOpenModelPicker() {
  window.dispatchEvent(new CustomEvent('alphacode:open-model-picker'));
}

export function ConversationView({
  messages,
  chatId,
  viewKey,
  chatTitle,
  isBookmarked = false,
  isLoadingChat = false,
  hasWorkspace,
  activeWorkspacePath,
  onOpenWorkspace,
  onRenameChat,
  onBookmarkChat,
  onRunSessionCommand,
  onNewChat,
  sessionActionsDisabled,
}: ConversationViewProps) {
  const { t, dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const { activeTab, openSettingsSection, setToolsCatalogOpen } = useApp();
  const transcriptRef = useRef<HTMLDivElement>(null);
  const follower = useRef(new ScrollFollower());
  const [showLatest, setShowLatest] = useState(false);

  const scrollToLatest = useCallback(() => {
    const transcript = transcriptRef.current;
    if (transcript) {
      // Record the target height before scrolling so the scroll events the
      // jump itself triggers cannot unpin the follow state (see
      // utils/scrollFollow.ts).
      follower.current.followLatest();
      follower.current.noteProgrammaticScroll(transcript.scrollHeight);
      transcript.scrollTop = transcript.scrollHeight;
    } else {
      follower.current.followLatest();
    }
    setShowLatest(false);
  }, []);
  const searchInputRef = useRef<HTMLInputElement>(null);

  // Live workspace, model & capabilities state for Welcome Screen
  const [pickingFolder, setPickingFolder] = useState(false);
  const [connection, setConnection] = useState(() => bridge.getStatus());
  const [workingDir, setWorkingDir] = useState<string>(() => bridge.getActiveWorkingDir() || '');
  const [modelInfo, setModelInfo] = useState<ModelInfo>(() => bridge.getModelInfo());
  useEffect(() => {
    const offStatus = bridge.onStatus(setConnection);
    const offDir = bridge.onWorkingDir(nextDir => setWorkingDir(nextDir || ''));
    const offModel = bridge.onModelInfo(info => setModelInfo(info));
    return () => {
      offStatus();
      offDir();
      offModel();
    };
  }, []);

  const handleOpenProjectFolder = useCallback(async () => {
    if (pickingFolder) return;
    setPickingFolder(true);
    try {
      const picked = await bridge.pickFolder();
      if (picked) await onOpenWorkspace(picked);
    } catch {
      openSettingsSection('workspace');
    } finally {
      setPickingFolder(false);
    }
  }, [onOpenWorkspace, openSettingsSection, pickingFolder]);

  // Search in conversation state
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const [currentMatchIndex, setCurrentMatchIndex] = useState(0);

  // Inline Title Rename State
  const [isEditingTitle, setIsEditingTitle] = useState(false);
  const [titleInput, setTitleInput] = useState('');
  const [copiedSession, setCopiedSession] = useState(false);
  const [copySessionError, setCopySessionError] = useState('');
  const [msgContextMenu, setMsgContextMenu] = useState<{
    x: number;
    y: number;
    messageText: string;
    selectedText: string;
  } | null>(null);
  const messageMenuRef = usePopupMenu(msgContextMenu, () => setMsgContextMenu(null));

  const showMessageMenu = useCallback((event: React.MouseEvent, text: string) => {
    event.preventDefault();
    setMsgContextMenu({
      x: Math.min(event.clientX, window.innerWidth - 220),
      y: Math.min(event.clientY, window.innerHeight - 170),
      messageText: text,
      selectedText: window.getSelection()?.toString().trim() || '',
    });
  }, []);
  const openProviderSettings = useCallback(() => {
    openSettingsSection('providers');
  }, [openSettingsSection]);
  const previousPrompts = useMemo(() => {
    let previous: ChatMessage | undefined;
    return messages.map(message => {
      const prompt = previous;
      if (message.role === 'user' && (message.content.trim() || message.images?.length)) previous = message;
      return prompt;
    });
  }, [messages]);

  const handleCopyMarkdown = useCallback(async () => {
    setCopiedSession(false);
    setCopySessionError('');
    const result = await copySessionMarkdown(async () => {
      const markdown = await bridge.copySession();
      return markdown || messages
        .map(m => `## ${m.role === 'user' ? 'You' : 'AlphaCode'}\n\n${m.content}`)
        .join('\n\n---\n\n');
    }, copyTextToClipboard);
    if (result === 'copied') {
      setCopiedSession(true);
      window.setTimeout(() => setCopiedSession(false), 2000);
      return;
    }
    setCopySessionError(result === 'empty'
      ? (isAr ? 'لا توجد رسائل لنسخها بعد.' : 'There are no messages to copy yet.')
      : result === 'clipboard-failed'
        ? (isAr ? 'تعذر النسخ إلى الحافظة. تحقق من أذونات الحافظة ثم حاول مجددًا.' : 'Could not copy to the clipboard. Check clipboard permissions and try again.')
        : (isAr ? 'تعذر تصدير المحادثة. حاول النسخ مجددًا.' : 'Could not export the conversation. Try copying again.'));
  }, [messages, isAr]);

  // Switching chats (or a chat finishing its load) used to show the previous scroll position for a frame,
  // then jump to the bottom up to three times as off-screen messages measured themselves, with every
  // message fading in on its own. Now the transcript stays invisible while it settles (scroll set before
  // paint, then two frames for layout), and fades in once. Only messages that arrive after that animate.
  const settleKey = `${viewKey ?? chatId ?? ''}${isLoadingChat ? ':loading' : ''}`;
  const [settledKey, setSettledKey] = useState(settleKey);
  const switching = settledKey !== settleKey;
  const messagesRef = useRef(messages);
  messagesRef.current = messages;
  const knownMessageIds = useRef<Set<string>>(new Set(messages.map(message => message.id)));
  useLayoutEffect(() => {
    scrollToLatest();
    let second = 0;
    const first = window.requestAnimationFrame(() => {
      scrollToLatest();
      second = window.requestAnimationFrame(() => {
        scrollToLatest();
        knownMessageIds.current = new Set(messagesRef.current.map(message => message.id));
        setSettledKey(settleKey);
      });
    });
    return () => {
      window.cancelAnimationFrame(first);
      window.cancelAnimationFrame(second);
    };
  }, [settleKey, scrollToLatest]);
  // A load that finishes quickly never shows the skeleton at all.
  const showLoadingSkeleton = useDelayedFlag(isLoadingChat && messages.length === 0, 160);

  useEffect(() => {
    if (activeTab !== 'chat' || searchOpen || messages.length === 0) return;
    // A prompt the user just sent always re-pins the view to the bottom,
    // even if they had scrolled up to read history before sending.
    const last = messages[messages.length - 1];
    if (last?.role === 'user') follower.current.followLatest();
    if (!follower.current.isFollowing) return;
    // Scroll now, once after the next frame, and once after late layout
    // (markdown, images, tool cards) settles, so streamed growth cannot
    // strand the view above the newest message.
    scrollToLatest();
    const frame = window.requestAnimationFrame(() => {
      if (follower.current.isFollowing) scrollToLatest();
    });
    const timer = window.setTimeout(() => {
      if (follower.current.isFollowing) scrollToLatest();
    }, 90);
    return () => {
      window.cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [activeTab, messages, searchOpen, scrollToLatest]);

  // Compute matching messages
  const matchingMsgIds = useMemo(() => {
    if (!searchQuery.trim()) return [];
    const q = searchQuery.toLowerCase().trim();
    return messages
      .filter(m => m.content.toLowerCase().includes(q))
      .map(m => m.id);
  }, [messages, searchQuery]);

  // Reset or clamp match index when matches change
  useEffect(() => {
    if (matchingMsgIds.length > 0) {
      setCurrentMatchIndex(prev => (prev >= matchingMsgIds.length ? 0 : prev));
    } else {
      setCurrentMatchIndex(0);
    }
  }, [matchingMsgIds]);

  // Scroll to active matching message
  useEffect(() => {
    if (activeTab === 'chat' && searchOpen && currentMatchIndex < matchingMsgIds.length) {
      const activeId = matchingMsgIds[currentMatchIndex];
      const elem = document.getElementById(`msg-${activeId}`);
      if (elem) {
        const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        elem.scrollIntoView({ behavior: reducedMotion ? 'instant' : 'smooth', block: 'center' });
      }
    }
  }, [activeTab, searchOpen, matchingMsgIds, currentMatchIndex]);

  // Global Ctrl+F keyboard shortcut for search
  useEffect(() => {
    if (searchOpen && activeTab === 'chat') searchInputRef.current?.focus({ preventScroll: true });
  }, [searchOpen, activeTab]);

  useEffect(() => {
    if (activeTab !== 'chat') return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || transcriptRef.current?.closest('[inert]')) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setSearchOpen(true);
        searchInputRef.current?.focus({ preventScroll: true });
      } else if (e.key === 'Escape' && searchOpen) {
        setSearchOpen(false);
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [searchOpen, activeTab]);

  // Search navigation handlers
  const handleNextMatch = () => {
    if (matchingMsgIds.length === 0) return;
    setCurrentMatchIndex(prev => (prev + 1) % matchingMsgIds.length);
  };

  const handlePrevMatch = () => {
    if (matchingMsgIds.length === 0) return;
    setCurrentMatchIndex(prev => (prev - 1 + matchingMsgIds.length) % matchingMsgIds.length);
  };

  const handleSearchKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      if (e.shiftKey) {
        handlePrevMatch();
      } else {
        handleNextMatch();
      }
    } else if (e.key === 'Escape') {
      setSearchOpen(false);
    }
  };

  // Title rename handlers
  const startEditingTitle = () => {
    setTitleInput(chatTitle || '');
    setIsEditingTitle(true);
  };

  const handleSaveTitle = () => {
    const trimmed = titleInput.trim();
    if (trimmed && onRenameChat && chatId) {
      onRenameChat(chatId, trimmed);
    }
    setIsEditingTitle(false);
  };

  const handleTitleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      handleSaveTitle();
    } else if (e.key === 'Escape') {
      setIsEditingTitle(false);
    }
  };

  // Bookmark toggle handler
  const handleToggleBookmark = () => {
    if (onBookmarkChat && chatId) {
      onBookmarkChat(chatId, !isBookmarked);
    }
  };

  const effectiveWorkingDir = (activeWorkspacePath !== undefined ? activeWorkspacePath : workingDir).trim();
  const effectiveHasWorkspace = hasWorkspace ?? Boolean(effectiveWorkingDir);
  const workspaceName = effectiveWorkingDir
    ? effectiveWorkingDir.split(/[\\/]/).filter(Boolean).pop() || effectiveWorkingDir
    : '';

  const activeModelOption = modelInfo.modelOptions?.find(o => o.id === modelInfo.model);
  const displayModel = activeModelOption?.name || modelInfo.model;
  const displayProvider = modelInfo.provider || activeModelOption?.provider || '';
  const needsProvider = connection === 'connected' && modelInfo.catalogAvailable === true && !displayModel && !modelInfo.models.length;

  const starterActions = [
    {
      icon: Code2,
      title: isAr ? 'استكشف المشروع' : 'Explore the project',
      onClick: () => dispatchPrefillPrompt(
        isAr
          ? 'اشرح بنية هذا المشروع وحدد نقاط الدخول والملفات المهمة.'
          : 'Explain how this project is structured and point me to its entry points.',
      ),
    },
    {
      icon: Bug,
      title: isAr ? 'راجع تغييراتي' : 'Review my changes',
      onClick: () => dispatchPrefillPrompt(
        isAr
          ? 'راجع التغييرات غير المحفوظة في git وحدد أي أخطاء أو مشكلات محتملة.'
          : 'Review the uncommitted changes and point out bugs or risky spots.',
      ),
    },
    {
      icon: ListChecks,
      title: isAr ? 'خطّط لميزة' : 'Plan a feature',
      onClick: () => dispatchPrefillPrompt(
        isAr
          ? 'ساعدني في تخطيط ميزة جديدة: اسألني عما تحتاجه ثم اقترح خطوات التنفيذ.'
          : 'Help me plan a new feature: ask what you need to know, then propose the steps.',
      ),
    },
    {
      icon: Wrench,
      title: isAr ? 'تصفح الأدوات' : 'Browse tools',
      onClick: () => setToolsCatalogOpen(true),
    },
  ];

  return (
    <div className="flex flex-col flex-1 min-h-0 overflow-hidden relative" dir={dir}>
      {/* Top Header Strip: Bookmark, Title & Inline Rename, Search Trigger */}
      <div
        className="flex items-center justify-between gap-3 ps-3 pe-2 h-11 shrink-0 z-10 select-none"
        style={{ background: 'var(--ac-bg-surface)', borderBottom: '1px solid var(--ac-border-subtle)' }}
      >
        <div className="flex items-center gap-1 min-w-0 max-w-[70%]">
          {chatId && (
            <button
              type="button"
              onClick={handleToggleBookmark}
              className="ac-hbtn ac-hbtn--icon ac-hbtn--flag"
              style={isBookmarked ? { color: 'var(--ac-gold)' } : undefined}
              title={
                isBookmarked
                  ? isAr ? 'إلغاء الإشارة المرجعية' : 'Bookmarked (Click to remove)'
                  : isAr ? 'حفظ كإشارة مرجعية' : 'Bookmark conversation'
              }
              aria-label={isBookmarked ? (isAr ? 'إلغاء الإشارة المرجعية' : 'Remove bookmark') : (isAr ? 'حفظ كإشارة مرجعية' : 'Bookmark conversation')}
              aria-pressed={Boolean(isBookmarked)}
            >
              <Star size={15} aria-hidden="true" className={cn(isBookmarked && 'fill-current')} />
            </button>
          )}

          {isEditingTitle ? (
            <div className="flex items-center gap-1 min-w-0 flex-1">
              <input
                autoFocus
                type="text"
                aria-label={isAr ? 'عنوان المحادثة' : 'Conversation title'}
                value={titleInput}
                onChange={e => setTitleInput(e.target.value)}
                onKeyDown={handleTitleKeyDown}
                onBlur={handleSaveTitle}
                className="px-2 h-8 text-[13px] font-semibold rounded-lg bg-[var(--ac-bg-elevated)] text-[var(--ac-text)] outline-none ring-1 ring-[var(--ac-gold)] w-64 max-w-full"
                placeholder={isAr ? 'عنوان المحادثة…' : 'Conversation title…'}
              />
              <button
                type="button"
                onClick={handleSaveTitle}
                className="ac-hbtn ac-hbtn--icon"
                title={isAr ? 'حفظ' : 'Save title'}
                aria-label={isAr ? 'حفظ العنوان' : 'Save title'}
              >
                <Check size={15} aria-hidden="true" />
              </button>
              <button
                type="button"
                onClick={() => setIsEditingTitle(false)}
                className="ac-hbtn ac-hbtn--icon"
                title={isAr ? 'إلغاء' : 'Cancel'}
                aria-label={isAr ? 'إلغاء تعديل العنوان' : 'Cancel title edit'}
              >
                <X size={15} aria-hidden="true" />
              </button>
            </div>
          ) : (
            <button
              type="button"
              disabled={!chatId || !onRenameChat}
              className="ac-hbtn group min-w-0"
              onClick={startEditingTitle}
              title={isAr ? 'انقر لتعديل اسم المحادثة' : 'Click to rename conversation'}
            >
              <h2 dir="auto" className="text-[13px] font-semibold truncate text-[var(--ac-text)]">
                {chatTitle || t('appTitle')}
              </h2>
              <Edit2
                size={12}
                aria-hidden="true"
                className="opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 transition-opacity shrink-0 text-[var(--ac-text-dim)]"
              />
            </button>
          )}
        </div>

        {messages.length > 0 && (
          <div className="flex items-center gap-0.5 shrink-0">
            <span className="me-2 hidden sm:inline text-[11px] tabular-nums text-[var(--ac-text-dim)]">
              {messages.length} {isAr ? 'رسالة' : 'messages'}
            </span>

            <button
              type="button"
              onClick={handleCopyMarkdown}
              className="ac-hbtn ac-hbtn--icon"
              title={isAr ? 'نسخ المحادثة بصيغة Markdown (/copy)' : 'Copy conversation as Markdown (/copy)'}
              aria-label={isAr ? 'نسخ المحادثة' : 'Copy conversation'}
            >
              {copiedSession ? <Check size={15} aria-hidden="true" style={{ color: 'var(--ac-success)' }} /> : <FileDown size={15} aria-hidden="true" />}
            </button>

            {onRunSessionCommand && (
              <>
                <button
                  type="button"
                  onClick={() => onRunSessionCommand('/rewind')}
                  disabled={sessionActionsDisabled}
                  className="ac-hbtn ac-hbtn--icon"
                  title={isAr ? 'التراجع في المحادثة (/rewind)' : 'Rewind conversation (/rewind)'}
                  aria-label={isAr ? 'التراجع في المحادثة' : 'Rewind conversation'}
                >
                  <RotateCcw size={15} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  onClick={() => onRunSessionCommand('/compact')}
                  disabled={sessionActionsDisabled}
                  className="ac-hbtn ac-hbtn--icon"
                  title={isAr ? 'ضغط السياق (/compact)' : 'Compact context (/compact)'}
                  aria-label={isAr ? 'ضغط السياق' : 'Compact context'}
                >
                  <Minimize2 size={15} aria-hidden="true" />
                </button>
                {onNewChat && (
                  <button
                    type="button"
                    onClick={() => onNewChat()}
                    disabled={sessionActionsDisabled}
                    className="ac-hbtn ac-hbtn--icon"
                    title={isAr ? 'محادثة جديدة' : 'New chat'}
                    aria-label={isAr ? 'محادثة جديدة' : 'New chat'}
                  >
                    <Plus size={15} aria-hidden="true" />
                  </button>
                )}
              </>
            )}

            <button
              type="button"
              onClick={() => setSearchOpen(prev => !prev)}
              aria-pressed={searchOpen}
              className="ac-hbtn"
              title={isAr ? 'البحث داخل المحادثة (Ctrl+F)' : 'Find in conversation (Ctrl+F)'}
            >
              <Search size={15} aria-hidden="true" />
              <span className="hidden sm:inline">{isAr ? 'بحث' : 'Search'}</span>
              <span className="hidden md:inline text-[11px] text-[var(--ac-text-dim)]">Ctrl+F</span>
            </button>
          </div>
        )}
      </div>

      {/* Ctrl+F In-Conversation Search Bar */}
      {searchOpen && (
        <div
          className="border-b px-4 py-2 flex flex-wrap items-center justify-between gap-3 text-xs shadow-md z-20 fade-in select-none"
          style={{
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
          }}
        >
          <div className="flex items-center gap-2 min-w-0 basis-48 flex-1 max-w-md">
            <Search size={14} className="text-[var(--ac-gold)] shrink-0" />
            <input
              ref={searchInputRef}
              type="text"
              aria-label={isAr ? 'البحث داخل المحادثة' : 'Find in conversation'}
              value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)}
              onKeyDown={handleSearchKeyDown}
              placeholder={isAr ? 'ابحث في محتوى المحادثة… (Enter للتالي)' : 'Find in messages… (Enter for next)'}
              className="w-full bg-[var(--ac-bg-surface)] border border-[var(--ac-border)] rounded-md px-2.5 py-1 text-xs text-[var(--ac-text)] outline-none focus:border-[var(--ac-gold)]"
            />
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {/* Match Counter */}
            <span className="text-[11px] font-mono" style={{ color: 'var(--ac-text-muted)' }}>
              {searchQuery.trim() ? (
                matchingMsgIds.length > 0 ? (
                  <span>
                    <strong className="text-[var(--ac-gold)]">{currentMatchIndex + 1}</strong>
                    {' / '}
                    {matchingMsgIds.length}
                  </span>
                ) : (
                  <span style={{ color: 'var(--ac-danger)' }}>{isAr ? 'لا توجد نتائج' : 'No matches'}</span>
                )
              ) : (
                <span style={{ color: 'var(--ac-text-dim)' }}>{isAr ? 'اكتب للبحث' : 'Type to search'}</span>
              )}
            </span>

            {/* Prev / Next buttons */}
            <div
              className="flex items-center gap-0.5 rounded-md p-0.5 border"
              style={{ background: 'var(--ac-bg-surface)', borderColor: 'var(--ac-border)' }}
            >
              <button
                onClick={handlePrevMatch}
                disabled={matchingMsgIds.length === 0}
                className="p-1 rounded hover:bg-[var(--ac-control-hover)] disabled:opacity-30 cursor-pointer"
                style={{ color: 'var(--ac-text-muted)' }}
                title={isAr ? 'المطابقة السابقة (Shift+Enter)' : 'Previous match (Shift+Enter)'}
                aria-label={isAr ? 'المطابقة السابقة' : 'Previous match'}
              >
                <ChevronUp size={14} aria-hidden="true" />
              </button>
              <button
                onClick={handleNextMatch}
                disabled={matchingMsgIds.length === 0}
                className="p-1 rounded hover:bg-[var(--ac-control-hover)] disabled:opacity-30 cursor-pointer"
                style={{ color: 'var(--ac-text-muted)' }}
                title={isAr ? 'المطابقة التالية (Enter)' : 'Next match (Enter)'}
                aria-label={isAr ? 'المطابقة التالية' : 'Next match'}
              >
                <ChevronDown size={14} aria-hidden="true" />
              </button>
            </div>

            {/* Close button */}
            <button
              onClick={() => setSearchOpen(false)}
              className="p-1 rounded hover:bg-[var(--ac-control-hover)] cursor-pointer"
              style={{ color: 'var(--ac-text-muted)' }}
              title={isAr ? 'إغلاق البحث (Esc)' : 'Close search (Esc)'}
              aria-label={isAr ? 'إغلاق البحث' : 'Close search'}
            >
              <X size={15} aria-hidden="true" />
            </button>
          </div>
        </div>
      )}

      {copySessionError && (
        <div role="alert" className="shrink-0 px-4 py-2 text-sm text-[var(--ac-danger)]">
          {copySessionError}
        </div>
      )}

      {/* Messages Scroll Area */}
      <div
        ref={transcriptRef}
        onScroll={event => {
          if (activeTab !== 'chat') return;
          const { scrollHeight, scrollTop, clientHeight } = event.currentTarget;
          const following = follower.current.handleScroll({ scrollHeight, scrollTop, clientHeight });
          setShowLatest(!following);
        }}
        onLoadCapture={event => {
          // Media inside a message finishing loading grows the transcript
          // after the follow scroll; re-pin while following.
          if ((event.target as HTMLElement).tagName === 'IMG' && follower.current.isFollowing) {
            scrollToLatest();
          }
        }}
        data-switching={switching || undefined}
        className="ac-transcript flex-1 min-h-0 overflow-y-auto px-4 py-6 space-y-6"
        style={{ background: 'var(--ac-bg-canvas)' }}
      >
        {isLoadingChat && messages.length === 0 ? (
          !showLoadingSkeleton ? null : (
            <div
              className="mx-auto flex w-full max-w-[54rem] flex-col gap-8 py-6 fade-in"
              role="status"
              aria-live="polite"
            >
              <span className="sr-only">{isAr ? 'جاري تحميل المحادثة…' : 'Loading conversation…'}</span>
              <div className="flex justify-end" aria-hidden="true">
                <div className="ac-skeleton ac-skeleton--shimmer h-10 w-[34%] rounded-2xl" />
              </div>
              <div className="flex gap-3" aria-hidden="true">
                <div className="ac-skeleton size-7 shrink-0 rounded-full" />
                <div className="flex-1 space-y-2.5 pt-1">
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-1/4 rounded" />
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-full rounded" />
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-11/12 rounded" />
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-2/3 rounded" />
                </div>
              </div>
              <div className="flex justify-end" aria-hidden="true">
                <div className="ac-skeleton ac-skeleton--shimmer h-10 w-[22%] rounded-2xl" />
              </div>
              <div className="flex gap-3" aria-hidden="true">
                <div className="ac-skeleton size-7 shrink-0 rounded-full" />
                <div className="flex-1 space-y-2.5 pt-1">
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-1/4 rounded" />
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-5/6 rounded" />
                  <div className="ac-skeleton ac-skeleton--shimmer h-3 w-3/5 rounded" />
                </div>
              </div>
              {chatTitle && (
                <p className="text-center text-xs" style={{ color: 'var(--ac-text-dim)' }} dir="auto">
                  {chatTitle}
                </p>
              )}
            </div>
          )
        ) : messages.length === 0 && (
          <div className="ac-chat-welcome-frame">
            <div className="ac-chat-welcome">
              <div className="flex flex-col items-center gap-4 text-center">
                <BrandMark size={48} />
                <div className="min-w-0">
                  <h1 className="ac-chat-welcome-title">
                    {effectiveHasWorkspace ? (isAr ? 'محادثة جديدة' : 'Start a conversation') : (isAr ? 'افتح مساحة عمل' : 'Open a workspace')}
                  </h1>
                  <p className="text-sm text-[var(--ac-text-muted)]">
                    {effectiveHasWorkspace
                      ? isAr ? 'اسأل عن مشروعك أو صف التغيير الذي تريده.' : 'Ask about your project or describe a change you want to make.'
                      : isAr ? 'اختر مجلداً للعمل فيه.' : 'Choose a folder to start working.'}
                  </p>
                </div>
              </div>

              {/* Workspace & Active Model Pills */}
              <div className="flex flex-wrap items-center justify-center gap-2.5">
                {effectiveHasWorkspace && effectiveWorkingDir ? (
                  <button
                    type="button"
                    disabled={pickingFolder || connection !== 'connected'}
                    onClick={handleOpenProjectFolder}
                    title={effectiveWorkingDir}
                    className="flex items-center gap-2 px-3.5 py-2 rounded-xl text-xs font-medium border transition-all cursor-pointer hover:brightness-110"
                    style={{
                      background: 'var(--ac-bg-surface)',
                      borderColor: 'var(--ac-border)',
                      boxShadow: 'var(--ac-surface-sheen)',
                      color: 'var(--ac-text)',
                    }}
                  >
                    <FolderGit2 size={14} style={{ color: 'var(--ac-gold)' }} />
                    <span className="font-semibold">{workspaceName}</span>
                    <span
                      className="hidden sm:inline max-w-[200px] truncate font-mono text-[11px]"
                      style={{ color: 'var(--ac-text-dim)' }}
                    >
                      {effectiveWorkingDir}
                    </span>
                    <span
                      className="px-1.5 py-0.5 rounded text-[10px] font-semibold"
                      style={{ background: 'var(--ac-control)', color: 'var(--ac-text-muted)' }}
                    >
                      {isAr ? 'تغيير' : 'Switch'}
                    </span>
                  </button>
                ) : (
                  <button
                    type="button"
                    disabled={pickingFolder || connection !== 'connected'}
                    onClick={handleOpenProjectFolder}
                    className="flex items-center gap-2 px-3.5 py-2 rounded-xl text-xs font-semibold disabled:opacity-50 border transition-all cursor-pointer hover:brightness-110"
                    style={{
                      background: 'var(--ac-gold-soft)',
                      borderColor: 'var(--ac-border-glow)',
                      color: 'var(--ac-gold)',
                    }}
                  >
                    <FolderOpen size={14} />
                    <span>{pickingFolder ? (isAr ? 'جارٍ فتح منتقي المجلدات…' : 'Opening folder picker…') : (isAr ? 'فتح مجلد مشروع' : 'Open project folder')}</span>
                  </button>
                )}

                {!effectiveHasWorkspace && (
                  <button type="button" onClick={() => openSettingsSection('workspace')} className="rounded-lg px-3 py-2 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]">
                    {isAr ? 'أدخل مسار المجلد' : 'Enter folder path'}
                  </button>
                )}
                {effectiveHasWorkspace && (displayModel || needsProvider) && (
                <button
                  type="button"
                  onClick={needsProvider ? () => openSettingsSection('providers') : dispatchOpenModelPicker}
                  className="flex items-center gap-2 px-3.5 py-2 rounded-xl text-xs font-medium border transition-all cursor-pointer hover:brightness-110"
                  style={{
                    background: 'var(--ac-bg-surface)',
                    borderColor: 'var(--ac-border)',
                    boxShadow: 'var(--ac-surface-sheen)',
                    color: 'var(--ac-text)',
                  }}
                  title={isAr ? 'انقر لتغيير النموذج' : 'Click to switch model'}
                >
                  <Cpu size={14} style={{ color: 'var(--ac-gold)' }} />
                  <span className="font-semibold">{needsProvider ? (isAr ? 'ربط مزوّد' : 'Connect a provider') : displayModel}</span>
                  {displayProvider && (
                    <span
                      className="px-1.5 py-0.5 rounded text-[10px] font-medium"
                      style={{ background: 'var(--ac-control)', color: 'var(--ac-text-dim)' }}
                    >
                      {displayProvider}
                    </span>
                  )}
                </button>
                )}
              </div>

              {effectiveHasWorkspace && (
              <div className="grid w-full grid-cols-1 gap-2 pt-2 sm:grid-cols-2">
                {starterActions.map(({ icon: Icon, title, onClick }) => (
                  <button
                    key={title}
                    type="button"
                    onClick={onClick}
                    className="ac-starter group/starter flex items-center gap-3 rounded-xl border px-3.5 py-3 text-start text-sm"
                  >
                    <Icon size={16} className="shrink-0 text-[var(--ac-gold)]" aria-hidden="true" />
                    <span className="min-w-0 flex-1" dir="auto">{title}</span>
                    <ArrowUpRight size={13} className="shrink-0 opacity-0 transition-opacity group-hover/starter:opacity-60 rtl:-scale-x-100" aria-hidden="true" />
                  </button>
                ))}
              </div>
              )}
            </div>
          </div>
        )}

        {messages.map((msg, idx) => {
          return (
            <MessageBubble
              key={msg.id}
              message={msg}
              workingDir={effectiveWorkingDir}
              retryPrompt={previousPrompts[idx]}
              onOpenProviderSettings={openProviderSettings}
              highlightQuery={searchOpen ? searchQuery : undefined}
              isActiveMatch={
                searchOpen &&
                matchingMsgIds.length > 0 &&
                matchingMsgIds[currentMatchIndex] === msg.id
              }
              entering={!switching && !knownMessageIds.current.has(msg.id)}
              onContextMenu={showMessageMenu}
            />
          );
        })}

      </div>
      {showLatest && !searchOpen && messages.length > 0 && (
        <div className="absolute inset-x-0 bottom-3 flex justify-center pointer-events-none">
          <button
            type="button"
            onClick={scrollToLatest}
            className="pointer-events-auto flex items-center gap-1.5 rounded-md border border-[var(--ac-border-glow)] bg-[var(--ac-bg-elevated)] px-3 py-1.5 text-xs font-semibold text-[var(--ac-gold)] shadow-md hover:bg-[var(--ac-bg-surface)]"
          >
            <ChevronDown size={14} aria-hidden="true" />
            {isAr ? 'أحدث رسالة' : 'Jump to latest'}
          </button>
        </div>
      )}

      {msgContextMenu && (
        <div
          ref={messageMenuRef}
          role="menu"
          aria-label={isAr ? 'إجراءات الرسالة' : 'Message actions'}
          onMouseDown={e => e.stopPropagation()}
          className="fixed z-50 w-52 max-w-[calc(100vw-1rem)] max-h-[calc(100dvh-1rem)] overflow-y-auto rounded-xl border p-1.5 shadow-2xl text-xs"
          style={{
            left: msgContextMenu.x,
            top: msgContextMenu.y,
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
            boxShadow: '0 18px 40px var(--ac-shadow)',
          }}
        >
          {msgContextMenu.selectedText && (
            <button
              type="button"
              onClick={() => {
                copyTextToClipboard(msgContextMenu.selectedText);
                setMsgContextMenu(null);
              }}
              className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start hover:bg-[var(--ac-control-hover)] cursor-pointer"
              style={{ color: 'var(--ac-text)' }}
            >
              <Copy size={13} className="text-[var(--ac-gold)] shrink-0" />
              <span>{isAr ? 'نسخ النص المحدد' : 'Copy Selection'}</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => {
              copyTextToClipboard(msgContextMenu.messageText);
              setMsgContextMenu(null);
            }}
            className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start hover:bg-[var(--ac-control-hover)] cursor-pointer"
            style={{ color: 'var(--ac-text)' }}
          >
            <Copy size={13} style={{ color: 'var(--ac-text-muted)' }} className="shrink-0" />
            <span>{isAr ? 'نسخ الرسالة كاملة' : 'Copy Message'}</span>
          </button>
          <button
            type="button"
            onClick={() => {
              handleCopyMarkdown();
              setMsgContextMenu(null);
            }}
            className="w-full flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-start hover:bg-[var(--ac-control-hover)] cursor-pointer"
            style={{ color: 'var(--ac-text)' }}
          >
            <FileDown size={13} style={{ color: 'var(--ac-text-muted)' }} className="shrink-0" />
            <span>{isAr ? 'نسخ المحادثة (Markdown)' : 'Copy Chat Markdown'}</span>
          </button>
        </div>
      )}
    </div>
  );
}

function extractThinking(content: string, streaming = false) {
  const opening = /^\s*<(think|thinking|thought)>/i.exec(content);
  if (!opening) return { thinking: null, cleanContent: content, active: false };
  const remainder = content.slice(opening[0].length);
  const closing = '</' + opening[1].toLowerCase() + '>';
  const end = remainder.toLowerCase().indexOf(closing);
  if (end >= 0) {
    return { thinking: remainder.slice(0, end).trim(), cleanContent: remainder.slice(end + closing.length).trimStart(), active: false };
  }
  return streaming
    ? { thinking: remainder.trim(), cleanContent: '', active: true }
    : { thinking: null, cleanContent: content, active: false };
}

function ThinkingProcessCard({
  thinking,
  isThinking,
}: {
  thinking: string;
  isThinking?: boolean;
}) {
  const [collapsed, setCollapsed] = useState(true);
  const [copiedThinking, setCopiedThinking] = useState(false);
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const scrollRef = useRef<HTMLDivElement>(null);
  const thoughtLines = useMemo(() => thinking.split('\n').map(line => line.trim()).filter(Boolean), [thinking]);
  // While reasoning, the collapsed row shows the newest thought; afterwards, the first one.
  const preview = (isThinking ? thoughtLines[thoughtLines.length - 1] : thoughtLines[0]) ?? '';

  useEffect(() => {
    if (isThinking && !collapsed && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [thinking, isThinking, collapsed]);

  return (
    <div className="group/think w-full min-w-0 mb-1">
      <div className="flex min-w-0 items-center gap-1">
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => setCollapsed(v => !v)}
          className="flex min-w-0 max-w-full items-center gap-2 rounded-md px-1.5 py-1 text-start text-xs cursor-pointer hover:bg-[var(--ac-control)]"
          style={{ color: 'var(--ac-text-muted)' }}
        >
          {collapsed ? <ChevronRight size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
          <Brain size={13} className={cn('shrink-0', isThinking && 'animate-pulse')} style={{ color: isThinking ? 'var(--ac-gold)' : 'var(--ac-text-dim)' }} aria-hidden="true" />
          <span className="shrink-0 font-medium" style={{ color: isThinking ? 'var(--ac-gold)' : 'var(--ac-text-muted)' }}>
            {isThinking ? (isAr ? 'يفكّر…' : 'Thinking…') : (isAr ? 'التفكير' : 'Thought')}
          </span>
          {collapsed && preview && (
            <span dir="auto" className="min-w-0 max-w-[34rem] truncate" style={{ color: 'var(--ac-text-dim)' }}>
              {preview}
            </span>
          )}
        </button>
        <button
          type="button"
          onClick={async () => {
            if (await copyTextToClipboard(thinking)) {
              setCopiedThinking(true);
              window.setTimeout(() => setCopiedThinking(false), 1600);
            }
          }}
          className="shrink-0 rounded p-1 opacity-0 transition-opacity hover:bg-[var(--ac-control-hover)] focus-visible:opacity-100 group-hover/think:opacity-100 cursor-pointer"
          style={{ color: 'var(--ac-text-dim)' }}
          title={isAr ? 'نسخ التفكير' : 'Copy thinking'}
          aria-label={isAr ? 'نسخ التفكير' : 'Copy thinking'}
        >
          {copiedThinking ? <Check size={12} style={{ color: 'var(--ac-success)' }} /> : <Copy size={12} />}
        </button>
      </div>

      {!collapsed && (
        <div
          ref={scrollRef}
          dir="auto"
          className="ms-3 mt-1 max-h-72 overflow-y-auto border-s-2 ps-3 pe-1 py-1 text-[13px] whitespace-pre-wrap leading-relaxed select-text cursor-text"
          style={{ borderColor: 'var(--ac-border)', color: 'var(--ac-text-muted)' }}
        >
          {thinking}
        </div>
      )}
    </div>
  );
}

function ErrorAlertCard({
  rawContent,
  retryPrompt,
  onOpenProviderSettings,
}: {
  rawContent: string;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
}) {
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const [copiedError, setCopiedError] = useState(false);

  const cleanedMessage = rawContent.replace(/^⚠️\s*/, '').trim() || (isAr ? 'حدث خطأ غير متوقع.' : 'An unexpected error occurred.');

  return (
    <div
      className="w-full rounded-2xl border overflow-hidden shadow-md"
      style={{
        background: 'var(--ac-danger-bg)',
        borderColor: 'var(--ac-danger-border)',
        boxShadow: '0 6px 24px rgba(225, 29, 72, 0.12)',
      }}
    >
      <div
        className="flex items-center justify-between gap-2 px-3.5 py-2 border-b"
        style={{
          borderColor: 'var(--ac-danger-border)',
          background: 'rgba(225, 29, 72, 0.10)',
        }}
      >
        <div className="flex items-center gap-2 min-w-0">
          <AlertTriangle size={15} style={{ color: 'var(--ac-danger)' }} className="shrink-0" />
          <span className="text-xs font-bold tracking-tight" style={{ color: 'var(--ac-danger)' }}>
            {isAr ? 'تعذر إتمام الطلب' : 'Request Failed'}
          </span>
        </div>

        <button
          type="button"
          onClick={async () => {
            if (await copyTextToClipboard(cleanedMessage)) {
              setCopiedError(true);
              window.setTimeout(() => setCopiedError(false), 1600);
            }
          }}
          className="flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-medium hover:bg-[var(--ac-control-hover)] transition cursor-pointer"
          style={{ color: 'var(--ac-text-muted)' }}
          title={isAr ? 'نسخ تفاصيل الخطأ' : 'Copy error details'}
        >
          {copiedError ? <Check size={11} style={{ color: 'var(--ac-success)' }} /> : <Copy size={11} />}
          <span>{copiedError ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ' : 'Copy')}</span>
        </button>
      </div>

      <div
        dir="auto"
        className="px-3.5 py-3 text-sm leading-relaxed select-text cursor-text whitespace-pre-wrap break-words"
        style={{ color: 'var(--ac-text)' }}
      >
        {cleanedMessage}
      </div>

      <div
        className="flex flex-wrap items-center gap-2 px-3.5 py-2.5 border-t"
        style={{
          borderColor: 'var(--ac-danger-border)',
          background: 'var(--ac-bg-surface)',
        }}
      >
        {retryPrompt && (
          <button
            type="button"
            onClick={() => dispatchPrefillPrompt(retryPrompt.content, retryPrompt.images ?? [])}
            className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-semibold transition-all cursor-pointer hover:brightness-110"
            style={{
              background: 'var(--ac-gold)',
              color: 'var(--ac-gold-text)',
            }}
          >
            <RotateCcw size={12} />
            <span>{isAr ? 'إعادة تعبئة المحاولة' : 'Load Prompt to Retry'}</span>
          </button>
        )}

        <button
          type="button"
          onClick={dispatchOpenModelPicker}
          className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium border transition-all cursor-pointer hover:bg-[var(--ac-control-hover)]"
          style={{
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
            color: 'var(--ac-text)',
          }}
        >
          <Cpu size={12} style={{ color: 'var(--ac-gold)' }} />
          <span>{isAr ? 'تغيير النموذج' : 'Switch Model'}</span>
        </button>

        <button
          type="button"
          onClick={onOpenProviderSettings}
          className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium border transition-all cursor-pointer hover:bg-[var(--ac-control-hover)]"
          style={{
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
            color: 'var(--ac-text-muted)',
          }}
        >
          <SlidersHorizontal size={12} />
          <span>{isAr ? 'إعدادات المزود' : 'Provider Settings'}</span>
        </button>
      </div>
    </div>
  );
}

const MessageBubble = React.memo(function MessageBubble({
  message,
  workingDir,
  retryPrompt,
  onOpenProviderSettings,
  highlightQuery,
  isActiveMatch = false,
  entering = false,
  onContextMenu,
}: {
  message: ChatMessage;
  workingDir: string;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
  highlightQuery?: string;
  isActiveMatch?: boolean;
  /** A message that arrived after the chat settled: it eases in. Loaded history does not animate. */
  entering?: boolean;
  onContextMenu?: (e: React.MouseEvent, rawText: string) => void;
}) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const [copiedMsg, setCopiedMsg] = useState(false);
  const isUser = message.role === 'user';
  const extracted = isUser || message.thinking
    ? { thinking: null, cleanContent: message.content, active: false }
    : extractThinking(message.content, message.isStreaming);
  const structuredThinking = !isUser && message.thinking ? message.thinking : extracted.thinking;
  const cleanContent = extracted.cleanContent;
  const userParts = useMemo(() => (isUser ? splitUserMessage(cleanContent) : null), [isUser, cleanContent]);
  // What goes in the bubble: your words; files you attached are shown as chips instead of dumped inline.
  const bubbleText = userParts ? userParts.prose : cleanContent;
  const images = message.images ?? [];
  const isErrorBanner = !isUser && cleanContent.trim().startsWith('⚠️');

  if (
    !isUser &&
    !message.isStreaming &&
    !cleanContent.trim() &&
    !structuredThinking &&
    images.length === 0 &&
    !(message.toolCalls && message.toolCalls.length > 0)
  ) {
    return null;
  }

  return (
    <div
      id={`msg-${message.id}`}
      // An Arabic reply lays out right-to-left as a whole (avatar, name, tools), an English one left-to-right,
      // whatever the interface language is.
      dir={isUser ? undefined : (textDirection(cleanContent) ?? undefined)}
      onContextMenu={e => onContextMenu?.(e, cleanContent || message.content)}
      className={cn(
        'ac-message-slot group/msg flex gap-3 rounded-xl px-1 py-2 select-text',
        entering && 'ac-message-slot--enter',
        isUser ? 'flex-row-reverse' : 'flex-row',
        isActiveMatch && 'ring-2 ring-[var(--ac-gold)] bg-[var(--ac-gold-soft)]'
      )}
    >
      {/* Avatar: only the assistant has one; your own messages are identified by their alignment. */}
      {!isUser && (
        <div
          className="shrink-0 w-7 h-7 rounded-full flex items-center justify-center mt-0.5"
          style={
            isErrorBanner
              ? { background: 'var(--ac-danger-bg)', border: '1px solid var(--ac-danger-border)' }
              : { background: 'var(--ac-bg-elevated)', border: '1px solid var(--ac-border)' }
          }
        >
          {isErrorBanner ? <AlertTriangle size={14} style={{ color: 'var(--ac-danger)' }} /> : <BrandMark size={22} />}
        </div>
      )}

      {/* Content */}
      <div className={cn('flex min-w-0 flex-col gap-1.5', isUser ? 'max-w-[92%] sm:max-w-[80%] items-end' : 'max-w-full flex-1 items-start')}>
        {/* Header: the assistant is named; state badges show for either side. */}
        {(!isUser || message.isStreaming || message.delivery === 'queued' || message.delivery === 'discarded') && (
          <div className="flex min-h-5 items-center gap-2">
            {!isUser && (
              <span className="text-xs font-semibold" style={{ color: isErrorBanner ? 'var(--ac-danger)' : 'var(--ac-text-muted)' }}>
                {t('assistant')}
              </span>
            )}
            {message.isStreaming && (
              <span className="text-xs flex items-center gap-1 font-medium" style={{ color: 'var(--ac-gold)' }}>
                <Sparkles size={11} className="animate-spin" />
                {t('thinking')}
              </span>
            )}
            {isUser && message.delivery === 'queued' && (
              <span role="status" className="text-xs flex items-center gap-1 font-medium" style={{ color: 'var(--ac-gold)' }}>
                <Clock size={11} />
                {isAr ? 'في الانتظار' : 'Queued'}
              </span>
            )}
            {isUser && message.delivery === 'discarded' && (
              <span role="status" className="text-xs flex items-center gap-1 font-medium" style={{ color: 'var(--ac-text-dim)' }}>
                <XCircle size={11} />
                {isAr ? 'لم تُرسَل' : 'Not sent'}
              </span>
            )}
          </div>
        )}

        {/* Collapsible Thinking Process Card from structured live_thinking or <thinking> tags */}
        {structuredThinking && (
          <ThinkingProcessCard thinking={structuredThinking} isThinking={message.thinking ? Boolean(message.thinkingActive) : extracted.active} />
        )}

        {/* Bubble or Error Alert Card */}
        {isErrorBanner ? (
          <ErrorAlertCard
            rawContent={cleanContent}
            retryPrompt={retryPrompt}
            onOpenProviderSettings={onOpenProviderSettings}
          />
        ) : (
          (bubbleText.trim().length > 0 || (!isUser && message.isStreaming)) && (
            <div
              className={cn(
                'max-w-full text-sm leading-relaxed [overflow-wrap:anywhere] select-text cursor-text',
                isUser ? 'rounded-2xl rounded-ee-md px-4 py-2.5' : 'min-w-0 w-full py-0.5',
              )}
              style={
                isUser
                  ? {
                      background: 'var(--ac-bg-user-msg)',
                      border: '1px solid var(--ac-border)',
                      color: 'var(--ac-text)',
                      // A steer that has not reached the model yet reads
                      // as provisional (dashed, softened); one that never
                      // will is muted further. Both keep the user-bubble
                      // tokens — only the delivery state changes.
                      ...(message.delivery === 'queued'
                        ? { borderStyle: 'dashed' as const, opacity: 0.78 }
                        : message.delivery === 'discarded'
                          ? { borderStyle: 'dashed' as const, opacity: 0.55 }
                          : {}),
                    }
                  : { color: 'var(--ac-text)' }
              }
            >
              {bubbleText.trim().length > 0 ? (
                <>
                  <ClampedBody enabled={isUser && isLongMessage(bubbleText)} isAr={isAr}>
                    <MarkdownContent content={bubbleText} highlightQuery={highlightQuery} />
                  </ClampedBody>
                  {message.isStreaming && (
                    <span
                      aria-hidden="true"
                      className="inline-block w-2 h-4 ms-1 align-middle rounded-xs"
                      style={{ background: 'var(--ac-gold)', animation: 'copyPulse 0.7s ease infinite' }}
                    />
                  )}
                </>
              ) : (
                <div className="flex items-center gap-2.5 py-0.5 text-xs select-none" style={{ color: 'var(--ac-text-muted)' }}>
                  <span className="inline-flex items-center gap-1">
                    <span className="w-1.5 h-1.5 rounded-full bg-[var(--ac-gold)] ac-typing-dot" style={{ animationDelay: '0ms' }} />
                    <span className="w-1.5 h-1.5 rounded-full bg-[var(--ac-gold)] ac-typing-dot" style={{ animationDelay: '160ms' }} />
                    <span className="w-1.5 h-1.5 rounded-full bg-[var(--ac-gold)] ac-typing-dot" style={{ animationDelay: '320ms' }} />
                  </span>
                  <span>
                    {structuredThinking
                      ? isAr ? 'يفكر في الإجابة…' : 'Thinking…'
                      : isAr ? 'جاري التحضير والكتابة…' : 'AlphaCode is typing…'}
                  </span>
                </div>
              )}
            </div>
          )
        )}

        {userParts && userParts.files.length > 0 && <SentAttachments files={userParts.files} isAr={isAr} />}

        {/* Structured Generated Images / Side-Pane Visuals */}
        {images.length > 0 && (
          <div className="flex flex-wrap gap-2 mt-1">
            {images.map((src, idx) => /^data:image\/(png|jpeg|webp|gif|avif);base64,/i.test(src) ? (
              <img key={idx} src={src} alt={isAr ? `صورة ${idx + 1}` : `Image ${idx + 1}`} loading="lazy"
                className="w-auto max-h-80 max-w-full rounded-xl border border-[var(--ac-border)] object-contain" />
            ) : workingDir && isMediaFile(src) && !/^\w+:\/\//.test(src) ? (
              <div key={idx} className="w-full overflow-hidden rounded-xl border border-[var(--ac-border)]">
                <WorkspaceMedia path={src} workingDir={workingDir} />
              </div>
            ) : null)}
          </div>
        )}

        {/* Structured Tool calls */}
        {message.toolCalls && message.toolCalls.length > 0 && (
          <ToolCallsCard toolCalls={message.toolCalls} />
        )}
        {message.completed && <span className="sr-only" role="status">{isAr ? 'اكتمل الرد' : 'Response complete'}</span>}

        {/* Quiet actions: time and copy appear on hover or keyboard focus, never as permanent clutter. */}
        {!message.isStreaming && !isErrorBanner && (
          <div
            className={cn(
              'flex items-center gap-1 text-[11px] opacity-0 transition-opacity group-hover/msg:opacity-100 focus-within:opacity-100',
              isUser && 'flex-row-reverse',
            )}
            style={{ color: 'var(--ac-text-dim)' }}
          >
            <span className="px-1 tabular-nums">{formatTime(message.timestamp)}</span>
            {userParts && userParts.prose && message.delivery !== 'queued' && (
              <button
                type="button"
                onClick={() => dispatchPrefillPrompt(userParts.prose)}
                className="flex items-center gap-1 px-1.5 py-0.5 rounded hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition cursor-pointer"
                title={isAr ? 'انسخ إلى مربع الكتابة لتعديلها وإرسالها مجددًا' : 'Put it back in the composer to edit and send again'}
              >
                <Edit2 size={11} />
                <span>{isAr ? 'تعديل' : 'Edit'}</span>
              </button>
            )}
            {cleanContent.trim().length > 0 && (
              <button
                type="button"
                onClick={async () => {
                  if (await copyTextToClipboard(cleanContent)) {
                    setCopiedMsg(true);
                    window.setTimeout(() => setCopiedMsg(false), 1600);
                  }
                }}
                className="flex items-center gap-1 px-1.5 py-0.5 rounded hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition cursor-pointer"
                title={isAr ? 'نسخ الرد' : 'Copy message'}
              >
                {copiedMsg ? <Check size={11} style={{ color: 'var(--ac-success)' }} /> : <Copy size={11} />}
                <span>{copiedMsg ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ' : 'Copy')}</span>
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
});

/** A long message starts clamped, with a control to read the rest, so one big paste doesn't fill the screen. */
function ClampedBody({ enabled, isAr, children }: { enabled: boolean; isAr: boolean; children: React.ReactNode }) {
  const [expanded, setExpanded] = useState(false);
  if (!enabled) return <>{children}</>;
  return (
    <>
      <div className={cn(!expanded && 'max-h-60 overflow-hidden')}>{children}</div>
      <button
        type="button"
        onClick={() => setExpanded(v => !v)}
        aria-expanded={expanded}
        className="mt-2 flex items-center gap-1 text-[11px] font-medium cursor-pointer hover:text-[var(--ac-text)]"
        style={{ color: 'var(--ac-text-muted)' }}
      >
        {expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
        {expanded ? (isAr ? 'عرض أقل' : 'Show less') : (isAr ? 'عرض المزيد' : 'Show more')}
      </button>
    </>
  );
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** Files attached to a sent message, as compact chips; a text file opens to show what was sent. */
function SentAttachments({ files, isAr }: { files: SentAttachment[]; isAr: boolean }) {
  const [open, setOpen] = useState<number | null>(null);
  const opened = open !== null ? files[open] : null;
  return (
    <div className="flex w-full max-w-full flex-col items-end gap-1.5">
      <div className="flex flex-wrap justify-end gap-1.5">
        {files.map((file, index) => {
          const inspectable = file.kind === 'text' && file.text !== undefined;
          const meta =
            file.kind === 'text'
              ? `${file.lines ?? 0} ${isAr ? 'سطر' : file.lines === 1 ? 'line' : 'lines'}`
              : file.kind === 'cad'
                ? (file.bytes ? formatBytes(file.bytes) : 'CAD')
                : (isAr ? 'صورة' : 'image');
          const Icon = file.kind === 'image' ? ImageIcon : FileText;
          return (
            <button
              key={`${file.name}-${index}`}
              type="button"
              disabled={!inspectable}
              aria-expanded={inspectable ? open === index : undefined}
              onClick={() => setOpen(prev => (prev === index ? null : index))}
              className="flex max-w-[16rem] items-center gap-2 rounded-lg border px-2.5 py-1.5 text-start text-xs enabled:cursor-pointer enabled:hover:bg-[var(--ac-control)]"
              style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-user-msg)', color: 'var(--ac-text)' }}
              title={file.name}
            >
              <Icon size={14} className="shrink-0" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true" />
              <span className="min-w-0 truncate font-medium" dir="auto">{file.name}</span>
              <span className="shrink-0 tabular-nums text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>{meta}</span>
            </button>
          );
        })}
      </div>
      {opened?.text !== undefined && (
        <pre
          dir="ltr"
          tabIndex={0}
          className="max-h-64 w-full overflow-auto rounded-lg border p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap select-text"
          style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-code)', color: 'var(--ac-text)', fontFamily: 'var(--ac-font-code)' }}
        >
          {opened.text}
        </pre>
      )}
    </div>
  );
}

function MarkdownContent({ content, highlightQuery }: { content: string; highlightQuery?: string }) {
  const parts = useMemo(() => parseMarkdownParts(content), [content]);
  return (
    <div className="ac-markdown min-w-0 w-full">
      {parts.map((part, index) => part.kind === 'code'
        ? <CodeBlock key={index} lang={part.language} code={part.code} />
        : <MarkdownHtml key={index} html={part.html} highlightQuery={highlightQuery} />)}
    </div>
  );
}

function MarkdownHtml({ html, highlightQuery }: { html: string; highlightQuery?: string }) {
  const safe = useMemo(() => sanitizeMarkdown(html, highlightQuery), [html, highlightQuery]);
  return (
    <div
      dir="auto"
      onClick={event => {
        const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
        if (!link || !event.currentTarget.contains(link)) return;
        event.preventDefault();
        const href = link.getAttribute('href') || '';
        if (href.startsWith('#workspace-file:')) {
          window.dispatchEvent(new CustomEvent('alphacode:open-workspace-file', {
            detail: { path: decodeURIComponent(href.slice('#workspace-file:'.length)) },
          }));
        } else openExternalLink(href);
      }}
      dangerouslySetInnerHTML={{ __html: safe }}
    />
  );
}

type RunState =
  | { phase: 'idle' }
  | { phase: 'running' }
  | { phase: 'done'; exitCode: number; stdout: string; stderr: string; durationMs: number; timedOut: boolean; truncated: boolean }
  | { phase: 'failed'; message: string };

function CodeBlock({ lang, code }: { lang: string; code: string }) {
  const { t, lang: appLang } = useTranslation();
  const isAr = appLang === 'ar';
  const [copiedCode, setCopiedCode] = useState<string | null>(null);
  const copied = copiedCode === code;
  const [copyFailed, setCopyFailed] = useState(false);
  const copyTimer = useRef<number | null>(null);
  useEffect(() => () => {
    if (copyTimer.current) window.clearTimeout(copyTimer.current);
  }, []);

  const copy = useCallback(async () => {
    const success = await copyTextToClipboard(code);
    setCopyFailed(!success);
    setCopiedCode(success ? code : null);
    if (copyTimer.current) window.clearTimeout(copyTimer.current);
    if (success) {
      copyTimer.current = window.setTimeout(() => setCopiedCode(null), 2000);
    }
  }, [code]);

  // The trailing newline of a fenced block isn't a line of its own.
  const body = code.replace(/\n+$/, '');
  const lineCount = body === '' ? 0 : body.split('\n').length;
  const [showHtml, setShowHtml] = useState(false);
  const canPreviewHtml = /^(html|htm)$/i.test(lang);
  const collapsible = lineCount > CODE_COLLAPSE_LINES;
  const [expanded, setExpanded] = useState(false);
  const shown = collapsible && !expanded ? body.split('\n').slice(0, CODE_COLLAPSED_PREVIEW_LINES).join('\n') : body;

  const runnable = isRunnableLang(lang);
  const command = useMemo(() => (runnable ? commandToRun(code) : ''), [runnable, code]);
  const [run, setRun] = useState<RunState>({ phase: 'idle' });
  const runCommand = useCallback(async () => {
    if (!command || run.phase === 'running') return;
    setRun({ phase: 'running' });
    try {
      const result = await bridge.shellExec(command, undefined, 60_000);
      setRun({
        phase: 'done',
        exitCode: result.exit_code,
        stdout: result.stdout ?? '',
        stderr: result.stderr ?? '',
        durationMs: result.duration_ms,
        timedOut: Boolean(result.timed_out),
        truncated: Boolean(result.truncated),
      });
    } catch (error) {
      setRun({ phase: 'failed', message: error instanceof Error ? error.message : String(error) });
    }
  }, [command, run.phase]);

  const headerButton = 'flex items-center gap-1.5 rounded-md px-2 py-1 text-xs transition-colors cursor-pointer text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] disabled:cursor-default disabled:opacity-60';
  const ranOk = run.phase === 'done' && run.exitCode === 0 && !run.timedOut;
  const output = run.phase === 'done' ? [run.stdout, run.stderr].filter(part => part.trim() !== '').join(run.stdout.trim() && run.stderr.trim() ? '\n' : '') : '';

  return (
    <div
      className="my-3 overflow-hidden rounded-xl text-xs"
      style={{ background: 'var(--ac-bg-code)', border: '1px solid var(--ac-border)' }}
      dir="ltr"
    >
      <div
        className="flex items-center justify-between gap-2 px-3 py-1"
        style={{ borderBottom: '1px solid var(--ac-border-subtle)', background: 'var(--ac-control)' }}
      >
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate font-mono text-[11px] font-medium uppercase tracking-wider" style={{ color: 'var(--ac-text-muted)' }}>
            {lang || 'code'}
          </span>
          {lineCount > 1 && (
            <span className="font-mono text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
              {lineCount} {isAr ? 'سطر' : 'lines'}
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-0.5">
          {runnable && command && (
            <button
              type="button"
              onClick={() => void runCommand()}
              disabled={run.phase === 'running'}
              title={isAr ? 'شغّل الأمر في مساحة العمل' : 'Run this command in the workspace'}
              className={headerButton}
              style={run.phase === 'running' ? undefined : { color: 'var(--ac-gold)' }}
            >
              {run.phase === 'running'
                ? <Loader2 size={12} className="animate-spin" aria-hidden="true" />
                : <Play size={12} aria-hidden="true" />}
              <span>{run.phase === 'running' ? (isAr ? 'يعمل…' : 'Running…') : run.phase === 'idle' ? (isAr ? 'تشغيل' : 'Run') : (isAr ? 'تشغيل مجددًا' : 'Run again')}</span>
            </button>
          )}
          {canPreviewHtml && (
            <button type="button" aria-pressed={showHtml} onClick={() => setShowHtml(value => !value)} className={headerButton}>
              {showHtml ? (isAr ? 'عرض المصدر' : 'Show source') : (isAr ? 'معاينة HTML' : 'Preview HTML')}
            </button>
          )}
          <button
            type="button"
            onClick={copy}
            className={headerButton}
            style={copied ? { color: 'var(--ac-success)' } : undefined}
          >
            {copied ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
            <span>{copied ? t('copied') : t('copyCode')}</span>
          </button>
        </div>
      </div>
      {copyFailed && <p role="status" className="px-3 py-2 text-xs text-[var(--ac-danger)]">{isAr ? 'تعذر النسخ. حدد الشيفرة وانسخها يدويًا.' : 'Could not copy. Select the code and copy it manually.'}</p>}
      {canPreviewHtml && showHtml ? <HtmlPreview source={code} title={isAr ? 'معاينة HTML' : 'HTML preview'} /> : (
        <>
          <pre
            dir="ltr"
            tabIndex={0}
            className="overflow-x-auto"
            style={{
              margin: 0,
              padding: '0.75rem 1rem',
              border: 0,
              borderRadius: 0,
              background: 'transparent',
              fontFamily: 'var(--ac-font-code)',
              fontSize: '0.8125rem',
              fontWeight: 400,
              color: 'var(--ac-text)',
              lineHeight: 1.6,
              tabSize: 2,
            }}
          >
            <code style={{ fontWeight: 400 }}>{shown}</code>
          </pre>
          {collapsible && (
            <button
              type="button"
              onClick={() => setExpanded(v => !v)}
              aria-expanded={expanded}
              className="flex w-full items-center justify-center gap-1 border-t py-1.5 text-[11px] cursor-pointer hover:bg-[var(--ac-control)]"
              style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)' }}
            >
              {expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
              {expanded
                ? (isAr ? 'عرض أقل' : 'Show less')
                : (isAr ? `عرض كل ${lineCount} سطر` : `Show all ${lineCount} lines`)}
            </button>
          )}
        </>
      )}
      {run.phase !== 'idle' && (
        <div role="status" aria-live="polite" className="border-t" style={{ borderColor: 'var(--ac-border-subtle)' }}>
          <div className="flex items-center gap-2 px-3 py-1.5 text-[11px]" style={{ color: 'var(--ac-text-muted)' }}>
            {run.phase === 'running' && (<><Loader2 size={12} className="animate-spin" aria-hidden="true" />{isAr ? 'يعمل…' : 'Running…'}</>)}
            {run.phase === 'failed' && (<><XCircle size={12} style={{ color: 'var(--ac-danger)' }} aria-hidden="true" /><span style={{ color: 'var(--ac-danger)' }}>{run.message}</span></>)}
            {run.phase === 'done' && (
              <>
                {ranOk
                  ? <Check size={12} style={{ color: 'var(--ac-success)' }} aria-hidden="true" />
                  : <XCircle size={12} style={{ color: 'var(--ac-danger)' }} aria-hidden="true" />}
                <span style={{ color: ranOk ? 'var(--ac-success)' : 'var(--ac-danger)' }}>
                  {run.timedOut ? (isAr ? 'انتهت المهلة' : 'Timed out') : ranOk ? (isAr ? 'تم' : 'Done') : `${isAr ? 'فشل' : 'Failed'} · exit ${run.exitCode}`}
                </span>
                <span className="font-mono" style={{ color: 'var(--ac-text-dim)' }}>{formatRunDuration(run.durationMs)}</span>
                {output === '' && ranOk && <span style={{ color: 'var(--ac-text-dim)' }}>{isAr ? 'بدون مخرجات' : 'no output'}</span>}
              </>
            )}
          </div>
          {run.phase === 'done' && output !== '' && (
            <pre
              dir="ltr"
              tabIndex={0}
              className="max-h-60 overflow-auto whitespace-pre-wrap select-text"
              style={{
                margin: 0,
                padding: '0.5rem 1rem 0.75rem',
                border: 0,
                borderRadius: 0,
                background: 'transparent',
                fontFamily: 'var(--ac-font-code)',
                fontSize: '0.75rem',
                color: 'var(--ac-text-muted)',
                lineHeight: 1.55,
              }}
            >
              {output}{run.truncated ? '\n…' : ''}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}
