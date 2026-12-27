import { useState, useRef, useEffect, useCallback, useMemo, useId, memo, KeyboardEvent } from 'react';
import {
  Terminal,
  Play,
  Copy,
  Check,
  Maximize2,
  Minimize2,
  Trash2,
  Loader2,
  ChevronDown,
  ChevronUp,
  ArrowDown,
  Folder,
  Clock,
  Command,
  AlertTriangle,
  MessageSquare,
} from 'lucide-react';
import { cn, copyTextToClipboard, errorMessage } from '../../utils/helpers';
import { useTranslation } from '../../i18n/useTranslation';
import { bridge } from '../../services/bridge';
import { parseAnsi } from '../../utils/ansi';
import {
  parseBuiltin,
  isWindowsPath,
  resolveDirScript,
  lastLine,
  folderName,
  type TerminalBuiltin,
} from '../../utils/terminalSession';
import {
  commandSuggestions,
  folderSuggestions,
  pathContext,
  listDirScript,
  type Suggestion,
  type SlashCommandInfo,
} from '../../utils/terminalSuggest';

export interface CommandHistoryItem {
  id: string;
  command: string;
  timestamp: number;
  workingDir?: string;
  stdout: string;
  stderr?: string;
  exitCode: number;
  durationMs: number;
  /** Session commands (cd, exit...) that print nothing on success, so no badge or placeholder is shown. */
  quiet?: boolean;
}

interface TerminalPaneProps {
  className?: string;
  active?: boolean;
  initialCommands?: CommandHistoryItem[];
  onOpenChat?: () => void;
  /** Make a folder the active workspace (the `open <folder>` command). */
  onOpenFolder?: (path: string) => Promise<boolean>;
  onExecuteCommand?: (cmd: string) => Promise<{ stdout: string; stderr?: string; exitCode: number }>;
}

const QUICK_COMMANDS = [
  { label: 'git status', cmd: 'git status --short', desc: 'Working tree status', descAr: 'حالة شجرة العمل' },
  { label: '/desktop', cmd: '/desktop', desc: 'Open or control a native desktop app', descAr: 'فتح تطبيق سطح المكتب أو التحكم به' },
  { label: '/doctor', cmd: '/doctor', desc: 'Run real environment & recon diagnostics', descAr: 'تشغيل تشخيص البيئة وأدوات الاستطلاع' },
  { label: '/usage', cmd: '/usage', desc: 'Inspect real token & provider usage', descAr: 'عرض استخدام الرموز والمزوّد' },
  { label: '/diff', cmd: '/diff', desc: 'Inspect uncommitted patches', descAr: 'عرض التغييرات غير الملتزمة' },
  { label: 'cargo check', cmd: 'cargo check --workspace', desc: 'Workspace syntax check', descAr: 'فحص بنية مساحة العمل' },
];

/** Render safe text runs with theme-aware terminal colors. */
function renderAnsi(text: string) {
  return parseAnsi(text).map((part, index) => (
    <span key={index} className={part.className}>{part.text}</span>
  ));
}


const HISTORY_KEY = 'alphacode.gui.terminalHistory';
const HISTORY_LIMIT = 100;
/** Output taller than this starts collapsed so one noisy command can't bury the rest. */
const COLLAPSE_LINES = 40;
const COLLAPSE_CHARS = 32 * 1024;
const OUTPUT_PREVIEW_CHARS = 8 * 1024;
const COMMAND_HISTORY_TEXT_LIMIT = 8 * 1024;
// Keep noisy commands from retaining megabytes per entry across the 100 item history.
const RETAINED_OUTPUT_CHARS = 64 * 1024;

function terminalCommandLabel(command: string, isAr: boolean): string {
  if (command.length <= COMMAND_HISTORY_TEXT_LIMIT) return command;
  const marker = isAr ? ' … [اختُصر الأمر]' : ' … [command shortened]';
  const available = COMMAND_HISTORY_TEXT_LIMIT - marker.length;
  let headLength = Math.floor(available * 0.8);
  let tailLength = available - headLength;
  const headBoundary = command.charCodeAt(headLength);
  const headPrevious = command.charCodeAt(headLength - 1);
  if (headBoundary >= 0xdc00 && headBoundary <= 0xdfff && headPrevious >= 0xd800 && headPrevious <= 0xdbff) {
    headLength--;
    tailLength++;
  }
  const tailBoundary = command.length - tailLength;
  const tailFirst = command.charCodeAt(tailBoundary);
  const tailPrevious = command.charCodeAt(tailBoundary - 1);
  if (tailFirst >= 0xdc00 && tailFirst <= 0xdfff && tailPrevious >= 0xd800 && tailPrevious <= 0xdbff) tailLength--;
  return command.slice(0, headLength) + marker + command.slice(-tailLength);
}

function retainTerminalOutput(text: string | undefined, isAr: boolean): string | undefined {
  if (text === undefined || text.length <= RETAINED_OUTPUT_CHARS) return text;
  const marker = isAr
    ? '\n\n[حُذف جزء من المخرجات للاحتفاظ بسجل الطرفية سريعًا.]\n\n'
    : '\n\n[Earlier output omitted to keep terminal history responsive.]\n\n';
  const remaining = RETAINED_OUTPUT_CHARS - marker.length;
  let headLength = Math.floor(remaining * 0.7);
  let tailLength = remaining - headLength;
  const headLineBreak = text.lastIndexOf('\n', headLength);
  if (headLineBreak >= headLength - 2048) headLength = headLineBreak + 1;
  const tailBoundaryHint = text.length - tailLength;
  const tailLineBreak = text.indexOf('\n', tailBoundaryHint);
  if (tailLineBreak !== -1 && tailLineBreak <= tailBoundaryHint + 2048) {
    tailLength = text.length - tailLineBreak - 1;
  }
  const headBoundary = text.charCodeAt(headLength);
  const headPrevious = text.charCodeAt(headLength - 1);
  if (headBoundary >= 0xdc00 && headBoundary <= 0xdfff && headPrevious >= 0xd800 && headPrevious <= 0xdbff) {
    headLength--;
    tailLength++;
  }
  const tailBoundary = text.length - tailLength;
  const tailFirst = text.charCodeAt(tailBoundary);
  const tailPrevious = text.charCodeAt(tailBoundary - 1);
  if (tailFirst >= 0xdc00 && tailFirst <= 0xdfff && tailPrevious >= 0xd800 && tailPrevious <= 0xdbff) tailLength--;
  return text.slice(0, headLength) + marker + text.slice(-tailLength);
}

function loadCommandHistory(): string[] {
  try {
    const raw = localStorage.getItem(HISTORY_KEY) ?? '[]';
    // JSON can expand control characters to six characters (for example, \u0000).
    if (raw.length > HISTORY_LIMIT * (COMMAND_HISTORY_TEXT_LIMIT * 6 + 16)) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((v): v is string => typeof v === 'string' && v.length <= COMMAND_HISTORY_TEXT_LIMIT).slice(-HISTORY_LIMIT)
      : [];
  } catch {
    return [];
  }
}

function saveCommandHistory(commands: string[]) {
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(commands.filter(command => command.length <= COMMAND_HISTORY_TEXT_LIMIT).slice(-HISTORY_LIMIT)));
  } catch {
    /* storage unavailable: recall just won't survive a restart */
  }
}

function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)}s`;
  return `${Math.floor(ms / 60_000)}m ${Math.round((ms % 60_000) / 1000)}s`;
}

function blockText(item: CommandHistoryItem): string {
  return [`$ ${item.command}`, item.stdout, item.stderr].filter(Boolean).join('\n');
}

export const TerminalPane = memo(function TerminalPane({
  className,
  active = true,
  initialCommands,
  onOpenChat,
  onOpenFolder,
  onExecuteCommand,
}: TerminalPaneProps) {
  const { dir, lang } = useTranslation();
  const isAr = lang === 'ar';
  const [workingDir, setWorkingDir] = useState<string>(bridge.getActiveWorkingDir());
  const workingDirGeneration = useRef(0);
  // The session's own directory: starts at the workspace, moves with `cd`, resets when the workspace changes.
  const [cwd, setCwd] = useState<string>(workingDir);
  const cwdRef = useRef(cwd);
  cwdRef.current = cwd;
  const previousCwd = useRef('');

  const [history, setHistory] = useState<CommandHistoryItem[]>(() =>
    (initialCommands ?? []).slice(-HISTORY_LIMIT).map(item => ({
      ...item,
      command: terminalCommandLabel(item.command, lang === 'ar'),
      stdout: retainTerminalOutput(item.stdout, lang === 'ar') ?? '',
      stderr: retainTerminalOutput(item.stderr, lang === 'ar'),
    })),
  );
  const [inputVal, setInputVal] = useState('');
  const [historyIndex, setHistoryIndex] = useState<number | null>(null);
  const [isRunning, setIsRunning] = useState(false);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const copyFeedbackTimer = useRef<number | undefined>(undefined);
  const copyRequest = useRef(0);
  const [isMaximized, setIsMaximized] = useState(false);
  const [initialHistory] = useState(loadCommandHistory);
  const commandHistory = useRef<string[]>(initialHistory);
  const inputRef = useRef<HTMLInputElement>(null);
  const terminalRoot = useRef<HTMLDivElement>(null);
  const suggestionsId = useId();
  const [suggestions, setSuggestions] = useState<Suggestion[]>([]);
  const [selected, setSelected] = useState(-1);
  const [dismissed, setDismissed] = useState(false);
  const [inputFocused, setInputFocused] = useState(false);
  const slashCommands = useRef<Promise<SlashCommandInfo[]> | null>(null);
  const dirCache = useRef(new Map<string, string[]>());
  const suggestSeq = useRef(0);

  const runningRef = useRef(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  const followLatest = useRef(true);
  const draftBeforeHistory = useRef('');
  const [showLatest, setShowLatest] = useState(false);

  useEffect(() => () => {
    copyRequest.current++;
    window.clearTimeout(copyFeedbackTimer.current);
  }, []);

  useEffect(() => {
    const offDir = bridge.onWorkingDir(nextDir => {
      workingDirGeneration.current++;
      dirCache.current.clear();
      slashCommands.current = null;
      setWorkingDir(nextDir);
      setCwd(nextDir);
      previousCwd.current = '';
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

  // The assistant: suggest commands as you type, and folder names after `cd` / `open`.
  useEffect(() => {
    const seq = ++suggestSeq.current;
    const show = (list: Suggestion[]) => {
      if (seq !== suggestSeq.current) return;
      setSuggestions(prev => !list.length && !prev.length ? prev : list);
      setSelected(-1);
    };
    if (!active || isRunning || historyIndex !== null || !inputVal.trim()) {
      show([]);
      return;
    }
    const pathCtx = pathContext(inputVal);
    if (!pathCtx) {
      show(commandSuggestions(inputVal, { history: commandHistory.current, slash: [] }));
      if (!inputVal.startsWith('/')) return;
      // Each edit subscribes to the same request with its own query and sequence.
      const request = slashCommands.current ??= bridge.fetchSlashCommands()
        .then(list => list.map(c => ({ name: c.name, help: c.help })));
      void request.then(slash => {
        if (seq === suggestSeq.current) {
          show(commandSuggestions(inputVal, { history: commandHistory.current, slash }));
        }
      }).catch(() => {
        if (slashCommands.current === request) slashCommands.current = null;
      });
      return () => { suggestSeq.current++; };
    }
    const from = cwd || workingDir;
    const windows = from ? isWindowsPath(from) : /win/i.test(navigator.platform);
    const key = `${from}|${pathCtx.dirPart}`;
    const cached = dirCache.current.get(key);
    if (cached) {
      show(folderSuggestions(pathCtx, cached, windows));
      return;
    }
    show([]);
    const timer = window.setTimeout(async () => {
      try {
        const res = await bridge.shellExec(listDirScript(pathCtx.dirPart, windows), from || undefined, 6000);
        if (seq !== suggestSeq.current) return;
        const entries =
          res.exit_code === 0
            ? (res.stdout || '')
                .split(/[\r\n]+/)
                .map(l => l.trim())
                .filter(Boolean)
            : [];
        if (res.exit_code === 0) {
          if (dirCache.current.size >= 32) {
            const first = dirCache.current.keys().next();
            if (!first.done) dirCache.current.delete(first.value);
          }
          dirCache.current.set(key, entries);
        }
        show(folderSuggestions(pathCtx, entries, windows));
      } catch {
        show([]);
      }
    }, 120);
    return () => {
      suggestSeq.current++;
      window.clearTimeout(timer);
    };
  }, [active, inputVal, cwd, workingDir, isRunning, historyIndex]);

  const popupOpen = inputFocused && !dismissed && suggestions.length > 0;
  useEffect(() => {
    if (!popupOpen || selected < 0) return;
    document.getElementById(`${suggestionsId}-option-${selected}`)?.scrollIntoView({ block: 'nearest' });
  }, [popupOpen, selected, suggestionsId]);

  const acceptSuggestion = useCallback(
    (index: number) => {
      const choice = suggestions[index];
      if (!choice) return;
      setInputVal(choice.insert);
      setHistoryIndex(null);
      setDismissed(false);
      setSelected(-1);
      inputRef.current?.focus({ preventScroll: true });
    },
    [suggestions],
  );

  /** Put the caret back in the prompt, unless the user is in the middle of selecting output to copy. */
  const focusPrompt = useCallback(() => {
    // The terminal keeps its prompt ready across tab and window switches, but
    // must never pull focus out of an app modal that currently owns the keys.
    if (document.querySelector('[aria-modal="true"]')) return;
    if (window.getSelection()?.toString()) return;
    inputRef.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    if (!active) {
      setIsMaximized(false);
      return;
    }
    focusPrompt();
    // The prompt always owns the keyboard: typing anywhere in the terminal, or coming back to the
    // window, lands in it instead of being lost on a button or the output.
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || e.key.length !== 1) return;
      const target = e.target as HTMLElement | null;
      if (!target || !terminalRoot.current?.contains(target)) return;
      if (target?.closest('input, textarea, select, button, a[href], [contenteditable="true"], [role="dialog"], [role="menu"], [role="listbox"]')) return;
      if (document.activeElement === inputRef.current) return;
      e.preventDefault();
      setInputVal(value => value + e.key);
      setHistoryIndex(null);
      setDismissed(false);
      inputRef.current?.focus({ preventScroll: true });
    };
    const onWindowFocus = () => focusPrompt();
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('focus', onWindowFocus);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('focus', onWindowFocus);
    };
  }, [active, focusPrompt]);

  // A finished command hands the keyboard straight back to the prompt.
  useEffect(() => {
    if (active && !isRunning) focusPrompt();
  }, [active, isRunning, focusPrompt]);

  useEffect(() => {
    if (!isMaximized) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === 'Escape') setIsMaximized(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [isMaximized]);

  const clearScreen = useCallback(() => {
    // Keep in-flight commands visible so their eventual result is not lost after Ctrl+L.
    setHistory(prev => prev.filter(item => item.exitCode === -1));
    followLatest.current = true;
    setShowLatest(false);
    setHistoryIndex(null);
  }, []);

  /** Resolve `arg` against the session directory to an existing absolute directory. */
  const resolveDir = async (arg: string): Promise<string> => {
    const from = cwdRef.current;
    const windows = from ? isWindowsPath(from) : /win/i.test(navigator.platform);
    const res = await bridge.shellExec(resolveDirScript(arg, windows), from || undefined, 8000);
    const resolved = res.exit_code === 0 ? lastLine(res.stdout || '') : '';
    if (!resolved) {
      const reason = (res.stderr || '').split(/\r?\n/).map(l => l.trim()).find(Boolean)?.replace(/^Set-Location\s*:\s*/, '');
      throw new Error(reason || `${isAr ? 'المجلد غير موجود' : 'No such directory'}: ${arg}`);
    }
    return resolved;
  };

  /** Commands the terminal handles itself because each shell call is a separate process. */
  const runBuiltin = async (builtin: TerminalBuiltin): Promise<{ stdout: string; exitCode: number; drop?: boolean }> => {
    switch (builtin.kind) {
      case 'exit':
        onOpenChat?.();
        return { stdout: '', exitCode: 0, drop: true };
      case 'pwd':
        return { stdout: cwdRef.current || workingDir, exitCode: 0 };
      case 'help':
        return {
          exitCode: 0,
          stdout: [
            'cd <folder>      change directory (cd, cd .., cd -, cd ~)',
            'open [folder]    make a folder the active workspace',
            'pwd              print the current directory',
            'clear            clear the screen (Ctrl+L)',
            'exit             go back to Chat',
            '/help            AlphaCode slash commands',
          ].join('\n'),
        };
      case 'cd': {
        const target = builtin.arg === '-' ? previousCwd.current : builtin.arg;
        if (!target) throw new Error(isAr ? 'لا يوجد مجلد سابق' : 'No previous directory');
        const generation = workingDirGeneration.current;
        const next = await resolveDir(target);
        // A directory lookup can outlive a workspace switch. Keep the new
        // workspace's terminal cwd instead of applying a result from the old one.
        if (workingDirGeneration.current !== generation) {
          throw new Error(isAr ? 'تغيّرت مساحة العمل أثناء تغيير المجلد' : 'Workspace changed while changing directory');
        }
        if (next !== cwdRef.current) previousCwd.current = cwdRef.current;
        setCwd(next);
        return { stdout: '', exitCode: 0 };
      }
      case 'open': {
        if (!onOpenFolder) throw new Error(isAr ? 'فتح المجلدات غير متاح هنا' : 'Opening folders is not available here');
        const folder = await resolveDir(builtin.arg);
        const opened = await onOpenFolder(folder);
        if (!opened) throw new Error(isAr ? 'تعذّر فتح المجلد' : 'Could not open that folder as a workspace');
        return { stdout: `${isAr ? 'تم فتح مساحة العمل' : 'Opened workspace'}: ${folder}`, exitCode: 0 };
      }
    }
  };

  const execute = async (cmdText: string) => {
    const trimmed = cmdText.trim();
    if (!trimmed || runningRef.current) return;
    followLatest.current = true;
    setShowLatest(false);
    draftBeforeHistory.current = '';

    if (trimmed === 'clear' || trimmed === 'cls') {
      setInputVal('');
      clearScreen();
      return;
    }

    dirCache.current.clear();
    const recalled = commandHistory.current.filter(c => c !== trimmed);
    if (trimmed.length <= COMMAND_HISTORY_TEXT_LIMIT) recalled.push(trimmed);
    commandHistory.current = recalled.slice(-HISTORY_LIMIT);
    saveCommandHistory(commandHistory.current);

    setInputVal('');
    setHistoryIndex(null);
    runningRef.current = true;
    setIsRunning(true);

    const startTime = performance.now();
    const id = crypto.randomUUID();
    const commandCwd = cwdRef.current || workingDir;

    setHistory(prev => [
      ...prev.slice(-99),
      {
        id,
        command: terminalCommandLabel(trimmed, isAr),
        timestamp: Date.now(),
        workingDir: commandCwd,
        stdout: '',
        exitCode: -1,
        durationMs: 0,
      },
    ]);

    const builtin = parseBuiltin(trimmed);
    try {
      if (builtin) {
        try {
          const out = await runBuiltin(builtin);
          if (out.drop) {
            setHistory(prev => prev.filter(item => item.id !== id));
          } else {
            setHistory(prev =>
              prev.map(item =>
                item.id === id
                  ? { ...item, stdout: retainTerminalOutput(out.stdout, isAr) ?? '', exitCode: out.exitCode, durationMs: 0, quiet: builtin.kind === 'cd' }
                  : item,
              ),
            );
          }
        } catch (err) {
          setHistory(prev =>
            prev.map(item =>
              item.id === id
                ? { ...item, stdout: '', stderr: retainTerminalOutput(errorMessage(err, isAr ? 'فشل الأمر.' : 'Command failed.'), isAr), exitCode: 1, durationMs: 0 }
                : item,
            ),
          );
        }
      } else if (onExecuteCommand) {
        const res = await onExecuteCommand(trimmed);
        const duration = Math.round(performance.now() - startTime);
        setHistory(prev =>
          prev.map(item =>
            item.id === id
              ? {
                  ...item,
                  stdout: retainTerminalOutput(res.stdout, isAr) ?? '',
                  stderr: retainTerminalOutput(res.stderr, isAr),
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

        if (/^\/desktop(?:\s|$)/i.test(trimmed)) {
          const desktopCommand = trimmed.match(/^\/desktop(?:\s+quick)?(?:\s+(drive))?(?:\s+(.+))?$/i);
          if (!desktopCommand?.[2]?.trim()) {
            stdout = isAr
              ? 'استخدم /desktop open <app> أو /desktop click <label> أو /desktop drive press <key chord> لإدخال عام من لوحة المفاتيح. لعرض لقطات الشاشة، استخدم /desktop inspect في المحادثة.'
              : 'Use /desktop open <app>, /desktop click <label>, or /desktop drive press <key chord> for global keyboard input. For screenshot output, use /desktop inspect in chat.';
          } else {
            const result = await bridge.runTool('desktop', {
              action: 'quick',
              command: desktopCommand[2].trim(),
              ...(desktopCommand[1] ? { mode: 'drive' } : {}),
            });
            stdout = result.output || '';
            stderr = result.ok ? '' : (result.error || 'Desktop command failed.');
            exitCode = result.ok ? 0 : 1;
            if (result.images?.length) {
              stdout += `\n${result.images.length} screenshot(s) captured. Use /desktop inspect in chat to view desktop images.`;
            }
          }
        } else if (trimmed === '/help') {
          const cmds = await bridge.fetchSlashCommands();
          stdout = cmds.length > 0
            ? cmds.map(c => `${(`/${c.name.replace(/^\//, '')}`).padEnd(18)} ${c.help || ''}`).join('\n')
            : (isAr ? 'لم يُرجع المحرك أي أوامر شرطة مائلة.' : 'No slash commands returned by backend.');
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
          const { diff } = await bridge.fetchDiff(commandCwd);
          stdout = diff || (isAr ? 'لا توجد تغييرات متتبعة.' : 'No tracked changes.');
        } else if (trimmed === '/cancel') {
          await bridge.cancel();
          stdout = isAr ? 'تم إلغاء التوليد الجاري.' : 'Cancelled active generation.';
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
              ? { ...item, stdout: retainTerminalOutput(stdout, isAr) ?? '', stderr: retainTerminalOutput(stderr || undefined, isAr), exitCode, durationMs: duration }
              : item,
          ),
        );
      } else {
        // Real OS shell execution in active workingDir via bridge.shellExec
        const res = await bridge.shellExec(trimmed, commandCwd || undefined);
        const duration = res.duration_ms ?? Math.round(performance.now() - startTime);
        setHistory(prev =>
          prev.map(item =>
            item.id === id
              ? {
                  ...item,
                  stdout: retainTerminalOutput(res.stdout || '', isAr) ?? '',
                  stderr: retainTerminalOutput(res.stderr || undefined, isAr),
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
                stderr: retainTerminalOutput(errorMessage(err, isAr ? 'فشل الأمر.' : 'Command failed.'), isAr),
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
    const commands = commandHistory.current;
    if (e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
      const key = e.key.toLowerCase();
      if (key === 'l') {
        e.preventDefault();
        clearScreen();
      } else if (key === 'c' && inputRef.current?.selectionStart === inputRef.current?.selectionEnd) {
        // Like a shell: abandon the current line (a real selection still copies normally).
        e.preventDefault();
        setInputVal('');
        setHistoryIndex(null);
      }
      return;
    }
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    if (popupOpen) {
      const count = suggestions.length;
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        setSelected(i => (i + 1) % count);
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        setSelected(i => (i <= 0 ? count - 1 : i - 1));
        return;
      }
      if (e.key === 'Tab') {
        e.preventDefault();
        acceptSuggestion(selected >= 0 ? selected : 0);
        return;
      }
      if (e.key === 'Enter' && selected >= 0) {
        e.preventDefault();
        acceptSuggestion(selected);
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        setDismissed(true);
        return;
      }
    }
    if (e.key === 'Enter') {
      e.preventDefault();
      execute(inputVal);
    } else if (e.key === 'Escape') {
      if (inputVal) {
        e.preventDefault();
        setInputVal('');
        setHistoryIndex(null);
      }
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (commands.length === 0) return;
      if (historyIndex === null) draftBeforeHistory.current = inputVal;
      const nextIdx = historyIndex === null ? commands.length - 1 : Math.max(0, historyIndex - 1);
      setHistoryIndex(nextIdx);
      setInputVal(commands[nextIdx] ?? '');
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (historyIndex === null) return;
      const nextIdx = historyIndex + 1;
      if (nextIdx >= commands.length) {
        setHistoryIndex(null);
        setInputVal(draftBeforeHistory.current);
      } else {
        setHistoryIndex(nextIdx);
        setInputVal(commands[nextIdx] ?? '');
      }
    }
  };

  const handleCopyHistory = async () => {
    const raw = history.map(blockText).join('\n\n');
    const request = ++copyRequest.current;
    window.clearTimeout(copyFeedbackTimer.current);
    setCopyState('idle');
    let copied = false;
    try { copied = await copyTextToClipboard(raw); } catch { copied = false; }
    if (request !== copyRequest.current) return;
    setCopyState(copied ? 'copied' : 'failed');
    copyFeedbackTimer.current = window.setTimeout(() => {
      if (request === copyRequest.current) setCopyState('idle');
    }, 2000);
  };

  const cwdName = folderName(cwd || workingDir || '');

  return (
    <>
      {isMaximized && (
        <div className="ac-backdrop fixed inset-0 z-30" aria-hidden="true" onClick={() => setIsMaximized(false)} />
      )}
      <div
        ref={terminalRoot}
        className={cn(
          'flex flex-col bg-[var(--ac-term-bg)] border border-[var(--ac-term-border)] ac-terminal overflow-hidden h-full',
          isMaximized && 'fixed inset-4 z-40 shadow-2xl',
          className,
        )}
        dir={dir}
        onClick={focusPrompt}
      >
        {/* Header */}
        <div className="ac-terminal-header flex items-center justify-between gap-3 px-4 py-2 bg-[var(--ac-term-bar)] border-b border-[var(--ac-term-border)] shrink-0 select-none">
          <div className="flex items-center gap-2.5 min-w-0 text-xs">
            <Terminal size={14} className="text-ac-gold shrink-0" aria-hidden="true" />
            <span className="font-semibold text-[var(--ac-text)] shrink-0">{isAr ? 'الطرفية' : 'Terminal'}</span>
            <span
              className="min-w-0 truncate rounded-md bg-[var(--ac-control)] px-2 py-0.5 font-mono text-[11px] text-[var(--ac-text-muted)]"
              title={cwd || workingDir || undefined}
              dir="ltr"
            >
              {cwdName}
            </span>
            {isRunning && (
              <span className="flex items-center gap-1 text-[11px] text-[var(--ac-text-dim)] shrink-0" role="status">
                <Loader2 size={11} className="animate-spin text-ac-gold" aria-hidden="true" />
                {isAr ? 'قيد التنفيذ' : 'Running'}
              </span>
            )}
          </div>

          <div className="ac-terminal-header-actions flex items-center gap-1 shrink-0">
            {onOpenChat && (
              <button type="button" onClick={onOpenChat} className="ac-term-btn" aria-label={isAr ? 'فتح المحادثة' : 'Open chat'} title={isAr ? 'فتح المحادثة' : 'Open chat'}>
                <MessageSquare size={13} aria-hidden="true" />
                <span className="ac-term-label">{isAr ? 'فتح المحادثة' : 'Open Chat'}</span>
              </button>
            )}
            <button
              type="button"
              onClick={handleCopyHistory}
              disabled={history.length === 0}
              className="ac-term-btn"
              title={isAr ? 'نسخ مخرجات الطرفية' : 'Copy all terminal output'}
              aria-label={isAr ? 'نسخ مخرجات الطرفية' : 'Copy all terminal output'}
            >
              {copyState === 'copied' ? <Check size={13} className="text-[var(--ac-success)]" /> : <Copy size={13} />}
              <span className="ac-term-label" data-feedback={copyState !== 'idle' || undefined} aria-live="polite">{copyState === 'copied' ? (isAr ? 'تم النسخ' : 'Copied') : copyState === 'failed' ? (isAr ? 'تعذر النسخ' : 'Copy failed') : (isAr ? 'نسخ' : 'Copy')}</span>
            </button>
            <button
              type="button"
              disabled={isRunning || history.length === 0}
              onClick={clearScreen}
              className="ac-term-btn hover:!text-[var(--ac-danger)]"
              title={isAr ? 'مسح الشاشة (Ctrl+L)' : 'Clear screen (Ctrl+L)'}
              aria-label={isAr ? 'مسح الشاشة' : 'Clear screen'}
            >
              <Trash2 size={13} />
              <span className="ac-term-label hidden sm:inline">{isAr ? 'مسح' : 'Clear'}</span>
            </button>
            <button
              type="button"
              aria-label={isAr ? 'حجم الطرفية' : 'Toggle terminal size'}
              aria-pressed={isMaximized}
              title={isMaximized ? (isAr ? 'تصغير (Esc)' : 'Restore (Esc)') : (isAr ? 'تكبير' : 'Maximize')}
              onClick={() => setIsMaximized(!isMaximized)}
              className="ac-term-btn"
            >
              {isMaximized ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
            </button>
          </div>
        </div>

        {/* Output */}
        <div className="relative flex-1 min-h-0">
          <div
            ref={scrollRef}
            onScroll={event => {
              const { scrollTop, scrollHeight, clientHeight } = event.currentTarget;
              const atLatest = scrollHeight - scrollTop - clientHeight < 48;
              followLatest.current = atLatest;
              setShowLatest(!atLatest);
            }}
            className="absolute inset-0 overflow-y-auto px-4 py-3 font-mono text-[13px] leading-relaxed select-text"
            style={{ fontFamily: 'var(--ac-font-code)' }}
            dir="ltr"
            role="log"
            tabIndex={0}
            aria-busy={isRunning}
            aria-label={isAr ? 'مخرجات الطرفية' : 'Terminal output'}
          >
            {history.length === 0 ? (
              <EmptyState isAr={isAr} disabled={isRunning} onRun={execute} />
            ) : (
              history.map(item => <TerminalOutput key={item.id} item={item} isAr={isAr} />)
            )}
          </div>
          {showLatest && (
            <button
              type="button"
              onClick={() => {
                followLatest.current = true;
                setShowLatest(false);
                const output = scrollRef.current;
                if (output) output.scrollTop = output.scrollHeight;
              }}
              className="absolute bottom-3 left-1/2 -translate-x-1/2 flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs text-[var(--ac-text)] border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] shadow-lg hover:bg-[var(--ac-control-hover)]"
              aria-label={isAr ? 'الانتقال إلى أحدث مخرجات الطرفية' : 'Jump to the latest terminal output'}
            >
              <ArrowDown size={12} aria-hidden="true" />
              {isAr ? 'الانتقال إلى الأحدث' : 'Jump to latest'}
            </button>
          )}
        </div>

        {/* Prompt */}
        <div className="relative shrink-0 border-t border-[var(--ac-term-border)] bg-[var(--ac-term-bar)] px-3 pt-2 pb-3 space-y-2">
          {popupOpen && (
            <div className="absolute inset-x-3 bottom-full z-10 mb-1 overflow-hidden rounded-lg border border-[var(--ac-term-border)] bg-[var(--ac-term-bar)] shadow-xl">
              <ul id={suggestionsId} role="listbox" aria-label={isAr ? 'اقتراحات' : 'Suggestions'} className="max-h-56 overflow-y-auto py-1 font-mono text-[13px]" dir="ltr">
                {suggestions.map((sug, i) => (
                  <SuggestionRow
                    key={sug.id}
                    id={`${suggestionsId}-option-${i}`}
                    suggestion={sug}
                    active={i === selected}
                    typed={sug.kind === 'folder' ? (pathContext(inputVal)?.partial ?? '') : inputVal.trimStart()}
                    onPick={() => acceptSuggestion(i)}
                  />
                ))}
              </ul>
              <div className="flex items-center gap-3 border-t border-[var(--ac-term-border)] px-3 py-1 text-[10px] text-[var(--ac-text-dim)] font-sans select-none">
                <span><kbd className="font-mono">Tab</kbd> {isAr ? 'إكمال' : 'complete'}</span>
                <span><kbd className="font-mono">↑↓</kbd> {isAr ? 'اختيار' : 'choose'}</span>
                <span><kbd className="font-mono">Esc</kbd> {isAr ? 'إغلاق' : 'close'}</span>
              </div>
            </div>
          )}
          {history.length > 0 && (
            <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar">
              {QUICK_COMMANDS.map(qc => (
                <button key={qc.cmd} type="button" disabled={isRunning} onClick={() => execute(qc.cmd)} className="ac-term-chip" title={isAr ? qc.descAr : qc.desc}>
                  {qc.label}
                </button>
              ))}
            </div>
          )}
          <div className="ac-term-input flex items-center gap-2 rounded-lg border border-[var(--ac-term-border)] bg-[var(--ac-term-bg)] px-3 py-2 font-mono text-[13px]" dir="ltr">
            <span className="select-none text-ac-gold font-semibold max-w-[10rem] truncate" title={cwd || workingDir || undefined}>{cwdName}</span>
            <span className="text-[var(--ac-success)] font-bold select-none" aria-hidden="true">❯</span>
            <input
              ref={inputRef}
              type="text"
              value={inputVal}
              onChange={e => {
                setInputVal(e.target.value);
                setHistoryIndex(null);
                setDismissed(false);
              }}
              onFocus={() => setInputFocused(true)}
              onBlur={() => setInputFocused(false)}
              role="combobox"
              aria-expanded={popupOpen}
              aria-controls={popupOpen ? suggestionsId : undefined}
              aria-autocomplete="list"
              aria-activedescendant={popupOpen && selected >= 0 ? `${suggestionsId}-option-${selected}` : undefined}
              onKeyDown={handleKeyDown}
              aria-label={isAr ? 'أمر الطرفية' : 'Shell command'}
              placeholder={isRunning ? (isAr ? 'جارٍ تنفيذ أمر…' : 'Waiting for the running command…') : (isAr ? 'أدخل أمرًا أو /help' : 'Type a command or /help')}
              readOnly={isRunning}
              spellCheck={false}
              autoCapitalize="off"
              autoCorrect="off"
              autoComplete="off"
              className="min-w-0 flex-1 bg-transparent text-[var(--ac-text)] placeholder:text-[var(--ac-text-dim)] outline-none font-mono"
            />
            <button
              type="button"
              onClick={() => execute(inputVal)}
              disabled={isRunning || !inputVal.trim()}
              aria-label={isAr ? 'تنفيذ الأمر' : 'Run command'}
              title={isAr ? 'تنفيذ (Enter)' : 'Run (Enter)'}
              className="flex min-h-10 items-center gap-1.5 rounded-md bg-[var(--ac-gold)] px-3 py-2 text-xs font-semibold text-ac-gold-text transition hover:brightness-110 disabled:opacity-35 disabled:hover:brightness-100 cursor-pointer"
            >
              {isRunning ? <Loader2 size={12} className="animate-spin" /> : <Play size={11} className="fill-current" />}
              <span className="hidden sm:inline">{isAr ? 'تنفيذ' : 'Run'}</span>
            </button>
          </div>
        </div>
      </div>
    </>
  );
});

function SuggestionRow({
  id,
  suggestion,
  active,
  typed,
  onPick,
}: {
  id: string;
  suggestion: Suggestion;
  active: boolean;
  typed: string;
  onPick: () => void;
}) {
  const matched = suggestion.label.toLowerCase().startsWith(typed.toLowerCase()) ? typed.length : 0;
  const Icon = suggestion.kind === 'folder' ? Folder : suggestion.kind === 'history' ? Clock : suggestion.kind === 'slash' ? Command : Terminal;
  return (
    <li
      id={id}
      role="option"
      aria-selected={active}
      title={suggestion.detail ? `${suggestion.label} — ${suggestion.detail}` : suggestion.label}
      // mousedown, not click: the input must not lose focus when a row is picked.
      onMouseDown={e => {
        e.preventDefault();
        onPick();
      }}
      className={cn(
        'flex cursor-pointer items-center gap-2 px-3 py-1',
        active ? 'bg-[var(--ac-gold-soft)] text-[var(--ac-text)]' : 'text-[var(--ac-text-muted)] hover:bg-[var(--ac-control)]',
      )}
    >
      <Icon size={13} className={cn('shrink-0', suggestion.kind === 'folder' ? 'text-ac-gold' : 'text-[var(--ac-text-dim)]')} aria-hidden="true" />
      <span className="min-w-0 flex-1 truncate">
        <span className="font-semibold text-[var(--ac-text)]">{suggestion.label.slice(0, matched)}</span>
        {suggestion.label.slice(matched)}
      </span>
      {suggestion.detail && <span className="max-w-[45%] shrink font-sans text-[11px] text-[var(--ac-text-dim)] truncate text-end">{suggestion.detail}</span>}
    </li>
  );
}

function EmptyState({ isAr, disabled, onRun }: { isAr: boolean; disabled: boolean; onRun: (cmd: string) => void }) {
  return (
    <div className="flex h-full min-h-[10rem] flex-col items-center justify-center gap-4 text-center font-sans" dir={isAr ? 'rtl' : 'ltr'}>
      <div className="grid size-10 place-items-center rounded-xl bg-[var(--ac-control)] text-ac-gold">
        <Terminal size={20} aria-hidden="true" />
      </div>
      <div className="space-y-1">
        <p className="text-sm font-semibold text-[var(--ac-text)]">{isAr ? 'طرفية مساحة العمل' : 'Workspace terminal'}</p>
        <p className="max-w-sm text-xs text-[var(--ac-text-muted)]">
          {isAr
            ? 'نفّذ أوامر النظام داخل مجلد المشروع. لإرسال رسالة إلى AlphaCode، افتح المحادثة.'
            : 'Run shell commands inside the project folder. To message AlphaCode, open Chat.'}
        </p>
      </div>
      <div className="flex flex-wrap items-center justify-center gap-1.5">
        {QUICK_COMMANDS.map(qc => (
          <button key={qc.cmd} type="button" disabled={disabled} onClick={() => onRun(qc.cmd)} className="ac-term-chip" title={isAr ? qc.descAr : qc.desc}>
            {qc.label}
          </button>
        ))}
      </div>
      <p className="text-[11px] text-[var(--ac-text-dim)]">
        {isAr ? 'cd · open · exit · help — ↑ ↓ للأوامر السابقة · Ctrl+L للمسح' : 'cd · open · exit · help — ↑ ↓ history · Ctrl+L clear'}
      </p>
    </div>
  );
}

function useElapsed(running: boolean): number {
  const [elapsed, setElapsed] = useState(0);
  useEffect(() => {
    if (!running) return;
    const start = performance.now();
    setElapsed(0);
    const id = window.setInterval(() => setElapsed(Math.round(performance.now() - start)), 200);
    return () => window.clearInterval(id);
  }, [running]);
  return elapsed;
}

const TerminalOutput = memo(function TerminalOutput({ item, isAr }: { item: CommandHistoryItem; isAr: boolean }) {
  const running = item.exitCode === -1;
  const elapsed = useElapsed(running);
  const stdoutId = useId();
  const stderrId = useId();
  const [copyStatus, setCopyStatus] = useState<'idle' | 'copied' | 'failed'>('idle');
  const copyRequest = useRef(0);
  const { lineCount, previewEnd, sizeLimited } = useMemo(() => {
    if (running) return { lineCount: 0, previewEnd: 0, sizeLimited: false };
    const text = item.stdout;
    const sizeLimited = text.length > COLLAPSE_CHARS;
    let lineCount = text ? 1 : 0;
    let previewEnd = sizeLimited
      ? Math.min(text.length, OUTPUT_PREVIEW_CHARS)
      : text.length;
    for (let pos = text.indexOf('\n'); pos !== -1; pos = text.indexOf('\n', pos + 1)) {
      if (lineCount === 16) previewEnd = Math.min(previewEnd, pos);
      if (pos + 1 < text.length) lineCount++;
      if (lineCount > COLLAPSE_LINES) break;
    }
    if (previewEnd < text.length && previewEnd > 0) {
      const next = text.charCodeAt(previewEnd);
      const previous = text.charCodeAt(previewEnd - 1);
      if (next >= 0xdc00 && next <= 0xdfff && previous >= 0xd800 && previous <= 0xdbff) previewEnd--;
    }
    return { lineCount, previewEnd, sizeLimited };
  }, [item.stdout, running]);
  const long = lineCount > COLLAPSE_LINES || sizeLimited;
  const [expanded, setExpanded] = useState(false);
  const [errorsExpanded, setErrorsExpanded] = useState(false);
  const hidden = long && !expanded;
  const { errorLong, errorPreviewEnd } = useMemo(() => {
    const text = item.stderr || '';
    const sizeLimited = text.length > COLLAPSE_CHARS;
    let lineCount = text ? 1 : 0;
    let previewEnd = sizeLimited ? Math.min(text.length, OUTPUT_PREVIEW_CHARS) : text.length;
    for (let pos = text.indexOf('\n'); pos !== -1; pos = text.indexOf('\n', pos + 1)) {
      if (lineCount === 16) previewEnd = Math.min(previewEnd, pos);
      if (pos + 1 < text.length) lineCount++;
      if (lineCount > COLLAPSE_LINES) break;
    }
    if (previewEnd < text.length && previewEnd > 0) {
      const next = text.charCodeAt(previewEnd);
      const previous = text.charCodeAt(previewEnd - 1);
      if (next >= 0xdc00 && next <= 0xdfff && previous >= 0xd800 && previous <= 0xdbff) previewEnd--;
    }
    return { errorLong: lineCount > COLLAPSE_LINES || sizeLimited, errorPreviewEnd: previewEnd };
  }, [item.stderr]);
  const errorsHidden = errorLong && !errorsExpanded;
  const output = useMemo(
    () => running ? null : renderAnsi(hidden ? item.stdout.slice(0, previewEnd) : item.stdout),
    [hidden, item.stdout, previewEnd, running],
  );
  const errors = useMemo(
    () => !running && item.stderr ? renderAnsi(errorsHidden ? item.stderr.slice(0, errorPreviewEnd) : item.stderr) : null,
    [errorPreviewEnd, errorsHidden, item.stderr, running],
  );
  useEffect(() => {
    if (copyStatus === 'idle') return;
    const request = copyRequest.current;
    const timer = window.setTimeout(() => {
      if (copyRequest.current === request) setCopyStatus('idle');
    }, copyStatus === 'copied' ? 1500 : 2500);
    return () => window.clearTimeout(timer);
  }, [copyStatus]);

  useEffect(() => () => { copyRequest.current++; }, []);

  const copyBlock = async () => {
    const request = ++copyRequest.current;
    setCopyStatus('idle');
    let copied = false;
    try { copied = await copyTextToClipboard(blockText(item)); } catch { copied = false; }
    if (copyRequest.current === request) setCopyStatus(copied ? 'copied' : 'failed');
  };

  return (
    <div className="ac-terminal-output group space-y-1.5 border-b border-[var(--ac-term-border)] py-3 first:pt-0 last:border-b-0">
      <div className="flex items-center gap-2 text-[var(--ac-text-muted)]">
        <span className="text-[var(--ac-success)] font-bold select-none" aria-hidden="true">❯</span>
        <span className="min-w-0 break-all text-[var(--ac-text)] font-semibold">{item.command}</span>
        {item.workingDir && (
          <span
            className="min-w-0 max-w-[35%] truncate text-[10px] text-[var(--ac-text-dim)]"
            title={item.workingDir}
            dir="ltr"
          >
            {folderName(item.workingDir)}
          </span>
        )}
        <div className="ml-auto shrink-0 flex items-center gap-2 text-[10px] select-none">
          {!running && (
            <button
              type="button"
              onClick={copyBlock}
              aria-label={copyStatus === 'failed'
                ? (isAr ? 'تعذر نسخ الأمر ومخرجاته' : 'Could not copy command and output')
                : copyStatus === 'copied'
                  ? (isAr ? 'تم نسخ الأمر ومخرجاته' : 'Command and output copied')
                  : (isAr ? 'نسخ هذا الأمر ومخرجاته' : 'Copy this command and its output')}
              title={copyStatus === 'failed'
                ? (isAr ? 'تعذر النسخ' : 'Copy failed')
                : copyStatus === 'copied' ? (isAr ? 'تم النسخ' : 'Copied') : (isAr ? 'نسخ' : 'Copy')}
              aria-live="polite"
              className="rounded p-1 text-[var(--ac-text-dim)] opacity-0 transition-opacity hover:text-[var(--ac-text)] focus-visible:opacity-100 group-hover:opacity-100"
            >
              {copyStatus === 'copied' ? <Check size={12} className="text-[var(--ac-success)]" /> : copyStatus === 'failed' ? <AlertTriangle size={12} className="text-[var(--ac-danger)]" /> : <Copy size={12} />}
            </button>
          )}
          {!running && <span className="sr-only" role={copyStatus === 'failed' ? 'alert' : 'status'} aria-live="polite">
            {copyStatus === 'copied'
              ? (isAr ? 'تم نسخ الأمر ومخرجاته' : 'Command and output copied')
              : copyStatus === 'failed'
                ? (isAr ? 'تعذر نسخ الأمر ومخرجاته إلى الحافظة' : 'Could not copy command and output to the clipboard')
                : ''}
          </span>}
          {!running && !item.quiet && (
            <span
              className={cn(
                'px-1.5 rounded font-bold leading-4',
                item.exitCode === 0 ? 'bg-[var(--ac-success-bg)] text-[var(--ac-success)]' : 'bg-[var(--ac-danger-bg)] text-[var(--ac-danger)]',
              )}
            >
              {item.exitCode === 0 ? 'ok' : `exit ${item.exitCode}`}
            </span>
          )}
          {(running ? elapsed > 0 : item.durationMs > 0 && !item.quiet) && (
            <span className="text-[var(--ac-text-dim)] tabular-nums">{formatDuration(running ? elapsed : item.durationMs)}</span>
          )}
        </div>
      </div>

      {running ? (
        <div className="flex items-center gap-2 text-[var(--ac-text-dim)] py-1 pl-4">
          <Loader2 size={13} className="animate-spin text-ac-gold" aria-hidden="true" />
          <span>{isAr ? 'جاري التنفيذ…' : 'Running…'}</span>
        </div>
      ) : (
        <>
          {item.stdout && (
            <div className="relative">
              <pre
                id={stdoutId}
                className={cn(
                  'whitespace-pre-wrap pl-4 text-[var(--ac-text)] leading-relaxed overflow-x-auto',
                  hidden && 'max-h-[calc(1.625em*16)] overflow-y-hidden',
                )}
              >
                {output}
              </pre>
            </div>
          )}
          {long && (
            <button
              type="button"
              onClick={() => setExpanded(v => !v)}
              aria-expanded={expanded}
              aria-controls={stdoutId}
              className="ml-4 flex items-center gap-1 text-[11px] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)]"
            >
              {expanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
              {expanded
                ? (isAr ? 'عرض أقل' : 'Show less')
                : (isAr ? 'عرض كل المخرجات' : 'Show full output')}
            </button>
          )}
          {item.stderr && (
            <div>
              <pre id={stderrId} className="whitespace-pre-wrap pl-4 text-[var(--ac-danger)] leading-relaxed overflow-x-auto bg-[var(--ac-danger-bg)] px-3 py-2 rounded-md border-l-2 border-[var(--ac-danger)]">
                {errors}
              </pre>
              {errorLong && (
                <button
                  type="button"
                  onClick={() => setErrorsExpanded(value => !value)}
                  aria-expanded={errorsExpanded}
                  aria-controls={stderrId}
                  className="ml-4 flex min-h-11 items-center gap-1 text-[11px] text-[var(--ac-text-muted)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                >
                  {errorsExpanded ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
                  {errorsExpanded
                    ? (isAr ? 'عرض أقل من تفاصيل الخطأ' : 'Show less error output')
                    : (isAr ? 'عرض كل تفاصيل الخطأ' : 'Show full error output')}
                </button>
              )}
            </div>
          )}
          {!item.stdout && !item.stderr && !item.quiet && (
            <p className="pl-4 text-[var(--ac-text-dim)]">{isAr ? '(لا توجد مخرجات)' : '(no output)'}</p>
          )}
        </>
      )}
    </div>
  );
});
