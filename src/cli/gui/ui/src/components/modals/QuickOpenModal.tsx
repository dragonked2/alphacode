import { useState, useEffect, useRef, useMemo, useId, useCallback, useDeferredValue } from 'react';
import { useDialogA11y } from '../../utils/useDialogA11y';
import { Search, File, FileCode, FileJson, FileText, FileType, X, CornerDownLeft } from 'lucide-react';
import { cn, errorMessage } from '../../utils/helpers';
import { useTranslation, tx } from '../../i18n/useTranslation';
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
  const deferredQuery = useDeferredValue(query);
  const [files, setFiles] = useState<string[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const resultsId = useId();
  const searchInputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const [loadState, setLoadState] = useState<'idle' | 'loading' | 'ready' | 'error'>('idle');
  const [loadStateWorkspace, setLoadStateWorkspace] = useState('');
  const [loadError, setLoadError] = useState('');
  const [limited, setLimited] = useState(false);
  const [remoteSearch, setRemoteSearch] = useState<{ query: string; files: string[]; limited: boolean } | null>(null);
  const [remoteSearchError, setRemoteSearchError] = useState<{ query: string; message: string } | null>(null);
  const [remoteSearchAttempt, setRemoteSearchAttempt] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const forceRefreshRef = useRef(false);

  useEffect(() => {
    if (!isOpen) {
      setLoadStateWorkspace('');
      return;
    }
    let current = true;
    setQuery('');
    setSelectedIndex(0);
    setFiles([]);
    setLimited(false);
    setRemoteSearch(null);
    setRemoteSearchError(null);
    setLoadError('');
    if (!workingDir) {
      setLoadState('idle');
      setLoadStateWorkspace('');
      return;
    }
    setLoadState('loading');
    setLoadStateWorkspace(workingDir);
    const forceRefresh = forceRefreshRef.current;
    forceRefreshRef.current = false;
    bridge.listWorkspaceEntries(workingDir, forceRefresh).then(entries => {
      if (!current) return;
      setFiles(entries.files);
      setLimited(entries.limited);
      setLoadState('ready');
    }).catch(error => {
      if (!current) return;
      setLoadError(errorMessage(error, tx(isAr, 'quickOpenModalCouldNotLoadWorkspaceFiles_654e4a')));
      setLoadState('error');
    });
    return () => { current = false; };
  }, [isOpen, workingDir, attempt, isAr]);

  const normalizedQuery = query.trim().toLowerCase().replace(/\\/g, '/');
  const deferredNormalizedQuery = deferredQuery.trim().toLowerCase().replace(/\\/g, '/');
  useEffect(() => {
    if (!isOpen || !workingDir || !limited || normalizedQuery.length < 2) return;
    let current = true;
    const search = normalizedQuery;
    const timer = window.setTimeout(() => {
      bridge.listWorkspaceEntries(workingDir, true, search).then(entries => {
        if (current) {
          setRemoteSearch({ query: search, files: entries.files, limited: entries.limited });
          setRemoteSearchError(null);
        }
      }).catch(error => {
        if (current) setRemoteSearchError({
          query: search,
          message: errorMessage(error, tx(isAr, 'quickOpenModalWorkspaceSearchFailed_e65dce')),
        });
      });
    }, 260);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [isOpen, workingDir, limited, normalizedQuery, isAr, remoteSearchAttempt]);

  const currentWorkspace = loadStateWorkspace === workingDir;
  const visibleLoadState = currentWorkspace ? loadState : workingDir ? 'loading' : 'idle';
  const visibleFiles = currentWorkspace && visibleLoadState === 'ready' ? files : [];
  const currentRemoteSearch = remoteSearch?.query === deferredNormalizedQuery ? remoteSearch : null;
  const currentRemoteError = remoteSearchError?.query === deferredNormalizedQuery ? remoteSearchError : null;
  const remoteSearchPending = limited && deferredNormalizedQuery.length >= 2 && !currentRemoteSearch && !currentRemoteError;
  const searchFiles = currentRemoteSearch?.files ?? visibleFiles;
  const searchLimited = currentRemoteSearch?.limited ?? limited;
  const searchIndex = useMemo(() => searchFiles.map(file => {
    const searchable = file.toLowerCase().replace(/\\/g, '/');
    const filename = searchable.slice(searchable.lastIndexOf('/') + 1);
    return { file, searchable, filename };
  }), [searchFiles]);
  const searchCache = useRef<{
    files: string[];
    query: string;
    matches: typeof searchIndex;
  } | null>(null);
  useEffect(() => {
    if (!isOpen) searchCache.current = null;
  }, [isOpen]);
  const findMatches = useCallback((value: string) => {
    if (!value.trim()) return visibleFiles.slice(0, 50);
    const q = value.toLowerCase().trim().replace(/\\/g, '/');
    const cached = searchCache.current;
    const candidates = cached?.files === searchFiles && cached.query && q.startsWith(cached.query)
      ? cached.matches
      : searchIndex;
    const matches: Array<{ entry: typeof searchIndex[number]; rank: number }> = [];
    for (const entry of candidates) {
      if (!entry.searchable.includes(q)) continue;
      const pathQuery = q.includes('/');
      const rank = pathQuery
        ? entry.searchable === q ? 0
          : entry.searchable.startsWith(q) ? 1
            : entry.filename === q ? 2
              : entry.filename.startsWith(q) ? 3
                : entry.searchable.indexOf(q)
        : entry.filename === q ? 0
          : entry.filename.startsWith(q) ? 1
            : entry.searchable.startsWith(q) ? 2
              : entry.filename.includes(q) ? 3
                : entry.searchable.indexOf(q);
      matches.push({ entry, rank });
    }
    if (matches.length < 50) searchCache.current = { files: searchFiles, query: q, matches: matches.map(match => match.entry) };
    else searchCache.current = null;
    matches.sort((a, b) => a.rank - b.rank || a.entry.filename.length - b.entry.filename.length || a.entry.searchable.localeCompare(b.entry.searchable));
    return matches.slice(0, 50).map(match => match.entry.file);
  }, [searchFiles, searchIndex]);
  const filtered = useMemo(() => findMatches(deferredQuery), [findMatches, deferredQuery]);
  const activeIndex = filtered.length > 0 ? Math.min(selectedIndex, filtered.length - 1) : 0;

  useEffect(() => {
    setSelectedIndex(0);
  }, [query]);

  // Scroll active item into view
  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [activeIndex, filtered]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setSelectedIndex(filtered.length > 0 ? (activeIndex + 1) % filtered.length : 0);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setSelectedIndex(filtered.length > 0 ? (activeIndex - 1 + filtered.length) % filtered.length : 0);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      // Enter applies the current input even if the deferred result frame has
      // not committed yet; never open a match for the preceding query.
      const file = query === deferredQuery ? filtered[activeIndex] : findMatches(query)[0];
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
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="ac-quick-open-title" tabIndex={-1} className="ac-dialog ac-palette w-full max-w-2xl max-h-[calc(100dvh-2rem)] sm:max-h-[calc(100dvh-4rem)] overflow-hidden flex flex-col">
        <h2 id="ac-quick-open-title" className="sr-only">{tx(isAr, 'quickOpenModalQuickOpen_27bf35')}</h2>
        {/* Search Input Bar */}
        <div className="ac-palette-head flex items-center gap-3 px-4">
          <Search size={16} aria-hidden="true" className="text-[var(--ac-text-dim)] shrink-0" />
          <input
            ref={searchInputRef}
            type="text"
            autoComplete="off"
            spellCheck={false}
            role="combobox"
            aria-expanded="true"
            aria-controls={resultsId}
            aria-autocomplete="list"
            aria-activedescendant={filtered[activeIndex] ? `${resultsId}-${activeIndex}` : undefined}
            aria-label={tx(isAr, 'quickOpenModalSearchForAFile_d372d6')}
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={tx(isAr, 'quickOpenModalTypeFileNameToOpen_70a424')}
            className="min-w-0 flex-1 bg-transparent text-sm text-[var(--ac-text)] outline-none placeholder:text-[var(--ac-text-dim)]"
          />
          {query && (
            <button
              type="button"
              aria-label={tx(isAr, 'quickOpenModalClearFileSearch_c90936')}
              onClick={() => {
                setQuery('');
                searchInputRef.current?.focus({ preventScroll: true });
              }}
              className="ac-mbtn ac-mbtn--icon"
            >
              <X size={14} aria-hidden="true" />
            </button>
          )}
          <button type="button" aria-label={tx(isAr, 'close')} onClick={onClose} className="ac-mbtn ac-mbtn--icon">
            <X size={16} aria-hidden="true" />
          </button>
        </div>

        {/* Results List */}
        <div ref={listRef} id={resultsId} role="listbox" aria-busy={query !== deferredQuery || visibleLoadState === 'loading' || remoteSearchPending} aria-label={tx(isAr, 'appFiles_ed3e85')} className="min-h-0 max-h-[380px] overflow-y-auto p-1.5">
          {filtered.length > 0 && (
            filtered.map((filePath, idx) => {
              const isSelected = idx === activeIndex;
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
                  title={clean}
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

        {filtered.length === 0 && (
          <div className="flex flex-col items-center gap-3 p-8 text-center text-sm text-[var(--ac-text-dim)]" role={visibleLoadState === 'error' ? 'alert' : 'status'} aria-live={visibleLoadState === 'error' ? 'assertive' : 'polite'}>
            <span>{!workingDir ? (tx(isAr, 'quickOpenModalOpenAWorkspaceToSearch_35f1eb'))
              : visibleLoadState === 'loading' ? (tx(isAr, 'quickOpenModalLoadingFiles_ad342a'))
              : visibleLoadState === 'error' ? loadError
              : query !== deferredQuery ? (tx(isAr, 'quickOpenModalUpdatingResults_7317c0'))
              : remoteSearchPending ? (tx(isAr, 'quickOpenModalSearchingTheFullWorkspace_8246fb'))
              : (tx(isAr, 'quickOpenModalNoMatchingFilesFound_a6f85b'))}</span>
            {query && visibleLoadState === 'ready' && query === deferredQuery && !remoteSearchPending && !currentRemoteError && (
              <button
                type="button"
                className="ac-mbtn"
                onClick={() => {
                  setQuery('');
                  searchInputRef.current?.focus({ preventScroll: true });
                }}
              >
                {tx(isAr, 'modelClearSearch')}
              </button>
            )}
          </div>
        )}

        {filtered.length > 0 && remoteSearchPending && (
          <div role="status" className="px-4 pb-2 text-center text-[11px] text-[var(--ac-text-dim)]">
            {tx(isAr, 'quickOpenModalSearchingTheFullWorkspace_9d3dd3')}
          </div>
        )}

        {visibleLoadState === 'ready' && searchLimited && !remoteSearchPending && (
          <div className="px-4 pb-2 text-center text-[11px] text-[var(--ac-text-dim)]" role="status">
            {tx(isAr, 'quickOpenModalShowingThe50BestMatches_6f9c83')}
          </div>
        )}
        {currentRemoteError && (
          <div className="flex flex-wrap items-center justify-center gap-x-2 gap-y-1 px-4 pb-2 text-center text-[11px] text-[var(--ac-warning)]">
            <span role="status">{tx(isAr, 'quickOpenModalFullWorkspaceSearchFailedShowing_cf6e7d')}</span>
            <span className="min-w-0 break-words text-[var(--ac-text-dim)]">{currentRemoteError.message}</span>
            <button
              type="button"
              className="ac-mbtn"
              onClick={() => {
                setRemoteSearch(null);
                setRemoteSearchError(null);
                setRemoteSearchAttempt(value => value + 1);
              }}
            >
              {tx(isAr, 'quickOpenModalRetryFullSearch_b9c59b')}
            </button>
          </div>
        )}

        {/* Modal Footer Key Hints */}
        {visibleLoadState === 'error' && (
          <button type="button" onClick={() => {
            forceRefreshRef.current = true;
            setAttempt(value => value + 1);
          }} className="ac-mbtn self-center mb-2">
            {tx(isAr, 'quickOpenModalRetryLoadingFiles_a7ce72')}
          </button>
        )}
        <div className="ac-palette-foot flex shrink-0 items-center justify-between gap-2 px-4 select-none">
          <div className="flex items-center gap-4">
            <span className="flex items-center gap-1">
              <kbd className="ac-kbd">↑</kbd>
              <kbd className="ac-kbd">↓</kbd>
              <span>{tx(isAr, 'quickOpenModalToNavigate_f0522c')}</span>
            </span>
            <span className="flex items-center gap-1">
              <kbd className="ac-kbd">Enter</kbd>
              <span>{tx(isAr, 'quickOpenModalToOpen_d6a463')}</span>
            </span>
            <span className="flex items-center gap-1">
              <kbd className="ac-kbd">Esc</kbd>
              <span>{tx(isAr, 'quickOpenModalToClose_b2fe41')}</span>
            </span>
          </div>

          {limited && <span className="text-[var(--ac-text-dim)]">{tx(isAr, 'quickOpenModalListingLimited_fd7f07')}</span>}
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
