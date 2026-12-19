import React, { useState, useEffect, useMemo, useCallback, useRef } from 'react';
import {
  Folder,
  FolderOpen,
  FolderPlus,
  File,
  FilePlus,
  FileCode,
  FileText,
  FileJson,
  FileType,
  Search,
  RefreshCw,
  Copy,
  Check,
  ChevronRight,
  ChevronDown,
  X,
  Code,
  Sparkles,
  Save,
  Edit3,
  Eye,
  Trash2,
  Pencil,
  RotateCcw,
  AlertCircle,
} from 'lucide-react';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { useTranslation } from '../../i18n/useTranslation';
import { HtmlPreview, WorkspaceMedia, isHtmlFile, isMediaFile } from './WorkspacePreview';
import { bridge, type ConnectionStatus } from '../../services/bridge';

interface FileExplorerProps {
  className?: string;
  active: boolean;
  workingDir: string;
  connectionStatus: ConnectionStatus;
  openRequest?: { path: string };
  onDirtyChange: (dirty: boolean) => void;
  onAskAgent?: (filePath: string) => void;
}

interface TreeNode {
  name: string;
  path: string;
  isDir: boolean;
  children: Record<string, TreeNode>;
}

type ExplorerAction =
  | { type: 'create_file'; basePath: string }
  | { type: 'create_dir'; basePath: string }
  | { type: 'rename'; targetPath: string }
  | { type: 'delete'; targetPath: string };

export function FileExplorer({ className, active, workingDir, connectionStatus, openRequest, onDirtyChange, onAskAgent }: FileExplorerProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';

  const [files, setFiles] = useState<string[]>([]);
  const [loadingFiles, setLoadingFiles] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [originalContent, setOriginalContent] = useState<string | null>(null);
  const [editorContent, setEditorContent] = useState<string>('');
  const [isEditMode, setIsEditMode] = useState(false);
  const [loadingContent, setLoadingContent] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [saveFeedback, setSaveFeedback] = useState<{ type: 'ok' | 'err'; msg: string } | null>(null);
  const [collapsedDirs, setCollapsedDirs] = useState<Record<string, boolean>>({});
  const [copied, setCopied] = useState(false);
  const [folders, setFolders] = useState<string[]>([]);
  const [limited, setLimited] = useState(false);
  const [listError, setListError] = useState('');
  const [readError, setReadError] = useState('');
  const [showPreview, setShowPreview] = useState(false);
  const [renderHtml, setRenderHtml] = useState(true);
  const [wrapSource, setWrapSource] = useState(false);
  const mediaSelected = Boolean(selectedFile && isMediaFile(selectedFile));
  const htmlSelected = Boolean(selectedFile && isHtmlFile(selectedFile));
  const listRequest = useRef(0);
  const readRequest = useRef(0);
  const savePending = useRef(false);

  // Inline CRUD prompt bar state
  const [pendingAction, setPendingAction] = useState<ExplorerAction | null>(null);
  const [actionInput, setActionInput] = useState('');
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const actionPending = useRef(false);
  const actionInputRef = useRef<HTMLInputElement>(null);

  const isDirty = originalContent !== null && editorContent !== originalContent;
  const allowDiscard = () => !isDirty || window.confirm(
    isAr ? 'هل تريد تجاهل تعديلات الملف غير المحفوظة؟' : 'Discard your unsaved file edits?',
  );

  useEffect(() => {
    onDirtyChange(isDirty);
    if (!isDirty) return;
    const onBeforeUnload = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = '';
    };
    window.addEventListener('beforeunload', onBeforeUnload);
    return () => {
      onDirtyChange(false);
      window.removeEventListener('beforeunload', onBeforeUnload);
    };
  }, [isDirty, onDirtyChange]);

  const loadFiles = useCallback(async (refresh = false) => {
    if (!workingDir) return;
    const request = ++listRequest.current;
    setLoadingFiles(true);
    setListError('');
    try {
      const entries = await bridge.listWorkspaceEntries(workingDir, refresh);
      if (listRequest.current !== request) return;
      setFiles(entries.files);
      setFolders(entries.folders);
      setLimited(entries.limited);
    } catch (error) {
      if (listRequest.current === request) {
        setListError(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (listRequest.current === request) setLoadingFiles(false);
    }
  }, [workingDir]);

  useEffect(() => {
    if (active && connectionStatus === 'connected') void loadFiles();
    return () => { listRequest.current++; };
  }, [active, connectionStatus, loadFiles]);

  const handleSelectFile = useCallback(async (filePath: string, edit = false) => {
    const normalized = filePath.replace(/\\/g, '/');
    const request = ++readRequest.current;
    setSelectedFile(normalized);
    setShowPreview(true);
    const media = isMediaFile(normalized);
    setIsEditMode(edit && !media);
    setRenderHtml(true);
    setOriginalContent(null);
    setEditorContent('');
    setLoadingContent(!media);
    setReadError('');
    setSaveFeedback(null);
    if (media) return;
    try {
      const content = await bridge.readFile(normalized, workingDir);
      if (readRequest.current !== request) return;
      setOriginalContent(content);
      setEditorContent(content);
    } catch (error) {
      if (readRequest.current === request) setReadError(error instanceof Error ? error.message : String(error));
    } finally {
      if (readRequest.current === request) setLoadingContent(false);
    }
  }, [workingDir]);

  const openFile = (filePath: string) => {
    if (selectedFile === filePath && !readError) {
      setShowPreview(true);
    } else if (!isSaving && allowDiscard()) {
      void handleSelectFile(filePath);
    }
  };

  const handledOpenRequest = useRef<typeof openRequest>(undefined);
  useEffect(() => {
    if (!openRequest || openRequest === handledOpenRequest.current) return;
    handledOpenRequest.current = openRequest;
    openFile(openRequest.path);
  }, [openRequest]);

  const closeFile = () => {
    if (isSaving || !allowDiscard()) return;
    readRequest.current++;
    setSelectedFile(null);
    setOriginalContent(null);
    setEditorContent('');
    setIsEditMode(false);
    setShowPreview(false);
  };

  // Save handler (Ctrl+S or button)
  const handleSaveFile = useCallback(async () => {
    if (!selectedFile || savePending.current || originalContent === null || !isDirty) return;
    savePending.current = true;
    setIsSaving(true);
    setSaveFeedback(null);
    try {
      const withoutCrlf = editorContent.replace(/\r\n/g, '\n');
      const contentsToSave = originalContent.includes('\r\n') && !originalContent.replace(/\r\n/g, '').includes('\n')
        ? withoutCrlf.replace(/\n/g, '\r\n')
        : editorContent;
      await bridge.writeFile(selectedFile, contentsToSave, originalContent, workingDir);
      setOriginalContent(contentsToSave);
      setEditorContent(contentsToSave);
      setSaveFeedback({ type: 'ok', msg: isAr ? 'تم الحفظ' : 'Saved' });
      window.setTimeout(() => setSaveFeedback(null), 2200);
    } catch (err) {
      setSaveFeedback({
        type: 'err',
        msg: err instanceof Error ? err.message : String(err),
      });
    } finally {
      savePending.current = false;
      setIsSaving(false);
    }
  }, [selectedFile, editorContent, originalContent, isAr, isDirty, workingDir]);

  // Ctrl+S / Cmd+S shortcut while editing
  useEffect(() => {
    if (!active) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || document.querySelector('[aria-modal="true"]')) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        if (selectedFile && isEditMode) {
          e.preventDefault();
          handleSaveFile();
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [active, selectedFile, isEditMode, handleSaveFile]);

  const startAction = (action: ExplorerAction) => {
    if (actionPending.current || savePending.current) return;
    setActionError(null);
    setPendingAction(action);
    if (action.type === 'create_file') {
      setActionInput(action.basePath ? `${action.basePath}/` : '');
    } else if (action.type === 'create_dir') {
      setActionInput(action.basePath ? `${action.basePath}/` : '');
    } else if (action.type === 'rename') {
      setActionInput(action.targetPath);
    } else {
      setActionInput('');
    }
    window.setTimeout(() => actionInputRef.current?.focus(), 30);
  };

  const executePendingAction = async () => {
    if (!pendingAction || actionPending.current || savePending.current) return;
    if (pendingAction.type === 'create_file' && !allowDiscard()) return;
    if (pendingAction.type === 'delete' && (selectedFile === pendingAction.targetPath ||
        selectedFile?.startsWith(pendingAction.targetPath + '/')) && !allowDiscard()) return;
    setActionError(null);
    actionPending.current = true;
    setActionBusy(true);
    try {
      if (pendingAction.type === 'create_file') {
        const target = actionInput.trim();
        if (!target) throw new Error(isAr ? 'أدخل مسار الملف' : 'Enter a file path');
        await bridge.createFile(target, '');
        await loadFiles(true);
        setPendingAction(null);
        await handleSelectFile(target, true);
      } else if (pendingAction.type === 'create_dir') {
        const target = actionInput.trim();
        if (!target) throw new Error(isAr ? 'أدخل اسم المجلد' : 'Enter a folder path');
        await bridge.createDir(target);
        await loadFiles(true);
        setPendingAction(null);
      } else if (pendingAction.type === 'rename') {
        const nextPath = actionInput.trim();
        if (!nextPath || nextPath === pendingAction.targetPath) {
          setPendingAction(null);
          return;
        }
        await bridge.renamePath(pendingAction.targetPath, nextPath);
        if (selectedFile === pendingAction.targetPath || selectedFile?.startsWith(pendingAction.targetPath + '/')) {
          setSelectedFile(nextPath + selectedFile.slice(pendingAction.targetPath.length));
        }
        await loadFiles(true);
        setPendingAction(null);
      } else if (pendingAction.type === 'delete') {
        await bridge.deletePath(pendingAction.targetPath);
        if (selectedFile === pendingAction.targetPath || selectedFile?.startsWith(pendingAction.targetPath + '/')) {
          readRequest.current++;
          setSelectedFile(null);
          setOriginalContent(null);
          setEditorContent('');
          setShowPreview(false);
        }
        await loadFiles(true);
        setPendingAction(null);
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      actionPending.current = false;
      setActionBusy(false);
    }
  };

  const fileTree = useMemo(() => {
    const root: Record<string, TreeNode> = Object.create(null);
    const q = searchQuery.toLowerCase().trim();
    const append = (path: string, directory: boolean) => {
      if (q && !path.toLowerCase().includes(q)) return;
      const parts = path.replace(/\\/g, '/').split('/').filter(Boolean);
      let currentLevel = root;
      let currentPath = '';
      parts.forEach((part, index) => {
        currentPath = currentPath ? currentPath + '/' + part : part;
        currentLevel[part] ??= {
          name: part,
          path: currentPath,
          isDir: directory || index < parts.length - 1,
          children: Object.create(null),
        };
        currentLevel = currentLevel[part].children;
      });
    };
    folders.forEach(path => append(path, true));
    files.forEach(path => append(path, false));
    return root;
  }, [files, folders, searchQuery]);

  const lineNumbers = useMemo(() => {
    if (originalContent === null || isEditMode) return '';
    return Array.from({ length: editorContent.split('\n').length }, (_, index) => String(index + 1)).join('\n');
  }, [originalContent, editorContent, isEditMode]);

  const toggleDirCollapse = (dirPath: string) => {
    setCollapsedDirs(prev => ({
      ...prev,
      [dirPath]: !prev[dirPath],
    }));
  };

  const handleCopy = async () => {
    if (!editorContent) return;
    if (!await copyTextToClipboard(editorContent)) {
      setSaveFeedback({ type: 'err', msg: isAr ? 'تعذّر النسخ' : 'Could not copy the file content.' });
      return;
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 2000);
  };

  const handleAskAgent = () => {
    if (!selectedFile) return;
    if (onAskAgent) {
      onAskAgent(selectedFile);
    } else {
      bridge.sendMessage(`Please analyze the file \`@${selectedFile}\``, bridge.getModelInfo().model, 'medium');
    }
  };

  const folderTitle = workingDir
    ? workingDir.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || workingDir
    : isAr ? 'المشروع' : 'Workspace';

  return (
    <div
      className={cn(
        'ac-file-explorer flex h-full w-full overflow-hidden border border-[var(--ac-border)] bg-[var(--ac-bg-window)]',
        className,
      )}
      dir={dir}
      data-preview={showPreview && Boolean(selectedFile)}
    >
      {/* Left Column: Explorer Tree */}
      <div className="ac-file-tree flex flex-col border-e border-[var(--ac-border)] bg-[var(--ac-bg-sidebar)] shrink-0 select-none">
        {/* Explorer Header */}
        <div className="p-3 border-b border-[var(--ac-border)] flex items-center justify-between gap-1">
          <div className="flex items-center gap-2 min-w-0">
            <FolderOpen size={16} className="text-[var(--ac-gold)] shrink-0" />
            <span className="text-xs font-bold text-[var(--ac-text)] truncate uppercase tracking-wider">
              {folderTitle}
            </span>
          </div>

          <div className="flex items-center gap-0.5 shrink-0">
            <button
              disabled={!workingDir || connectionStatus !== 'connected'}
              onClick={() => startAction({ type: 'create_file', basePath: '' })}
              className="p-1.5 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
              title={isAr ? 'ملف جديد' : 'New File'}
              aria-label={isAr ? 'ملف جديد' : 'New File'}
            >
              <FilePlus size={14} aria-hidden="true" />
            </button>
            <button
              disabled={!workingDir || connectionStatus !== 'connected'}
              onClick={() => startAction({ type: 'create_dir', basePath: '' })}
              className="p-1.5 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
              title={isAr ? 'مجلد جديد' : 'New Folder'}
              aria-label={isAr ? 'مجلد جديد' : 'New Folder'}
            >
              <FolderPlus size={14} aria-hidden="true" />
            </button>
            <button
              onClick={() => loadFiles(true)}
              disabled={loadingFiles}
              className="p-1.5 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
              title={isAr ? 'تحديث قائمة الملفات' : 'Refresh file list'}
              aria-label={isAr ? 'تحديث قائمة الملفات' : 'Refresh file list'}
            >
              <RefreshCw size={13} aria-hidden="true" className={cn(loadingFiles && 'animate-spin text-[var(--ac-gold)]')} />
            </button>
          </div>
        </div>

        {/* Inline CRUD Action Bar */}
        {pendingAction && (
          <div className="p-2.5 border-b border-[var(--ac-border-glow)] bg-[var(--ac-bg-elevated)] space-y-2">
            <div className="flex items-center justify-between text-[11px] font-semibold text-[var(--ac-gold)]">
              <span>
                {pendingAction.type === 'create_file' && (isAr ? 'إنشاء ملف جديد' : 'New File Path')}
                {pendingAction.type === 'create_dir' && (isAr ? 'إنشاء مجلد جديد' : 'New Folder Path')}
                {pendingAction.type === 'rename' && (isAr ? 'إعادة تسمية / نقل' : 'Rename / Move Path')}
                {pendingAction.type === 'delete' && (isAr ? 'تأكيد الحذف' : 'Confirm Delete')}
              </span>
              <button
                type="button"
                disabled={actionBusy}
                onClick={() => setPendingAction(null)}
                aria-label={isAr ? 'إلغاء الإجراء' : 'Cancel action'}
                className="text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] cursor-pointer disabled:opacity-50"
              >
                <X size={13} aria-hidden="true" />
              </button>
            </div>

            {pendingAction.type === 'delete' ? (
              <div className="space-y-2">
                <p className="text-[11px] font-mono text-[var(--ac-danger)] break-all">
                  {pendingAction.targetPath}
                </p>
                <div className="flex justify-end gap-1.5">
                  <button
                    disabled={actionBusy}
                    onClick={() => setPendingAction(null)}
                    className="px-2.5 py-1 rounded-md text-[11px] text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
                  >
                    {isAr ? 'إلغاء' : 'Cancel'}
                  </button>
                  <button
                    onClick={executePendingAction}
                    disabled={actionBusy}
                    className="px-2.5 py-1 rounded-md text-[11px] font-bold bg-[var(--ac-danger-solid)] text-[var(--ac-on-danger)] hover:brightness-110 disabled:opacity-50"
                  >
                    {actionBusy ? (isAr ? 'جارٍ الحذف…' : 'Deleting…') : (isAr ? 'حذف' : 'Delete')}
                  </button>
                </div>
              </div>
            ) : (
              <div className="flex items-center gap-1.5">
                <input
                  ref={actionInputRef}
                  type="text"
                  aria-label={isAr ? 'مسار الملف أو المجلد' : 'File or folder path'}
                  value={actionInput}
                  readOnly={actionBusy}
                  dir="ltr"
                  spellCheck={false}
                  onChange={e => setActionInput(e.target.value)}
                  onKeyDown={e => {
                    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229 || actionPending.current) return;
                    if (e.key === 'Enter') executePendingAction();
                    if (e.key === 'Escape') setPendingAction(null);
                  }}
                  placeholder="src/example.ts"
                  className="min-w-0 flex-1 bg-[var(--ac-bg-canvas)] border border-[var(--ac-border)] rounded-md px-2 py-1 text-xs font-mono text-[var(--ac-text)] outline-none focus:border-[var(--ac-gold)]"
                />
                <button
                  onClick={executePendingAction}
                  disabled={actionBusy}
                  className="px-2.5 py-1 rounded-md text-[11px] font-bold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:brightness-110 disabled:opacity-50"
                >
                  {isAr ? 'تأكيد' : 'OK'}
                </button>
              </div>
            )}

            {actionError && (
              <div className="text-[11px] text-[var(--ac-danger)] flex items-center gap-1">
                <AlertCircle size={12} className="shrink-0" />
                <span className="truncate">{actionError}</span>
              </div>
            )}
          </div>
        )}

        {/* Search Bar */}
        <div className="p-2 border-b border-[var(--ac-border-subtle)]">
          <div className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] focus-within:border-[var(--ac-gold)] transition-colors">
            <Search size={13} className="text-[var(--ac-text-dim)] shrink-0" />
            <input
              type="text"
              aria-label={isAr ? 'تصفية الملفات' : 'Search files'}
              value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)}
              placeholder={isAr ? 'تصفية الملفات…' : 'Search files…'}
              className="w-full bg-transparent text-xs text-[var(--ac-text)] outline-none"
            />
            {searchQuery && (
              <button type="button" onClick={() => setSearchQuery('')} aria-label={isAr ? 'مسح تصفية الملفات' : 'Clear file search'} className="text-[var(--ac-text-dim)] hover:text-[var(--ac-text)]">
                <X size={12} aria-hidden="true" />
              </button>
            )}
          </div>
        </div>

        {/* Tree Items List */}
        <div className="flex-1 overflow-y-auto p-1.5 space-y-0.5 font-mono text-xs">
          {listError && <p role="alert" className="px-2 py-2 break-words text-[var(--ac-danger)]">{listError}</p>}
          {Object.keys(fileTree).length === 0 ? (
            <div className="ac-empty-state ac-empty-state--compact">
              {loadingFiles
                ? isAr ? 'جاري تحميل الملفات…' : 'Loading files…'
                : !workingDir ? (isAr ? 'افتح مجلدًا لعرض الملفّات' : 'Open a workspace to browse files')
                  : !listError && (isAr ? 'لا توجد ملفات مطابقة' : 'No matching files found')}
            </div>
          ) : (
            renderTree(
              fileTree,
              0,
              searchQuery.trim() ? {} : collapsedDirs,
              toggleDirCollapse,
              selectedFile,
              openFile,
              startAction,
              isAr,
            )
          )}
        </div>

        {/* Footer info */}
        <div className="p-2 border-t border-[var(--ac-border)] flex items-center justify-between text-[11px] text-[var(--ac-text-dim)] font-mono">
          <span>{files.length} {isAr ? 'ملف' : 'files'}{limited && (isAr ? ' · قائمة محدودة' : ' · listing limited')}</span>
          <kbd className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[10px]">
            Ctrl+P
          </kbd>
        </div>
      </div>

      {/* Right Column: Code Viewer & Editor */}
      <div className="ac-file-preview min-w-0 flex-1 flex flex-col bg-[var(--ac-bg-window)] overflow-hidden">
        {selectedFile ? (
          <>
            {/* File Editor Header */}
            <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 border-b border-[var(--ac-border)] bg-[var(--ac-bg-surface)] shrink-0">
              <div className="flex items-center gap-2 min-w-0">
                <button type="button" className="ac-file-back px-2 py-1 rounded-md hover:bg-[var(--ac-control-hover)]" onClick={() => setShowPreview(false)}>
                  {isAr ? 'الملفات' : 'File list'}
                </button>
                {getFileIcon(selectedFile)}
                <span className="text-xs font-semibold text-[var(--ac-text)] font-mono truncate" title={selectedFile}>
                  {selectedFile}
                </span>
                {isDirty && (
                  <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[var(--ac-warning-bg)] text-[var(--ac-warning)] border border-[var(--ac-warning-border)] text-[10px] font-mono font-bold">
                    • {isAr ? 'غير محفوظ' : 'Unsaved'}
                  </span>
                )}
                {saveFeedback && (
                  <span
                    className={cn(
                      'text-[10px] font-mono px-2 py-0.5 rounded border',
                      saveFeedback.type === 'ok'
                        ? 'bg-[var(--ac-success-bg)] text-[var(--ac-success)] border-[var(--ac-success-border)]'
                        : 'bg-[var(--ac-danger-bg)] text-[var(--ac-danger)] border-[var(--ac-danger-border)]',
                    )}
                  >
                    {saveFeedback.msg}
                  </span>
                )}

              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {!mediaSelected && (
                <div className="flex items-center bg-[var(--ac-bg-surface)] p-0.5 rounded-lg border border-[var(--ac-border)]">
                  <button
                    aria-pressed={!isEditMode}
                    onClick={() => setIsEditMode(false)}
                    className={cn(
                      'flex items-center gap-1 px-2 py-1 rounded-md text-[11px] font-medium transition-all cursor-pointer',
                      !isEditMode ? 'bg-[var(--ac-bg-elevated)] text-ac-gold' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                    )}
                  >
                    <Eye size={12} />
                    <span>{isAr ? 'عرض' : 'View'}</span>
                  </button>
                  <button
                    aria-pressed={isEditMode}
                    disabled={originalContent === null || isSaving}
                    onClick={() => setIsEditMode(true)}
                    className={cn(
                      'flex items-center gap-1 px-2 py-1 rounded-md text-[11px] font-medium transition-all cursor-pointer',
                      isEditMode ? 'bg-[var(--ac-bg-elevated)] text-ac-gold' : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
                    )}
                  >
                    <Edit3 size={12} />
                    <span>{isAr ? 'تحرير' : 'Edit'}</span>
                  </button>
                </div>

                )}
                {!isEditMode && htmlSelected && originalContent !== null && (
                  <button
                    type="button"
                    onClick={() => setRenderHtml(value => !value)}
                    className="rounded-md px-2 py-1 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
                  >
                    {renderHtml ? (isAr ? 'عرض المصدر' : 'Show source') : (isAr ? 'معاينة HTML' : 'Preview HTML')}
                  </button>
                )}
                {!isEditMode && !mediaSelected && !(htmlSelected && renderHtml) && originalContent !== null && (
                  <button
                    type="button"
                    aria-pressed={wrapSource}
                    onClick={() => setWrapSource(value => !value)}
                    className="rounded-md px-2 py-1 text-xs text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] aria-pressed:bg-[var(--ac-control)]"
                  >
                    {isAr ? 'التفاف السطور' : 'Wrap lines'}
                  </button>
                )}

                {/* Save & Revert when in Edit mode */}
                {isEditMode && (
                  <>
                    {isDirty && (
                      <button
                        onClick={() => originalContent !== null && setEditorContent(originalContent)}
                        className="flex items-center gap-1 px-2 py-1 rounded-lg text-xs text-[var(--ac-text)] bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] border border-[var(--ac-border)] cursor-pointer"
                        title={isAr ? 'تراجع عن التعديلات غير المحفوظة' : 'Revert unsaved edits'}
                      >
                        <RotateCcw size={12} />
                        <span>{isAr ? 'تراجع' : 'Revert'}</span>
                      </button>
                    )}
                    <button
                      onClick={handleSaveFile}
                      disabled={!isDirty || isSaving}
                      className="flex items-center gap-1 px-3 py-1 rounded-lg text-xs font-bold bg-[var(--ac-success)] hover:brightness-110 text-[var(--ac-gold-text)] disabled:opacity-40 transition-all cursor-pointer"
                      title={isAr ? 'حفظ الملف (Ctrl+S)' : 'Save file (Ctrl+S)'}
                    >
                      <Save size={12} />
                      <span>{isSaving ? (isAr ? 'حفظ…' : 'Saving…') : (isAr ? 'حفظ (Ctrl+S)' : 'Save')}</span>
                    </button>
                  </>
                )}

                {/* Ask Agent button */}
                <button
                  disabled={originalContent === null}
                  onClick={handleAskAgent}
                  className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-semibold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:brightness-110 shadow-sm transition-all cursor-pointer"
                  title={isAr ? 'استشر الوكيل حول هذا الملف' : 'Ask Agent about this file'}
                >
                  <Sparkles size={13} />
                  <span className="hidden sm:inline">{isAr ? 'سؤال الوكيل' : 'Ask Agent'}</span>
                </button>

                {/* Copy code button */}
                {!mediaSelected && (
                <button
                  disabled={originalContent === null}
                  onClick={handleCopy}
                  className="flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] hover:border-[var(--ac-gold)]/30 transition-all cursor-pointer"
                  title={isAr ? 'نسخ المحتوى' : 'Copy Content'}
                  aria-label={isAr ? 'نسخ المحتوى' : 'Copy Content'}
                >
                  {copied ? <Check size={13} aria-hidden="true" className="text-[var(--ac-success)]" /> : <Copy size={13} aria-hidden="true" />}
                </button>

                )}

                {/* Close preview */}
                <button
                  disabled={isSaving}
                  onClick={closeFile}
                  className="p-1 rounded-md text-[var(--ac-text-dim)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
                  title={isAr ? 'إغلاق' : 'Close'}
                  aria-label={isAr ? 'إغلاق الملف' : 'Close file'}
                >
                  <X size={15} aria-hidden="true" />
                </button>
              </div>
            </div>

            {/* Code Content / Editor Body */}
            <div className="flex-1 overflow-auto font-mono text-xs leading-relaxed relative">
              {mediaSelected ? (
                <WorkspaceMedia key={selectedFile} path={selectedFile} workingDir={workingDir} />
              ) : loadingContent ? (
                <div className="flex items-center justify-center h-full gap-2 text-[var(--ac-text-dim)]">
                  <RefreshCw size={16} className="animate-spin text-[var(--ac-gold)]" />
                  <span>{isAr ? 'جاري قراءة محتوى الملف…' : 'Reading file contents…'}</span>
                </div>
              ) : readError ? (
                <p role="alert" className="p-4 text-sm break-words text-[var(--ac-danger)]">{readError}</p>
              ) : isEditMode ? (
                <textarea
                  aria-label={isAr ? 'محرّر الملف' : 'File editor'}
                  readOnly={isSaving}
                  value={editorContent}
                  onChange={e => setEditorContent(e.target.value)}
                  spellCheck={false}
                  dir="ltr"
                  className="w-full h-full p-4 bg-[var(--ac-bg-window)] text-[var(--ac-text)] font-mono text-xs leading-relaxed outline-none resize-none selection:bg-ac-gold/30"
                  style={{ fontFamily: 'var(--ac-font-code)', tabSize: 2 }}
                />
              ) : htmlSelected && renderHtml && originalContent !== null ? (
                <HtmlPreview source={editorContent} title={selectedFile} />
              ) : (
                <div className="flex gap-4 p-4 select-text" dir="ltr">
                  {!wrapSource && <pre aria-hidden="true" className="shrink-0 text-end select-none text-[var(--ac-text-dim)]">{lineNumbers}</pre>}
                  <pre className={cn('min-w-0 text-[var(--ac-text)]', wrapSource && 'whitespace-pre-wrap break-words')}>{editorContent}{'\n'}</pre>
                </div>
              )}
            </div>
          </>
        ) : (
          /* Empty Preview State */
          <div className="flex flex-col items-center justify-center h-full p-8 text-center select-none text-[var(--ac-text-dim)]">
            <div className="w-16 h-16 rounded-2xl bg-[var(--ac-control)] border border-[var(--ac-border)] flex items-center justify-center mb-4 shadow-inner">
              <Code size={28} className="text-[var(--ac-gold)] opacity-70" />
            </div>
            <h3 className="text-sm font-semibold text-[var(--ac-text)] mb-1">
              {isAr ? 'مستكشف ومحرّر الملفات البرمجية' : 'No File Selected'}
            </h3>
            <p className="text-xs text-[var(--ac-text-dim)] max-w-sm mb-4">
              {isAr
                ? 'اختر ملفاً من الشجرة لمعاينته أو تحريره (Ctrl+S للحفظ)، أو أنشئ ملفاً جديداً أو اضغط Ctrl+P.'
                : 'Select a file from the explorer tree to view or edit (Ctrl+S to save), create files/folders, or press Ctrl+P.'}
            </p>
            <div className="flex items-center gap-2 text-xs font-mono text-[var(--ac-text-muted)] px-3 py-1.5 rounded-lg bg-[var(--ac-control)] border border-[var(--ac-border-subtle)]">
              <span>{isAr ? 'فتح سريع:' : 'Quick Open:'}</span>
              <kbd className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[var(--ac-gold)] font-bold">
                Ctrl+P
              </kbd>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

// Helper to render tree nodes recursively with Create / Rename / Delete hover actions
function renderTree(
  nodes: Record<string, TreeNode>,
  depth: number,
  collapsedDirs: Record<string, boolean>,
  onToggleDir: (dirPath: string) => void,
  selectedFile: string | null,
  onSelectFile: (filePath: string) => void,
  onAction: (action: ExplorerAction) => void,
  isAr: boolean,
): React.ReactNode {
  const sortedKeys = Object.keys(nodes).sort((a, b) => {
    const aIsDir = nodes[a].isDir;
    const bIsDir = nodes[b].isDir;
    if (aIsDir && !bIsDir) return -1;
    if (!aIsDir && bIsDir) return 1;
    return a.localeCompare(b);
  });

  return sortedKeys.map(key => {
    const node = nodes[key];
    const isCollapsed = collapsedDirs[node.path];
    const isSelected = selectedFile === node.path;

    if (node.isDir) {
      return (
        <div key={node.path}>
          <div
            className="group flex items-center justify-between rounded-md text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition-colors"
            style={{ paddingInlineStart: `${depth * 14 + 8}px` }}
          >
            <button
              type="button"
              aria-expanded={!isCollapsed}
              onClick={() => onToggleDir(node.path)}
              className="flex flex-1 items-center gap-1.5 min-w-0 py-1 px-1 text-start cursor-pointer"
            >
              {isCollapsed ? (
                <ChevronRight size={13} className="text-[var(--ac-text-dim)] shrink-0" />
              ) : (
                <ChevronDown size={13} className="text-[var(--ac-text-dim)] shrink-0" />
              )}
              {isCollapsed ? (
                <Folder size={14} className="text-[var(--ac-warning)] shrink-0" />
              ) : (
                <FolderOpen size={14} className="text-[var(--ac-warning)] shrink-0" />
              )}
              <span className="truncate">{node.name}</span>
            </button>

            <div
              className="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition-opacity shrink-0"
            >
              <button
                onClick={() => onAction({ type: 'create_file', basePath: node.path })}
                className="p-0.5 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)]"
                title={isAr ? 'ملف جديد هنا' : 'New file here'}
                aria-label={isAr ? `ملف جديد في ${node.path}` : `New file in ${node.path}`}
              >
                <FilePlus size={11} aria-hidden="true" />
              </button>
              <button
                onClick={() => onAction({ type: 'rename', targetPath: node.path })}
                className="p-0.5 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]"
                title={isAr ? 'إعادة تسمية' : 'Rename'}
                aria-label={isAr ? `إعادة تسمية ${node.path}` : `Rename ${node.path}`}
              >
                <Pencil size={11} aria-hidden="true" />
              </button>
              <button
                onClick={() => onAction({ type: 'delete', targetPath: node.path })}
                className="p-0.5 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)]"
                title={isAr ? 'حذف' : 'Delete'}
                aria-label={isAr ? `حذف ${node.path}` : `Delete ${node.path}`}
              >
                <Trash2 size={11} aria-hidden="true" />
              </button>
            </div>
          </div>

          {!isCollapsed &&
            renderTree(
              node.children,
              depth + 1,
              collapsedDirs,
              onToggleDir,
              selectedFile,
              onSelectFile,
              onAction,
              isAr,
            )}
        </div>
      );
    }

    return (
      <div
        key={node.path}
        className={cn(
          'group flex items-center justify-between px-2 py-1 rounded-md text-xs cursor-pointer transition-all',
          isSelected
            ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] font-bold border border-[var(--ac-border-glow)] shadow-sm'
            : 'text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] hover:text-[var(--ac-text)] border border-transparent',
        )}
        style={{ paddingInlineStart: `${depth * 14 + 20}px` }}
      >
        <button
          type="button"
          aria-current={isSelected ? 'true' : undefined}
          onClick={() => onSelectFile(node.path)}
          className="flex flex-1 items-center gap-1.5 min-w-0 py-0.5 px-1 text-start cursor-pointer"
        >
          {getFileIcon(node.name)}
          <span className="truncate">{node.name}</span>
        </button>

        <div
          className="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition-opacity shrink-0"
        >
          <button
            onClick={() => onAction({ type: 'rename', targetPath: node.path })}
            className="p-0.5 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]"
            title={isAr ? 'إعادة تسمية' : 'Rename'}
            aria-label={isAr ? `إعادة تسمية ${node.path}` : `Rename ${node.path}`}
          >
            <Pencil size={11} aria-hidden="true" />
          </button>
          <button
            onClick={() => onAction({ type: 'delete', targetPath: node.path })}
            className="p-0.5 rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)]"
            title={isAr ? 'حذف' : 'Delete'}
            aria-label={isAr ? `حذف ${node.path}` : `Delete ${node.path}`}
          >
            <Trash2 size={11} aria-hidden="true" />
          </button>
        </div>
      </div>
    );
  });
}

function getFileIcon(filename: string) {
  const lower = filename.toLowerCase();

  if (lower.endsWith('.ts') || lower.endsWith('.tsx')) {
    return <FileCode size={13} className="text-[var(--ac-info)] shrink-0" />;
  }
  if (lower.endsWith('.rs')) {
    return <FileCode size={13} className="text-[var(--ac-sev-high)] shrink-0" />;
  }
  if (lower.endsWith('.json')) {
    return <FileJson size={13} className="text-[var(--ac-warning)] shrink-0" />;
  }
  if (lower.endsWith('.md')) {
    return <FileText size={13} className="text-[var(--ac-success)] shrink-0" />;
  }
  if (lower.endsWith('.css') || lower.endsWith('.scss')) {
    return <FileType size={13} className="text-[var(--ac-violet)] shrink-0" />;
  }
  if (lower.endsWith('.toml') || lower.endsWith('.yaml') || lower.endsWith('.yml')) {
    return <FileCode size={13} className="text-[var(--ac-violet)] shrink-0" />;
  }
  if (lower.endsWith('.js') || lower.endsWith('.jsx')) {
    return <FileCode size={13} className="text-[var(--ac-warning)] shrink-0" />;
  }
  return <File size={13} className="text-[var(--ac-text-muted)] shrink-0" />;
}
