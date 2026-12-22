import { useState, useMemo, useEffect, useCallback, useRef } from 'react';
import {
  GitPullRequest,
  Check,
  Columns,
  AlignLeft,
  FileCode,
  Copy,
  ArrowRight,
  RefreshCw,
  CheckCircle2,
  Loader2,
  Search,
  Plus,
  Minus,
  Undo2,
  GitCommit,
  AlertCircle,
} from 'lucide-react';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge, type ConnectionStatus } from '../../services/bridge';

export type DiffViewMode = 'unified' | 'split';

export interface DiffFile {
  oldPath: string;
  newPath: string;
  status: 'modified' | 'added' | 'deleted';
  staged?: boolean;
  unstaged?: boolean;
  additions: number;
  deletions: number;
  patch: string;
}

interface DiffViewerProps {
  className?: string;
  workspaceDir: string;
  connectionStatus: ConnectionStatus;
  files?: DiffFile[];
  title?: string;
}

interface ParsedLine {
  type: 'add' | 'del' | 'normal' | 'hunk';
  content: string;
  oldNum?: number;
  newNum?: number;
}

function parsePatch(patch: string): ParsedLine[] {
  const lines = patch.replace(/\n$/, '').split('\n');
  const result: ParsedLine[] = [];

  let oldCounter = 0;
  let newCounter = 0;

  for (const line of lines) {
    if (line.startsWith('@@')) {
      const match = line.match(/@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
      if (match) {
        oldCounter = parseInt(match[1], 10);
        newCounter = parseInt(match[2], 10);
      }
      result.push({ type: 'hunk', content: line });
    } else if (line.startsWith('+')) {
      result.push({
        type: 'add',
        content: line.slice(1),
        newNum: newCounter++,
      });
    } else if (line.startsWith('-')) {
      result.push({
        type: 'del',
        content: line.slice(1),
        oldNum: oldCounter++,
      });
    } else if (line.startsWith(' ')) {
      result.push({
        type: 'normal',
        content: line.slice(1),
        oldNum: oldCounter++,
        newNum: newCounter++,
      });
    }
  }

  return result;
}

/** Parses raw git diff and git status output into structured DiffFile array */
export function parseGitUnifiedDiff(rawDiff: string, statusText?: string): DiffFile[] {
  const files: DiffFile[] = [];
  const normalizedDiff = rawDiff.replace(/\n$/, '');

  if (normalizedDiff) {
    const rawChunks = normalizedDiff.split(/^diff --git /m);
    for (const chunk of rawChunks) {
      if (!chunk.trim()) continue;

      const lines = chunk.split('\n');
      const headerLine = lines[0] || '';
      const headerPaths = headerLine.match(/^"?a\/(.*?)"? "?b\/(.*?)"?$/);
      const filePath = (prefix: string, fallback?: string) => {
        const path = lines.find(line => line.startsWith(prefix))?.slice(prefix.length).replace(/\t$/, '');
        if (!path || path === '/dev/null') return fallback;
        return path.replace(/^"(.*)"$/, '$1').replace(/^[ab]\//, '');
      };
      const oldPath = lines.find(line => line.startsWith('rename from '))?.slice(12)
        || filePath('--- ', headerPaths?.[1]) || 'file';
      const newPath = lines.find(line => line.startsWith('rename to '))?.slice(10)
        || filePath('+++ ', headerPaths?.[2]) || oldPath;

      let status: 'modified' | 'added' | 'deleted' = 'modified';
      if (chunk.includes('new file mode')) {
        status = 'added';
      } else if (chunk.includes('deleted file mode')) {
        status = 'deleted';
      }

      let additions = 0;
      let deletions = 0;
      const firstHunkIdx = lines.findIndex(line => line.startsWith('@@ '));
      if (firstHunkIdx >= 0) {
        for (const line of lines.slice(firstHunkIdx)) {
          if (line.startsWith('+')) additions++;
          else if (line.startsWith('-')) deletions++;
        }
      }
      const patch = firstHunkIdx >= 0 ? lines.slice(firstHunkIdx).join('\n') : chunk;

      files.push({
        oldPath,
        newPath,
        status,
        unstaged: true,
        additions,
        deletions,
        patch,
      });
    }
  }

  if (statusText) {
    const nulSeparated = statusText.includes('\0');
    const statusLines = statusText.split(nulSeparated ? '\0' : '\n');
    const byPath = new Map(files.map(file => [file.newPath, file]));

    for (let index = 0; index < statusLines.length; index++) {
      const line = statusLines[index];
      const code = line.slice(0, 2);
      const rawPath = line.slice(3);
      if (!rawPath) continue;
      if (nulSeparated && /[RC]/.test(code)) index++;
      const filePath = nulSeparated ? rawPath : rawPath.split(' -> ').pop()!.replace(/^"(.*)"$/, '$1');
      const x = code[0] ?? ' ';
      const y = code[1] ?? ' ';
      const isStaged = x !== ' ' && x !== '?';
      const isUnstaged = y !== ' ' || code === '??';

      const existing = byPath.get(filePath);
      if (existing) {
        existing.staged = isStaged;
        existing.unstaged = isUnstaged;
        continue;
      }

      if (code === '??') {
        const entry: DiffFile = {
          oldPath: filePath,
          newPath: filePath,
          status: 'added',
          staged: false,
          unstaged: true,
          additions: 1,
          deletions: 0,
          patch: `@@ -0,0 +1,1 @@\n+[Untracked workspace file: ${filePath}]`,
        };
        files.push(entry);
        byPath.set(filePath, entry);
      } else if (code.includes('D')) {
        const entry: DiffFile = {
          oldPath: filePath,
          newPath: filePath,
          status: 'deleted',
          staged: isStaged,
          unstaged: isUnstaged,
          additions: 0,
          deletions: 1,
          patch: `@@ -1,1 +0,0 @@\n-[Deleted file: ${filePath}]`,
        };
        files.push(entry);
        byPath.set(filePath, entry);
      } else {
        const entry: DiffFile = {
          oldPath: filePath,
          newPath: filePath,
          status: isStaged && x === 'A' ? 'added' : 'modified',
          staged: isStaged,
          unstaged: isUnstaged,
          additions: 1,
          deletions: 0,
          patch: `@@ -1,1 +1,1 @@\n [Changed in git (${code.trim()}): ${filePath}]`,
        };
        files.push(entry);
        byPath.set(filePath, entry);
      }
    }
  }

  return files;
}

export function DiffViewer({
  className,
  workspaceDir,
  connectionStatus,
  files: propsFiles,
  title = 'Git Diff & Workspace Changes',
}: DiffViewerProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';

  const [liveFiles, setLiveFiles] = useState<DiffFile[]>([]);
  const [isLoading, setIsLoading] = useState(false);
  const [gitBusy, setGitBusy] = useState(false);
  const gitPending = useRef(false);
  const [gitFeedback, setGitFeedback] = useState<{ ok: boolean; text: string } | null>(null);
  const [commitMessage, setCommitMessage] = useState('');
  const [confirmDiscardPath, setConfirmDiscardPath] = useState<string | null>(null);
  const [loadError, setLoadError] = useState('');
  const diffSequence = useRef(0);
  const gitActionSequence = useRef(0);
  const workspaceDirRef = useRef(workspaceDir);
  workspaceDirRef.current = workspaceDir;
  const [viewMode, setViewMode] = useState<DiffViewMode>('unified');
  const [selectedFileIdx, setSelectedFileIdx] = useState(0);
  const [fileFilter, setFileFilter] = useState('');
  const fileFilterRef = useRef(fileFilter);
  fileFilterRef.current = fileFilter;
  const selectedFilePathRef = useRef<string | undefined>(undefined);
  const fileFilterInputRef = useRef<HTMLInputElement>(null);
  const discardTriggerRef = useRef<HTMLButtonElement | null>(null);
  const discardConfirmRef = useRef<HTMLButtonElement | null>(null);
  const [copyFeedback, setCopyFeedback] = useState<'idle' | 'copied' | 'failed'>('idle');
  const copyTimer = useRef<number | undefined>(undefined);
  const copySequence = useRef(0);
  useEffect(() => () => {
    copySequence.current++;
    window.clearTimeout(copyTimer.current);
  }, []);

  const refreshDiffs = useCallback(async () => {
    if (!workspaceDir || connectionStatus !== 'connected') return;
    const request = ++diffSequence.current;
    setIsLoading(true);
    setLoadError('');
    try {
      const { diff, status } = await bridge.fetchDiff(workspaceDir);
      if (diffSequence.current !== request) return;
      const parsed = parseGitUnifiedDiff(diff, status);
      const selectedPath = selectedFilePathRef.current;
      const query = fileFilterRef.current.trim().toLowerCase();
      const matchingFiles = query
        ? parsed.filter(file => file.newPath.toLowerCase().includes(query) || file.oldPath.toLowerCase().includes(query))
        : parsed;
      setLiveFiles(parsed);
      setSelectedFileIdx(selectedPath
        ? Math.max(0, matchingFiles.findIndex(file => file.newPath === selectedPath))
        : 0);
    } catch (error) {
      if (diffSequence.current !== request) return;
      setLoadError(error instanceof Error ? error.message : String(error));
    } finally {
      if (diffSequence.current === request) setIsLoading(false);
    }
  }, [workspaceDir, connectionStatus]);

  useEffect(() => {
    if (!propsFiles) void refreshDiffs();
    return () => { diffSequence.current++; };
  }, [refreshDiffs, propsFiles]);

  // A retained snapshot is useful during a failed refresh, but it must never
  // appear under a different workspace while that workspace is loading.
  useEffect(() => {
    setLiveFiles([]);
    setLoadError('');
    setSelectedFileIdx(0);
    selectedFilePathRef.current = undefined;
  }, [workspaceDir]);

  useEffect(() => {
    gitActionSequence.current++;
    gitPending.current = false;
    setGitBusy(false);
    setGitFeedback(null);
    setConfirmDiscardPath(null);
  }, [workspaceDir]);

  useEffect(() => {
    if (confirmDiscardPath) discardConfirmRef.current?.focus({ preventScroll: true });
  }, [confirmDiscardPath]);

  const cancelDiscardConfirmation = () => {
    setConfirmDiscardPath(null);
    window.requestAnimationFrame(() => {
      if (discardTriggerRef.current?.isConnected) discardTriggerRef.current.focus({ preventScroll: true });
    });
  };

  const files = propsFiles ?? liveFiles;

  const filteredFiles = useMemo(() => {
    if (!fileFilter.trim()) return files;
    const q = fileFilter.toLowerCase().trim();
    return files.filter(f => f.newPath.toLowerCase().includes(q) || f.oldPath.toLowerCase().includes(q));
  }, [files, fileFilter]);

  const currentSelectedFileIdx = Math.min(selectedFileIdx, Math.max(0, filteredFiles.length - 1));
  const activeFile = filteredFiles[currentSelectedFileIdx];
  selectedFilePathRef.current = activeFile?.newPath;
  const parsedLines = useMemo(() => parsePatch(activeFile?.patch || ''), [activeFile]);

  const totalAdditions = useMemo(() => files.reduce((acc, f) => acc + f.additions, 0), [files]);
  const totalDeletions = useMemo(() => files.reduce((acc, f) => acc + f.deletions, 0), [files]);
  const stagedCount = useMemo(() => files.filter(f => f.staged).length, [files]);

  const runGitAction = async (
    op: 'stage' | 'unstage' | 'discard' | 'commit',
    path?: string,
    message?: string,
  ) => {
    if (gitPending.current || connectionStatus !== 'connected') return;
    const actionWorkspace = workspaceDir;
    const request = ++gitActionSequence.current;
    gitPending.current = true;
    setGitBusy(true);
    setGitFeedback(null);
    try {
      const res = await bridge.gitAction(op, path, message);
      if (gitActionSequence.current !== request || workspaceDirRef.current !== actionWorkspace) return;
      const summaryText = res.stdout?.trim() || res.stderr?.trim() || (isAr ? 'تم تنفيذ عملية Git بنجاح' : `Git ${op} completed`);
      setGitFeedback({
        ok: res.ok !== false,
        text: summaryText,
      });
      if (op === 'commit' && res.ok !== false) {
        setCommitMessage(current => current.trim() === message ? '' : current);
      }
      if (op === 'discard' && res.ok !== false) {
        setConfirmDiscardPath(current => current === path ? null : current);
      }
      await refreshDiffs();
    } catch (err) {
      if (gitActionSequence.current !== request || workspaceDirRef.current !== actionWorkspace) return;
      setGitFeedback({
        ok: false,
        text: err instanceof Error ? err.message : String(err),
      });
    } finally {
      if (gitActionSequence.current === request && workspaceDirRef.current === actionWorkspace) {
        gitPending.current = false;
        setGitBusy(false);
      }
    }
  };

  const handleCopyPatch = async () => {
    if (!activeFile) return;
    const request = ++copySequence.current;
    window.clearTimeout(copyTimer.current);
    let copied = false;
    try { copied = await copyTextToClipboard(activeFile.patch); } catch { copied = false; }
    if (request !== copySequence.current) return;
    setCopyFeedback(copied ? 'copied' : 'failed');
    copyTimer.current = window.setTimeout(() => {
      if (request === copySequence.current) setCopyFeedback('idle');
    }, copied ? 2000 : 3000);
  };

  return (
    <div
      className={cn(
        'flex flex-col bg-[var(--ac-bg-window)] border border-[var(--ac-border)] ac-diff-view overflow-hidden h-full',
        className,
      )}
      dir={dir}
    >
      {/* Top Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 bg-[var(--ac-bg-code)] border-b border-[var(--ac-border)]">
        <div className="flex items-center gap-2.5">
          <div className="p-1.5 rounded-lg bg-ac-gold/10 border border-ac-gold/20 text-ac-gold">
            <GitPullRequest className="w-4 h-4" />
          </div>
          <div>
            <h3 className="text-sm font-semibold text-[var(--ac-text)] flex items-center gap-2">
              <span>{isAr ? 'فاحص فروقات الكود والتحكم في Git' : title}</span>
              <span className="text-xs font-mono font-normal text-[var(--ac-text-muted)]">
                ({files.length} {files.length === 1 ? (isAr ? 'ملف' : 'file') : (isAr ? 'ملفات' : 'files')})
              </span>
              {isLoading && <Loader2 size={13} className="animate-spin text-ac-gold" />}
            </h3>
            <div className="flex items-center gap-2 text-xs font-mono mt-0.5">
              <span className="text-[var(--ac-success)] font-medium">+{totalAdditions}</span>
              <span className="text-[var(--ac-danger)] font-medium">-{totalDeletions}</span>
              <span className="text-[var(--ac-text-dim)]">•</span>
              <span className="text-[var(--ac-info)]">{stagedCount} {isAr ? 'مجهّز' : 'staged'}</span>
              <span className="text-[var(--ac-text-dim)]">•</span>
              <span className="text-[var(--ac-text-muted)] truncate max-w-xs">{workspaceDir || 'workspace'}</span>
            </div>
          </div>
        </div>

        {/* View mode toggle, Refresh, Stage All */}
        <div className="flex items-center gap-2 flex-wrap">
          <button
            onClick={refreshDiffs}
            disabled={isLoading || !workspaceDir || connectionStatus !== 'connected'}
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-[var(--ac-bg-surface)] hover:bg-[var(--ac-bg-elevated)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] transition-colors cursor-pointer"
            title={isAr ? 'تحديث فروقات شجرة العمل من Git' : 'Refresh Working Tree Diffs'}
          >
            <RefreshCw size={13} className={cn(isLoading && 'animate-spin text-ac-gold')} />
            <span className="hidden sm:inline">{isAr ? 'تحديث' : 'Refresh'}</span>
          </button>

          <div className="flex items-center bg-[var(--ac-bg-surface)] p-0.5 rounded-lg border border-[var(--ac-border-subtle)]">
            <button
              type="button"
              onClick={() => setViewMode('unified')}
              aria-pressed={viewMode === 'unified'}
              aria-label={isAr ? 'عرض موحّد للفروقات' : 'Show unified diff'}
              className={cn(
                'flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium transition-all cursor-pointer',
                viewMode === 'unified'
                  ? 'bg-[var(--ac-bg-elevated)] text-ac-gold shadow-sm'
                  : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
              )}
            >
              <AlignLeft className="w-3.5 h-3.5" />
              <span>{isAr ? 'موحّد' : 'Unified'}</span>
            </button>
            <button
              type="button"
              onClick={() => setViewMode('split')}
              aria-pressed={viewMode === 'split'}
              aria-label={isAr ? 'عرض مقسوم للفروقات' : 'Show split diff'}
              className={cn(
                'flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-medium transition-all cursor-pointer',
                viewMode === 'split'
                  ? 'bg-[var(--ac-bg-elevated)] text-ac-gold shadow-sm'
                  : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]',
              )}
            >
              <Columns className="w-3.5 h-3.5" />
              <span>{isAr ? 'مقسوم' : 'Split'}</span>
            </button>
          </div>

          <button
            onClick={handleCopyPatch}
            disabled={!activeFile}
            aria-label={isAr ? 'نسخ الفروقات' : 'Copy diff'}
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-[var(--ac-bg-surface)] hover:bg-[var(--ac-bg-elevated)] text-[var(--ac-text)] border border-[var(--ac-border-subtle)] transition-colors cursor-pointer disabled:opacity-50"
          >
            {copyFeedback === 'copied' ? <Check className="w-3.5 h-3.5 text-[var(--ac-success)]" /> : <Copy className="w-3.5 h-3.5" />}
            <span aria-live="polite">{copyFeedback === 'copied'
              ? (isAr ? 'تم النسخ' : 'Copied')
              : copyFeedback === 'failed'
                ? (isAr ? 'تعذر النسخ' : 'Copy failed')
                : (isAr ? 'نسخ' : 'Copy')}</span>
          </button>
          {copyFeedback === 'failed' && <span role="alert" className="sr-only">{isAr ? 'تعذر نسخ الفروقات إلى الحافظة.' : 'Could not copy the diff to the clipboard.'}</span>}

          {files.length > 0 && (propsFiles || connectionStatus === 'connected') && (
            <button
              onClick={() => runGitAction('stage')}
              disabled={gitBusy}
              className="flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-[var(--ac-success-bg)] hover:brightness-110 text-[var(--ac-success)] border border-[var(--ac-success-border)] transition-all cursor-pointer disabled:opacity-40"
              title={isAr ? 'تجهيز جميع الملفات (git add -A)' : 'Stage all changes'}
            >
              <Plus className="w-3.5 h-3.5" />
              <span>{isAr ? 'تجهيز الكل' : 'Stage All'}</span>
            </button>
          )}
        </div>
      </div>

      {/* Commit Bar */}
      {files.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 px-4 py-2 bg-[var(--ac-bg-surface)] border-b border-[var(--ac-border)]">
          <GitCommit className="w-4 h-4 text-[var(--ac-gold)] shrink-0" />
          <input
            type="text"
            aria-label={isAr ? 'رسالة الالتزام' : 'Commit message'}
            value={commitMessage}
            onChange={e => setCommitMessage(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229
                && !gitBusy && stagedCount > 0 && commitMessage.trim()) {
                e.preventDefault();
                runGitAction('commit', undefined, commitMessage.trim());
              }
            }}
            placeholder={isAr ? 'رسالة الالتزام (Commit message)…' : 'Commit message for staged changes…'}
            className="flex-1 min-w-0 bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] rounded-lg px-3 py-1.5 text-xs text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] outline-none focus:border-[var(--ac-gold)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
          />
          <button
            onClick={() => commitMessage.trim() && runGitAction('commit', undefined, commitMessage.trim())}
            disabled={gitBusy || !commitMessage.trim() || stagedCount === 0}
            className="flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-bold bg-[var(--ac-gold)] hover:bg-[var(--ac-gold-bright)] text-[var(--ac-gold-text)] disabled:opacity-40 cursor-pointer transition-all"
            title={stagedCount === 0 ? (isAr ? 'جهّز ملفاً واحداً على الأقل أولاً' : 'Stage at least one file first') : undefined}
          >
            {gitBusy ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Check className="w-3.5 h-3.5" />}
            <span>{isAr ? 'التزام (Commit)' : 'Commit'}</span>
          </button>
        </div>
      )}

      {/* Real Git Feedback Banner */}
      {gitFeedback && (
        <div
          role={gitFeedback.ok ? 'status' : 'alert'}
          className={cn(
            'px-4 py-2 border-b flex items-center justify-between gap-2 text-xs font-mono',
            gitFeedback.ok
              ? 'bg-[var(--ac-success-bg)] border-[var(--ac-success-border)] text-[var(--ac-success)]'
              : 'bg-[var(--ac-danger-bg)] border-[var(--ac-danger-border)] text-[var(--ac-danger)]',
          )}
        >
          <div className="flex items-center gap-2 min-w-0">
            {gitFeedback.ok ? <Check className="w-4 h-4 shrink-0" /> : <AlertCircle className="w-4 h-4 shrink-0" />}
            <span className="min-w-0 break-words whitespace-pre-wrap">{gitFeedback.text}</span>
          </div>
          <button aria-label={isAr ? 'إغلاق الرسالة' : 'Dismiss Git message'} onClick={() => setGitFeedback(null)} className="text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] text-xs">
            ×
          </button>
        </div>
      )}

      {!propsFiles && loadError && files.length > 0 && (
        <div role="alert" className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--ac-danger-border)] bg-[var(--ac-danger-bg)] px-4 py-2 text-xs text-[var(--ac-danger)]">
          <span className="min-w-0 break-words">{isAr
            ? `تعذّر تحديث تغييرات Git؛ المعروض هو آخر إصدار تم تحميله. ${loadError}`
            : `Could not refresh Git changes; showing the last loaded snapshot. ${loadError}`}</span>
          <button
            type="button"
            onClick={() => { void refreshDiffs(); }}
            disabled={isLoading || connectionStatus !== 'connected'}
            className="inline-flex min-h-9 shrink-0 items-center gap-1.5 rounded-md border border-[var(--ac-danger-border)] px-2.5 font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:cursor-wait disabled:opacity-50"
          >
            <RefreshCw size={12} aria-hidden="true" className={cn(isLoading && 'animate-spin')} />
            {isAr ? 'إعادة المحاولة' : 'Retry refresh'}
          </button>
        </div>
      )}

      {!propsFiles && workspaceDir && connectionStatus === 'connected' && isLoading && files.length === 0 && (
        <div role="status" aria-live="polite" className="flex flex-1 items-center justify-center gap-2 p-6 text-sm text-[var(--ac-text-muted)]">
          <Loader2 size={16} aria-hidden="true" className="animate-spin text-ac-gold" />
          {isAr ? 'جارٍ تحميل تغييرات Git…' : 'Loading Git changes…'}
        </div>
      )}

      {/* Empty State: Working tree clean */}
      {!propsFiles && files.length === 0 && (!workspaceDir || connectionStatus !== 'connected' || loadError) && (
        <div className="flex-1 grid place-items-center p-6 text-center">
          <div className="space-y-2 max-w-xl">
            <h2 className="font-semibold">{isAr ? 'تعذر عرض تغييرات Git' : 'Git changes unavailable'}</h2>
            <p role={loadError ? 'alert' : 'status'} className="text-sm text-[var(--ac-text-muted)] break-words">
              {!workspaceDir ? (isAr ? 'افتح مجلد مستودع Git أولاً.' : 'Open a Git workspace to see changes.')
                : connectionStatus !== 'connected' ? (isAr ? 'بانتظار الاتصال المحلي…' : 'Waiting for the local connection…') : loadError}
            </p>
            {loadError && (
              <>
                {connectionStatus !== 'connected' && (
                  <p role="status" className="text-xs text-[var(--ac-text-muted)]">
                    {isAr
                      ? 'أعد الاتصال بالمحرك قبل إعادة المحاولة.'
                      : 'Reconnect the engine before retrying.'}
                  </p>
                )}
                <button
                  type="button"
                  onClick={() => { void refreshDiffs(); }}
                  disabled={isLoading || connectionStatus !== 'connected'}
                  className="mx-auto inline-flex min-h-11 items-center gap-2 rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-4 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:cursor-wait disabled:opacity-50"
                >
                  <RefreshCw size={13} aria-hidden="true" className={cn(isLoading && 'animate-spin')} />
                  {isLoading ? (isAr ? 'جارٍ إعادة المحاولة…' : 'Retrying…') : (isAr ? 'إعادة المحاولة' : 'Retry')}
                </button>
              </>
            )}
          </div>
        </div>
      )}
      {files.length === 0 && !isLoading && !loadError && (propsFiles || (workspaceDir && connectionStatus === 'connected')) && (
        <div className="flex-1 flex flex-col items-center justify-center p-8 text-center bg-[var(--ac-bg-canvas)]">
          <div className="w-14 h-14 rounded-2xl bg-[var(--ac-success-bg)] border border-[var(--ac-success-border)] flex items-center justify-center text-[var(--ac-success)] mb-4 shadow-inner">
            <CheckCircle2 size={28} />
          </div>
          <h4 className="text-base font-bold text-[var(--ac-text)]">
            {isAr ? 'شجرة العمل نظيفة' : 'Working Tree Clean'}
          </h4>
          <p className="text-xs text-[var(--ac-text-muted)] mt-1 max-w-md">
            {isAr
              ? 'لا توجد تعديلات غير محفوظة أو ملفات معلقة في مستودع Git الحالي.'
            : 'All working tree changes are committed. No unstaged or modified files in the current workspace.'}
          </p>
          <div className="mt-4 flex items-center gap-2">
            <button
              onClick={refreshDiffs}
              className="flex items-center gap-2 px-4 py-2 rounded-xl text-xs font-semibold bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] border border-[var(--ac-border-glow)] hover:brightness-110 transition-all cursor-pointer"
            >
              <RefreshCw size={14} />
              <span>{isAr ? 'إعادة الفحص الآن' : 'Check Git Status Again'}</span>
            </button>
          </div>
        </div>
      )}

      {/* Modified Files View */}
      {files.length > 0 && (
        <div className="flex-1 flex flex-col overflow-hidden">
          {/* File Tabs & Search */}
          <div className="flex items-center justify-between gap-2 px-3 py-1.5 bg-[var(--ac-bg-sidebar)] border-b border-[var(--ac-border-subtle)]">
            <div className="flex items-center gap-1 overflow-x-auto no-scrollbar flex-1">
              {filteredFiles.map((file, idx) => {
                const isSelected = currentSelectedFileIdx === idx;
                const fileName = file.newPath.split(/[\\/]/).pop() || file.newPath;
                return (
                  <button
                    key={file.newPath}
                    onClick={() => {
                      setSelectedFileIdx(idx);
                      setConfirmDiscardPath(null);
                    }}
                    title={file.newPath}
                    aria-label={isAr
                      ? `${file.newPath}، ${file.additions} إضافات، ${file.deletions} عمليات حذف`
                      : `${file.newPath}, ${file.additions} additions, ${file.deletions} deletions`}
                    className={cn(
                      'flex items-center gap-2 px-3 py-1.5 rounded-lg text-xs font-mono transition-all shrink-0 cursor-pointer',
                      isSelected
                        ? 'bg-[var(--ac-control-hover)] text-[var(--ac-text)] border border-[var(--ac-border-glow)] font-semibold shadow-sm'
                        : 'text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]',
                    )}
                  >
                    <FileCode
                      className={cn(
                        'w-3.5 h-3.5',
                        file.status === 'added'
                          ? 'text-[var(--ac-success)]'
                          : file.status === 'deleted'
                            ? 'text-[var(--ac-danger)]'
                            : 'text-ac-gold',
                      )}
                    />
                    <span className="truncate max-w-[160px]">{fileName}</span>
                    {file.staged && (
                      <span
                        aria-label={isAr ? 'تغييرات مجهّزة' : 'Staged changes'}
                        title={isAr ? 'تغييرات مجهّزة' : 'Staged changes'}
                        className="px-1 rounded bg-[var(--ac-success-bg)] text-[var(--ac-success)] text-[9px] font-bold"
                      >
                        S
                      </span>
                    )}
                    <span className="text-[10px] text-[var(--ac-success)] font-semibold">+{file.additions}</span>
                    <span className="text-[10px] text-[var(--ac-danger)] font-semibold">-{file.deletions}</span>
                  </button>
                );
              })}
            </div>

            {files.length > 3 && (
              <div className="relative w-44 shrink-0">
                <Search size={12} aria-hidden="true" className="absolute start-2.5 top-1/2 -translate-y-1/2 text-[var(--ac-text-dim)]" />
                <input
                  ref={fileFilterInputRef}
                  type="text"
                  aria-label={isAr ? 'تصفية الملفات' : 'Filter files'}
                  value={fileFilter}
                  onChange={e => {
                    setFileFilter(e.target.value);
                    setSelectedFileIdx(0);
                    setConfirmDiscardPath(null);
                  }}
                  placeholder={isAr ? 'تصفية الملفات...' : 'Filter files...'}
                  className="w-full ps-7 pe-2 py-1 text-xs rounded-md bg-[var(--ac-bg-elevated)] border border-[var(--ac-border)] text-[var(--ac-text)] outline-none focus:border-[var(--ac-gold)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                />
              </div>
            )}
            {filteredFiles.length > 0 && (
              <span aria-live="polite" className="shrink-0 text-[10px] tabular-nums text-[var(--ac-text-dim)]">
                {isAr
                  ? `${currentSelectedFileIdx + 1} من ${filteredFiles.length}`
                  : `${currentSelectedFileIdx + 1} / ${filteredFiles.length}`}
              </span>
            )}
          </div>

          {filteredFiles.length === 0 && fileFilter.trim() && (
            <div role="status" className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center text-sm text-[var(--ac-text-muted)]">
              <span>{isAr ? 'لا توجد ملفات تطابق عامل التصفية.' : 'No files match this filter.'}</span>
              <button
                type="button"
                onClick={() => {
                  setFileFilter('');
                  setSelectedFileIdx(0);
                  fileFilterInputRef.current?.focus({ preventScroll: true });
                }}
                className="min-h-11 rounded-lg border border-[var(--ac-border)] px-3 text-xs font-semibold text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]"
              >
                {isAr ? 'مسح عامل التصفية' : 'Clear filter'}
              </button>
            </div>
          )}

          {/* Active File Path Sub-header + Per-file Git Actions */}
          {activeFile && (
            <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2 bg-[var(--ac-bg-window)] border-b border-[var(--ac-border-subtle)] text-xs font-mono text-[var(--ac-text-muted)] shrink-0">
              <div className="flex items-center gap-2 truncate">
                <span className="text-[var(--ac-text-dim)] uppercase text-[10px] px-1.5 py-0.5 rounded bg-[var(--ac-control)] border border-[var(--ac-border-subtle)]">
                  {isAr ? ({ added: 'مضاف', deleted: 'محذوف', modified: 'معدّل', renamed: 'معاد تسميته', copied: 'منسوخ' } as Record<string, string>)[activeFile.status] ?? activeFile.status : activeFile.status}
                </span>
                {activeFile.staged && (
                  <span className="rounded bg-[var(--ac-success-bg)] px-1.5 py-0.5 text-[10px] text-[var(--ac-success)]">
                    {isAr ? 'مجهّز' : 'Staged'}
                  </span>
                )}
                {activeFile.unstaged && (
                  <span className="rounded bg-[var(--ac-warning-bg)] px-1.5 py-0.5 text-[10px] text-[var(--ac-warning)]">
                    {isAr ? 'غير مجهّز' : 'Unstaged'}
                  </span>
                )}
                <span className="text-[var(--ac-text)] truncate">
                  {activeFile.oldPath !== activeFile.newPath ? activeFile.oldPath : activeFile.newPath}
                </span>
                {activeFile.oldPath !== activeFile.newPath && (
                  <>
                    <ArrowRight className="w-3 h-3 text-[var(--ac-text-dim)] shrink-0" />
                    <span className="text-ac-gold font-semibold truncate">{activeFile.newPath}</span>
                  </>
                )}
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {activeFile.unstaged !== false && (
                  <button
                    onClick={() => runGitAction('stage', activeFile.newPath)}
                    disabled={gitBusy}
                    className="flex items-center gap-1 px-2 py-1 rounded-md text-[11px] bg-[var(--ac-success-bg)] hover:brightness-110 text-[var(--ac-success)] border border-[var(--ac-success-border)] cursor-pointer disabled:opacity-40"
                  >
                    <Plus size={12} />
                    <span>{isAr ? 'تجهيز' : 'Stage'}</span>
                  </button>
                )}

                {activeFile.staged && (
                  <button
                    onClick={() => runGitAction('unstage', activeFile.newPath)}
                    disabled={gitBusy}
                    className="flex items-center gap-1 px-2 py-1 rounded-md text-[11px] bg-[var(--ac-warning-bg)] hover:brightness-110 text-[var(--ac-warning)] border border-[var(--ac-warning-border)] cursor-pointer disabled:opacity-40"
                  >
                    <Minus size={12} />
                    <span>{isAr ? 'إلغاء التجهيز' : 'Unstage'}</span>
                  </button>
                )}

                {confirmDiscardPath === activeFile.newPath ? (
                  <div
                    role="group"
                    aria-label={isAr ? `تأكيد تجاهل تغييرات ${activeFile.newPath}` : `Confirm discarding changes to ${activeFile.newPath}`}
                    onKeyDown={event => {
                      if (event.key === 'Escape') {
                        event.preventDefault();
                        event.stopPropagation();
                        cancelDiscardConfirmation();
                      }
                    }}
                    className="flex flex-wrap items-center gap-1 bg-[var(--ac-danger-bg)] border border-[var(--ac-danger-border)] rounded-md px-2 py-1"
                  >
                    <span className="max-w-[12rem] [overflow-wrap:anywhere] text-[10px] text-[var(--ac-danger)]">
                      {isAr ? `تجاهل تغييرات ${activeFile.newPath}؟` : `Discard changes to ${activeFile.newPath}?`}
                    </span>
                    <button
                      type="button"
                      ref={discardConfirmRef}
                      onClick={() => runGitAction('discard', activeFile.newPath)}
                      disabled={gitBusy}
                      className="text-[10px] font-bold text-[var(--ac-danger)] hover:underline px-1"
                    >
                      {isAr ? 'تجاهل التغييرات' : 'Discard changes'}
                    </button>
                    <button
                      type="button"
                      onClick={cancelDiscardConfirmation}
                      className="text-[10px] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] px-1"
                    >
                      {isAr ? 'إلغاء' : 'Cancel'}
                    </button>
                  </div>
                ) : (
                  <button
                    ref={discardTriggerRef}
                    type="button"
                    onClick={() => setConfirmDiscardPath(activeFile.newPath)}
                    disabled={gitBusy}
                    className="flex items-center gap-1 px-2 py-1 rounded-md text-[11px] bg-[var(--ac-danger-bg)] hover:brightness-110 text-[var(--ac-danger)] border border-[var(--ac-danger-border)] cursor-pointer disabled:opacity-40"
                  >
                    <Undo2 size={12} />
                    <span>{isAr ? 'تجاهل التغييرات' : 'Discard'}</span>
                  </button>
                )}
              </div>
            </div>
          )}

          {/* Diff Content View */}
          {activeFile && (
            <div
              className="flex-1 overflow-auto p-2 font-mono text-xs leading-relaxed"
              style={{ fontFamily: 'var(--ac-font-code)' }}
              dir="ltr"
            >
            {parsedLines.length === 0 ? (
              <div role="status" className="flex min-h-40 items-center justify-center p-6 text-center font-sans text-sm text-[var(--ac-text-muted)]">
                {isAr
                  ? 'لا يتوفر عرض نصي لهذا التغيير؛ قد يكون الملف ثنائيًا أو أن التغيير يقتصر على البيانات الوصفية.'
                  : 'No text preview is available for this change. The file may be binary, or the change may only affect metadata.'}
              </div>
            ) : viewMode === 'unified' ? (
              <div className="divide-y divide-[var(--ac-border-subtle)]">
                {parsedLines.map((line, idx) => {
                  if (line.type === 'hunk') {
                    return (
                      <div
                        key={idx}
                        className="py-1 px-3 bg-[var(--ac-bg-code)] text-[var(--ac-info)] font-mono text-[11px] select-none my-1 rounded border border-[var(--ac-info-border)] flex items-center gap-2"
                      >
                        <span className="opacity-60">@@</span>
                        <span>{line.content}</span>
                      </div>
                    );
                  }

                  const isAdd = line.type === 'add';
                  const isDel = line.type === 'del';

                  return (
                    <div
                      key={idx}
                      className={cn(
                        'flex items-stretch hover:bg-[var(--ac-control)] transition-colors group',
                        isAdd && 'bg-[var(--ac-diff-add-bg)] border-l-2 border-[var(--ac-diff-add-text)] text-[var(--ac-diff-add-text)]',
                        isDel && 'bg-[var(--ac-diff-del-bg)] border-l-2 border-[var(--ac-diff-del-text)] text-[var(--ac-diff-del-text)]',
                        !isAdd && !isDel && 'text-[var(--ac-text)]',
                      )}
                    >
                      <span className="w-10 shrink-0 text-right pr-2 text-[var(--ac-text-dim)] select-none group-hover:text-[var(--ac-text)] font-mono text-[11px]">
                        {line.oldNum ?? ''}
                      </span>
                      <span className="w-10 shrink-0 text-right pr-2 text-[var(--ac-text-dim)] select-none group-hover:text-[var(--ac-text)] font-mono text-[11px] border-r border-[var(--ac-border-subtle)]">
                        {line.newNum ?? ''}
                      </span>
                      <span
                        className={cn(
                          'w-6 shrink-0 text-center select-none font-bold',
                          isAdd && 'text-[var(--ac-success)]',
                          isDel && 'text-[var(--ac-danger)]',
                          !isAdd && !isDel && 'text-[var(--ac-text-dim)]',
                        )}
                      >
                        {isAdd ? '+' : isDel ? '-' : ' '}
                      </span>
                      <div className="flex-1 whitespace-pre overflow-x-auto py-0.5 pr-2 font-mono">
                        {line.content}
                      </div>
                    </div>
                  );
                })}
              </div>
            ) : (
              <div className="grid grid-cols-2 gap-2 h-full">
                <div className="border border-[var(--ac-border-subtle)] rounded bg-[var(--ac-bg-code)] overflow-auto divide-y divide-[var(--ac-border-subtle)]">
                  <div className="px-3 py-1 bg-[var(--ac-bg-surface)] text-[var(--ac-text-muted)] text-[11px] font-semibold border-b border-[var(--ac-border-subtle)] sticky top-0 z-10">
                    Original (Base)
                  </div>
                  {parsedLines
                    .filter(l => l.type !== 'add')
                    .map((line, idx) => (
                      <div
                        key={idx}
                        className={cn(
                          'flex items-stretch hover:bg-[var(--ac-control)]',
                          line.type === 'del' && 'bg-[var(--ac-diff-del-bg)] text-[var(--ac-diff-del-text)] border-l-2 border-[var(--ac-diff-del-text)]',
                          line.type === 'hunk' && 'bg-[var(--ac-bg-code)] text-[var(--ac-info)] text-[10px]',
                        )}
                      >
                        <span className="w-9 shrink-0 text-right pr-2 text-[var(--ac-text-dim)] select-none text-[11px] border-r border-[var(--ac-border-subtle)]">
                          {line.oldNum ?? ' '}
                        </span>
                        <span className="w-5 text-center text-[var(--ac-danger)] select-none">
                          {line.type === 'del' ? '-' : ' '}
                        </span>
                        <div className="flex-1 whitespace-pre overflow-x-auto py-0.5 pr-1">
                          {line.content}
                        </div>
                      </div>
                    ))}
                </div>

                <div className="border border-[var(--ac-border-subtle)] rounded bg-[var(--ac-bg-code)] overflow-auto divide-y divide-[var(--ac-border-subtle)]">
                  <div className="px-3 py-1 bg-[var(--ac-bg-surface)] text-[var(--ac-text-muted)] text-[11px] font-semibold border-b border-[var(--ac-border-subtle)] sticky top-0 z-10">
                    Working Tree (Modified)
                  </div>
                  {parsedLines
                    .filter(l => l.type !== 'del')
                    .map((line, idx) => (
                      <div
                        key={idx}
                        className={cn(
                          'flex items-stretch hover:bg-[var(--ac-control)]',
                          line.type === 'add' && 'bg-[var(--ac-diff-add-bg)] text-[var(--ac-diff-add-text)] border-l-2 border-[var(--ac-diff-add-text)]',
                          line.type === 'hunk' && 'bg-[var(--ac-bg-code)] text-[var(--ac-info)] text-[10px]',
                        )}
                      >
                        <span className="w-9 shrink-0 text-right pr-2 text-[var(--ac-text-dim)] select-none text-[11px] border-r border-[var(--ac-border-subtle)]">
                          {line.newNum ?? ' '}
                        </span>
                        <span className="w-5 text-center text-[var(--ac-success)] select-none">
                          {line.type === 'add' ? '+' : ' '}
                        </span>
                        <div className="flex-1 whitespace-pre overflow-x-auto py-0.5 pr-1">
                          {line.content}
                        </div>
                      </div>
                    ))}
                </div>
              </div>
            )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
