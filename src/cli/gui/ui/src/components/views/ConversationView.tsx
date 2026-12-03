import React, { useEffect, useRef, useState, useCallback, useMemo } from 'react';
import {
  User,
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
  Wrench,
  SlidersHorizontal,
  ArrowUpRight,
  Loader2,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { cn, formatTime, copyTextToClipboard } from '../../utils/helpers';
import { copySessionMarkdown } from '../../utils/sessionExport';
import { bridge, type ChatMessage, type ModelInfo } from '../../services/bridge';
import { HtmlPreview, WorkspaceMedia, isMediaFile } from '../workbench/WorkspacePreview';
import { BrandMark } from '../layout/BrandMark';
import { ToolCallsCard } from '../tools';

interface ConversationViewProps {
  messages: ChatMessage[];
  chatId?: string;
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
  const followLatest = useRef(true);
  const [showLatest, setShowLatest] = useState(false);

  const scrollToLatest = useCallback(() => {
    const transcript = transcriptRef.current;
    if (transcript) transcript.scrollTop = transcript.scrollHeight;
    followLatest.current = true;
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

  useEffect(() => {
    if (!msgContextMenu) return;
    const close = () => setMsgContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') close();
    };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [msgContextMenu]);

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

  useEffect(() => {
    scrollToLatest();
  }, [chatId, scrollToLatest]);

  useEffect(() => {
    if (activeTab === 'chat' && !searchOpen && followLatest.current && messages.length > 0) {
      const frame = window.requestAnimationFrame(() => {
        if (followLatest.current) scrollToLatest();
      });
      return () => window.cancelAnimationFrame(frame);
    }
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
    if (activeTab !== 'chat') return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || transcriptRef.current?.closest('[inert]')) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setSearchOpen(prev => {
          if (!prev) {
            setTimeout(() => searchInputRef.current?.focus(), 50);
          }
          return true;
        });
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
      icon: Wrench,
      title: isAr ? 'تصفح الأدوات' : 'Browse tools',
      onClick: () => setToolsCatalogOpen(true),
    },
  ];

  return (
    <div className="flex flex-col flex-1 min-h-0 overflow-hidden relative" dir={dir}>
      {/* Top Header Strip: Bookmark, Title & Inline Rename, Search Trigger */}
      <div
        className="flex items-center justify-between px-4 py-2 border-b shrink-0 z-10 select-none"
        style={{
          background: 'var(--ac-bg-surface)',
          borderColor: 'var(--ac-border)',
          boxShadow: 'var(--ac-surface-sheen)',
        }}
      >
        {/* Left: Star Bookmark & Editable Title */}
        <div className="flex items-center gap-2 min-w-0 max-w-[70%]">
          {chatId && (
            <button
              onClick={handleToggleBookmark}
              className="p-1 rounded-md hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer shrink-0"
              style={{ color: isBookmarked ? 'var(--ac-gold)' : 'var(--ac-text-dim)' }}
              title={
                isBookmarked
                  ? isAr ? 'إلغاء الإشارة المرجعية' : 'Bookmarked (Click to remove)'
                  : isAr ? 'حفظ كإشارة مرجعية' : 'Bookmark conversation'
              }
              aria-label={isBookmarked ? (isAr ? 'إلغاء الإشارة المرجعية' : 'Remove bookmark') : (isAr ? 'حفظ كإشارة مرجعية' : 'Bookmark conversation')}
              aria-pressed={Boolean(isBookmarked)}
            >
              <Star
                size={15}
                className={cn(
                  'transition-all',
                  isBookmarked && 'fill-current scale-110 drop-shadow-[0_0_6px_rgba(245,196,81,0.45)]'
                )}
              />
            </button>
          )}

          {isEditingTitle ? (
            <div className="flex items-center gap-1.5 min-w-0 flex-1 animate-scaleIn">
              <input
                autoFocus
                type="text"
                aria-label={isAr ? 'عنوان المحادثة' : 'Conversation title'}
                value={titleInput}
                onChange={e => setTitleInput(e.target.value)}
                onKeyDown={handleTitleKeyDown}
                onBlur={handleSaveTitle}
                className="px-2 py-0.5 text-xs font-semibold rounded bg-[var(--ac-bg-elevated)] border border-[var(--ac-gold)] text-[var(--ac-text)] outline-none w-64 max-w-full"
                placeholder={isAr ? 'عنوان المحادثة…' : 'Conversation title…'}
              />
              <button
                onClick={handleSaveTitle}
                className="p-1 rounded bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:brightness-110 cursor-pointer"
                title={isAr ? 'حفظ' : 'Save title'}
                aria-label={isAr ? 'حفظ العنوان' : 'Save title'}
              >
                <Check size={12} aria-hidden="true" />
              </button>
              <button
                onClick={() => setIsEditingTitle(false)}
                className="p-1 rounded hover:bg-[var(--ac-control-hover)] cursor-pointer"
                style={{ color: 'var(--ac-text-muted)' }}
                title={isAr ? 'إلغاء' : 'Cancel'}
                aria-label={isAr ? 'إلغاء تعديل العنوان' : 'Cancel title edit'}
              >
                <X size={12} aria-hidden="true" />
              </button>
            </div>
          ) : (
            <button
              type="button"
              disabled={!chatId || !onRenameChat}
              className="flex items-center gap-1.5 min-w-0 group cursor-pointer disabled:cursor-default"
              onClick={startEditingTitle}
              title={isAr ? 'انقر لتعديل اسم المحادثة' : 'Click to rename conversation'}
            >
              <h2
                className="text-xs font-bold truncate group-hover:text-[var(--ac-gold)] transition-colors"
                style={{ color: 'var(--ac-text)' }}
              >
                {chatTitle || t('appTitle')}
              </h2>
              <Edit2
                size={11}
                className="opacity-0 group-hover:opacity-100 transition-opacity shrink-0"
                style={{ color: 'var(--ac-text-dim)' }}
              />
            </button>
          )}
        </div>

        {/* Transcript actions */}
        {messages.length > 0 && (
          <div className="flex items-center gap-1.5 shrink-0">
            <span
              className="text-[11px] font-mono px-2 py-0.5 rounded-full border"
              style={{
                background: 'var(--ac-control)',
                borderColor: 'var(--ac-border-subtle)',
                color: 'var(--ac-text-dim)',
              }}
            >
              {messages.length} {isAr ? 'رسالة' : 'messages'}
            </span>

            <button
              onClick={handleCopyMarkdown}
              className="flex items-center gap-1 px-2 py-1 rounded-lg text-[11px] font-medium hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] disabled:opacity-35 transition-colors cursor-pointer"
              style={{ color: 'var(--ac-text-muted)' }}
              title={isAr ? 'نسخ المحادثة بصيغة Markdown (/copy)' : 'Export & Copy Markdown (/copy)'}
            >
              {copiedSession ? <Check size={12} style={{ color: 'var(--ac-success)' }} /> : <FileDown size={12} />}
              <span className="hidden lg:inline">{copiedSession ? (isAr ? 'تم النسخ' : 'Copied') : '/copy'}</span>
            </button>

            {onRunSessionCommand && (
              <>
                <button
                  onClick={() => onRunSessionCommand('/rewind')}
                  disabled={sessionActionsDisabled}
                  className="flex items-center gap-1 px-2 py-1 rounded-lg text-[11px] font-medium hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] disabled:opacity-35 transition-colors cursor-pointer"
                  style={{ color: 'var(--ac-text-muted)' }}
                  title={isAr ? 'التراجع في المحادثة' : 'Rewind conversation'}
                >
                  <RotateCcw size={12} />
                  <span className="hidden xl:inline">/rewind</span>
                </button>
                <button
                  onClick={() => onRunSessionCommand('/compact')}
                  disabled={sessionActionsDisabled}
                  className="flex items-center gap-1 px-2 py-1 rounded-lg text-[11px] font-medium hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:opacity-35 transition-colors cursor-pointer"
                  style={{ color: 'var(--ac-text-muted)' }}
                  title={isAr ? 'ضغط السياق (/compact)' : 'Compact context (/compact)'}
                >
                  <Minimize2 size={12} />
                  <span className="hidden xl:inline">/compact</span>
                </button>
                {onNewChat && (
                  <button
                    type="button"
                    onClick={() => onNewChat()}
                    disabled={sessionActionsDisabled}
                    className="flex items-center gap-1 px-2 py-1 rounded-lg text-[11px] font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] disabled:opacity-35 transition-colors cursor-pointer"
                    title={isAr ? 'محادثة جديدة' : 'New chat'}
                  >
                    <Plus size={12} />
                    <span className="hidden xl:inline">{isAr ? 'محادثة جديدة' : 'New chat'}</span>
                  </button>
                )}
              </>
            )}

            <button
              onClick={() => {
                setSearchOpen(prev => {
                  if (!prev) {
                    setTimeout(() => searchInputRef.current?.focus(), 50);
                  }
                  return !prev;
                });
              }}
              className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium transition-all cursor-pointer border"
              style={
                searchOpen
                  ? {
                      background: 'var(--ac-gold-soft)',
                      color: 'var(--ac-gold)',
                      borderColor: 'var(--ac-border-glow)',
                    }
                  : {
                      background: 'transparent',
                      color: 'var(--ac-text-muted)',
                      borderColor: 'transparent',
                    }
              }
              title={isAr ? 'البحث داخل المحادثة (Ctrl+F)' : 'Find in conversation (Ctrl+F)'}
            >
              <Search size={13} />
              <span className="text-[11px] hidden sm:inline">
                {isAr ? 'بحث' : 'Search'}
              </span>
              <kbd
                className="hidden md:inline px-1 py-0.2 text-[9px] font-mono rounded border"
                style={{
                  background: 'var(--ac-bg-elevated)',
                  borderColor: 'var(--ac-border)',
                  color: 'var(--ac-text-dim)',
                }}
              >
                Ctrl+F
              </kbd>
            </button>
          </div>
        )}
      </div>

      {/* Ctrl+F In-Conversation Search Bar */}
      {searchOpen && (
        <div
          className="border-b px-4 py-2 flex items-center justify-between gap-3 text-xs shadow-md z-20 fade-in select-none"
          style={{
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
          }}
        >
          <div className="flex items-center gap-2 flex-1 max-w-md">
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
          const atLatest = scrollHeight - scrollTop - clientHeight < 48;
          followLatest.current = atLatest;
          setShowLatest(!atLatest);
        }}
        className="ac-transcript flex-1 min-h-0 overflow-y-auto px-4 py-6 space-y-6"
        style={{ background: 'var(--ac-bg-canvas)' }}
      >
        {isLoadingChat && messages.length === 0 ? (
          <div className="min-h-full flex items-center justify-center py-6">
            <div className="w-full max-w-2xl mx-auto flex flex-col gap-6 fade-in">
              {/* Loading Header */}
              <div className="flex flex-col items-center text-center gap-3">
                <div
                  className="relative w-14 h-14 rounded-2xl flex items-center justify-center"
                  style={{
                    background: 'var(--ac-gold-soft)',
                    border: '1px solid var(--ac-border-glow)',
                    boxShadow: '0 8px 28px rgba(245, 196, 81, 0.16)',
                  }}
                >
                  <Loader2 size={26} className="animate-spin" style={{ color: 'var(--ac-gold)' }} />
                </div>
                <div className="space-y-1">
                  <h2 className="text-base font-bold" style={{ color: 'var(--ac-text)' }}>
                    {isAr ? 'جاري تحميل المحادثة…' : 'Loading conversation messages…'}
                  </h2>
                  <p className="text-xs" style={{ color: 'var(--ac-text-muted)' }}>
                    {chatTitle || (isAr ? 'استرجاع سجل الرسائل والأدوات…' : 'Restoring session transcript…')}
                  </p>
                </div>
              </div>

              {/* Skeleton Message Bubbles */}
              <div className="space-y-4">
                <div className="flex justify-end gap-3 animate-pulse">
                  <div
                    className="w-[58%] rounded-2xl p-4 space-y-2 border"
                    style={{
                      background: 'var(--ac-bg-user-msg)',
                      borderColor: 'rgba(245, 196, 81, 0.18)',
                    }}
                  >
                    <div className="h-3 w-3/4 rounded bg-white/10" />
                    <div className="h-3 w-1/2 rounded bg-white/10" />
                  </div>
                  <div
                    className="w-7 h-7 rounded-full shrink-0"
                    style={{ background: 'var(--ac-gold-soft)', border: '1px solid var(--ac-border-glow)' }}
                  />
                </div>

                <div className="flex justify-start gap-3 animate-pulse">
                  <div
                    className="w-7 h-7 rounded-full shrink-0"
                    style={{ background: 'var(--ac-bg-elevated)', border: '1px solid var(--ac-border)' }}
                  />
                  <div
                    className="w-[72%] rounded-2xl p-4 space-y-2.5 border"
                    style={{
                      background: 'var(--ac-bg-surface)',
                      borderColor: 'var(--ac-border)',
                    }}
                  >
                    <div className="h-3 w-1/3 rounded bg-amber-400/15" />
                    <div className="h-3 w-full rounded bg-white/10" />
                    <div className="h-3 w-5/6 rounded bg-white/10" />
                    <div className="h-3 w-2/3 rounded bg-white/10" />
                  </div>
                </div>

                <div className="flex justify-end gap-3 animate-pulse">
                  <div
                    className="w-[44%] rounded-2xl p-3.5 space-y-2 border"
                    style={{
                      background: 'var(--ac-bg-user-msg)',
                      borderColor: 'rgba(245, 196, 81, 0.14)',
                    }}
                  >
                    <div className="h-3 w-4/5 rounded bg-white/10" />
                  </div>
                  <div
                    className="w-7 h-7 rounded-full shrink-0"
                    style={{ background: 'var(--ac-gold-soft)', border: '1px solid var(--ac-border-glow)' }}
                  />
                </div>
              </div>
            </div>
          </div>
        ) : messages.length === 0 && (
          <div className="ac-chat-welcome-frame">
            <div className="ac-chat-welcome">
              <div className="flex items-center gap-4">
                <BrandMark size={56} />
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
              <div className="flex flex-wrap items-center gap-2.5">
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
              <div className="flex flex-wrap gap-2 border-t border-[var(--ac-border)] pt-4">
                {starterActions.map(({ icon: Icon, title, onClick }) => (
                  <button
                    key={title}
                    type="button"
                    onClick={onClick}
                    className="flex items-center gap-2 rounded-md px-2.5 py-2 text-sm text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)]"
                  >
                    <Icon size={15} className="text-[var(--ac-gold)]" />
                    {title}
                    <ArrowUpRight size={13} aria-hidden="true" />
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
          onMouseDown={e => e.stopPropagation()}
          className="fixed z-50 w-52 rounded-xl border p-1.5 shadow-2xl text-xs"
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
  const lineCount = thinking.split('\n').filter(line => line.trim()).length;
  const { lang } = useTranslation();
  const isAr = lang === 'ar';
  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (isThinking && !collapsed && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [thinking, isThinking, collapsed]);

  return (
    <div
      className="w-full mb-2 rounded-xl border overflow-hidden shadow-sm"
      style={{
        background: 'var(--ac-bg-surface)',
        borderColor: 'var(--ac-border-glow)',
        boxShadow: 'var(--ac-surface-sheen)',
      }}
    >
      <div
        className="w-full flex items-center justify-between px-3 py-2 transition-colors text-xs font-semibold"
        style={{
          background: 'var(--ac-gold-soft)',
          color: 'var(--ac-gold)',
        }}
      >
        <button
          type="button"
          aria-expanded={!collapsed}
          onClick={() => setCollapsed(v => !v)}
          className="flex items-center gap-2 flex-1 text-start cursor-pointer"
        >
          {collapsed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
          <Brain size={14} className={cn(isThinking && 'animate-pulse')} style={{ color: 'var(--ac-gold)' }} />
          <span>{isAr ? 'عملية التفكير والتحليل' : 'Thinking Process'}</span>
        </button>
        <div className="flex items-center gap-2 text-[10px] font-mono shrink-0" style={{ color: 'var(--ac-text-dim)' }}>
          {isThinking ? (
            <span className="flex items-center gap-1" style={{ color: 'var(--ac-gold)' }}>
              <Sparkles size={11} className="animate-spin" />
              <span>{isAr ? 'جاري التحليل…' : 'Reasoning…'}</span>
            </span>
          ) : (
            <span
              className="px-1.5 py-0.2 rounded border"
              style={{
                background: 'var(--ac-bg-elevated)',
                borderColor: 'var(--ac-border)',
                color: 'var(--ac-text-muted)',
              }}
            >
              {lineCount} {isAr ? 'أسطر' : lineCount === 1 ? 'line' : 'lines'}
            </span>
          )}
          <button
            type="button"
            onClick={async e => {
              e.stopPropagation();
              if (await copyTextToClipboard(thinking)) {
                setCopiedThinking(true);
                window.setTimeout(() => setCopiedThinking(false), 1600);
              }
            }}
            className="p-1 rounded hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-gold)] cursor-pointer"
            style={{ color: 'var(--ac-text-muted)' }}
            title={isAr ? 'نسخ التفكير' : 'Copy thinking'}
            aria-label={isAr ? 'نسخ التفكير' : 'Copy thinking'}
          >
            {copiedThinking ? <Check size={11} style={{ color: 'var(--ac-success)' }} /> : <Copy size={11} />}
          </button>
        </div>
      </div>

      {!collapsed && (
        <div
          ref={scrollRef}
          className="p-3 font-mono text-xs whitespace-pre-wrap leading-relaxed border-t max-h-60 overflow-y-auto select-text cursor-text"
          style={{
            background: 'var(--ac-bg-code)',
            borderColor: 'var(--ac-border)',
            color: 'var(--ac-text-muted)',
          }}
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
  onContextMenu,
}: {
  message: ChatMessage;
  workingDir: string;
  retryPrompt?: ChatMessage;
  onOpenProviderSettings: () => void;
  highlightQuery?: string;
  isActiveMatch?: boolean;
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
      onContextMenu={e => onContextMenu?.(e, cleanContent || message.content)}
      className={cn(
        'ac-message-slot group/msg flex gap-3 rounded-xl p-1 select-text',
        isUser ? 'flex-row-reverse' : 'flex-row',
        isActiveMatch && 'ring-2 ring-[var(--ac-gold)] bg-[rgba(245,196,81,0.08)] shadow-lg'
      )}
    >
      {/* Avatar */}
      <div
        className="shrink-0 w-7 h-7 rounded-full flex items-center justify-center mt-0.5"
        style={
          isErrorBanner
            ? { background: 'var(--ac-danger-bg)', border: '1px solid var(--ac-danger-border)' }
            : isUser
              ? { background: 'var(--ac-gold-soft)', border: '1px solid var(--ac-border-glow)' }
              : { background: 'var(--ac-bg-elevated)', border: '1px solid var(--ac-border)' }
        }
      >
        {isErrorBanner ? (
          <AlertTriangle size={14} style={{ color: 'var(--ac-danger)' }} />
        ) : isUser ? (
          <User size={14} style={{ color: 'var(--ac-gold)' }} />
        ) : (
          <BrandMark size={22} />
        )}
      </div>

      {/* Content */}
      <div className={cn('flex min-w-0 max-w-[92%] sm:max-w-[82%] flex-col gap-1.5', isUser ? 'items-end' : 'items-start')}>
        {/* Header */}
        <div className="flex items-center gap-2">
          <span className="text-xs font-semibold" style={{ color: isErrorBanner ? 'var(--ac-danger)' : 'var(--ac-text-muted)' }}>
            {isUser ? t('you') : t('assistant')}
          </span>
          <span className="text-xs" style={{ color: 'var(--ac-text-dim)' }}>
            {formatTime(message.timestamp)}
          </span>
          {cleanContent.trim().length > 0 && !message.isStreaming && !isErrorBanner && (
            <button
              type="button"
              onClick={async () => {
                if (await copyTextToClipboard(cleanContent)) {
                  setCopiedMsg(true);
                  window.setTimeout(() => setCopiedMsg(false), 1600);
                }
              }}
              className="opacity-0 group-hover/msg:opacity-100 focus:opacity-100 flex items-center gap-1 px-1.5 py-0.5 rounded text-[11px] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition cursor-pointer"
              style={{ color: 'var(--ac-text-dim)' }}
              title={isAr ? 'نسخ الرد' : 'Copy message'}
            >
              {copiedMsg ? <Check size={11} style={{ color: 'var(--ac-success)' }} /> : <Copy size={11} />}
              <span>{copiedMsg ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ' : 'Copy')}</span>
            </button>
          )}
          {message.isStreaming && (
            <span className="text-xs flex items-center gap-1 font-medium" style={{ color: 'var(--ac-gold)' }}>
              <Sparkles size={11} className="animate-spin" />
              {t('thinking')}
            </span>
          )}
        </div>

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
          (cleanContent.trim().length > 0 || message.isStreaming) && (
            <div
              className="max-w-full rounded-2xl px-4 py-3 text-sm leading-relaxed [overflow-wrap:anywhere] select-text cursor-text"
              style={
                isUser
                  ? {
                      background: 'var(--ac-bg-user-msg)',
                      border: '1px solid rgba(245, 196, 81, 0.24)',
                      boxShadow: 'var(--ac-surface-sheen)',
                      color: 'var(--ac-text)',
                      borderTopRightRadius: '4px',
                    }
                  : {
                      background: 'var(--ac-bg-surface)',
                      border: '1px solid var(--ac-border)',
                      boxShadow: 'var(--ac-surface-sheen)',
                      color: 'var(--ac-text)',
                      borderTopLeftRadius: '4px',
                    }
              }
            >
              {cleanContent.trim().length > 0 ? (
                <>
                  <MarkdownContent content={cleanContent} highlightQuery={highlightQuery} />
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
          <ToolCallsCard
            toolCalls={message.toolCalls}
            defaultExpanded={Boolean(message.isStreaming) || message.toolCalls.some(tc => tc.status === 'running' || tc.status === 'error')}
          />
        )}
        {message.completed && (
          <div className="mt-2 text-xs text-[var(--ac-text-muted)]" role="status">
            {isAr ? 'اكتمل الرد' : 'Response complete'}
          </div>
        )}
      </div>
    </div>
  );
});

function MarkdownContent({
  content,
  highlightQuery,
}: {
  content: string;
  highlightQuery?: string;
}) {
  // Split by code blocks
  const parts = content.split(/(```[\s\S]*?```)/g);

  return (
    <div className="space-y-2">
      {parts.map((part, i) => {
        if (part.startsWith('```')) {
          const lines = part.slice(3, -3).split('\n');
          const lang = lines[0]?.trim() || 'code';
          const code = lines.slice(1).join('\n');
          return <CodeBlock key={i} lang={lang} code={code} />;
        }
        // Inline markdown: bold, italic, inline code, blockquote
        return <InlineMarkdown key={i} text={part} highlightQuery={highlightQuery} />;
      })}
    </div>
  );
}

function InlineMarkdown({
  text,
  highlightQuery,
}: {
  text: string;
  highlightQuery?: string;
}) {
  if (!text.trim()) return null;
  const lines = text.split('\n');
  return (
    <div className="space-y-1.5">
      {lines.map((line, i) => {
        const trimmed = line.trim();
        if (!trimmed) return <div key={i} className="h-1" />;

        if (/^(?:-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
          return (
            <hr
              key={i}
              className="my-2 border-0 border-t"
              style={{ borderColor: 'var(--ac-border)' }}
            />
          );
        }

        const headingMatch = line.match(/^\s*(#{1,4})\s+(.+?)\s*#*$/);
        if (headingMatch) {
          const level = headingMatch[1].length;
          const headingText = headingMatch[2];
          const sizeClass =
            level === 1
              ? 'text-base font-bold mt-2.5'
              : level === 2
                ? 'text-[15px] font-bold mt-2'
                : 'text-sm font-semibold mt-1.5';
          return (
            <div
              key={i}
              dir="auto"
              className={sizeClass}
              style={{ color: 'var(--ac-gold)' }}
            >
              <RichLine text={headingText} highlightQuery={highlightQuery} />
            </div>
          );
        }

        if (line.startsWith('> ')) {
          return (
            <div
              key={i}
              dir="auto"
              className="border-s-2 ps-3 italic"
              style={{ borderColor: 'var(--ac-gold)', color: 'var(--ac-text-muted)' }}
            >
              <RichLine text={line.slice(2)} highlightQuery={highlightQuery} />
            </div>
          );
        }

        const ulMatch = line.match(/^(\s*)[-*•]\s+(.+)$/);
        if (ulMatch) {
          const indent = Math.min(Math.floor(ulMatch[1].length / 2), 3);
          return (
            <div
              key={i}
              dir="auto"
              className="flex items-baseline gap-2"
              style={{ paddingInlineStart: `${indent * 12 + 4}px` }}
            >
              <span className="shrink-0 text-[var(--ac-gold)]">•</span>
              <span className="min-w-0 flex-1">
                <RichLine text={ulMatch[2]} highlightQuery={highlightQuery} />
              </span>
            </div>
          );
        }

        const olMatch = line.match(/^(\s*)(\d+[.)])\s+(.+)$/);
        if (olMatch) {
          const indent = Math.min(Math.floor(olMatch[1].length / 2), 3);
          return (
            <div
              key={i}
              dir="auto"
              className="flex items-baseline gap-2"
              style={{ paddingInlineStart: `${indent * 12 + 4}px` }}
            >
              <span className="shrink-0 font-mono text-xs text-[var(--ac-gold)]">{olMatch[2]}</span>
              <span className="min-w-0 flex-1">
                <RichLine text={olMatch[3]} highlightQuery={highlightQuery} />
              </span>
            </div>
          );
        }

        return (
          <div key={i} dir="auto">
            <RichLine text={line} highlightQuery={highlightQuery} />
          </div>
        );
      })}
    </div>
  );
}

function RichLine({
  text,
  highlightQuery,
}: {
  text: string;
  highlightQuery?: string;
}) {
  const parts = text.split(/(\*\*.*?\*\*|\*.*?\*|`.*?`)/g);
  return (
    <>
      {parts.map((p, i) => {
        if (p.startsWith('**') && p.endsWith('**'))
          return (
            <strong key={i} style={{ color: 'var(--ac-text)' }}>
              {highlightText(p.slice(2, -2), highlightQuery)}
            </strong>
          );
        if (p.startsWith('*') && p.endsWith('*'))
          return (
            <em key={i} style={{ color: 'var(--ac-text-muted)' }}>
              {highlightText(p.slice(1, -1), highlightQuery)}
            </em>
          );
        if (p.startsWith('`') && p.endsWith('`'))
          return (
            <code
              key={i}
              className="px-1.5 py-0.5 rounded text-xs"
              style={{
                background: 'var(--ac-bg-code)',
                color: 'var(--ac-gold)',
                fontFamily: 'var(--ac-font-code)',
              }}
            >
              {highlightText(p.slice(1, -1), highlightQuery)}
            </code>
          );
        return <span key={i}>{highlightText(p, highlightQuery)}</span>;
      })}
    </>
  );
}

function highlightText(content: string, query?: string): React.ReactNode {
  if (!query || !query.trim()) return content;
  const escaped = query.trim().replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const regex = new RegExp(`(${escaped})`, 'gi');
  const fragments = content.split(regex);
  if (fragments.length <= 1) return content;

  return fragments.map((part, idx) =>
    part.toLowerCase() === query.trim().toLowerCase() ? (
      <mark
        key={idx}
        className="rounded px-1 py-0.5 mx-0.5"
        style={{
          background: 'rgba(245, 196, 81, 0.36)',
          color: 'var(--ac-gold-bright)',
          borderBottom: '2px solid var(--ac-gold)',
          fontWeight: 600,
        }}
      >
        {part}
      </mark>
    ) : (
      part
    )
  );
}

function CodeBlock({ lang, code }: { lang: string; code: string }) {
  const { t, lang: appLang } = useTranslation();
  const isAr = appLang === 'ar';
  const [copied, setCopied] = useState(false);

  const copy = useCallback(async () => {
    if (await copyTextToClipboard(code)) {
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    }
  }, [code]);

  const lineCount = code.split('\n').length;
  const [showHtml, setShowHtml] = useState(false);
  const canPreviewHtml = /^(html|htm)$/i.test(lang);

  return (
    <div
      className="rounded-xl overflow-hidden text-xs my-2.5"
      style={{ background: 'var(--ac-bg-code)', border: '1px solid var(--ac-border)' }}
    >
      {/* Header bar */}
      <div
        className="flex items-center justify-between px-3 py-1.5"
        style={{ borderBottom: '1px solid var(--ac-border)', background: 'var(--ac-control)' }}
      >
        <div className="flex items-center gap-2">
          <span
            className="font-mono text-xs font-bold uppercase tracking-wider px-2 py-0.5 rounded border"
            style={{
              background: 'var(--ac-gold-soft)',
              borderColor: 'var(--ac-border-glow)',
              color: 'var(--ac-gold)',
            }}
          >
            {lang || 'CODE'}
          </span>
          <span className="text-[10px] font-mono" style={{ color: 'var(--ac-text-dim)' }}>
            {lineCount} {isAr ? 'سطر' : 'lines'}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1">
        {canPreviewHtml && (
          <button
            type="button"
            aria-pressed={showHtml}
            onClick={() => setShowHtml(value => !value)}
            className="rounded px-2 py-1 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
          >
            {showHtml ? (isAr ? 'عرض المصدر' : 'Show source') : (isAr ? 'معاينة HTML' : 'Preview HTML')}
          </button>
        )}
        <button
          onClick={copy}
          className="flex items-center gap-1 px-2.5 py-1 rounded text-xs transition-all cursor-pointer hover:bg-[var(--ac-control-hover)]"
          style={{
            color: copied ? 'var(--ac-success)' : 'var(--ac-text-dim)',
            background: copied ? 'rgba(92, 224, 168, 0.12)' : 'transparent',
          }}
        >
          {copied ? <Check size={12} style={{ color: 'var(--ac-success)' }} /> : <Copy size={12} />}
          <span>{copied ? t('copied') : t('copyCode')}</span>
        </button>
        </div>
      </div>
      {canPreviewHtml && showHtml ? <HtmlPreview source={code} title={isAr ? 'معاينة HTML' : 'HTML preview'} /> : (
      <pre dir="ltr" tabIndex={0}
        className="p-4 overflow-x-auto"
        style={{ fontFamily: 'var(--ac-font-code)', color: 'var(--ac-text)', lineHeight: 1.65 }}
      >
        <code>{code}</code>
      </pre>
      )}
    </div>
  );
}
