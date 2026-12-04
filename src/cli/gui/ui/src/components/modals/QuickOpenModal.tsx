import { useState, useEffect, useRef, useMemo, useId } from 'react';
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

  const filtered = useMemo(() => {
    if (!query.trim()) return files.slice(0, 50);
    const q = query.toLowerCase().trim().replace(/\\/g, '/');
    const matches: string[] = [];
    for (const file of files) {
      if (file.toLowerCase().replace(/\\/g, '/').includes(q)) matches.push(file);
      if (matches.length === 50) break;
    }
    return matches;
  }, [files, query]);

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
      if (filtered[selectedIndex]) {
        onClose();
        onOpenFile(filtered[selectedIndex]);
      }
    }
  };

  if (!isOpen) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center pt-4 sm:pt-12 px-4 bg-black/60 backdrop-blur-sm animate-fadeIn"
      onClick={e => {
        if (e.target === e.currentTarget) onClose();
      }}
      dir={dir}
    >
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-label={isAr ? 'فتح ملف' : 'Quick open'} tabIndex={-1} className="w-full max-w-2xl max-h-[calc(100dvh-2rem)] sm:max-h-[calc(100dvh-4rem)] bg-[var(--ac-bg-window)] border border-[var(--ac-border)] rounded-2xl shadow-2xl overflow-hidden flex flex-col animate-scaleIn">
        {/* Search Input Bar */}
        <div className="flex items-center gap-3 px-4 py-3 border-b border-[var(--ac-border)] bg-[var(--ac-bg-code)]">
          <Search size={16} className="text-[var(--ac-gold)] shrink-0" />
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
            className="min-w-0 flex-1 bg-transparent text-sm text-[var(--ac-text)] outline-none placeholder:text-[var(--ac-text-dim)] font-mono"
          />
          {query && (
            <button
              type="button"
              aria-label={isAr ? 'مسح البحث' : 'Clear file search'}
              onClick={() => setQuery('')}
              className="p-1 rounded text-[var(--ac-text-dim)] hover:text-[var(--ac-text)]"
            >
              <X size={14} />
            </button>
          )}
          <button type="button" aria-label={isAr ? 'إغلاق' : 'Close'} onClick={onClose} className="p-1 rounded hover:bg-[var(--ac-control-hover)]">
            <X size={16} />
          </button>
        </div>

        {/* Results List */}
        <div ref={listRef} id={resultsId} role="listbox" aria-label={isAr ? 'الملفات' : 'Files'} className="min-h-0 max-h-[380px] overflow-y-auto p-2 space-y-1">
          {filtered.length === 0 ? (
            <div className="p-8 text-center text-xs text-[var(--ac-text-dim)] font-mono italic">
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
                  className={cn(
                    'flex w-full text-start items-center justify-between px-3 py-2 rounded-xl text-xs font-mono cursor-pointer transition-all',
                    isSelected
                      ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-gold)] font-bold border border-[rgba(241,200,106,0.3)] shadow-sm'
                      : 'text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] border border-transparent'
                  )}
                >
                  <div className="flex items-center gap-2.5 min-w-0 flex-1">
                    {getFileIcon(fileName)}
                    <span className={cn('text-xs truncate', isSelected ? 'text-[var(--ac-gold)]' : 'text-[var(--ac-text)]')}>
                      {fileName}
                    </span>
                    {dirPath && (
                      <span className="text-[11px] text-[var(--ac-text-dim)] truncate font-sans">
                        {dirPath}
                      </span>
                    )}
                  </div>

                  {isSelected && (
                    <div className="flex items-center gap-1 text-[11px] text-[var(--ac-gold)] shrink-0 font-sans">
                      <span>{isAr ? 'فتح' : 'Open'}</span>
                      <CornerDownLeft size={12} />
                    </div>
                  )}
                </button>
              );
            })
          )}
        </div>

        {/* Modal Footer Key Hints */}
        {loadState === 'error' && (
          <button type="button" onClick={() => setAttempt(value => value + 1)} className="self-center rounded-lg px-3 py-2 mb-2 text-xs text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)]">
            {isAr ? 'إعادة تحميل الملفات' : 'Retry loading files'}
          </button>
        )}
        <div className="px-4 py-2 border-t border-[var(--ac-border)] bg-[var(--ac-bg-code)] flex flex-wrap shrink-0 gap-2 items-center justify-between text-[11px] text-[var(--ac-text-dim)] select-none">
          <div className="flex items-center gap-4">
            <span className="flex items-center gap-1">
              <kbd className="px-1.5 py-0.5 rounded bg-white/5 border border-white/10 text-[10px]">↑</kbd>
              <kbd className="px-1.5 py-0.5 rounded bg-white/5 border border-white/10 text-[10px]">↓</kbd>
              <span>{isAr ? 'للتنقل' : 'to navigate'}</span>
            </span>
            <span className="flex items-center gap-1">
              <kbd className="px-1.5 py-0.5 rounded bg-white/5 border border-white/10 text-[10px]">Enter</kbd>
              <span>{isAr ? 'للاختيار' : 'to open'}</span>
            </span>
            <span className="flex items-center gap-1">
              <kbd className="px-1.5 py-0.5 rounded bg-white/5 border border-white/10 text-[10px]">Esc</kbd>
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
    return <FileCode size={14} className="text-orange-400 shrink-0" />;
  }
  if (lower.endsWith('.json')) {
    return <FileJson size={14} className="text-[var(--ac-warning)] shrink-0" />;
  }
  if (lower.endsWith('.md')) {
    return <FileText size={14} className="text-teal-400 shrink-0" />;
  }
  if (lower.endsWith('.css') || lower.endsWith('.scss')) {
    return <FileType size={14} className="text-pink-400 shrink-0" />;
  }
  return <File size={14} className="text-[var(--ac-text-muted)] shrink-0" />;
}
