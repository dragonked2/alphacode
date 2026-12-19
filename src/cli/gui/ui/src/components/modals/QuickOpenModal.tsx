import { useState, useEffect, useRef, useMemo, useId, useCallback, useDeferredValue } from 'react';
import { useDialogA11y } from '../../utils/useDialogA11y';
import { Search, File, FileCode, FileJson, FileText, FileType, X, CornerDownLeft } from 'lucide-react';
import { cn } from '../../utils/helpers';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge } from '../../services/bridge';

interface QuickOpenModalProps {
  isOpen: boolean;
  workingDir: string;
  onClose: () => void;
  onOpenFile: (filePath: string) => void;
}

export function QuickOpenModal({ isOpen, workingDir, onClose, onOpenFile }: QuickOpenModalProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const dialogRef = useDialogA11y(onClose);

  const [query, setQuery] = useState('');
  const [files, setFiles] = useState<string[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const resultsId = useId();
  const listRef = useRef<HTMLDivElement>(null);

  const [loadState, setLoadState] = useState<'idle' | 'loading' | 'ready' | 'error'>('idle');
  const [loadError, setLoadError] = useState('');
  const [limited, setLimited] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!isOpen) return;
    let current = true;
    setQuery('');
    setSelectedIndex(0);
    setFiles([]);
    setLimited(false);
    setLoadError('');
    if (!workingDir) {
      setLoadState('idle');
      return;
    }
    setLoadState('loading');
    bridge.listWorkspaceEntries(workingDir, attempt > 0).then(entries => {
      if (!current) return;
      setFiles(entries.files);
      setLimited(entries.limited);
      setLoadState('ready');
    }).catch(error => {
      if (!current) return;
      setLoadError(error instanceof Error ? error.message : String(error));
      setLoadState('error');
    });
    return () => { current = false; };
  }, [isOpen, workingDir, attempt]);

  const searchIndex = useMemo(() => files.map(file => ({
    file, searchable: file.toLowerCase().replace(/\\/g, '/'),
  })), [files]);
  const deferredQuery = useDeferredValue(query);
  const findMatches = useCallback((value: string) => {
    if (!value.trim()) return files.slice(0, 50);
    const q = value.toLowerCase().trim().replace(/\\/g, '/');
    const matches: string[] = [];
    for (const entry of searchIndex) {
      if (entry.searchable.includes(q)) matches.push(entry.file);
      if (matches.length === 50) break;
    }
    return matches;
  }, [files, searchIndex]);
  const filtered = useMemo(() => findMatches(deferredQuery), [findMatches, deferredQuery]);

  useEffect(() => {
    setSelectedIndex(0);
  }, [query]);

  // Scroll active item into view
  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [selectedIndex, filtered]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setSelectedIndex(prev => (filtered.length > 0 ? (prev + 1) % filtered.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setSelectedIndex(prev => (filtered.length > 0 ? (prev - 1 + filtered.length) % filtered.length : 0));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      // Enter applies the current input even if the deferred result frame has
      // not committed yet; never open a match for the preceding query.
      const file = query === deferredQuery ? filtered[selectedIndex] : findMatches(query)[0];
      if (file) {
        onClose();
        onOpenFile(file);
      }
    }
  };

  if (!isOpen) return null;

  return (
    <div
      className="ac-backdrop fixed inset-0 z-50 flex items-start justify-center pt-4 sm:pt-12 px-4 animate-fadeIn"
      onClick={e => {
        if (e.target === e.currentTarget) onClose();
      }}
      dir={dir}
    >
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-label={isAr ? 'فتح ملف' : 'Quick open'} tabIndex={-1} className="ac-dialog ac-palette w-full max-w-2xl max-h-[calc(100dvh-2rem)] sm:max-h-[calc(100dvh-4rem)] overflow-hidden flex flex-col">
        {/* Search Input Bar */}
        <div className="ac-palette-head flex items-center gap-3 px-4">
          <Search size={16} aria-hidden="true" className="text-[var(--ac-text-dim)] shrink-0" />
          <input
            type="text"
            autoComplete="off"
            spellCheck={false}
            role="combobox"
            aria-expanded="true"
            aria-controls={resultsId}
            aria-autocomplete="list"
            aria-activedescendant={filtered[selectedIndex] ? `${resultsId}-${selectedIndex}` : undefined}
            aria-label={isAr ? 'البحث عن ملف' : 'Search for a file'}
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={isAr ? 'البحث عن ملف بالاسم أو المسار… (Ctrl+P)' : 'Type file name to open… (Ctrl+P)'}
            className="min-w-0 flex-1 bg-transparent text-sm text-[var(--ac-text)] outline-none placeholder:text-[var(--ac-text-dim)]"
          />
          {query && (
            <button
              type="button"
              aria-label={isAr ? 'مسح البحث' : 'Clear file search'}
              onClick={() => setQuery('')}
              className="ac-mbtn ac-mbtn--icon"
            >
              <X size={14} aria-hidden="true" />
            </button>
          )}
          <button type="button" aria-label={isAr ? 'إغلاق' : 'Close'} onClick={onClose} className="ac-mbtn ac-mbtn--icon">
            <X size={16} aria-hidden="true" />
          </button>
        </div>

        {/* Results List */}
        <div ref={listRef} id={resultsId} role="listbox" aria-busy={query !== deferredQuery || loadState === 'loading'} aria-label={isAr ? 'الملفات' : 'Files'} className="min-h-0 max-h-[380px] overflow-y-auto p-1.5">
          {filtered.length === 0 ? (
            <div className="p-8 text-center text-sm text-[var(--ac-text-dim)]">
              {!workingDir ? (isAr ? 'افتح مساحة عمل أولًا.' : 'Open a workspace to search its files.')
                : loadState === 'loading' ? <span role="status">{isAr ? 'جاري تحميل الملفات…' : 'Loading files…'}</span>
                : loadState === 'error' ? <span role="alert">{loadError}</span>
                : (isAr ? 'لا توجد ملفات مطابقة' : 'No matching files found')}
            </div>
          ) : (
            filtered.map((filePath, idx) => {
              const isSelected = idx === selectedIndex;
              const clean = filePath.replace(/\\/g, '/');
              const parts = clean.split('/');
              const fileName = parts.pop() || clean;
              const dirPath = parts.join('/');

              return (
                <button
                  type="button"
                  key={filePath}
                  id={`${resultsId}-${idx}`}
                  role="option"
                  aria-selected={isSelected}
                  tabIndex={-1}
                  onMouseDown={event => event.preventDefault()}
                  onClick={() => {
                    onClose();
                    onOpenFile(filePath);
                  }}
                  onMouseEnter={() => setSelectedIndex(idx)}
                  className="ac-palette-row flex w-full text-start items-center justify-between px-3 text-xs cursor-pointer"
                >
                  <div className="flex items-center gap-2.5 min-w-0 flex-1">
                    {getFileIcon(fileName)}
                    <span className="text-[13px] truncate text-[var(--ac-text)]">
                      {fileName}
                    </span>
                    {dirPath && (
                      <span className="text-[11px] text-[var(--ac-text-dim)] truncate font-sans">
                        {dirPath}
                      </span>
                    )}
                  </div>

                  {isSelected && <CornerDownLeft size={14} aria-hidden="true" className="shrink-0 text-[var(--ac-text-dim)]" />}
                </button>
              );
            })
          )}
        </div>

        {/* Modal Footer Key Hints */}
        {loadState === 'error' && (
          <button type="button" onClick={() => setAttempt(value => value + 1)} className="ac-mbtn self-center mb-2">
            {isAr ? 'إعادة تحميل الملفات' : 'Retry loading files'}
          </button>
        )}
        <div className="ac-palette-foot flex shrink-0 items-center justify-between gap-2 px-4 select-none">
          <div className="flex items-center gap-4">
            <span className="flex items-center gap-1">
              <kbd className="ac-kbd">↑</kbd>
              <kbd className="ac-kbd">↓</kbd>
              <span>{isAr ? 'للتنقل' : 'to navigate'}</span>
            </span>
            <span className="flex items-center gap-1">
              <kbd className="ac-kbd">Enter</kbd>
              <span>{isAr ? 'للاختيار' : 'to open'}</span>
            </span>
            <span className="flex items-center gap-1">
              <kbd className="ac-kbd">Esc</kbd>
              <span>{isAr ? 'للإغلاق' : 'to close'}</span>
            </span>
          </div>

          {limited && <span className="text-[var(--ac-text-dim)]">{isAr ? 'قائمة محدودة' : 'Listing limited'}</span>}
        </div>
      </div>
    </div>
  );
}

function getFileIcon(filename: string) {
  const lower = filename.toLowerCase();
  if (lower.endsWith('.ts') || lower.endsWith('.tsx')) {
    return <FileCode size={14} className="text-[var(--ac-info)] shrink-0" />;
  }
  if (lower.endsWith('.rs')) {
    return <FileCode size={14} className="text-[var(--ac-sev-high)] shrink-0" />;
  }
  if (lower.endsWith('.json')) {
    return <FileJson size={14} className="text-[var(--ac-warning)] shrink-0" />;
  }
  if (lower.endsWith('.md')) {
    return <FileText size={14} className="text-[var(--ac-success)] shrink-0" />;
  }
  if (lower.endsWith('.css') || lower.endsWith('.scss')) {
    return <FileType size={14} className="text-[var(--ac-violet)] shrink-0" />;
  }
  return <File size={14} className="text-[var(--ac-text-muted)] shrink-0" />;
}
