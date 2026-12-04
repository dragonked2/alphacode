import { useState, useRef, useEffect, memo, KeyboardEvent } from 'react';
import {
  Terminal,
  Play,
  Copy,
  Check,
  Maximize2,
  Minimize2,
  Trash2,
  Loader2,
} from 'lucide-react';
import { cn, copyTextToClipboard } from '../../utils/helpers';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge } from '../../services/bridge';
import { parseAnsi } from '../../utils/ansi';

export interface CommandHistoryItem {
  id: string;
  command: string;
  timestamp: number;
  workingDir?: string;
  stdout: string;
  stderr?: string;
  exitCode: number;
  durationMs: number;
}

interface TerminalPaneProps {
  className?: string;
  active?: boolean;
  initialCommands?: CommandHistoryItem[];
  onOpenChat?: () => void;
  onExecuteCommand?: (cmd: string) => Promise<{ stdout: string; stderr?: string; exitCode: number }>;
}

const QUICK_COMMANDS = [
  { label: 'git status', cmd: 'git status --short', desc: 'Working tree status' },
  { label: '/doctor', cmd: '/doctor', desc: 'Run real environment & recon diagnostics' },
  { label: '/usage', cmd: '/usage', desc: 'Inspect real token & provider usage' },
  { label: '/diff', cmd: '/diff', desc: 'Inspect uncommitted patches' },
  { label: 'cargo check', cmd: 'cargo check --workspace', desc: 'Workspace syntax check' },
];

/** Render safe text runs with theme-aware terminal colors. */
function renderAnsi(text: string) {
  return parseAnsi(text).map((part, index) => (
    <span key={index} className={part.className}>{part.text}</span>
  ));
}

export function TerminalPane({
  className,
  active = true,
  initialCommands,
  onOpenChat,
  onExecuteCommand,
}: TerminalPaneProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const [workingDir, setWorkingDir] = useState<string>(bridge.getActiveWorkingDir());

  const [history, setHistory] = useState<CommandHistoryItem[]>(() => (initialCommands ?? []).slice(-100));
  const [inputVal, setInputVal] = useState('');
  const [historyIndex, setHistoryIndex] = useState<number | null>(null);
  const [isRunning, setIsRunning] = useState(false);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [isMaximized, setIsMaximized] = useState(false);

  const runningRef = useRef(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  const followLatest = useRef(true);
  const draftBeforeHistory = useRef('');
  const [showLatest, setShowLatest] = useState(false);

  useEffect(() => {
    const offDir = bridge.onWorkingDir(nextDir => {
      setWorkingDir(nextDir);
    });
    return () => {
      offDir();
    };
  }, []);

  useEffect(() => {
    if (active && followLatest.current && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [active, history, isRunning]);

  useEffect(() => {
    if (!active) setIsMaximized(false);
  }, [active]);

  const execute = async (cmdText: string) => {
    const trimmed = cmdText.trim();
    if (!trimmed || runningRef.current) return;
    followLatest.current = true;
    setShowLatest(false);
    draftBeforeHistory.current = '';

    if (trimmed === 'clear' || trimmed === 'cls') {
      setInputVal('');
      setHistory([]);
      setHistoryIndex(null);
      return;
    }

    setInputVal('');
    setHistoryIndex(null);
    runningRef.current = true;
    setIsRunning(true);

    const startTime = performance.now();
    const id = crypto.randomUUID();

    setHistory(prev => [
      ...prev.slice(-99),
      {
        id,
        command: trimmed,
        timestamp: Date.now(),
        workingDir,
        stdout: '',
        exitCode: -1,
        durationMs: 0,
      },
    ]);

    try {
      if (onExecuteCommand) {
        const res = await onExecuteCommand(trimmed);
        const duration = Math.round(performance.now() - startTime);
        setHistory(prev =>
          prev.map(item =>
            item.id === id
              ? {
                  ...item,
                  stdout: res.stdout,
                  stderr: res.stderr,
                  exitCode: res.exitCode,
                  durationMs: duration,
                }
              : item,
          ),
        );
      } else if (/^\/[a-z][\w-]*(?:\s|$)/i.test(trimmed)) {
        // Route slash commands to real backend handlers
        let stdout = '';
        let stderr = '';
        let exitCode = 0;

        if (trimmed === '/help') {
          const cmds = await bridge.fetchSlashCommands();
          stdout = cmds.length > 0
            ? cmds.map(c => `${(`/${c.name.replace(/^\//, '')}`).padEnd(18)} ${c.help || ''}`).join('\n')
            : 'No slash commands returned by backend.';
        } else if (/^\/model(?:\s|$)/i.test(trimmed)) {
          const model = trimmed.slice('/model'.length).trim();
          if (model) {
            const result = await bridge.switchModel(model);
            stdout = `Active model: ${result.model || model}`;
          } else {
            const info = bridge.getModelInfo();
            stdout = `Active Model: ${info.model || '(none)'} (${info.provider || 'unknown'})\nAvailable:\n${info.models.map(m => `  • ${m}`).join('\n')}`;
          }
        } else if (/^\/effort(?:\s|$)/i.test(trimmed)) {
          const parts = trimmed.split(/\s+/);
          if (parts[1]) {
            const result = await bridge.switchEffort(parts[1]);
            stdout = `Reasoning effort: ${result.effort || parts[1]}`;
          } else {
            stdout = `Current effort: ${bridge.getModelInfo().effort || 'auto'}`;
          }
        } else if (trimmed === '/diff') {
          const { diff } = await bridge.fetchDiff(workingDir);
          stdout = diff || (isAr ? 'لا توجد تغييرات متتبعة.' : 'No tracked changes.');
        } else if (trimmed === '/cancel') {
          bridge.cancel();
          stdout = 'Cancelled active generation.';
        } else if (trimmed === '/doctor') {
          const doc = await bridge.runDoctor();
          const checksStr = doc.checks.map(c => `[${c.status.toUpperCase()}] ${c.label}: ${c.detail}`).join('\n');
          const reconStr = doc.recon_tools.map(r => `[${r.present ? 'OK' : 'MISSING'}] ${r.binary}${r.path ? ` (${r.path})` : ''} — ${r.purpose}`).join('\n');
          stdout = `AlphaCode ${doc.version}\n\nChecks:\n${checksStr}\n\nRecon Toolchain:\n${reconStr}`;
        } else if (trimmed === '/usage' || trimmed === '/info') {
          const usage = await bridge.fetchUsage();
          stdout = JSON.stringify(usage, null, 2);
        } else {
          const res = await bridge.executeSlashCommand(trimmed);
          if (typeof res.data === 'string') {
            stdout = res.data;
          } else if (res.data !== undefined && res.data !== null) {
            stdout = JSON.stringify(res.data, null, 2);
          } else {
            stdout = res.ok ? `Executed ${trimmed} (${res.kind || 'ok'})` : '';
          }
          stderr = res.error || '';
          exitCode = res.ok ? 0 : 1;
        }

        const duration = Math.round(performance.now() - startTime);
        setHistory(prev =>
          prev.map(item =>
            item.id === id
              ? { ...item, stdout, stderr: stderr || undefined, exitCode, durationMs: duration }
              : item,
          ),
        );
      } else {
        // Real OS shell execution in active workingDir via bridge.shellExec
        const res = await bridge.shellExec(trimmed, workingDir || undefined);
        const duration = res.duration_ms ?? Math.round(performance.now() - startTime);
        setHistory(prev =>
          prev.map(item =>
            item.id === id
              ? {
                  ...item,
                  stdout: res.stdout || '',
                  stderr: res.stderr || undefined,
                  exitCode: res.exit_code ?? 0,
                  durationMs: duration,
                }
              : item,
          ),
        );
      }
    } catch (err) {
      const duration = Math.round(performance.now() - startTime);
      setHistory(prev =>
        prev.map(item =>
          item.id === id
            ? {
                ...item,
                stdout: '',
                stderr: err instanceof Error ? err.message : String(err),
                exitCode: 1,
                durationMs: duration,
              }
            : item,
        ),
      );
    } finally {
      runningRef.current = false;
      setIsRunning(false);
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      execute(inputVal);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (history.length === 0) return;
      if (historyIndex === null) draftBeforeHistory.current = inputVal;
      const nextIdx = historyIndex === null ? history.length - 1 : Math.max(0, historyIndex - 1);
      setHistoryIndex(nextIdx);
      setInputVal(history[nextIdx]?.command ?? '');
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (historyIndex === null) return;
      const nextIdx = historyIndex + 1;
      if (nextIdx >= history.length) {
        setHistoryIndex(null);
        setInputVal(draftBeforeHistory.current);
      } else {
        setHistoryIndex(nextIdx);
        setInputVal(history[nextIdx]?.command ?? '');
      }
    }
  };

  const handleCopyHistory = async () => {
    const raw = history.map(h => `$ ${h.command}\n${h.stdout}${h.stderr ? `\nERR: ${h.stderr}` : ''}`).join('\n\n');
    const copied = await copyTextToClipboard(raw);
    setCopyState(copied ? 'copied' : 'failed');
    window.setTimeout(() => setCopyState('idle'), 2000);
  };

  return (
    <div
      className={cn(
        'flex flex-col bg-[var(--ac-bg-window)] border border-[var(--ac-border)] ac-terminal overflow-hidden h-full',
        isMaximized && 'fixed inset-4 z-40',
        className,
      )}
      dir={dir}
    >
      {/* Top Header */}
      <div className="flex items-center justify-between px-4 py-2.5 bg-[var(--ac-bg-code)] border-b border-[var(--ac-border)] shrink-0 select-none">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="flex items-center gap-2 text-xs font-semibold text-[var(--ac-text)] min-w-0">
            <Terminal size={14} className="text-[#F1C86A] shrink-0" />
            <span>{isAr ? 'طرفية مساحة العمل الحية' : 'Workspace Terminal'}</span>
            <span className="text-[11px] font-mono text-[var(--ac-text-dim)] truncate">
              ({workingDir || 'workspace'})
            </span>
          </div>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          {onOpenChat && (
            <button type="button" onClick={onOpenChat} className="px-2.5 py-1 rounded-lg text-xs text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)]">
              {isAr ? 'فتح المحادثة' : 'Open Chat'}
            </button>
          )}
          <button
            onClick={handleCopyHistory}
            disabled={history.length === 0}
            className="flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-white/5 transition-colors cursor-pointer"
            title={isAr ? 'نسخ مخرجات الطرفية' : 'Copy terminal output'}
          >
            {copyState === 'copied' ? <Check size={13} className="text-[var(--ac-success)]" /> : <Copy size={13} />}
            <span aria-live="polite">{copyState === 'copied' ? (isAr ? 'تم النسخ' : 'Copied') : copyState === 'failed' ? (isAr ? 'تعذر النسخ' : 'Copy failed') : (isAr ? 'نسخ' : 'Copy')}</span>
          </button>

          <button
            disabled={isRunning || history.length === 0}
            onClick={() => { setHistory([]); setHistoryIndex(null); }}
            className="flex items-center gap-1 px-2 py-1 rounded-lg text-xs text-[var(--ac-text-muted)] hover:text-[var(--ac-danger)] hover:bg-rose-500/10 transition-colors cursor-pointer"
            title={isAr ? 'مسح الشاشة' : 'Clear terminal buffer'}
          >
            <Trash2 size={13} />
            <span className="hidden sm:inline">{isAr ? 'مسح' : 'Clear'}</span>
          </button>

          <button
            aria-label={isAr ? 'حجم الطرفية' : 'Toggle terminal size'}
            aria-pressed={isMaximized}
            onClick={() => setIsMaximized(!isMaximized)}
            className="p-1 rounded-lg text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] hover:bg-white/5 transition-colors cursor-pointer"
          >
            {isMaximized ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
          </button>
        </div>
      </div>

      {/* Quick Command Pills */}
      <div className="flex items-center gap-1.5 px-3 py-1.5 bg-[var(--ac-bg-code)] border-b border-white/5 overflow-x-auto no-scrollbar shrink-0">
        {QUICK_COMMANDS.map(qc => (
          <button
            key={qc.cmd}
            disabled={isRunning}
            onClick={() => execute(qc.cmd)}
            className="px-2.5 py-0.5 rounded-full bg-white/5 hover:bg-[var(--ac-gold-soft)] hover:text-[var(--ac-gold)] hover:border-[rgba(241,200,106,0.3)] text-[var(--ac-text-muted)] text-xs font-mono transition-all border border-transparent whitespace-nowrap shrink-0 cursor-pointer"
            title={qc.desc}
          >
            {qc.label}
          </button>
        ))}
      </div>

      {/* Terminal Output Area */}
      <div
        ref={scrollRef}
        onScroll={event => {
          const { scrollTop, scrollHeight, clientHeight } = event.currentTarget;
          const atLatest = scrollHeight - scrollTop - clientHeight < 48;
          followLatest.current = atLatest;
          setShowLatest(!atLatest);
        }}
        className="flex-1 overflow-y-auto p-4 font-mono text-xs leading-relaxed space-y-4 select-text"
        style={{ fontFamily: 'var(--ac-font-code)' }}
        dir="ltr"
      >
        {history.length === 0 && (
          <p className="text-[var(--ac-text-muted)]">
            {isAr
              ? 'نفّذ أوامر النظام مثل git status هنا. لإرسال رسالة إلى AlphaCode، افتح المحادثة.'
              : 'Run shell commands such as git status here. To message AlphaCode, open Chat.'}
          </p>
        )}
        {history.map(item => (
          <TerminalOutput key={item.id} item={item} isAr={isAr} />
        ))}
      </div>

      {/* Command Input Bar */}
      {showLatest && (
        <button
          type="button"
          onClick={() => {
            followLatest.current = true;
            setShowLatest(false);
            const output = scrollRef.current;
            if (output) output.scrollTop = output.scrollHeight;
          }}
          className="self-center px-3 py-1.5 my-1 rounded-lg text-xs text-[var(--ac-gold)] border border-[var(--ac-border)] bg-[var(--ac-bg-surface)]"
        >
          {isAr ? 'الانتقال إلى أحدث مخرجات' : 'Jump to latest output'}
        </button>
      )}
      <div className="px-4 py-2.5 bg-[var(--ac-bg-surface)] border-t border-[var(--ac-border)] shrink-0 flex items-center gap-2 font-mono text-xs" dir="ltr">
        <span className="text-[var(--ac-success)] font-bold select-none">➜</span>
        <input
          type="text"
          value={inputVal}
          onChange={e => {
            setInputVal(e.target.value);
            setHistoryIndex(null);
          }}
          onKeyDown={handleKeyDown}
          aria-label={isAr ? 'أمر الطرفية' : 'Shell command'}
          placeholder={isAr ? 'أدخل أمرًا مثل git status' : 'Enter a shell command or /help'}
          readOnly={isRunning}
          className="min-w-0 flex-1 bg-transparent text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] outline-none font-mono"
        />
        <button
          onClick={() => execute(inputVal)}
          disabled={isRunning || !inputVal.trim()}
          aria-label={isAr ? 'تنفيذ الأمر' : 'Run command'}
          className="p-1.5 rounded-lg bg-[var(--ac-gold)] text-[#211909] font-bold disabled:opacity-40 hover:brightness-110 transition-all cursor-pointer"
        >
          {isRunning ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} className="fill-current" />}
        </button>
      </div>
    </div>
  );
}

const TerminalOutput = memo(function TerminalOutput({ item, isAr }: { item: CommandHistoryItem; isAr: boolean }) {
  return (
    <div className="ac-terminal-output space-y-1">
      <div className="flex items-center gap-2 text-[var(--ac-text-muted)]">
      <span className="text-[var(--ac-success)] font-bold select-none">➜</span>
      <span className="text-[#F1C86A] font-semibold select-none">alphacode:</span>
      <span className="min-w-0 break-all text-[var(--ac-text)] font-semibold">{item.command}</span>
      <div className="ml-auto shrink-0 flex items-center gap-2 text-[10px] select-none">
        {item.exitCode >= 0 && (
          <span
            className={cn(
              'px-1.5 py-0.2 rounded font-bold',
              item.exitCode === 0 ? 'bg-emerald-500/15 text-[var(--ac-success)]' : 'bg-rose-500/15 text-[var(--ac-danger)]',
            )}
          >
            exit {item.exitCode}
          </span>
        )}
        {item.durationMs > 0 && <span className="text-[var(--ac-text-dim)]">{item.durationMs}ms</span>}
      </div>
    </div>

    {item.exitCode === -1 ? (
      <div className="flex items-center gap-2 text-[var(--ac-text-dim)] py-1 pl-4">
        <Loader2 size={13} className="animate-spin text-[#F1C86A]" />
        <span>{isAr ? 'جاري التنفيذ…' : 'Running…'} {item.workingDir}</span>
      </div>
    ) : (
      <>
        {item.stdout && (
          <pre className="whitespace-pre-wrap pl-4 text-[var(--ac-text)] leading-relaxed overflow-x-auto">
            {renderAnsi(item.stdout)}
          </pre>
        )}
        {item.stderr && (
          <pre className="whitespace-pre-wrap pl-4 text-[var(--ac-danger)] leading-relaxed overflow-x-auto bg-[var(--ac-danger-bg)] p-2 rounded border border-[var(--ac-danger-border)]">
            {renderAnsi(item.stderr)}
          </pre>
        )}
      </>
    )}
    </div>
  );
});
