import React, { useState, useEffect, useLayoutEffect, useMemo, useCallback, useRef, useDeferredValue } from 'react';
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
  Loader2,
  ExternalLink,
} from 'lucide-react';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { OUTPUT_PAGE_SIZE } from '../../utils/outputPage';
import { useTranslation } from '../../i18n/useTranslation';
import { OutputView } from '../tools/OutputView';
import { HtmlPreview, WorkspaceMedia, isHtmlFile, isMediaFile } from './WorkspacePreview';
import { bridge, type ConnectionStatus } from '../../services/bridge';
import { useDialogA11y } from '../../utils/useDialogA11y';

interface FileExplorerProps {
  className?: string;
  active: boolean;
  workingDir: string;
  connectionStatus: ConnectionStatus;
  workspaceSwitching?: boolean;
  openRequest?: { path: string };
  onPickWorkspace?: () => void;
  onDirtyChange: (dirty: boolean) => void;
  onAskAgent?: (filePath: string) => void | Promise<void>;
  onOpenArtifact?: (path: string, workingDir: string) => void;
}

interface TreeNode {
  name: string;
  path: string;
  isDir: boolean;
  children: Record<string, TreeNode>;
  orderedChildren: TreeNode[];
}

type ExplorerAction =
  | { type: 'create_file'; basePath: string }
  | { type: 'create_dir'; basePath: string }
  | { type: 'rename'; targetPath: string }
  | { type: 'delete'; targetPath: string };

interface DiscardIntent {
  path: string;
  proceed: () => void;
}

const EMPTY_COLLAPSED_DIRS: Record<string, boolean> = Object.freeze({});
const FILE_NAME_COLLATOR = new Intl.Collator();

function normalizeFilePath(path: string): string {
  const normalized = path.replace(/\\/g, '/');
  if (normalized === '/' || /^[a-z]:\/$/i.test(normalized)) return normalized;
  return normalized.replace(/\/+$/, '');
}

function isWindowsFilePath(path: string): boolean {
  return /^[a-z]:\//i.test(path) || path.startsWith('//');
}

function sameFilePath(left: string, right: string): boolean {
  const normalizedLeft = normalizeFilePath(left);
  const normalizedRight = normalizeFilePath(right);
  return isWindowsFilePath(normalizedLeft) || isWindowsFilePath(normalizedRight)
    ? normalizedLeft.toLowerCase() === normalizedRight.toLowerCase()
    : normalizedLeft === normalizedRight;
}

function isSameOrDescendantFilePath(path: string, ancestor: string): boolean {
  const normalizedPath = normalizeFilePath(path);
  const normalizedAncestor = normalizeFilePath(ancestor);
  if (!normalizedAncestor) return false;
  const caseInsensitive = isWindowsFilePath(normalizedPath) || isWindowsFilePath(normalizedAncestor);
  const comparablePath = caseInsensitive ? normalizedPath.toLowerCase() : normalizedPath;
  const comparableAncestor = caseInsensitive ? normalizedAncestor.toLowerCase() : normalizedAncestor;
  const descendantPrefix = comparableAncestor.endsWith('/') ? comparableAncestor : `${comparableAncestor}/`;
  return comparablePath === comparableAncestor || comparablePath.startsWith(descendantPrefix);
}

export const FileExplorer = React.memo(function FileExplorer({ className, active, workingDir, connectionStatus, workspaceSwitching = false, openRequest, onPickWorkspace, onDirtyChange, onAskAgent, onOpenArtifact }: FileExplorerProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';

  const [files, setFiles] = useState<string[]>([]);
  const [loadingFiles, setLoadingFiles] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const deferredSearchQuery = useDeferredValue(searchQuery);
  const [workspaceSearch, setWorkspaceSearch] = useState<{ query: string; files: string[]; limited: boolean } | null>(null);
  const [workspaceSearchLoading, setWorkspaceSearchLoading] = useState(false);
  const [workspaceSearchError, setWorkspaceSearchError] = useState('');
  const [workspaceSearchAttempt, setWorkspaceSearchAttempt] = useState(0);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const clearSearch = () => {
    setSearchQuery('');
    searchInputRef.current?.focus();
  };
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [originalContent, setOriginalContent] = useState<string | null>(null);
  const [editorContent, setEditorContent] = useState<string>('');
  const [isEditMode, setIsEditMode] = useState(false);
  const [loadingContent, setLoadingContent] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [isAskingAgent, setIsAskingAgent] = useState(false);
  const [saveFeedback, setSaveFeedback] = useState<{ type: 'ok' | 'err'; msg: string } | null>(null);
  const [collapsedDirs, setCollapsedDirs] = useState<Record<string, boolean>>({});
  const [copied, setCopied] = useState(false);
  const [folders, setFolders] = useState<string[]>([]);
  const [limited, setLimited] = useState(false);
  const [visibleEntryLimit, setVisibleEntryLimit] = useState(240);
  const [listError, setListError] = useState('');
  const [readError, setReadError] = useState('');
  const [showPreview, setShowPreview] = useState(false);
  const [renderHtml, setRenderHtml] = useState(true);
  const [wrapSource, setWrapSource] = useState(false);
  const mediaSelected = Boolean(selectedFile && isMediaFile(selectedFile));
  const htmlSelected = Boolean(selectedFile && isHtmlFile(selectedFile));
  const opensWithDefaultApp = Boolean(selectedFile && /\.(?:zip|gz|tgz|tar|7z|rar|docx?|docm|dotx|dotm|xlsx?|xlsm|xltx|xltm|pptx?|pptm|potx|potm|ppsx|ppsm|odt|ods|odp)$/i.test(selectedFile));
  const listRequest = useRef(0);
  const workspaceSearchRequest = useRef(0);
  const readRequest = useRef(0);
  const workspaceGeneration = useRef(0);
  const saveSequence = useRef(0);
  const copySequence = useRef(0);
  const savePending = useRef(false);
  const saveFeedbackTimer = useRef<number | undefined>(undefined);
  const copyFeedbackTimer = useRef<number | undefined>(undefined);

  useEffect(() => () => {
    copySequence.current++;
    window.clearTimeout(saveFeedbackTimer.current);
    window.clearTimeout(copyFeedbackTimer.current);
  }, []);

  // Inline CRUD prompt bar state
  const [pendingAction, setPendingAction] = useState<ExplorerAction | null>(null);
  const [discardIntent, setDiscardIntent] = useState<DiscardIntent | null>(null);
  const [actionInput, setActionInput] = useState('');
  const [actionError, setActionError] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);
  const actionPending = useRef(false);
  const actionSequence = useRef(0);
  const actionInputRef = useRef<HTMLInputElement>(null);
  const actionConfirmRef = useRef<HTMLButtonElement>(null);
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const actionReturnFocus = useRef<HTMLElement | null>(null);
  const restoreActionFocus = useRef(false);

  useEffect(() => {
    if (!pendingAction || !active) return;
    if (pendingAction.type === 'delete') actionConfirmRef.current?.focus({ preventScroll: true });
    else actionInputRef.current?.focus({ preventScroll: true });
  }, [pendingAction, active]);

  useEffect(() => {
    if (pendingAction || !restoreActionFocus.current) return;
    restoreActionFocus.current = false;
    const target = actionReturnFocus.current;
    actionReturnFocus.current = null;
    if (active && target?.isConnected) target.focus({ preventScroll: true });
  }, [pendingAction, active]);

  useEffect(() => {
    if (active && isEditMode && originalContent !== null && !mediaSelected) {
      editorRef.current?.focus({ preventScroll: true });
    }
  }, [active, isEditMode, selectedFile, originalContent, mediaSelected]);

  const cancelPendingAction = useCallback(() => {
    if (actionBusy) return;
    restoreActionFocus.current = true;
    setPendingAction(null);
    setDiscardIntent(null);
    setActionError(null);
  }, [actionBusy]);

  useEffect(() => {
    workspaceGeneration.current++;
    saveSequence.current++;
    copySequence.current++;
    actionSequence.current++;
    savePending.current = false;
    actionPending.current = false;
    restoreActionFocus.current = false;
    actionReturnFocus.current = null;
    window.clearTimeout(copyFeedbackTimer.current);
    window.clearTimeout(saveFeedbackTimer.current);
    listRequest.current++;
    readRequest.current++;
    setFiles([]);
    setFolders([]);
    setSearchQuery('');
    setCollapsedDirs({});
    setVisibleEntryLimit(240);
    setLimited(false);
    setListError('');
    setLoadingFiles(false);
    setSelectedFile(null);
    setOriginalContent(null);
    setEditorContent('');
    setIsEditMode(false);
    setLoadingContent(false);
    setIsSaving(false);
    setIsAskingAgent(false);
    setReadError('');
    setSaveFeedback(null);
    setShowPreview(false);
    setPendingAction(null);
    setDiscardIntent(null);
    setActionError(null);
    setActionBusy(false);
    return () => {
      workspaceGeneration.current++;
      actionSequence.current++;
      actionPending.current = false;
      listRequest.current++;
      readRequest.current++;
    };
  }, [workingDir]);

  const isDirty = originalContent !== null && editorContent !== originalContent;
  const requestDiscard = (path: string, proceed: () => void) => {
    if (!isDirty) {
      proceed();
      return;
    }
    setDiscardIntent({ path, proceed });
  };

  useLayoutEffect(() => {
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
    else setLoadingFiles(false);
    return () => { listRequest.current++; };
  }, [active, connectionStatus, loadFiles]);

  const handleSelectFile = useCallback(async (filePath: string, edit = false) => {
    if (savePending.current || workspaceSwitching) return;
    const normalized = filePath.replace(/\\/g, '/');
    copySequence.current++;
    window.clearTimeout(copyFeedbackTimer.current);
    window.clearTimeout(saveFeedbackTimer.current);
    setCopied(false);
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
  }, [workingDir, workspaceSwitching]);

  const openFile = useCallback((filePath: string) => {
    if (workspaceSwitching) return;
    const normalizedPath = filePath.replace(/\\/g, '/');
    if (selectedFile && sameFilePath(selectedFile, normalizedPath) && !readError) {
      setShowPreview(true);
    } else if (!isSaving) {
      requestDiscard(selectedFile || normalizedPath, () => { void handleSelectFile(normalizedPath); });
    }
  }, [selectedFile, readError, isSaving, isDirty, handleSelectFile, workspaceSwitching]);

  const handledOpenRequest = useRef<typeof openRequest>(undefined);
  useEffect(() => {
    // Defer consumption until the explorer can act on the request. Otherwise
    // openFile's workspace-switch guard rejects it after it has been marked
    // handled, and the requested artifact is silently lost.
    if (workspaceSwitching || !openRequest || openRequest === handledOpenRequest.current) return;
    handledOpenRequest.current = openRequest;
    openFile(openRequest.path);
  }, [openRequest, openFile, workspaceSwitching]);

  const closeFileNow = () => {
    copySequence.current++;
    window.clearTimeout(copyFeedbackTimer.current);
    window.clearTimeout(saveFeedbackTimer.current);
    setCopied(false);
    readRequest.current++;
    setSelectedFile(null);
    setOriginalContent(null);
    setEditorContent('');
    setIsEditMode(false);
    setShowPreview(false);
  };
  const closeFile = () => {
    if (isSaving || savePending.current) return;
    if (isDirty && selectedFile) requestDiscard(selectedFile, closeFileNow);
    else closeFileNow();
  };

  // Save handler (Ctrl+S or button)
  const handleSaveFile = useCallback(async () => {
    if (!selectedFile || savePending.current || workspaceSwitching || originalContent === null || !isDirty) return;
    const generation = workspaceGeneration.current;
    const request = ++saveSequence.current;
    const savedFile = selectedFile;
    savePending.current = true;
    setIsSaving(true);
    window.clearTimeout(saveFeedbackTimer.current);
    setSaveFeedback(null);
    try {
      const withoutCrlf = editorContent.replace(/\r\n/g, '\n');
      const contentsToSave = originalContent.includes('\r\n') && !originalContent.replace(/\r\n/g, '').includes('\n')
        ? withoutCrlf.replace(/\n/g, '\r\n')
        : editorContent;
      await bridge.writeFile(selectedFile, contentsToSave, originalContent, workingDir);
      if (workspaceGeneration.current !== generation) return;
      setOriginalContent(contentsToSave);
      setEditorContent(contentsToSave);
      setSaveFeedback({ type: 'ok', msg: isAr ? 'تم الحفظ' : 'Saved' });
      saveFeedbackTimer.current = window.setTimeout(() => setSaveFeedback(null), 2200);
    } catch (err) {
      if (workspaceGeneration.current !== generation) return;
      setSaveFeedback({
        type: 'err',
        msg: err instanceof Error ? err.message : String(err),
      });
    } finally {
      if (saveSequence.current === request) {
        savePending.current = false;
        if (workspaceGeneration.current === generation && selectedFile === savedFile) setIsSaving(false);
      }
    }
  }, [selectedFile, editorContent, originalContent, isAr, isDirty, workingDir, workspaceSwitching]);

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

  const startAction = useCallback((action: ExplorerAction) => {
    if (actionPending.current || savePending.current || workspaceSwitching) return;
    actionReturnFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    restoreActionFocus.current = false;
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
  }, [workspaceSwitching]);

  const executePendingAction = async (discardConfirmed = false) => {
    if (!pendingAction || actionPending.current || savePending.current) return;
    const generation = workspaceGeneration.current;
    const removesSelectedFile = pendingAction.type === 'create_file' ||
      (pendingAction.type === 'delete' && selectedFile !== null &&
        isSameOrDescendantFilePath(selectedFile, pendingAction.targetPath));
    if (isDirty && selectedFile && removesSelectedFile && !discardConfirmed) {
      requestDiscard(selectedFile, () => { void executePendingAction(true); });
      return;
    }
    const request = ++actionSequence.current;
    setActionError(null);
    actionPending.current = true;
    setActionBusy(true);
    try {
      if (pendingAction.type === 'create_file') {
        const target = actionInput.trim();
        if (!target) throw new Error(isAr ? 'أدخل مسار الملف' : 'Enter a file path');
        await bridge.createFile(target, '');
        if (workspaceGeneration.current !== generation) return;
        await loadFiles(true);
        if (workspaceGeneration.current !== generation) return;
        setPendingAction(null);
        await handleSelectFile(target, true);
      } else if (pendingAction.type === 'create_dir') {
        const target = actionInput.trim();
        if (!target) throw new Error(isAr ? 'أدخل اسم المجلد' : 'Enter a folder path');
        await bridge.createDir(target);
        if (workspaceGeneration.current !== generation) return;
        await loadFiles(true);
        if (workspaceGeneration.current !== generation) return;
        restoreActionFocus.current = true;
        setPendingAction(null);
      } else if (pendingAction.type === 'rename') {
        const nextPath = actionInput.trim();
        if (!nextPath || nextPath === pendingAction.targetPath) {
          restoreActionFocus.current = true;
          setPendingAction(null);
          return;
        }
        await bridge.renamePath(pendingAction.targetPath, nextPath);
        if (workspaceGeneration.current !== generation) return;
        if (selectedFile && isSameOrDescendantFilePath(selectedFile, pendingAction.targetPath)) {
          const previousPath = normalizeFilePath(pendingAction.targetPath);
          const currentPath = normalizeFilePath(selectedFile);
          setSelectedFile(normalizeFilePath(nextPath) + currentPath.slice(previousPath.length));
        }
        await loadFiles(true);
        if (workspaceGeneration.current !== generation) return;
        restoreActionFocus.current = true;
        setPendingAction(null);
      } else if (pendingAction.type === 'delete') {
        await bridge.deletePath(pendingAction.targetPath);
        if (workspaceGeneration.current !== generation) return;
        if (selectedFile && isSameOrDescendantFilePath(selectedFile, pendingAction.targetPath)) {
          readRequest.current++;
          setSelectedFile(null);
          setOriginalContent(null);
          setEditorContent('');
          setShowPreview(false);
        }
        await loadFiles(true);
        if (workspaceGeneration.current !== generation) return;
        restoreActionFocus.current = true;
        setPendingAction(null);
      }
    } catch (err) {
      if (workspaceGeneration.current !== generation) return;
      setActionError(err instanceof Error ? err.message : String(err));
    } finally {
      if (actionSequence.current === request) {
        actionPending.current = false;
        if (workspaceGeneration.current === generation) setActionBusy(false);
      }
    }
  };

  const indexedFolders = useMemo(() => folders.map(path => {
    const normalizedPath = path.replace(/\\/g, '/');
    return { path, searchablePath: normalizedPath.toLowerCase(), parts: normalizedPath.split('/').filter(Boolean) };
  }), [folders]);

  const normalizedSearch = deferredSearchQuery.trim().toLowerCase();
  useEffect(() => {
    const request = ++workspaceSearchRequest.current;
    if (!active || connectionStatus !== 'connected' || !workingDir || !limited || !normalizedSearch) {
      setWorkspaceSearch(null);
      setWorkspaceSearchLoading(false);
      setWorkspaceSearchError('');
      return;
    }

    setWorkspaceSearchLoading(true);
    setWorkspaceSearchError('');
    const timer = window.setTimeout(() => {
      void bridge.listWorkspaceEntries(workingDir, false, normalizedSearch).then(entries => {
        if (workspaceSearchRequest.current !== request) return;
        setWorkspaceSearch({ query: normalizedSearch, files: entries.files, limited: entries.limited });
      }).catch(error => {
        if (workspaceSearchRequest.current !== request) return;
        setWorkspaceSearchError(error instanceof Error ? error.message : String(error));
      }).finally(() => {
        if (workspaceSearchRequest.current === request) setWorkspaceSearchLoading(false);
      });
    }, 260);
    return () => {
      window.clearTimeout(timer);
      workspaceSearchRequest.current++;
    };
  }, [active, connectionStatus, workingDir, limited, normalizedSearch, workspaceSearchAttempt]);

  const searchIsCurrent = Boolean(normalizedSearch && workspaceSearch?.query === normalizedSearch);
  const searchLimited = searchIsCurrent ? workspaceSearch!.limited : limited;
  const displayedFiles = searchIsCurrent ? workspaceSearch!.files : files;
  const displayedIndexedFiles = useMemo(() => displayedFiles.map(path => {
    const normalizedPath = path.replace(/\\/g, '/');
    return { path, searchablePath: normalizedPath.toLowerCase(), parts: normalizedPath.split('/').filter(Boolean) };
  }), [displayedFiles]);
  useEffect(() => setVisibleEntryLimit(240), [files, folders, normalizedSearch]);
  const { fileTree, orderedFileTree, matchingFileCount, matchedEntryCount, shownEntryCount } = useMemo(() => {
    const root: Record<string, TreeNode> = Object.create(null);
    let matchedFiles = 0;
    let matchedEntries = 0;
    let shownEntries = 0;
    const append = (entry: typeof displayedIndexedFiles[number], directory: boolean) => {
      if (normalizedSearch && !entry.searchablePath.includes(normalizedSearch)) return;
      if (!directory) matchedFiles++;
      matchedEntries++;
      if (shownEntries >= visibleEntryLimit) return;
      shownEntries++;
      let currentLevel = root;
      let currentPath = '';
      entry.parts.forEach((part, index) => {
        currentPath = currentPath ? currentPath + '/' + part : part;
        currentLevel[part] ??= {
          name: part,
          path: currentPath,
          isDir: directory || index < entry.parts.length - 1,
          children: Object.create(null),
          orderedChildren: [],
        };
        currentLevel = currentLevel[part].children;
      });
    };
    displayedIndexedFiles.forEach(entry => append(entry, false));
    (searchIsCurrent ? [] : indexedFolders).forEach(entry => append(entry, true));
    const orderNodes = (level: Record<string, TreeNode>): TreeNode[] => {
      const ordered = Object.values(level).sort((a, b) => {
        if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
        return FILE_NAME_COLLATOR.compare(a.name, b.name);
      });
      for (const node of ordered) node.orderedChildren = orderNodes(node.children);
      return ordered;
    };
    const orderedFileTree = orderNodes(root);
    return {
      fileTree: root,
      orderedFileTree,
      matchingFileCount: matchedFiles,
      matchedEntryCount: matchedEntries,
      shownEntryCount: shownEntries,
    };
  }, [displayedIndexedFiles, indexedFolders, normalizedSearch, searchIsCurrent, visibleEntryLimit]);

  const lineNumbers = useMemo(() => {
    if (originalContent === null || isEditMode || editorContent.length > OUTPUT_PAGE_SIZE) return '';
    let lineCount = 1;
    for (let index = 0; index < editorContent.length; index++) {
      if (editorContent.charCodeAt(index) === 10) lineCount++;
    }
    return Array.from({ length: lineCount }, (_, index) => String(index + 1)).join('\n');
  }, [originalContent, editorContent, isEditMode]);

  const toggleDirCollapse = useCallback((dirPath: string) => {
    setCollapsedDirs(prev => ({
      ...prev,
      [dirPath]: !prev[dirPath],
    }));
  }, []);

  const handleCopy = async () => {
    if (!editorContent) return;
    const request = ++copySequence.current;
    window.clearTimeout(copyFeedbackTimer.current);
    window.clearTimeout(saveFeedbackTimer.current);
    let didCopy = false;
    try {
      didCopy = await copyTextToClipboard(editorContent);
    } catch {
      didCopy = false;
    }
    if (copySequence.current !== request) return;
    if (!didCopy) {
      setCopied(false);
      setSaveFeedback({ type: 'err', msg: isAr ? 'تعذّر النسخ' : 'Could not copy the file content.' });
      saveFeedbackTimer.current = window.setTimeout(() => setSaveFeedback(null), 3000);
      return;
    }
    setSaveFeedback(null);
    setCopied(true);
    copyFeedbackTimer.current = window.setTimeout(() => {
      if (copySequence.current === request) setCopied(false);
    }, 2000);
  };

  const handleAskAgent = async () => {
    if (!selectedFile) return;
    if (isAskingAgent) return;
    const generation = workspaceGeneration.current;
    setIsAskingAgent(true);
    window.clearTimeout(saveFeedbackTimer.current);
    setSaveFeedback(null);
    try {
      if (onAskAgent) await onAskAgent(selectedFile);
      else await bridge.sendMessage(`Please analyze the file \`@${selectedFile}\``, bridge.getModelInfo().model, 'medium');
    } catch (error) {
      if (workspaceGeneration.current !== generation) return;
      setSaveFeedback({
        type: 'err',
        msg: error instanceof Error ? error.message : (isAr ? 'تعذر إرسال الملف إلى الوكيل.' : 'Could not send the file to the agent.'),
      });
    } finally {
      if (workspaceGeneration.current === generation) setIsAskingAgent(false);
    }
  };

  const folderTitle = workingDir
    ? workingDir.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || workingDir
    : isAr ? 'المشروع' : 'Workspace';

  return (
    <>
    <div
      className={cn(
        'ac-file-explorer relative flex h-full w-full overflow-hidden border border-[var(--ac-border)] bg-[var(--ac-bg-window)]',
        className,
      )}
      dir={dir}
      aria-busy={workspaceSwitching || undefined}
      data-preview={showPreview && Boolean(selectedFile)}
    >
      {/* Left Column: Explorer Tree */}
      <div inert={workspaceSwitching || undefined} className="ac-file-tree flex flex-col border-e border-[var(--ac-border)] bg-[var(--ac-bg-sidebar)] shrink-0 select-none">
        {/* Explorer Header */}
        <div className="p-3 border-b border-[var(--ac-border)] flex items-center justify-between gap-1">
          <div className="flex items-center gap-2 min-w-0">
            <FolderOpen size={16} className="text-[var(--ac-gold)] shrink-0" />
            <span className="text-xs font-bold text-[var(--ac-text)] truncate uppercase tracking-wider">
              {folderTitle}
            </span>
          </div>

          <div className="ac-file-explorer-toolbar flex items-center gap-0.5 shrink-0">
            <button
              type="button"
              disabled={!workingDir || connectionStatus !== 'connected'}
              onClick={() => startAction({ type: 'create_file', basePath: '' })}
              className="p-1.5 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
              title={isAr ? 'ملف جديد' : 'New File'}
              aria-label={isAr ? 'ملف جديد' : 'New File'}
            >
              <FilePlus size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              disabled={!workingDir || connectionStatus !== 'connected'}
              onClick={() => startAction({ type: 'create_dir', basePath: '' })}
              className="p-1.5 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
              title={isAr ? 'مجلد جديد' : 'New Folder'}
              aria-label={isAr ? 'مجلد جديد' : 'New Folder'}
            >
              <FolderPlus size={14} aria-hidden="true" />
            </button>
            <button
              type="button"
              onClick={() => loadFiles(true)}
              disabled={loadingFiles || connectionStatus !== 'connected'}
              className="p-1.5 rounded-md text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] transition-colors cursor-pointer"
              title={loadingFiles
                ? (isAr ? 'جارٍ تحديث قائمة الملفات' : 'Refreshing file list')
                : (isAr ? 'تحديث قائمة الملفات' : 'Refresh file list')}
              aria-label={loadingFiles
                ? (isAr ? 'جارٍ تحديث قائمة الملفات' : 'Refreshing file list')
                : (isAr ? 'تحديث قائمة الملفات' : 'Refresh file list')}
            >
              <RefreshCw size={13} aria-hidden="true" className={cn(loadingFiles && 'animate-spin text-[var(--ac-gold)]')} />
            </button>
          </div>
        </div>

        {/* Inline CRUD Action Bar */}
        {pendingAction && (
          <div
            className="ac-file-action-bar p-2.5 border-b border-[var(--ac-border-glow)] bg-[var(--ac-bg-elevated)] space-y-2"
            aria-busy={actionBusy}
            onKeyDown={event => {
              if (event.key !== 'Escape' || event.defaultPrevented || event.nativeEvent.isComposing || actionBusy) return;
              event.preventDefault();
              event.stopPropagation();
              cancelPendingAction();
            }}
          >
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
                onClick={cancelPendingAction}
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
                    type="button"
                    disabled={actionBusy}
                    onClick={cancelPendingAction}
                    className="px-2.5 py-1 rounded-md text-[11px] text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)]"
                  >
                    {isAr ? 'إلغاء' : 'Cancel'}
                  </button>
                  <button
                    type="button"
                    ref={actionConfirmRef}
                    onClick={() => void executePendingAction()}
                    disabled={actionBusy}
                    aria-label={isAr ? `تأكيد حذف ${pendingAction.targetPath}` : `Confirm deletion of ${pendingAction.targetPath}`}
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
                  onChange={e => {
                    setActionInput(e.target.value);
                    if (actionError) setActionError(null);
                  }}
                  onKeyDown={e => {
                    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229 || actionPending.current) return;
                    if (e.key === 'Enter') executePendingAction();
                  }}
                  placeholder="src/example.ts"
                  className="min-w-0 flex-1 bg-[var(--ac-bg-canvas)] border border-[var(--ac-border)] rounded-md px-2 py-1 text-xs font-mono text-[var(--ac-text)] outline-none focus:border-[var(--ac-gold)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                />
                <button
                  type="button"
                  onClick={() => void executePendingAction()}
                  disabled={actionBusy}
                  aria-busy={actionBusy}
                  aria-label={pendingAction.type === 'rename'
                    ? (isAr ? 'تأكيد إعادة التسمية أو النقل' : 'Confirm rename or move')
                    : pendingAction.type === 'create_dir'
                      ? (isAr ? 'تأكيد إنشاء المجلد' : 'Confirm folder creation')
                      : (isAr ? 'تأكيد إنشاء الملف' : 'Confirm file creation')}
                  className="inline-flex min-h-11 items-center gap-1.5 px-2.5 py-1 rounded-md text-[11px] font-bold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:brightness-110 disabled:cursor-wait disabled:opacity-50"
                >
                  {actionBusy && <Loader2 size={12} className="animate-spin" aria-hidden="true" />}
                  {actionBusy
                    ? pendingAction.type === 'rename'
                      ? (isAr ? 'جارٍ النقل…' : 'Moving…')
                      : pendingAction.type === 'create_dir'
                        ? (isAr ? 'جارٍ الإنشاء…' : 'Creating…')
                        : (isAr ? 'جارٍ الإنشاء…' : 'Creating…')
                    : (isAr ? 'تأكيد' : 'OK')}
                </button>
              </div>
            )}

            {actionError && (
              <div role="alert" title={actionError} className="text-xs text-[var(--ac-danger)] flex items-start gap-1 break-words">
                <AlertCircle size={12} className="shrink-0" />
                <span className="min-w-0">{actionError}</span>
              </div>
            )}
          </div>
        )}

        {/* Search Bar */}
        <div className="p-2 border-b border-[var(--ac-border-subtle)]">
          <div className="ac-file-search flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] focus-within:border-[var(--ac-gold)] focus-within:ring-2 focus-within:ring-[var(--ac-gold)] transition-colors">
            <Search size={13} className="text-[var(--ac-text-dim)] shrink-0" />
            <input
              ref={searchInputRef}
              type="text"
              dir="auto"
              aria-label={isAr ? 'تصفية الملفات' : 'Search files'}
              value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)}
              placeholder={isAr ? 'تصفية الملفات…' : 'Search files…'}
              className="w-full bg-transparent text-xs text-[var(--ac-text)] outline-none"
            />
            {searchQuery && (
              <button type="button" onClick={clearSearch} aria-label={isAr ? 'مسح تصفية الملفات' : 'Clear file search'} className="text-[var(--ac-text-dim)] hover:text-[var(--ac-text)]">
                <X size={12} aria-hidden="true" />
              </button>
            )}
          </div>
        </div>

        {/* Tree Items List */}
        <div
          className="flex-1 overflow-y-auto p-1.5 space-y-0.5 font-mono text-xs"
          aria-busy={loadingFiles || workspaceSearchLoading || searchQuery !== deferredSearchQuery}
        >
          {loadingFiles && (files.length > 0 || folders.length > 0) && (
            <p role="status" className="mx-1 flex items-center gap-1.5 rounded-md px-1.5 py-1 text-[11px] text-[var(--ac-text-muted)]">
              <Loader2 size={12} aria-hidden="true" className="shrink-0 animate-spin text-[var(--ac-gold)]" />
              {isAr ? 'جارٍ تحديث قائمة الملفات…' : 'Refreshing file list…'}
            </p>
          )}
          {workspaceSearchLoading && Object.keys(fileTree).length > 0 && (
            <p role="status" className="mx-1 flex items-center gap-1.5 rounded-md px-1.5 py-1 text-[11px] text-[var(--ac-text-muted)]">
              <Loader2 size={12} aria-hidden="true" className="shrink-0 animate-spin text-[var(--ac-gold)]" />
              {isAr ? 'جارٍ البحث في مساحة العمل…' : 'Searching the workspace…'}
            </p>
          )}
          {listError && (
            <div className="mx-1 flex flex-col items-start gap-2 rounded-md border border-[var(--ac-danger-border)] bg-[var(--ac-danger-bg)] px-2.5 py-2 text-[11px] text-[var(--ac-danger)]">
              <p role="alert" className="break-words">{listError}</p>
              {(files.length > 0 || folders.length > 0) && (
                <p role="status" className="text-[var(--ac-text-muted)]">
                  {isAr
                    ? 'تعذّر تحديث القائمة؛ العناصر الظاهرة هي آخر نسخة تم تحميلها وقد لا تعكس التغييرات الأخيرة.'
                    : 'The list could not be refreshed. The entries shown are the last loaded version and may not include recent changes.'}
                </p>
              )}
              <button
                type="button"
                onClick={() => { void loadFiles(true); }}
                disabled={loadingFiles || connectionStatus !== 'connected'}
                className="inline-flex min-h-11 items-center gap-1.5 rounded-md border border-[var(--ac-danger-border)] px-2.5 font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:cursor-wait disabled:opacity-50"
              >
                <RefreshCw size={12} aria-hidden="true" className={cn(loadingFiles && 'animate-spin')} />
                {loadingFiles ? (isAr ? 'جارٍ إعادة المحاولة…' : 'Retrying…') : (isAr ? 'إعادة المحاولة' : 'Retry')}
              </button>
            </div>
          )}
          {workspaceSearchError && normalizedSearch && (
            <div role="alert" className="mx-1 flex flex-wrap items-center gap-2 break-words rounded-md border border-[var(--ac-danger-border)] bg-[var(--ac-danger-bg)] px-2.5 py-2 text-[11px] text-[var(--ac-danger)]">
              <span className="min-w-0 flex-1">{isAr ? `تعذّر البحث الكامل: ${workspaceSearchError}` : `Full workspace search failed: ${workspaceSearchError}`}</span>
              <button
                type="button"
                disabled={workspaceSearchLoading}
                onClick={() => {
                  setWorkspaceSearchError('');
                  setWorkspaceSearchLoading(true);
                  setWorkspaceSearchAttempt(attempt => attempt + 1);
                }}
                className="min-h-8 shrink-0 rounded border border-[var(--ac-danger-border)] px-2 font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:cursor-wait disabled:opacity-50"
              >
                {isAr ? 'إعادة المحاولة' : 'Retry search'}
              </button>
            </div>
          )}
          {Object.keys(fileTree).length === 0 ? (
            <div
              className="ac-empty-state ac-empty-state--compact"
              role={loadingFiles || workspaceSearchLoading ? 'status' : undefined}
              aria-live={loadingFiles || workspaceSearchLoading ? 'polite' : undefined}
            >
              {loadingFiles || workspaceSearchLoading
                ? isAr ? 'جاري تحميل الملفات…' : 'Loading files…'
                : !workingDir ? <>
                    <p>{isAr ? 'افتح مجلدًا لعرض الملفّات' : 'Open a workspace to browse files.'}</p>
                    {onPickWorkspace && (
                      <button
                        type="button"
                        onClick={onPickWorkspace}
                        disabled={connectionStatus !== 'connected'}
                        title={connectionStatus !== 'connected'
                          ? (isAr ? 'انتظر اتصال المحرك المحلي' : 'Wait for the local engine to connect')
                          : undefined}
                        className="mt-2 inline-flex min-h-11 items-center gap-2 rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-3 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-not-allowed disabled:opacity-50"
                      >
                        <FolderOpen size={14} aria-hidden="true" />
                        {isAr ? 'اختيار مجلد مشروع' : 'Choose project folder'}
                      </button>
                    )}
                  </>
                  : listError
                    ? null
                    : normalizedSearch
                      ? <>
                          <p>{workspaceSearchError
                            ? (isAr ? 'لا توجد مطابقات في القائمة المحمّلة؛ تعذّر تأكيد بقية مساحة العمل.' : 'No matches in the loaded listing; the rest of the workspace could not be searched.')
                            : (isAr ? 'لا توجد ملفات مطابقة.' : 'No matching files.')}</p>
                          {searchLimited && (
                            <p className="mt-1 text-[10px] leading-relaxed text-[var(--ac-text-dim)]">
                              {isAr
                                ? 'القائمة جزئية، لذلك قد توجد نتائج أخرى خارج العناصر المحمّلة.'
                                : 'This listing is partial, so more matches may exist outside the loaded entries.'}
                            </p>
                          )}
                          <button type="button" onClick={clearSearch} className="mt-2 rounded-md border border-[var(--ac-border)] px-3 py-2 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                            {isAr ? 'مسح التصفية' : 'Clear filter'}
                          </button>
                        </>
                      : connectionStatus !== 'connected'
                        ? <p role="status">{isAr
                            ? 'بانتظار اتصال المحرك لتحميل ملفات مساحة العمل.'
                            : 'Waiting for the engine to connect before loading workspace files.'}</p>
                      : files.length === 0
                        ? <>
                            <p>{isAr ? 'هذا المجلد لا يحتوي على ملفات قابلة للعرض.' : 'This workspace has no browsable files.'}</p>
                            <button
                              type="button"
                              onClick={() => startAction({ type: 'create_file', basePath: '' })}
                              disabled={connectionStatus !== 'connected'}
                              className="mt-2 inline-flex min-h-11 items-center gap-2 rounded-lg border border-[var(--ac-border-glow)] bg-[var(--ac-gold-soft)] px-3 text-xs font-semibold text-[var(--ac-gold)] hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-not-allowed disabled:opacity-50"
                            >
                              <FilePlus size={14} aria-hidden="true" />
                              {isAr ? 'إنشاء ملف جديد' : 'Create a file'}
                            </button>
                          </>
                        : null}
            </div>
          ) : (
            <>
              <FileTree
                nodes={orderedFileTree}
                depth={0}
                collapsedDirs={normalizedSearch ? EMPTY_COLLAPSED_DIRS : collapsedDirs}
                onToggleDir={toggleDirCollapse}
                selectedFile={selectedFile}
                onSelectFile={openFile}
                onAction={startAction}
                isAr={isAr}
              />
              {shownEntryCount < matchedEntryCount && (
                <button
                  type="button"
                  className="mx-2 my-1 min-h-11 rounded-md px-2 text-xs font-medium text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                  onClick={() => setVisibleEntryLimit(limit => limit + 240)}
                >
                  {isAr
                    ? `عرض المزيد (${matchedEntryCount - shownEntryCount} متبقية)`
                    : `Show more (${matchedEntryCount - shownEntryCount} remaining)`}
                </button>
              )}
            </>
          )}
        </div>

        {/* Footer info */}
        <div className="p-2 border-t border-[var(--ac-border)] flex items-center justify-between text-[11px] text-[var(--ac-text-dim)] font-mono">
          <span
            className="min-w-0"
            title={searchLimited
              ? (isAr
                ? 'تُظهر القائمة مجموعة محدودة من الملفات؛ قد لا يشمل البحث كل ملفات مساحة العمل.'
                : 'This is a partial file listing; search may not include every file in the workspace.')
              : undefined}
            aria-label={searchLimited
              ? (isAr
                ? 'تُظهر القائمة مجموعة محدودة من الملفات؛ قد لا يشمل البحث كل ملفات مساحة العمل.'
                : 'Partial file listing. Search may not include every workspace file.')
              : undefined}
          >
            {normalizedSearch
              ? (isAr ? `${matchingFileCount} ملف مطابق` : `${matchingFileCount} matching ${matchingFileCount === 1 ? 'file' : 'files'}`)
              : `${files.length} ${isAr ? 'ملف' : 'files'}`}
            {searchLimited && (isAr ? ' · قائمة جزئية' : ' · partial listing')}
          </span>
          <kbd className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[10px]">
            Ctrl+P
          </kbd>
        </div>
      </div>

      {/* Right Column: Code Viewer & Editor */}
      <div inert={workspaceSwitching || undefined} className="ac-file-preview min-w-0 flex-1 flex flex-col bg-[var(--ac-bg-window)] overflow-hidden">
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
                    role={saveFeedback.type === 'err' ? 'alert' : 'status'}
                    aria-live={saveFeedback.type === 'err' ? 'assertive' : 'polite'}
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
                      aria-busy={isSaving || undefined}
                      className="flex items-center gap-1 px-3 py-1 rounded-lg text-xs font-bold bg-[var(--ac-success)] hover:brightness-110 text-[var(--ac-gold-text)] disabled:opacity-40 transition-all cursor-pointer"
                      title={isSaving
                        ? (isAr ? 'جارٍ حفظ الملف…' : 'Saving file…')
                        : (isAr ? 'حفظ الملف (Ctrl+S)' : 'Save file (Ctrl+S)')}
                    >
                      <Save size={12} />
                      <span>{isSaving ? (isAr ? 'حفظ…' : 'Saving…') : (isAr ? 'حفظ (Ctrl+S)' : 'Save')}</span>
                    </button>
                  </>
                )}

                {/* Ask Agent button */}
                <button
                  disabled={originalContent === null || isAskingAgent}
                  onClick={handleAskAgent}
                  className="flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-semibold bg-[var(--ac-gold)] text-[var(--ac-gold-text)] hover:brightness-110 shadow-sm transition-all cursor-pointer"
                  title={isAskingAgent
                    ? (isAr ? 'جارٍ إرسال الملف إلى الوكيل…' : 'Sending file to the agent…')
                    : (isAr ? 'استشر الوكيل حول هذا الملف' : 'Ask Agent about this file')}
                  aria-busy={isAskingAgent}
                >
                  {isAskingAgent ? <RefreshCw size={13} className="animate-spin" aria-hidden="true" /> : <Sparkles size={13} aria-hidden="true" />}
                  <span className="hidden sm:inline">{isAskingAgent
                    ? (isAr ? 'جارٍ الإرسال…' : 'Sending…')
                    : (isAr ? 'سؤال الوكيل' : 'Ask Agent')}</span>
                </button>

                {/* Copy code button */}
                {!mediaSelected && (
                  <>
                <button
                  disabled={originalContent === null}
                  onClick={handleCopy}
                  className="flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-[var(--ac-control)] hover:bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] hover:border-[var(--ac-gold)]/30 transition-all cursor-pointer"
                  title={copied
                    ? (isAr ? 'تم نسخ المحتوى' : 'Content copied')
                    : (isAr ? 'نسخ المحتوى' : 'Copy Content')}
                  aria-label={copied
                    ? (isAr ? 'تم نسخ المحتوى' : 'Content copied')
                    : (isAr ? 'نسخ المحتوى' : 'Copy Content')}
                >
                  {copied ? <Check size={13} aria-hidden="true" className="text-[var(--ac-success)]" /> : <Copy size={13} aria-hidden="true" />}
                </button>
                {copied && (
                  <span className="sr-only" role="status" aria-live="polite">
                    {isAr ? 'تم نسخ محتوى الملف إلى الحافظة' : 'File content copied to the clipboard'}
                  </span>
                )}
                  </>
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
                <div role="status" className="flex items-center justify-center h-full gap-2 text-[var(--ac-text-dim)]">
                  <RefreshCw size={16} className="animate-spin text-[var(--ac-gold)]" />
                  <span>{isAr ? 'جاري قراءة محتوى الملف…' : 'Reading file contents…'}</span>
                </div>
              ) : readError ? (
                <div className="flex h-full flex-col items-start justify-center gap-3 p-4 text-sm text-[var(--ac-danger)]">
                  <p role="alert" className="break-words">{readError}</p>
                  {opensWithDefaultApp && onOpenArtifact && (
                    <button
                      type="button"
                      onClick={() => onOpenArtifact(selectedFile, workingDir)}
                      className="inline-flex min-h-11 items-center gap-2 rounded-md border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-3 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                    >
                      <ExternalLink size={13} aria-hidden="true" />
                      {isAr ? 'فتح بالتطبيق الافتراضي' : 'Open with default app'}
                    </button>
                  )}
                  {connectionStatus !== 'connected' && (
                    <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                      {isAr
                        ? 'أعد الاتصال بالمحرك قبل إعادة تحميل الملف.'
                        : 'Reconnect the engine before retrying the file load.'}
                    </p>
                  )}
                  <button
                    type="button"
                    onClick={() => { void handleSelectFile(selectedFile, isEditMode); }}
                    disabled={connectionStatus !== 'connected'}
                    className="inline-flex min-h-11 items-center gap-2 rounded-md border border-[var(--ac-danger-border)] bg-[var(--ac-danger-bg)] px-3 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:cursor-not-allowed disabled:opacity-50"
                  >
                    <RefreshCw size={13} aria-hidden="true" />
                    {isAr ? 'إعادة تحميل الملف' : 'Retry loading file'}
                  </button>
                </div>
              ) : isEditMode ? (
                <textarea
                  ref={editorRef}
                  aria-label={isAr ? 'محرّر الملف' : 'File editor'}
                  readOnly={isSaving}
                  value={editorContent}
                  onChange={e => setEditorContent(e.target.value)}
                  spellCheck={false}
                  dir="ltr"
                  className="w-full h-full p-4 bg-[var(--ac-bg-window)] text-[var(--ac-text)] font-mono text-xs leading-relaxed outline-none resize-none selection:bg-ac-gold/30 focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                  style={{ fontFamily: 'var(--ac-font-code)', tabSize: 2 }}
                />
              ) : htmlSelected && renderHtml && originalContent !== null ? (
                <HtmlPreview source={editorContent} title={selectedFile} />
              ) : editorContent.length > OUTPUT_PAGE_SIZE ? (
                <OutputView text={editorContent} isAr={isAr} source />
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
            <button
              type="button"
              disabled={!workingDir || connectionStatus !== 'connected'}
              onClick={() => startAction({ type: 'create_file', basePath: '' })}
              className="ac-pbtn mb-3"
            >
              <FilePlus size={14} aria-hidden="true" />
              {isAr ? 'إنشاء ملف جديد' : 'Create a new file'}
            </button>
            <div className="flex items-center gap-2 text-xs font-mono text-[var(--ac-text-muted)] px-3 py-1.5 rounded-lg bg-[var(--ac-control)] border border-[var(--ac-border-subtle)]">
              <span>{isAr ? 'فتح سريع:' : 'Quick Open:'}</span>
              <kbd className="px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border)] text-[var(--ac-gold)] font-bold">
                Ctrl+P
              </kbd>
            </div>
          </div>
        )}
      </div>
      {workspaceSwitching && (
        <div role="status" aria-live="polite" className="absolute inset-0 z-30 grid place-items-center bg-[var(--ac-bg-window)]/75 backdrop-blur-[1px]">
          <span className="inline-flex items-center gap-2 rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-4 py-3 text-sm font-medium text-[var(--ac-text)] shadow-xl">
            <Loader2 size={15} className="animate-spin text-[var(--ac-gold)]" aria-hidden="true" />
            {isAr ? 'جارٍ تبديل مساحة العمل…' : 'Switching workspace…'}
          </span>
        </div>
      )}
    </div>
    {discardIntent && (
      <DiscardEditsDialog
        path={discardIntent.path}
        isAr={isAr}
        onCancel={() => setDiscardIntent(null)}
        onConfirm={() => {
          const proceed = discardIntent.proceed;
          setDiscardIntent(null);
          proceed();
        }}
      />
    )}
    </>
  );
});

function DiscardEditsDialog({ path, isAr, onCancel, onConfirm }: {
  path: string;
  isAr: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const titleId = React.useId();
  const descriptionId = React.useId();
  const dialogRef = useDialogA11y(onCancel);
  return (
    <div className="ac-backdrop fixed inset-0 z-[70] grid place-items-center p-4">
      <section ref={dialogRef} role="alertdialog" aria-modal="true" aria-labelledby={titleId} aria-describedby={descriptionId}
        tabIndex={-1} className="ac-dialog w-full max-w-md p-5">
        <h2 id={titleId} className="text-base font-semibold text-[var(--ac-text)]">
          {isAr ? 'تجاهل التعديلات غير المحفوظة؟' : 'Discard unsaved changes?'}
        </h2>
        <p id={descriptionId} className="mt-2 text-sm text-[var(--ac-text-muted)]">
          {isAr ? 'ستفقد التعديلات على هذا الملف:' : 'Your edits to this file will be lost:'}
        </p>
        <p dir="auto" className="mt-1 break-all font-mono text-xs text-[var(--ac-text)]">{path}</p>
        <div className="mt-5 flex flex-wrap justify-end gap-2">
          <button type="button" onClick={onCancel}
            className="min-h-11 rounded-lg border border-[var(--ac-border)] px-3 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]">
            {isAr ? 'متابعة التحرير' : 'Keep editing'}
          </button>
          <button type="button" onClick={onConfirm}
            className="min-h-11 rounded-lg bg-[var(--ac-danger-solid)] px-3 text-xs font-semibold text-[var(--ac-on-danger)] hover:brightness-110">
            {isAr ? 'تجاهل التعديلات' : 'Discard changes'}
          </button>
        </div>
      </section>
    </div>
  );
}

// Helper to render tree nodes recursively with Create / Rename / Delete hover actions
interface FileTreeProps {
  nodes: TreeNode[];
  depth: number;
  collapsedDirs: Record<string, boolean>;
  onToggleDir: (dirPath: string) => void;
  selectedFile: string | null;
  onSelectFile: (filePath: string) => void;
  onAction: (action: ExplorerAction) => void;
  isAr: boolean;
}

const FileTree = React.memo(function FileTree({
  nodes, depth, collapsedDirs, onToggleDir, selectedFile, onSelectFile, onAction, isAr,
}: FileTreeProps) {
  return nodes.map(node => {
    const isCollapsed = collapsedDirs[node.path];
    const isSelected = selectedFile !== null && sameFilePath(selectedFile, node.path);

    if (node.isDir) {
      return (
        <div key={node.path}>
          <div
            className="ac-file-tree-row group flex items-center justify-between rounded-md text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] transition-colors"
            style={{ paddingInlineStart: `${depth * 14 + 8}px` }}
          >
            <button
              type="button"
              aria-label={`${isAr ? 'مجلد' : 'Folder'} ${node.path}`}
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
                type="button"
                onClick={() => onAction({ type: 'create_file', basePath: node.path })}
                className="inline-flex min-h-8 min-w-8 items-center justify-center rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-gold)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                title={isAr ? 'ملف جديد هنا' : 'New file here'}
                aria-label={isAr ? `ملف جديد في ${node.path}` : `New file in ${node.path}`}
              >
                <FilePlus size={13} aria-hidden="true" />
              </button>
              <button
                type="button"
                onClick={() => onAction({ type: 'rename', targetPath: node.path })}
                className="inline-flex min-h-8 min-w-8 items-center justify-center rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                title={isAr ? 'إعادة تسمية' : 'Rename'}
                aria-label={isAr ? `إعادة تسمية ${node.path}` : `Rename ${node.path}`}
              >
                <Pencil size={13} aria-hidden="true" />
              </button>
              <button
                type="button"
                onClick={() => onAction({ type: 'delete', targetPath: node.path })}
                className="inline-flex min-h-8 min-w-8 items-center justify-center rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                title={isAr ? 'حذف' : 'Delete'}
                aria-label={isAr ? `حذف ${node.path}` : `Delete ${node.path}`}
              >
                <Trash2 size={13} aria-hidden="true" />
              </button>
            </div>
          </div>

          {!isCollapsed &&
            <FileTree
              nodes={node.orderedChildren}
              depth={depth + 1}
              collapsedDirs={collapsedDirs}
              onToggleDir={onToggleDir}
              selectedFile={selectedFile}
              onSelectFile={onSelectFile}
              onAction={onAction}
              isAr={isAr}
            />}
        </div>
      );
    }

    return (
      <div
        key={node.path}
        className={cn(
          'ac-file-tree-row group flex items-center justify-between px-2 py-1 rounded-md text-xs cursor-pointer transition-all',
          isSelected
            ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] font-bold border border-[var(--ac-border-glow)] shadow-sm'
            : 'text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)] hover:text-[var(--ac-text)] border border-transparent',
        )}
        style={{ paddingInlineStart: `${depth * 14 + 20}px` }}
      >
        <button
          type="button"
          aria-label={node.path}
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
            type="button"
            onClick={() => onAction({ type: 'rename', targetPath: node.path })}
            className="inline-flex min-h-8 min-w-8 items-center justify-center rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
            title={isAr ? 'إعادة تسمية' : 'Rename'}
            aria-label={isAr ? `إعادة تسمية ${node.path}` : `Rename ${node.path}`}
          >
            <Pencil size={13} aria-hidden="true" />
          </button>
          <button
            type="button"
            onClick={() => onAction({ type: 'delete', targetPath: node.path })}
            className="inline-flex min-h-8 min-w-8 items-center justify-center rounded hover:bg-[var(--ac-control-hover)] text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
            title={isAr ? 'حذف' : 'Delete'}
            aria-label={isAr ? `حذف ${node.path}` : `Delete ${node.path}`}
          >
            <Trash2 size={13} aria-hidden="true" />
          </button>
        </div>
      </div>
    );
  });
});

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
