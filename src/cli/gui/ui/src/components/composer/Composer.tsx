import {
  memo,
  lazy,
  Suspense,
  useRef,
  useState,
  useCallback,
  useMemo,
  useEffect,
  useLayoutEffect,
  useId,
  useDeferredValue,
  KeyboardEvent,
} from 'react';
import { createPortal } from 'react-dom';
import {
  Send,
  Square,
  ChevronDown,
  ChevronUp,
  Search,
  Wrench,
  FileCode,
  AtSign,
  FolderOpen,
  Paperclip,
  X,
  Check,
  FileText,
  Box,
  Upload,
  Loader2,
  Clock,
  Mic,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { cn, copyTextToClipboard, errorMessage } from '../../utils/helpers';
import type { SlashCommand, CommandSuggestionSelection } from '../workbench/SlashCommandsMenu';
import { bridge, type ModelInfo, type PromptImage } from '../../services/bridge';
import {
  acknowledgeDraft, loadDrafts, recordPrompt, removeSubmittedFiles,
  saveDrafts, sessionDraftStorage, setDraft, type PromptHistoryItem,
} from '../../utils/draftStore';
import { insertFileMention, mentionStart } from '../../utils/composerText';
import { directAppCloseTarget, directAppLaunchTarget, directAppSwitchTarget, directDesktopShortcut } from '../../utils/desktopCommands';
import { buildModelChoices } from '../../utils/modelChoices';
import {
  CAD_BYTE_LIMIT,
  CAD_FILE_TYPES,
  CAD_UPLOAD_CHUNK_BYTES,
  PROMPT_BYTE_LIMIT,
  cadAttachmentReference,
  cadChunkCount,
  composerPrimaryAction,
  composedPromptBytes,
  isCadFileName,
  shouldFoldPaste,
  utf8ByteLength,
} from '../../utils/composerState';
import { elapsedLabel, turnPhase, type TurnTiming } from '../../utils/turnTiming';
import {
  IMAGE_MIME_TYPES,
  TEXT_EXTENSIONS,
  formatBytes,
  isFileDrag,
  pastedFiles,
  planAttachments,
  rejectionSummary,
  type RejectionReason,
} from '../../utils/attachmentFiles';

const SlashCommandsMenu = lazy(() => import('../workbench/SlashCommandsMenu').then(module => ({ default: module.SlashCommandsMenu })));

const EFFORTS = ['Auto', 'None', 'Low', 'Medium', 'High'] as const;
type Effort = (typeof EFFORTS)[number];
const IMAGE_BYTE_LIMIT = 4 * 1024 * 1024;
const ATTACHMENT_LIMIT = 6;
const TEXT_FILE_TYPES = ['text/*', ...TEXT_EXTENSIONS.map(ext => `.${ext}`)].join(',');
const IMAGE_FILE_TYPES = IMAGE_MIME_TYPES;
const PROMPT_TEXT_STORAGE_KEY = 'alphacode:composer-prompt-text:v1';
/** Show the character count only once a draft is long enough for it to matter. */
const CHAR_COUNT_MIN = 1500;
type DraftAttachment =
  | { id: string; name: string; bytes: number; text: string; persisted?: boolean }
  | { id: string; name: string; bytes: number; image: PromptImage; restored?: boolean }
  // CAD models are saved to disk by the daemon at attach time and enter
  // the prompt only as a path reference for `cad_inspect` — never inlined.
  | { id: string; name: string; bytes: number; cadPath: string };
const EMPTY_ATTACHMENTS: DraftAttachment[] = [];

/** Restore only folded prompt text. Browser file and image handles stay in memory. */
function loadPromptTextAttachments(): Record<string, DraftAttachment[]> {
  try {
    const raw = window.sessionStorage.getItem(PROMPT_TEXT_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const restored: Record<string, DraftAttachment[]> = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (!Array.isArray(value)) continue;
      const items = value.filter((item): item is { id: string; name: string; bytes: number; text: string } =>
        Boolean(item) && typeof item === 'object' &&
        typeof item.id === 'string' && typeof item.name === 'string' &&
        Number.isFinite(item.bytes) && typeof item.text === 'string');
      if (items.length) restored[key] = items.map(item => ({ ...item, persisted: true }));
    }
    return restored;
  } catch {
    return {};
  }
}

interface SpeechResultEvent extends Event {
  resultIndex: number;
  results: ArrayLike<ArrayLike<{ transcript: string; isFinal: boolean }>>;
}
interface SpeechErrorEvent extends Event {
  error?: string;
}
interface SpeechRecognizer extends EventTarget {
  continuous: boolean;
  interimResults: boolean;
  lang: string;
  onresult: ((event: SpeechResultEvent) => void) | null;
  onerror: ((event: SpeechErrorEvent) => void) | null;
  onend: (() => void) | null;
  onstart?: (() => void) | null;
  onaudiostart?: (() => void) | null;
  onnomatch?: (() => void) | null;
  start(): void;
  stop(): void;
}
interface SpeechRecognitionWindow extends Window {
  SpeechRecognition?: new () => SpeechRecognizer;
  webkitSpeechRecognition?: new () => SpeechRecognizer;
}

/** Normalize supported direct speech commands without sending ordinary dictation. */
function normalizeSpokenComputerCommand(text: string): string | null {
  const spoken = text.trim().replace(/[.!?؟]+$/u, '').trim();
  const match = spoken.match(/^computer[,:]?\s+(?:(drive)\s+)?(.+)$/i);
  if (!match) {
    const spokenQuickCommands = [
      /^(?:scroll (?:down|up)|page (?:down|up)|home|end|again|a little more|back|forward|next tab|previous tab|new tab|close tab|reopen tab|reload|undo|zoom (?:in|out|reset)|list windows)$/i,
      /^(?:press|click|double click|right click|type|fill|clear|toggle|focus|switch to)\s+\S.*$/i,
      /^drag\s+-?\d+(?:\.\d+)?,\s*-?\d+(?:\.\d+)?\s+to\s+-?\d+(?:\.\d+)?,\s*-?\d+(?:\.\d+)?$/i,
    ];
    const appCloseTarget = directAppCloseTarget(spoken);
    if (spokenQuickCommands.some(pattern => pattern.test(spoken))) {
      return `computer ${spoken}`;
    }
    if (appCloseTarget) return `computer close ${appCloseTarget}`;
    const appSwitchTarget = directAppSwitchTarget(spoken);
    if (appSwitchTarget) return `computer drive switch to ${appSwitchTarget}`;
    const appTarget = directAppLaunchTarget(spoken);
    if (appTarget) return `computer open ${appTarget}`;
    return null;
  }
  const drive = match[1] ? 'drive ' : '';
  const command = match[2].trim();
  const directPatterns = [
    /^(?:stop desktop|resume desktop|inspect|screenshot|watch|live|monitor|list windows|scroll (?:down|up)|page (?:down|up)|home|end|again|a little more|back|forward|next tab|previous tab|new tab|close tab|reopen tab|find|reload|undo|zoom (?:in|out|reset))$/i,
    /^(?:click|focus|toggle|clear|open|find|press|type|switch to|wait for)\s+\S.*$/i,
    /^drag\s+-?\d+(?:\.\d+)?,\s*-?\d+(?:\.\d+)?\s+to\s+-?\d+(?:\.\d+)?,\s*-?\d+(?:\.\d+)?$/i,
    /^(?:close|minimize|maximize|restore)\s+element_id\s+desk_[0-9a-f]{16}$/i,
    /^close\s+(?:(?:window|application|app)\s+)?\S.*$/i,
    /^close window\s+\S.*$/i,
    /^fill\s+\S.*\s+with\s+\S.*$/i,
    /^replace\s+element_id\s+desk_\S+\s+\S.*$/i,
  ];
  if (directPatterns.some(pattern => pattern.test(command))) return `computer ${drive}${command}`;
  const scoped = command.match(/^in\s+(.+)$/i)?.[1];
  if (!scoped) return null;
  let boundary = scoped.indexOf(' ');
  while (boundary > 0) {
    const application = scoped.slice(0, boundary).trim();
    const body = scoped.slice(boundary + 1).trim();
    if (application && directPatterns.some(pattern => pattern.test(body))) {
      return `computer ${drive}in ${application} ${body}`;
    }
    boundary = scoped.indexOf(' ', boundary + 1);
  }
  return null;
}

function readImage(file: File): Promise<PromptImage> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error);
    reader.onload = () => {
      const dataUrl = reader.result;
      const data = typeof dataUrl === 'string' ? dataUrl.split(',')[1] : '';
      if (data) resolve([file.type, data]);
      else reject(new Error('Invalid image data'));
    };
    reader.readAsDataURL(file);
  });
}

function readBlobBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error);
    reader.onload = () => {
      const dataUrl = reader.result;
      const data = typeof dataUrl === 'string' ? dataUrl.split(',')[1] : '';
      if (data) resolve(data);
      else reject(new Error('Invalid file data'));
    };
    reader.readAsDataURL(blob);
  });
}

/** Save a CAD file through the bridge in sequential base64 chunks and
 *  return the absolute path the daemon saved it at. A single message
 *  carrying a whole model would exceed the bridge WebSocket's frame
 *  limits, and the bytes are never decoded as text, so binary STL files
 *  survive intact. Callers validate size/emptiness before calling. */
async function uploadCadFile(file: File): Promise<{ path: string }> {
  const uploadId = crypto.randomUUID();
  // All chunks must reach the session that owned the attachment when upload
  // began. The user can switch chats while a large CAD file is being read.
  const sessionId = bridge.getActiveSessionId();
  const chunkCount = cadChunkCount(file.size);
  let savedPath = '';
  try {
    for (let index = 0; index < chunkCount; index++) {
      const start = index * CAD_UPLOAD_CHUNK_BYTES;
      const data = await readBlobBase64(file.slice(start, start + CAD_UPLOAD_CHUNK_BYTES));
      const result = await bridge.saveUploadChunk({
        fileName: file.name,
        uploadId,
        chunkIndex: index,
        chunkCount,
        data,
        sessionId,
      });
      if (result.path) savedPath = result.path;
    }
    if (!savedPath) throw new Error('The upload finished without returning a saved file path.');
  } catch (error) {
    // Best effort: the same transport failure may also prevent cleanup.
    void bridge.discardUpload(sessionId, uploadId).catch(() => {});
    throw error;
  }
  return { path: savedPath };
}

const nativeFieldSizing = typeof CSS !== 'undefined' && CSS.supports('field-sizing', 'content');

const TurnTimer = memo(function TurnTimer({ isStreaming, isAr }: { isStreaming: boolean; isAr: boolean }) {
  // W-4: per-turn elapsed readout. The bridge supplies the owned turn's
  // real start timestamp and, at the terminal event, its exact duration
  // and outcome; this component only ticks the display while working.
  const [turnTiming, setTurnTiming] = useState<TurnTiming>(() => bridge.getTurnTiming());
  useEffect(() => bridge.onTurnTiming(setTurnTiming), []);
  const [timerNow, setTimerNow] = useState(() => Date.now());
  const fallbackTurnStart = useRef<number | null>(null);
  const phase = turnPhase(isStreaming, turnTiming);
  useEffect(() => {
    if (isStreaming && turnTiming.startedAt === null && fallbackTurnStart.current === null) {
      fallbackTurnStart.current = Date.now();
    }
    if (!isStreaming) fallbackTurnStart.current = null;
    if (phase !== 'working') return;
    const start = turnTiming.startedAt ?? fallbackTurnStart.current ?? Date.now();
    let timeout: number | undefined;
    const tick = () => {
      window.clearTimeout(timeout);
      if (document.hidden) return;
      const now = Date.now();
      setTimerNow(now);
      timeout = window.setTimeout(tick, 1000 - (Math.max(0, now - start) % 1000));
    };
    tick();
    document.addEventListener('visibilitychange', tick);
    return () => {
      window.clearTimeout(timeout);
      document.removeEventListener('visibilitychange', tick);
    };
  }, [isStreaming, phase, turnTiming.startedAt]);
  const timerElapsedMs = phase === 'working'
    ? Math.max(0, timerNow - (turnTiming.startedAt ?? fallbackTurnStart.current ?? timerNow))
    : turnTiming.durationMs ?? 0;
  const timerLabel = elapsedLabel(phase, timerElapsedMs, isAr);

  if (!timerLabel) return null;
  const tone = phase === 'failed'
    ? 'var(--ac-danger)'
    : phase === 'cancelled'
      ? 'var(--ac-warning)'
      : phase === 'finished'
        ? 'var(--ac-success)'
        : 'var(--ac-gold)';
  return (
    <div
      role="timer"
      aria-live="off"
      className="mb-2 flex w-fit items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] font-medium tabular-nums"
      style={{
        color: tone,
        borderColor: 'color-mix(in srgb, currentColor 30%, var(--ac-border))',
        background: 'color-mix(in srgb, currentColor 8%, transparent)',
      }}
    >
      <Clock size={11} aria-hidden="true" />
      {timerLabel}
    </div>
  );
});

interface ComposerProps {
  chatId: string | null;
  canAttachImages: boolean;
  isStreaming: boolean;
  isLoadingChat?: boolean;
  hasWorkspace: boolean;
  desktopModeArmed?: boolean;
  showWorkspaceBlockedNotice?: boolean;
  activeWorkspacePath?: string;
  onOpenWorkspace: (path: string) => Promise<boolean>;
  onSend: (content: string, model: string, effort: string, images?: PromptImage[]) => boolean;
  onStop: () => void;
}

/**
 * Memoized: App re-renders on every streaming delta, and every prop here is a
 * primitive or a `useCallback`-stable handler, so the composer (and its model
 * picker, drafts and history) need not re-render while a reply streams.
 */
export const Composer = memo(function Composer({
  chatId,
  canAttachImages,
  isStreaming,
  isLoadingChat = false,
  hasWorkspace,
  desktopModeArmed = false,
  showWorkspaceBlockedNotice = true,
  activeWorkspacePath,
  onOpenWorkspace,
  onSend,
  onStop,
}: ComposerProps) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const { setToolsCatalogOpen, openSettingsSection } = useApp();

  const [connection, setConnection] = useState(() => bridge.getStatus());
  const draftKey = JSON.stringify([activeWorkspacePath, chatId]);
  // Drafts survive unmounts and webview reloads via sessionStorage; without
  // this, switching views or a reload silently destroyed unsent messages.
  const [drafts, setDrafts] = useState<Record<string, string>>(() =>
    loadDrafts(sessionDraftStorage()),
  );
  const largeStoredDraftKeys = useRef(new Set(
    Object.entries(drafts).filter(([, value]) => shouldFoldPaste(value)).map(([key]) => key),
  ));
  const [history, setHistory] = useState<PromptHistoryItem[]>([]);
  const promptHistory = useMemo(
    () => history.filter(entry => entry.key === draftKey).map(entry => entry.text),
    [history, draftKey],
  );
  const [preview, setPreview] = useState<{ key: string; index: number; text: string } | null>(null);
  const historyIndex = preview?.key === draftKey ? preview.index : null;
  const text = preview?.key === draftKey ? preview.text : drafts[draftKey] || '';
  const setText = useCallback((value: string) => {
    setPreview(null);
    setDrafts(previous => setDraft(previous, draftKey, value));
  }, [draftKey]);
  // Keep storage serialization out of the input event and React updater.
  // Flush on lifecycle boundaries so debouncing never loses a pending draft.
  const [saveFailed, setSaveFailed] = useState(false);
  const [draftCopyStatus, setDraftCopyStatus] = useState<'copying' | 'copied' | 'failed' | ''>('');
  const latestDrafts = useRef(drafts);
  latestDrafts.current = drafts;
  const savedDrafts = useRef<Record<string, string> | null>(null);
  const flushDrafts = useCallback(() => {
    const current = latestDrafts.current;
    if (savedDrafts.current === current) return true;
    if (!saveDrafts(sessionDraftStorage(), current)) return false;
    savedDrafts.current = current;
    return true;
  }, []);
  useEffect(() => {
    const timer = window.setTimeout(() => {
      setSaveFailed(!flushDrafts());
    }, 250);
    return () => window.clearTimeout(timer);
  }, [drafts, flushDrafts]);
  useEffect(() => setDraftCopyStatus(''), [draftKey, drafts[draftKey]]);
  useEffect(() => {
    const flush = () => setSaveFailed(!flushDrafts());
    const onVisibility = () => {
      if (document.visibilityState === 'hidden') flush();
    };
    window.addEventListener('pagehide', flush);
    window.addEventListener('alphacode:flush-drafts', flush);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      window.removeEventListener('pagehide', flush);
      window.removeEventListener('alphacode:flush-drafts', flush);
      document.removeEventListener('visibilitychange', onVisibility);
      flushDrafts();
    };
  }, [flushDrafts]);
  const [modelInfo, setModelInfo] = useState<ModelInfo>(() => bridge.getModelInfo());
  const { model } = modelInfo;
  const effort = EFFORTS.find(value => value.toLowerCase() === modelInfo.effort.toLowerCase()) ?? 'Auto';
  const [modelPending, setModelPending] = useState(false);
  const modelUpdatesInFlight = useRef(0);
  const [composerError, setComposerError] = useState('');
  const [dictating, setDictating] = useState(false);
  const [dictationStarting, setDictationStarting] = useState(false);
  const [dictationStopping, setDictationStopping] = useState(false);
  const [speechInterim, setSpeechInterim] = useState('');
  const nativeDictationStarting = useRef(false);
  const nativeDictationSession = useRef(false);
  const nativeDictationStopping = useRef(false);
  const nativeDictationStopPending = useRef(false);
  const nativeDictationStopRequested = useRef(false);
  const nativeDictationPollTimer = useRef<number | null>(null);
  const nativeDictationPollPending = useRef(false);
  const nativeDictationPollPromise = useRef<Promise<void> | null>(null);
  const nativeDictationLatestText = useRef('');
  const nativeDictationConsumedText = useRef('');
  const nativeDictationDraftKey = useRef(draftKey);
  const speechRecognizer = useRef<SpeechRecognizer | null>(null);
  const speechStopRequested = useRef(false);
  const speechKeepAlive = useRef(false);
  const speechBaseDraft = useRef('');
  const speechStartedWithEmptyDraft = useRef(false);
  const speechDraftEdited = useRef(false);
  const submitComputerCommandAfterSpeech = useRef(false);
  // `undefined` means the backend didn't say (older build): leave every level enabled, as before.
  const supportedEfforts = modelInfo.efforts?.map(value => value.toLowerCase());
  const modelHasNoEffort = supportedEfforts !== undefined && supportedEfforts.length === 0;
  const modelControlsDisabled = isStreaming || isLoadingChat || connection !== 'connected';
  const [modelOpen, setModelOpen] = useState(false);
  const [modelSearch, setModelSearch] = useState('');
  const [toolCount, setToolCount] = useState(() => bridge.getCapabilities().tools.length);

  // Autocomplete states
  const [slashMenuOpen, setSlashMenuOpen] = useState(false);
  const [fileMenuOpen, setFileMenuOpen] = useState(false);
  const [matchingFiles, setMatchingFiles] = useState<string[]>([]);
  const [selectedFileIdx, setSelectedFileIdx] = useState(0);
  const [fileLoadState, setFileLoadState] = useState<'loading' | 'ready' | 'error'>('ready');
  const [commandSelection, setCommandSelection] = useState<CommandSuggestionSelection | null>(null);
  const fileListId = useId();
  const sendBlockReasonId = useId();
  const fileListRef = useRef<HTMLDivElement>(null);
  const [cursorPosition, setCursorPosition] = useState(0);

  const modelToggleRef = useRef<HTMLButtonElement>(null);
  const modelPickerRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const attachmentInput = useRef<HTMLInputElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const [dragActive, setDragActive] = useState(false);
  const dragDepth = useRef(0);
  const [attachmentsByDraft, setAttachmentsByDraft] = useState<Record<string, DraftAttachment[]>>(
    loadPromptTextAttachments,
  );
  const [attachmentSaveFailed, setAttachmentSaveFailed] = useState(false);
  useEffect(() => {
    const stored = Object.fromEntries(Object.entries(attachmentsByDraft)
      .map(([key, files]) => [key, files.flatMap(file =>
        'text' in file && file.persisted
          ? [{ id: file.id, name: file.name, bytes: file.bytes, text: file.text }]
          : [],
      )] as const)
      .filter(([, files]) => files.length > 0));
    try {
      if (Object.keys(stored).length) {
        window.sessionStorage.setItem(PROMPT_TEXT_STORAGE_KEY, JSON.stringify(stored));
      } else {
        window.sessionStorage.removeItem(PROMPT_TEXT_STORAGE_KEY);
      }
      setAttachmentSaveFailed(false);
    } catch {
      // Keep editing available, but surface that text attachments may not
      // survive a webview reload so the user can copy a backup.
      setAttachmentSaveFailed(true);
    }
  }, [attachmentsByDraft]);
  const [readingDrafts, setReadingDrafts] = useState<ReadonlySet<string>>(() => new Set());
  const attachmentReads = useRef(new Set<string>());
  const activeDraftKey = useRef(draftKey);
  activeDraftKey.current = draftKey;
  const pendingCaret = useRef<{ key: string; position: number } | null>(null);
  useLayoutEffect(() => {
    const pending = pendingCaret.current;
    pendingCaret.current = null;
    if (!pending || pending.key !== draftKey) return;
    const input = textareaRef.current;
    input?.focus({ preventScroll: true });
    input?.setSelectionRange(pending.position, pending.position);
  }, [text, draftKey]);
  const attachments = attachmentsByDraft[draftKey] ?? EMPTY_ATTACHMENTS;
  const readingFiles = readingDrafts.has(draftKey);
  const setAttachments = useCallback((update: (previous: DraftAttachment[]) => DraftAttachment[]) => {
    setAttachmentsByDraft(previous => {
      const next = { ...previous };
      const updated = update(previous[draftKey] ?? EMPTY_ATTACHMENTS);
      if (updated.length) next[draftKey] = updated;
      else delete next[draftKey];
      return next;
    });
  }, [draftKey]);
  const [pendingKeys, setPendingKeys] = useState<ReadonlySet<string>>(() => new Set());
  const queuePending = pendingKeys.has(draftKey);
  const [replacement, setReplacement] = useState<{
    key: string; text: string; files: DraftAttachment[];
  } | null>(null);
  useEffect(() => {
    setReplacement(null);
    setPreview(null);
    setComposerError('');
  }, [draftKey]);

  const stopDictation = useCallback((submitComputerCommand = false) => {
    if (nativeDictationStarting.current) {
      const wasPending = nativeDictationStopPending.current;
      nativeDictationStopPending.current = true;
      nativeDictationStopRequested.current = (wasPending && nativeDictationStopRequested.current) || submitComputerCommand;
      return;
    }
    if (nativeDictationSession.current) {
      nativeDictationSession.current = false;
      if (nativeDictationPollTimer.current !== null) {
        window.clearInterval(nativeDictationPollTimer.current);
        nativeDictationPollTimer.current = null;
      }
      nativeDictationStopping.current = true;
      setDictationStopping(true);
      setDictating(false);
      setSpeechInterim('');
      const recognitionDraftKey = nativeDictationDraftKey.current;
      const shouldSendComputerCommand = submitComputerCommand
        && speechStartedWithEmptyDraft.current
        && attachments.length === 0;
      void (async () => {
        // A poll may already be carrying the last finalized phrase when the
        // user clicks Stop. Let it finish, then take one final snapshot before
        // stopping the recognizer so that text is not lost in that race.
        await nativeDictationPollPromise.current?.catch(() => {});
        const finalPollText = nativeDictationLatestText.current;
        const result = await bridge.stopDictation();
        if (result.ok && finalPollText && (!result.text || result.text.trim().length < finalPollText.length)) {
          return { ...result, text: finalPollText };
        }
        return result;
      })().then(result => {
        nativeDictationStopping.current = false;
        setDictationStopping(false);
        if (!result.ok) {
          if (activeDraftKey.current === recognitionDraftKey) {
            setText(speechBaseDraft.current);
            setComposerError(result.error || (isAr ? 'تعذر إيقاف الإملاء الصوتي.' : 'Could not stop voice dictation.'));
          }
          return;
        }
        if (activeDraftKey.current !== recognitionDraftKey) return;
        const fullTranscript = typeof result.text === 'string' ? result.text.trim() : '';
        const dictatedText = fullTranscript.startsWith(nativeDictationConsumedText.current)
          ? fullTranscript.slice(nativeDictationConsumedText.current.length).trim()
          : fullTranscript;
        nativeDictationConsumedText.current = '';
        nativeDictationLatestText.current = '';
        if (!dictatedText) return;
        const directCommand = normalizeSpokenComputerCommand(dictatedText);
        if (shouldSendComputerCommand && directCommand
          && onSend(directCommand, modelInfo.model, modelInfo.effort)) {
          speechBaseDraft.current = '';
          setText('');
          return;
        }
        setText([speechBaseDraft.current, dictatedText].filter(Boolean).join(' ').trim());
      }).catch(error => {
        nativeDictationStopping.current = false;
        setDictationStopping(false);
        if (activeDraftKey.current === recognitionDraftKey) {
          setText(speechBaseDraft.current);
          setComposerError(error instanceof Error ? error.message : (isAr ? 'تعذر إيقاف الإملاء الصوتي.' : 'Could not stop voice dictation.'));
        }
      });
      return;
    }
    const recognizer = speechRecognizer.current;
    if (!recognizer) return;
    speechKeepAlive.current = false;
    speechStopRequested.current = true;
    setDictationStopping(true);
    submitComputerCommandAfterSpeech.current = (submitComputerCommandAfterSpeech.current || submitComputerCommand)
      && speechStartedWithEmptyDraft.current
      && attachments.length === 0;
    setDictating(false);
    try { recognizer.stop(); } catch { /* The recognizer may already have ended. */ }
  }, [attachments.length, isAr, modelInfo.model, modelInfo.effort, onSend, setText]);
  const startNativeDictation = useCallback((draft = text) => {
    if (nativeDictationStarting.current || nativeDictationSession.current || nativeDictationStopping.current) return;
    speechBaseDraft.current = draft.trimEnd();
    speechStartedWithEmptyDraft.current = !draft.trim();
    speechDraftEdited.current = false;
    nativeDictationDraftKey.current = draftKey;
    nativeDictationStopPending.current = false;
    nativeDictationStopRequested.current = false;
    nativeDictationConsumedText.current = '';
    nativeDictationLatestText.current = '';
    nativeDictationStarting.current = true;
    setDictationStarting(true);
    setDictationStopping(false);
    setDictating(false);
    setSpeechInterim('');
    setComposerError('');
      void bridge.startDictation().then(result => {
      nativeDictationStarting.current = false;
      setDictationStarting(false);
      if (!result.ok) {
        setDictating(false);
        setText(speechBaseDraft.current);
        setComposerError(result.error || (isAr ? 'تعذر بدء الإملاء الصوتي.' : 'Could not start voice dictation.'));
        return;
      }
      nativeDictationSession.current = true;
      setDictating(true);
      const pollNativeDictation = () => {
        if (!nativeDictationSession.current || nativeDictationPollPending.current) return;
        nativeDictationPollPending.current = true;
        const pollPromise = bridge.pollDictation().then(poll => {
          if (poll.ok && typeof poll.text === 'string') nativeDictationLatestText.current = poll.text.trim();
          if (poll.ok && poll.running === false && nativeDictationSession.current
            && activeDraftKey.current === nativeDictationDraftKey.current) {
            stopDictation(true);
            return;
          }
          if (!nativeDictationSession.current || !poll.ok || activeDraftKey.current !== nativeDictationDraftKey.current) return;
          const fullTranscript = typeof poll.text === 'string' ? poll.text.trim() : '';
          if (!fullTranscript) return;
          const consumed = nativeDictationConsumedText.current;
          const unconsumedText = fullTranscript.startsWith(consumed)
            ? fullTranscript.slice(consumed.length).trim()
            : fullTranscript;
          if (!unconsumedText) return;
          if (isStreaming && speechStartedWithEmptyDraft.current && !speechBaseDraft.current.trim()
            && attachments.length === 0
            && /^(?:stop|stop now|cancel|cancel that|never mind|توقف|أوقف|أوقفه|إلغاء|الغاء|ألغِ)[.!؟]?$/i.test(unconsumedText)) {
            nativeDictationConsumedText.current = fullTranscript;
            setSpeechInterim('');
            setText('');
            stopDictation(false);
            onStop();
            return;
          }
          const directCommand = normalizeSpokenComputerCommand(unconsumedText);
          if (speechStartedWithEmptyDraft.current && !speechDraftEdited.current
            && attachments.length === 0 && directCommand
            && onSend(directCommand, modelInfo.model, modelInfo.effort)) {
            nativeDictationConsumedText.current = fullTranscript;
            setSpeechInterim('');
            setText('');
            return;
          }
          setSpeechInterim(unconsumedText);
        }).catch(() => {
          // A transient poll failure should not interrupt local recording.
        }).finally(() => {
          nativeDictationPollPending.current = false;
          nativeDictationPollPromise.current = null;
        });
        nativeDictationPollPromise.current = pollPromise;
      };
      // Start reading as soon as the recognizer is live. Short utterances can
      // finish before the first timer tick, especially on slower machines.
      pollNativeDictation();
      nativeDictationPollTimer.current = window.setInterval(pollNativeDictation, 250);
      if (nativeDictationStopPending.current) {
        nativeDictationStopPending.current = false;
        const shouldSubmit = nativeDictationStopRequested.current;
        nativeDictationStopRequested.current = false;
        stopDictation(shouldSubmit);
      }
    }).catch(error => {
      nativeDictationStarting.current = false;
      setDictationStarting(false);
      nativeDictationStopPending.current = false;
      nativeDictationStopRequested.current = false;
      setDictating(false);
      const message = error instanceof Error ? error.message : (isAr ? 'تعذر بدء الإملاء الصوتي.' : 'Could not start voice dictation.');
      if (activeDraftKey.current === nativeDictationDraftKey.current) {
        setText(speechBaseDraft.current);
        setComposerError(message);
      }
    });
  }, [attachments.length, draftKey, isAr, isStreaming, modelInfo.effort, modelInfo.model, onSend, onStop, setText, stopDictation, text]);
  const startDictation = useCallback(() => {
    if (speechRecognizer.current || nativeDictationStarting.current || nativeDictationStopping.current) return;
    const speechWindow = window as SpeechRecognitionWindow;
    const Recognition = speechWindow.SpeechRecognition ?? speechWindow.webkitSpeechRecognition;
    if (!Recognition) {
      startNativeDictation();
      return;
    }
    try {
      const recognizer = new Recognition();
      const recognitionDraftKey = draftKey;
      recognizer.continuous = true;
      recognizer.interimResults = true;
      const systemLocale = navigator.language || 'en-US';
      recognizer.lang = isAr
        ? (systemLocale.toLowerCase().startsWith('ar') ? systemLocale : 'ar')
        : systemLocale;
      speechBaseDraft.current = text.trimEnd();
      speechKeepAlive.current = true;
      speechStopRequested.current = false;
      speechStartedWithEmptyDraft.current = !text.trim();
      speechDraftEdited.current = false;
      recognizer.onresult = event => {
        if (speechRecognizer.current !== recognizer || activeDraftKey.current !== recognitionDraftKey) return;
        const phrases: string[] = [];
        const interimPhrases: string[] = [];
        for (let index = event.resultIndex; index < event.results.length; index++) {
          const result = event.results[index]?.[0];
          const phrase = result?.transcript.trim();
          if (!phrase) continue;
          if (!result.isFinal) continue;
          if (result.isFinal && isStreaming && speechStartedWithEmptyDraft.current && !speechBaseDraft.current.trim()
            && phrases.length === 0 && attachments.length === 0
            && /^(?:stop|stop now|cancel|cancel that|never mind|توقف|أوقف|أوقفه|إلغاء|الغاء|ألغِ)[.!؟]?$/i.test(phrase)) {
            speechBaseDraft.current = '';
            submitComputerCommandAfterSpeech.current = false;
            speechRecognizer.current = null;
            setText('');
            setSpeechInterim('');
            setDictating(false);
            try { recognizer.stop(); } catch { /* Recognition may already have ended. */ }
            onStop();
            return;
          }
          phrases.push(phrase);
        }
        for (let index = 0; index < event.results.length; index++) {
          const result = event.results[index]?.[0];
          const phrase = result?.transcript.trim();
          if (phrase && !result.isFinal) interimPhrases.push(phrase);
        }
        const interim = interimPhrases.join(' ');
        setSpeechInterim(interim);
        if (phrases.length) {
          const prefix = speechBaseDraft.current;
          speechBaseDraft.current = [prefix, ...phrases].filter(Boolean).join(' ');
        }
        const finalizedText = speechBaseDraft.current.trim();
        const directCommand = normalizeSpokenComputerCommand(finalizedText);
        if (speechStartedWithEmptyDraft.current && !speechDraftEdited.current && attachments.length === 0
          && !interim
          && directCommand
          && onSend(directCommand, modelInfo.model, modelInfo.effort)) {
          speechBaseDraft.current = '';
          setText('');
          setSpeechInterim('');
          return;
        }
        setText([speechBaseDraft.current, interim].filter(Boolean).join(' '));
      };
      recognizer.onerror = event => {
        if (speechRecognizer.current !== recognizer) return;
        speechKeepAlive.current = false;
        const userRequestedStop = speechStopRequested.current;
        speechStopRequested.current = false;
        speechRecognizer.current = null;
        setDictationStopping(false);
        submitComputerCommandAfterSpeech.current = false;
        setDictating(false);
        setSpeechInterim('');
        if (activeDraftKey.current === recognitionDraftKey) setText(speechBaseDraft.current);
        if (activeDraftKey.current !== recognitionDraftKey) return;
        if (!userRequestedStop && ['audio-capture', 'network', 'not-allowed', 'service-not-allowed'].includes(event.error ?? '')) {
          startNativeDictation(speechBaseDraft.current);
          return;
        }
        const message = event.error === 'not-allowed' || event.error === 'service-not-allowed'
          ? (isAr ? 'اسمح باستخدام الميكروفون في إعدادات التطبيق أو المتصفح.' : 'Allow microphone access in the app or browser settings.')
          : event.error === 'audio-capture'
            ? (isAr ? 'لم يتم العثور على ميكروفون متاح.' : 'No available microphone was found.')
            : event.error === 'network'
              ? (isAr ? 'تعذر الوصول إلى خدمة التعرف على الكلام.' : 'The speech recognition service could not be reached.')
              : event.error === 'no-speech'
                ? (isAr ? 'لم يتم اكتشاف كلام. حاول مرة أخرى.' : 'No speech was detected. Try again.')
                : (isAr ? 'تعذر الوصول إلى الميكروفون أو تحويل الكلام إلى نص.' : 'Microphone access or speech recognition failed.');
        setComposerError(message);
      };
      recognizer.onstart = () => {
        if (speechRecognizer.current !== recognizer || activeDraftKey.current !== recognitionDraftKey) return;
        setComposerError('');
        setDictating(true);
      };
      recognizer.onend = () => {
        if (speechRecognizer.current !== recognizer) return;
        const stillOwnsDraft = activeDraftKey.current === recognitionDraftKey;
        const shouldSendComputerCommand = submitComputerCommandAfterSpeech.current;
        const dictatedText = speechBaseDraft.current.trim();
        if (speechKeepAlive.current && stillOwnsDraft) {
          // Chromium based desktop shells can end a continuous recognition
          // session after a short silence. Keep the user's one mic session
          // alive until they explicitly press the button again.
          window.setTimeout(() => {
            if (speechRecognizer.current !== recognizer || !speechKeepAlive.current) return;
            try {
              recognizer.start();
            } catch {
              speechKeepAlive.current = false;
              speechRecognizer.current = null;
              setDictating(false);
              startNativeDictation(speechBaseDraft.current);
            }
          }, 250);
          return;
        }
        speechRecognizer.current = null;
        setDictationStopping(false);
        speechStopRequested.current = false;
        submitComputerCommandAfterSpeech.current = false;
        setDictating(false);
        setSpeechInterim('');
        if (stillOwnsDraft) setText(speechBaseDraft.current);
        const directCommand = normalizeSpokenComputerCommand(dictatedText);
        if (stillOwnsDraft && shouldSendComputerCommand && directCommand && onSend(directCommand, modelInfo.model, modelInfo.effort)) {
          setText('');
        }
      };
      speechRecognizer.current = recognizer;
      setSpeechInterim('');
      setComposerError('');
      setDictating(true);
      try {
        recognizer.start();
      } catch {
        speechKeepAlive.current = false;
        speechRecognizer.current = null;
        setDictating(false);
        startNativeDictation(text);
      }
    } catch {
      speechRecognizer.current = null;
      startNativeDictation();
    }
  }, [attachments.length, isAr, isStreaming, modelInfo.model, modelInfo.effort, onSend, onStop, setText, startNativeDictation, stopDictation, text]);
  useEffect(() => () => {
    if (nativeDictationPollTimer.current !== null) {
      window.clearInterval(nativeDictationPollTimer.current);
      nativeDictationPollTimer.current = null;
    }
    if (nativeDictationStarting.current) {
      nativeDictationStopPending.current = true;
      nativeDictationStopRequested.current = false;
    } else if (nativeDictationSession.current) {
      nativeDictationSession.current = false;
      void bridge.stopDictation().catch(() => {});
    }
    const recognizer = speechRecognizer.current;
    speechRecognizer.current = null;
    speechKeepAlive.current = false;
    if (recognizer) {
      try { recognizer.stop(); } catch { /* The recognizer may already have ended. */ }
    }
  }, []);
  const speechDraftKey = useRef(draftKey);
  useEffect(() => {
    if (speechDraftKey.current !== draftKey) stopDictation();
    speechDraftKey.current = draftKey;
  }, [draftKey, stopDictation]);

  const hasDraft = Boolean(text.trim() || attachments.length);
  // The composed prompt is materialized only at send time. Joining a
  // multi-megabyte attachment back into a string on every render — and
  // re-encoding the whole thing just to measure it — made the composer
  // lag on large pastes; the size gate below measures the parts instead.
  const buildPrompt = useCallback(() => {
    const attachmentText = attachments.flatMap(file => {
      const name = JSON.stringify(file.name);
      if ('text' in file) return [`Attachment ${name}\n${file.text}`];
      if ('cadPath' in file) return [cadAttachmentReference(file.name, file.cadPath, file.bytes)];
      return file.restored ? [] : [`Image attachment ${name}`];
    }).join('\n\n');
    return [text.trim(), attachmentText].filter(Boolean).join('\n\n');
  }, [text, attachments]);
  const isTooLarge = useMemo(
    () =>
      composedPromptBytes(
        text,
        attachments.map(file =>
          'text' in file
            ? { name: file.name, bytes: file.bytes, kind: 'text' as const }
            : 'cadPath' in file
              ? { name: file.name, bytes: file.bytes, kind: 'cad' as const, path: file.cadPath }
              : {
                  name: file.name,
                  bytes: file.bytes,
                  kind: file.restored ? ('restored-image' as const) : ('image' as const),
                },
        ),
      ) > PROMPT_BYTE_LIMIT,
    [text, attachments],
  );
  const hasUnsupportedImages = !canAttachImages && attachments.some(file => 'image' in file);
  const waitingForModel = hasWorkspace && connection === 'connected' && !model.trim();
  const directDesktopDraft = attachments.length === 0 && (desktopModeArmed
    || directAppLaunchTarget(text) !== null
    || directAppCloseTarget(text) !== null
    || directAppSwitchTarget(text) !== null
    || directDesktopShortcut(text) !== null
    || /^(?:computer[,:]?\s+\S[\s\S]*|\/desktop(?:\s+quick)?(?:\s+(?:drive\s+)?\S[\s\S]*)?)$/i.test(text.trim()));
  const canSend = !queuePending && (hasWorkspace || directDesktopDraft) && connection === 'connected' && !isLoadingChat
    && (directDesktopDraft || !modelPending)
    && hasDraft && !isTooLarge && !readingFiles && !hasUnsupportedImages;
  // Tell the user why the primary action is unavailable instead of leaving
  // a disabled button with only a generic tooltip.
  const sendBlockReason = queuePending
    ? (isAr ? 'جارٍ إرسال التوجيه…' : 'Sending your steering message…')
    : !hasWorkspace && !directDesktopDraft
      ? (isAr ? 'افتح مجلد مشروع أولًا' : 'Open a project folder first')
      : connection !== 'connected'
        ? (isAr ? 'انتظر إعادة الاتصال بالمحرك' : 'Wait for the engine to reconnect')
        : isLoadingChat
          ? (isAr ? 'انتظر اكتمال فتح المحادثة' : 'Wait for the conversation to finish opening')
          : !directDesktopDraft && modelPending
            ? (isAr ? 'انتظر تأكيد تغيير النموذج' : 'Wait for the model change to finish')
            : readingFiles
              ? (isAr ? 'جارٍ قراءة الملفات المرفقة' : 'Wait for attachments to finish loading')
              : !hasDraft
                ? (isAr ? 'اكتب رسالة أو أرفق ملفًا أولًا' : 'Type a message or attach a file first')
                : isTooLarge
                  ? (isAr ? 'الرسالة أكبر من الحد المسموح' : 'The message is over the size limit')
                  : hasUnsupportedImages
                    ? (isAr ? 'أزل مرفقات الصور للإرسال' : 'Remove image attachments to send')
                    : '';
  const showSendBlockReason = !canSend && hasDraft && !!sendBlockReason && !composerError;
  const attachmentLabel = isAr ? 'إرفاق ملفات' : 'Attach files';

  const composerState = useRef({ attachments, readingFiles, queuePending });
  composerState.current = { attachments, readingFiles, queuePending };
  const loadReplacement = useCallback((value: string, files: DraftAttachment[] | null, focus: boolean) => {
    const nextAttachments = files ?? attachments;
    const foldIntoAttachment = shouldFoldPaste(value);
    if (foldIntoAttachment && nextAttachments.length >= ATTACHMENT_LIMIT) {
      setComposerError(isAr
        ? 'لا توجد مساحة لمرفق نصي آخر. أزل مرفقًا ثم أعد إدراج المحتوى.'
        : 'There is no room for another text attachment. Remove an attachment, then insert the content again.');
      return;
    }
    setReplacement(null);
    if (foldIntoAttachment) {
      setText('');
      setAttachments(() => [
        ...nextAttachments,
        { id: crypto.randomUUID(), name: 'Prompt text', bytes: utf8ByteLength(value), text: value, persisted: true },
      ]);
    } else {
      setText(value);
      if (files) setAttachments(() => files);
    }
    if (focus) {
      window.requestAnimationFrame(() => {
        if (activeDraftKey.current !== draftKey) return;
        const ta = textareaRef.current;
        ta?.focus();
        const end = foldIntoAttachment ? 0 : value.length;
        ta?.setSelectionRange(end, end);
      });
    }
  }, [attachments, draftKey, isAr, setText, setAttachments]);
  useLayoutEffect(() => {
    if (!largeStoredDraftKeys.current.has(draftKey)) return;
    largeStoredDraftKeys.current.delete(draftKey);
    loadReplacement(text, null, false);
  }, [draftKey, loadReplacement, text]);

  // Sync real models & capabilities from AlphaCode engine
  useEffect(() => {
    const offStatus = bridge.onStatus(setConnection);
    const offModel = bridge.onModelInfo(setModelInfo);
    const offCap = bridge.onCapabilities(caps => {
      setToolCount(caps.tools.length);
    });
    const onOpenModelPicker = () => {
      setModelSearch('');
      setModelOpen(true);
    };
    const onPrefillPrompt = (event: Event) => {
      const detail = (event as CustomEvent<{ prompt?: string; focus?: boolean; append?: boolean; images?: string[] }>).detail;
      if (!detail || typeof detail.prompt !== 'string') return;
      if (activeDraftKey.current !== draftKey) return;
      const draft = latestDrafts.current[draftKey] || '';
      const next = detail.append && draft.trim() ? `${draft}

${detail.prompt}` : detail.prompt;
      if (detail.append && new TextEncoder().encode(next.trim()).length > PROMPT_BYTE_LIMIT) {
        setComposerError(isAr
          ? 'تتجاوز المخرجات والمسودة الحد الأقصى للرسالة. اختصر المسودة ثم أضف المخرجات مجددًا.'
          : 'The output and your draft exceed the message limit. Shorten the draft and add the output again.');
        return;
      }
      setComposerError('');
      const restored: DraftAttachment[] = [];
      if (Array.isArray(detail.images)) {
        let totalBytes = 0;
        for (const url of detail.images.slice(0, ATTACHMENT_LIMIT)) {
          const match = /^data:(image\/(?:png|jpeg|webp));base64,/.exec(url);
          if (!match) continue;
          const data = url.slice(match[0].length);
          const bytes = Math.floor(data.length * 3 / 4) - (data.endsWith('==') ? 2 : Number(data.endsWith('=')));
          if (bytes <= 0 || totalBytes + bytes > IMAGE_BYTE_LIMIT) continue;
          totalBytes += bytes;
          restored.push({
            id: crypto.randomUUID(),
            name: `${isAr ? 'صورة' : 'Image'} ${restored.length + 1}`,
            bytes,
            image: [match[1], data],
            restored: true,
          });
        }
      }
      const state = composerState.current;
      if (detail.append) {
        loadReplacement(next, null, detail.focus !== false);
      } else if (draft || state.attachments.length || state.readingFiles || state.queuePending) {
        setReplacement({ key: draftKey, text: next, files: restored });
      } else {
        loadReplacement(next, restored, detail.focus !== false);
      }
    };
    window.addEventListener('alphacode:open-model-picker', onOpenModelPicker);
    window.addEventListener('alphacode:prefill-prompt', onPrefillPrompt);
    return () => {
      offStatus();
      offModel();
      offCap();
      window.removeEventListener('alphacode:open-model-picker', onOpenModelPicker);
      window.removeEventListener('alphacode:prefill-prompt', onPrefillPrompt);
    };
  }, [isAr, draftKey, loadReplacement]);

  useEffect(() => {
    if (!modelOpen) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !modelPickerRef.current?.contains(event.target)) setModelOpen(false);
    };
    window.addEventListener('pointerdown', dismiss);
    return () => window.removeEventListener('pointerdown', dismiss);
  }, [modelOpen]);

  const modelList = useMemo(() => buildModelChoices(modelInfo), [modelInfo]);
  const modelSearchIndex = useMemo(() => modelList.map(model => ({
    model,
    fields: [model.label, model.id, model.provider].map(value => value.toLowerCase()),
  })), [modelList]);
  const deferredModelSearch = useDeferredValue(modelSearch);

  // Detect slash commands and '@' file mentions in the input
  useEffect(() => {
    const ta = textareaRef.current;
    const cursorPos = ta ? ta.selectionStart : text.length;

    // 1. Detect slash command at the very start of input e.g. "/goal"
    if (text.startsWith('/') && !/\s/.test(text)) {
      setSlashMenuOpen(true);
      setFileMenuOpen(false);
      return;
    } else {
      setSlashMenuOpen(false);
    }

    // 2. Detect '@' file mention token before cursor e.g. "@src/mod"
    const start = mentionStart(text, cursorPos);
    if (start >= 0) {
      const q = text.slice(start + 1, cursorPos);
      let current = true;
      setMatchingFiles(previous => previous.length ? [] : previous);
      setFileLoadState('loading');
      setFileMenuOpen(true);
      setSelectedFileIdx(0);

      // Query bridge files
      const timer = window.setTimeout(() => {
        void bridge.fetchFiles(q, activeWorkspacePath || bridge.getActiveWorkingDir(), 15)
        .then((files: string[]) => {
          if (current && Array.isArray(files)) {
            setMatchingFiles(files);
            setFileLoadState('ready');
          }
        })
        .catch(() => {
          if (current) {
            setMatchingFiles(previous => previous.length ? [] : previous);
            setFileLoadState('error');
          }
        });
      }, 120);
      return () => { current = false; window.clearTimeout(timer); };
    } else {
      setFileMenuOpen(false);
      setMatchingFiles(previous => previous.length ? [] : previous);
    }
  }, [text, activeWorkspacePath, cursorPosition, draftKey]);

  useEffect(() => {
    fileListRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [selectedFileIdx, matchingFiles]);

  const handleSelectSlashCommand = useCallback((cmd: SlashCommand) => {
    if (cmd.command.toLowerCase() === '/model') {
      setText('');
      setSlashMenuOpen(false);
      setModelSearch('');
      setModelOpen(true);
      return;
    }
    setText(cmd.command + ' ');
    setSlashMenuOpen(false);
    textareaRef.current?.focus();
  }, [setText]);

  const handleSelectFile = useCallback((filePath: string) => {
    const ta = textareaRef.current;
    const cursorPos = ta ? ta.selectionStart : text.length;
    const replacement = insertFileMention(text, cursorPos, filePath);
    setFileMenuOpen(false);
    if (!replacement) return;
    pendingCaret.current = { key: draftKey, position: replacement.caret };
    setText(replacement.text);
  }, [text, setText, draftKey]);

  // Native field sizing handles reflow without a forced layout on every edit.
  // Older webviews need a fallback for both edits and sidebar width changes.
  const fitDraft = useCallback(() => {
    const ta = textareaRef.current;
    if (!ta || ta.clientWidth === 0) return;
    const scroll = ta.scrollTop;
    ta.style.height = 'auto';
    ta.style.height = ta.scrollHeight + 'px';
    if (scroll > 0) ta.scrollTop = scroll;
  }, []);
  useLayoutEffect(() => {
    if (!nativeFieldSizing) fitDraft();
  }, [text, hasWorkspace, fitDraft]);
  useLayoutEffect(() => {
    const ta = textareaRef.current;
    if (nativeFieldSizing || !ta || typeof ResizeObserver === 'undefined') return;
    let width = ta.clientWidth;
    const observer = new ResizeObserver(() => {
      if (width === ta.clientWidth) return;
      width = ta.clientWidth;
      fitDraft();
    });
    observer.observe(ta);
    return () => observer.disconnect();
  }, [fitDraft, hasWorkspace]);

  const handleOpenFolder = useCallback(async () => {
    try {
      const picked = await bridge.pickFolder(activeWorkspacePath);
      if (picked) {
        const opened = await onOpenWorkspace(picked);
        if (!opened) {
          setComposerError(isAr
            ? 'تعذر فتح مساحة العمل المحددة. تحقق من المسار وحاول مجددًا.'
            : 'Could not open that workspace. Check the path and try again.');
        }
      }
    } catch (error) {
      const detail = errorMessage(error, '').trim();
      setComposerError(detail
        ? `${isAr ? 'تعذر اختيار مساحة العمل أو فتحها' : 'Workspace selection failed'}: ${detail}`
        : (isAr
          ? 'تعذر اختيار مساحة العمل أو فتحها. يمكنك إدخال مسار مساحة العمل من الإعدادات.'
          : 'Could not select or open the workspace. You can enter a workspace path in Settings.'));
    }
  }, [onOpenWorkspace, activeWorkspacePath, isAr]);

  const updateModelSettings = useCallback(async (update: () => Promise<unknown>) => {
    // Changes queue behind each other in the bridge, so a click never has to wait for the previous
    // one to be confirmed: the picker already shows each choice, and the last one wins.
    modelUpdatesInFlight.current += 1;
    setModelPending(true);
    setComposerError('');
    try {
      await update();
    } catch (error) {
      setComposerError(errorMessage(error, isAr ? 'تعذر تحديث النموذج.' : 'Could not update the model.'));
    } finally {
      modelUpdatesInFlight.current -= 1;
      if (modelUpdatesInFlight.current === 0) setModelPending(false);
    }
  }, [isAr]);

  const addAttachments = async (files: File[]) => {
    if (!files.length || attachmentReads.current.has(draftKey)) return;
    const imageBytes = attachments.reduce((bytes, file) => bytes + ('image' in file ? file.bytes : 0), 0);
    // Sort the batch first: every file gets an attach-or-skip decision with a reason, so one unsupported
    // file in a multi-file drop no longer discards the rest.
    const plan = planAttachments(
      files,
      { count: attachments.length, imageBytes },
      {
        canAttachImages,
        isCad: isCadFileName,
        textLimit: PROMPT_BYTE_LIMIT,
        cadLimit: CAD_BYTE_LIMIT,
        imageTotalLimit: IMAGE_BYTE_LIMIT,
        maxAttachments: ATTACHMENT_LIMIT,
      },
    );
    const skipped: Array<{ name: string; reason: RejectionReason }> = [...plan.rejected];
    if (plan.accepted.length === 0) {
      setComposerError(rejectionSummary(skipped, isAr));
      return;
    }

    attachmentReads.current.add(draftKey);
    setReadingDrafts(previous => new Set(previous).add(draftKey));
    setComposerError('');
    try {
      const results = await Promise.all(plan.accepted.map(async ({ file, kind }) => {
        const details = { id: crypto.randomUUID(), name: file.name, bytes: file.size };
        try {
          if (kind === 'cad') return { ok: true as const, item: { ...details, cadPath: (await uploadCadFile(file)).path } };
          if (kind === 'image') return { ok: true as const, item: { ...details, image: await readImage(file) } };
          const textData = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
          if (textData.includes('\u0000')) return { ok: false as const, name: file.name, reason: 'unreadable' as const };
          return { ok: true as const, item: { ...details, text: textData } };
        } catch (error) {
          return {
            ok: false as const,
            name: file.name,
            reason: (kind === 'text' ? 'unreadable' : 'failed') as RejectionReason,
            detail: kind === 'cad' && error instanceof Error ? error.message.trim() : '',
          };
        }
      }));
      const selected: DraftAttachment[] = [];
      const uploadDetails: string[] = [];
      for (const result of results) {
        if (result.ok) selected.push(result.item);
        else {
          skipped.push({ name: result.name, reason: result.reason });
          if (result.detail) uploadDetails.push(`${result.name}: ${result.detail}`);
        }
      }
      if (selected.length) setAttachments(previous => [...previous, ...selected]);
      if (skipped.length && activeDraftKey.current === draftKey) {
        const summary = rejectionSummary(skipped, isAr);
        setComposerError([summary, ...uploadDetails].join('\n'));
      }
    } finally {
      attachmentReads.current.delete(draftKey);
      setReadingDrafts(previous => {
        const next = new Set(previous);
        next.delete(draftKey);
        return next;
      });
    }
  };

  // Drag and drop: files dropped anywhere on the window attach to the open chat. The window-level
  // handlers also stop the webview from navigating to a file that is dropped outside the composer.
  const addAttachmentsRef = useRef(addAttachments);
  addAttachmentsRef.current = addAttachments;
  const dropReason = !hasWorkspace
    ? (isAr ? 'افتح مجلد مشروع أولًا' : 'Open a project folder first')
    : isLoadingChat
      ? (isAr ? 'جارٍ فتح المحادثة…' : 'The conversation is still opening…')
      : isStreaming
        ? (isAr ? 'لا يمكن إرفاق ملفات أثناء عمل الوكيل' : 'Files can’t be attached while the agent is working')
        : readingFiles
          ? (isAr ? 'جارٍ قراءة ملفات أخرى…' : 'Still reading other files…')
          : '';
  const dropReasonRef = useRef(dropReason);
  dropReasonRef.current = dropReason;
  useEffect(() => {
    const visible = () => (rootRef.current?.getClientRects().length ?? 0) > 0;
    const onEnter = (event: DragEvent) => {
      if (!isFileDrag(event.dataTransfer?.types)) return;
      event.preventDefault();
      if (!visible()) return;
      dragDepth.current += 1;
      setDragActive(true);
    };
    const onOver = (event: DragEvent) => {
      if (!isFileDrag(event.dataTransfer?.types)) return;
      event.preventDefault();
      if (event.dataTransfer) event.dataTransfer.dropEffect = dropReasonRef.current ? 'none' : 'copy';
    };
    const onLeave = (event: DragEvent) => {
      if (!isFileDrag(event.dataTransfer?.types)) return;
      dragDepth.current = Math.max(0, dragDepth.current - 1);
      if (dragDepth.current === 0) setDragActive(false);
    };
    const onDrop = (event: DragEvent) => {
      if (!isFileDrag(event.dataTransfer?.types)) return;
      event.preventDefault();
      dragDepth.current = 0;
      setDragActive(false);
      if (!visible()) return;
      if (dropReasonRef.current) {
        setComposerError(dropReasonRef.current);
        return;
      }
      const dropped = Array.from(event.dataTransfer?.files ?? []);
      if (dropped.length) {
        void addAttachmentsRef.current(dropped);
        textareaRef.current?.focus({ preventScroll: true });
      }
    };
    const reset = () => {
      dragDepth.current = 0;
      setDragActive(false);
    };
    window.addEventListener('dragenter', onEnter);
    window.addEventListener('dragover', onOver);
    window.addEventListener('dragleave', onLeave);
    window.addEventListener('drop', onDrop);
    window.addEventListener('dragend', reset);
    window.addEventListener('blur', reset);
    return () => {
      window.removeEventListener('dragenter', onEnter);
      window.removeEventListener('dragover', onOver);
      window.removeEventListener('dragleave', onLeave);
      window.removeEventListener('drop', onDrop);
      window.removeEventListener('dragend', reset);
      window.removeEventListener('blur', reset);
    };
  }, []);

  const handleSend = useCallback(() => {
    const trimmed = text.trim();
    if (!canSend || isStreaming) return;

    const acceptPrompt = () => {
      setReplacement(null);
      setHistory(previous => recordPrompt(previous, draftKey, trimmed));
      if (historyIndex !== null) setPreview(null);
      else setText('');
    };

    const modelCmdMatch = trimmed.match(/^\/model(?:\s+(.+))?$/i);
    if (modelCmdMatch) {
      if (attachments.length) {
        setComposerError(isAr ? 'أزل المرفقات قبل استخدام أمر /model.' : 'Remove attachments before using /model.');
        return;
      }
      acceptPrompt();
      setSlashMenuOpen(false);
      setFileMenuOpen(false);

      const requested = modelCmdMatch[1]?.trim();
      if (!requested) {
        setModelSearch('');
        setModelOpen(true);
        return;
      }

      const q = requested.toLowerCase();
      const resolved =
        modelList.find(m => m.id.toLowerCase() === q) ??
        modelList.find(m => m.label.toLowerCase() === q) ??
        modelList.find(m => m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q));
      const nextModel = resolved ? resolved.id : requested;
      void updateModelSettings(() => bridge.switchModel(nextModel, undefined, resolved?.route));
      return;
    }

    const images = attachments.flatMap(file => 'image' in file ? [file.image] : []);
    if (!onSend(buildPrompt(), '', '', images.length ? images : undefined)) return;
    setAttachments(() => []);
    acceptPrompt();
    setSlashMenuOpen(false);
    setFileMenuOpen(false);
  }, [canSend, isStreaming, text, draftKey, historyIndex, attachments, isAr, modelList, updateModelSettings, onSend, buildPrompt, setText, setAttachments]);

  const [clearingSteers, setClearingSteers] = useState(false);

  // Steering: while a turn runs, Send becomes Queue — the message goes to
  // the server's soft-interrupt queue and the model receives it at the
  // turn's next safe point, exactly like a mid-turn send in the CLI.
  const handleQueueSteer = useCallback(() => {
    if (!canSend || !isStreaming || queuePending || clearingSteers) return;
    if (attachments.length === 0
      && /^(?:stop|stop now|stop the agent|cancel|cancel that|cancel this turn|never mind|توقف|أوقف|أوقفه|إلغاء|الغاء|ألغِ)[.!?؟]*$/i.test(text.trim())) {
      // Typed turn cancellation must reach the active tool immediately. Sending
      // this through the ordinary steer queue would wait for the tool's next
      // safe point, which can be many seconds later for a desktop action.
      onStop();
      setText('');
      if (preview?.key === draftKey) setPreview(null);
      else setDrafts(current => acknowledgeDraft(current, draftKey, text));
      return;
    }
    const content = buildPrompt();
    if (!content) return;
    const images = attachments.flatMap(file => 'image' in file ? [file.image] : []);
    setPendingKeys(previous => new Set(previous).add(draftKey));
    bridge.queueSteer(content, images.length ? images : undefined)
      .then(() => {
        setAttachments(current => removeSubmittedFiles(current, attachments));
        if (preview?.key === draftKey) {
          setPreview(current => current === preview ? null : current);
        } else {
          setDrafts(current => acknowledgeDraft(current, draftKey, text));
        }
      })
      .catch(error => {
        if (activeDraftKey.current === draftKey) {
          setComposerError(errorMessage(error, isAr ? 'تعذر إرسال التوجيه إلى قائمة الانتظار.' : 'Could not queue this guidance.'));
        }
      })
      .finally(() => setPendingKeys(previous => {
        const next = new Set(previous);
        next.delete(draftKey);
        return next;
      }));
  }, [canSend, isStreaming, queuePending, clearingSteers, attachments.length, text, onStop, setText, preview, draftKey, setDrafts, buildPrompt, setAttachments, isAr]);

  const [queuedSteers, setQueuedSteers] = useState<string[]>(() => bridge.getQueuedSteers());
  useEffect(() => bridge.onQueuedSteers(setQueuedSteers), []);

  const handleKeyDown = useCallback(
    (e: KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
      if (fileMenuOpen && e.key === 'Escape') {
        e.preventDefault();
        setFileMenuOpen(false);
        return;
      }
      // 1. If File Autocomplete is open
      if (fileMenuOpen && matchingFiles.length > 0) {
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          setSelectedFileIdx(i => (i + 1) % matchingFiles.length);
          return;
        } else if (e.key === 'ArrowUp') {
          e.preventDefault();
          setSelectedFileIdx(i => (i - 1 + matchingFiles.length) % matchingFiles.length);
          return;
        } else if (!e.shiftKey && (e.key === 'Enter' || e.key === 'Tab')) {
          e.preventDefault();
          const target = matchingFiles[selectedFileIdx];
          if (target) handleSelectFile(target);
          return;
        }
      } else if (fileMenuOpen && fileLoadState === 'loading' && !e.shiftKey && (e.key === 'Enter' || e.key === 'Tab')) {
        // Wait for the mention suggestions instead of sending a half-typed @path.
        e.preventDefault();
        return;
      }

      // 2. If Slash Command menu is open
      if (slashMenuOpen) {
        if (e.key === 'Escape') {
          e.preventDefault();
          setSlashMenuOpen(false);
          return;
        }
      }

      // 3. Prompt History (Up/Down arrow when empty or at start)
      const ta = textareaRef.current;
      const isCursorAtStart = ta ? ta.selectionStart === 0 && ta.selectionEnd === 0 : !text;

      const plain = !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey;
      if (historyIndex !== null && e.key === 'Escape') {
        e.preventDefault();
        setPreview(null);
        return;
      }
      if (plain && e.key === 'ArrowUp' && !attachments.length && !readingFiles && isCursorAtStart && promptHistory.length > 0) {
        e.preventDefault();
        const index = historyIndex === null ? promptHistory.length - 1 : Math.max(0, historyIndex - 1);
        setPreview({ key: draftKey, index, text: promptHistory[index] });
        return;
      }
      if (plain && e.key === 'ArrowDown' && historyIndex !== null &&
          ta && ta.selectionStart === ta.selectionEnd && ta.selectionEnd === text.length) {
        e.preventDefault();
        const index = historyIndex + 1;
        setPreview(index < promptHistory.length ? { key: draftKey, index, text: promptHistory[index] } : null);
        return;
      }

      // 4. Submit on Enter (without Shift). While a turn is running the
      // same key queues a steering message into the turn instead.
      if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
        e.preventDefault();
        if (isStreaming) handleQueueSteer();
        else handleSend();
      }
    },
    [
      fileMenuOpen,
      fileLoadState,
      matchingFiles,
      selectedFileIdx,
      handleSelectFile,
      slashMenuOpen,
      text,
      promptHistory,
      attachments.length,
      readingFiles,
      draftKey,
      historyIndex,
      handleSend,
      handleQueueSteer,
      isStreaming,
      setText,
    ]
  );

  const selectedModel =
    modelList.find(m => m.id === model) || (model ? { id: model, key: model, name: model, label: model, provider: modelInfo.provider || '' } : null);
  // The catalog hasn't answered yet (opening a chat, reconnecting): show that, not an empty picker.
  const modelsLoading = connection === 'connecting' || (connection === 'connected' && modelInfo.catalogAvailable === undefined);
  const modelStatus = connection === 'disconnected'
    ? (isAr ? 'غير متصل بالمحرك' : 'Engine disconnected')
    : connection === 'connecting'
      ? (isAr ? 'جارٍ الاتصال بـ AlphaCode' : 'Connecting to AlphaCode…')
    : modelInfo.catalogAvailable === undefined
      ? (isAr ? 'جاري تحميل النماذج…' : 'Loading models…')
      : !modelInfo.catalogAvailable
        ? (isAr ? 'خدمة النماذج غير متاحة' : 'Model service unavailable')
        : modelList.length > 0
          ? (isAr ? 'اختر نموذجًا' : 'Choose a model')
          : (isAr ? 'اتصل بمزود في الإعدادات' : 'Connect a provider in Settings');

  const filteredModels = useMemo(() => {
    const query = deferredModelSearch.trim().toLowerCase();
    if (!query) return modelList;
    return modelSearchIndex.filter(entry => entry.fields.some(field => field.includes(query)))
      .map(entry => entry.model);
  }, [modelList, modelSearchIndex, deferredModelSearch]);
  const modelGroups = useMemo(() => {
    const groups = new Map<string, typeof filteredModels>();
    for (const item of filteredModels) {
      const group = groups.get(item.provider || '');
      if (group) group.push(item);
      else groups.set(item.provider || '', [item]);
    }
    return { groups: [...groups.entries()], showHeaders: groups.size > 1 };
  }, [filteredModels]);

  const effortLabels: Record<Effort, string> = {
    Auto: t('effortAuto'),
    None: t('effortNone'),
    Low: t('effortLow'),
    Medium: t('effortMed'),
    High: t('effortHigh'),
  };

  // The composer is the app's primary input surface, so it always renders. It
  // used to disappear entirely before a workspace existed, which left a fresh
  // launch with no visible way to start a conversation.
  const workspaceBlocked = !hasWorkspace;

  return (
    <div
      ref={rootRef}
      className="ac-composer shrink-0 px-4 pb-4 pt-2.5 relative"
      style={{ background: 'var(--ac-bg-canvas)' }}
    >
      {dragActive && createPortal(
        <div className="ac-drop-overlay" data-blocked={dropReason ? 'true' : undefined} aria-hidden="true">
          <div className="ac-drop-card">
            <Upload size={26} />
            <strong>{dropReason ? (isAr ? 'لا يمكن الإفلات الآن' : 'Can’t drop files now') : (isAr ? 'أفلت الملفات لإرفاقها' : 'Drop files to attach')}</strong>
            <span>
              {dropReason
                || (canAttachImages
                  ? (isAr ? 'صور، ملفات نصية وشيفرة، وملفات CAD · حتى ٦ ملفات' : 'Images, text and code files, and CAD files · up to 6 files')
                  : (isAr ? 'ملفات نصية وشيفرة وملفات CAD · حتى ٦ ملفات' : 'Text, code and CAD files · up to 6 files'))}
            </span>
          </div>
        </div>,
        document.body,
      )}
      {(saveFailed || attachmentSaveFailed) && hasDraft && (
        <div className="mb-2 flex flex-wrap items-center gap-2 text-xs text-[var(--ac-warning)]">
          <span role="status" className="min-w-0 flex-1">
            {isAr
              ? 'تعذر حفظ بعض محتوى المسودة. انسخ النص والمرفقات النصية قبل إعادة التحميل.'
              : 'Some draft content could not be saved. Copy your text and text attachments before reloading.'}
          </span>
          <button
            type="button"
            disabled={draftCopyStatus === 'copying'}
            aria-busy={draftCopyStatus === 'copying'}
            className="min-h-11 rounded-md border border-[var(--ac-border)] px-3 font-medium text-[var(--ac-text)] hover:bg-[var(--ac-control-hover)] disabled:opacity-50"
            onClick={async () => {
              setDraftCopyStatus('copying');
              try {
                const backup = [
                  drafts[draftKey] || '',
                  ...attachments.flatMap(file => 'text' in file
                    ? [`Attachment ${JSON.stringify(file.name)}\n${file.text}`]
                    : []),
                ].filter(Boolean).join('\n\n');
                setDraftCopyStatus(await copyTextToClipboard(backup) ? 'copied' : 'failed');
              } catch {
                setDraftCopyStatus('failed');
              }
            }}
          >
            {draftCopyStatus === 'copying'
              ? (isAr ? 'جارٍ النسخ…' : 'Copying…')
              : draftCopyStatus === 'copied'
                ? (isAr ? 'تم نسخ النسخة الاحتياطية' : 'Backup copied')
                : draftCopyStatus === 'failed'
                  ? (isAr ? 'تعذر النسخ' : 'Copy failed')
                  : (isAr ? 'نسخ نسخة احتياطية' : 'Copy backup')}
          </button>
          {draftCopyStatus && (
            <span className="sr-only" role="status" aria-live="polite">
              {draftCopyStatus === 'copying'
                ? (isAr ? 'جارٍ نسخ المسودة' : 'Copying draft')
                : draftCopyStatus === 'copied'
                  ? (isAr ? 'تم نسخ النص والمرفقات النصية' : 'Draft text and text attachments copied')
                  : (isAr ? 'تعذر نسخ المسودة' : 'Could not copy draft')}
            </span>
          )}
        </div>
      )}
      {replacement?.key === draftKey && (
        <div className="mb-2 flex flex-wrap items-center gap-2 rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-3 py-2 text-xs">
          <div role="status" className="min-w-0 flex-1 basis-48">
            <strong>{isAr ? 'المسودة محفوظة' : 'Your draft is still here'}</strong>
            <div dir="auto" className="truncate text-[var(--ac-text-muted)]">
              {replacement.text.slice(0, 180) || (isAr ? 'صور' : 'Images')}
            </div>
          </div>
          <button type="button" className="rounded px-2 py-1 hover:bg-[var(--ac-control-hover)]"
            onClick={() => setReplacement(null)}>
            {isAr ? 'إبقاء المسودة' : 'Keep draft'}
          </button>
          <button type="button" disabled={readingFiles || queuePending}
            className="rounded px-2 py-1 font-semibold text-[var(--ac-gold)] disabled:opacity-50"
            onClick={() => loadReplacement(replacement.text, replacement.files, true)}>
            {isAr ? 'استبدال المسودة' : 'Replace draft'}
          </button>
        </div>
      )}
      {historyIndex !== null && (
        <div className="mb-2 flex items-center justify-between gap-2 text-xs text-[var(--ac-text-muted)]">
          <span role="status">{isAr ? 'سجل الرسائل' : 'Prompt history'} {historyIndex + 1}/{promptHistory.length}</span>
          <button type="button" className="rounded px-2 py-1 text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)]"
            onClick={() => { setPreview(null); textareaRef.current?.focus(); }}>
            {isAr ? 'استعادة المسودة' : 'Restore draft'} <kbd>Esc</kbd>
          </button>
        </div>
      )}
      {composerError && (
        <div className="ac-inline-error mb-2">
          <span role="alert">{composerError}</span>
          <button type="button" onClick={() => {
            setComposerError('');
            textareaRef.current?.focus({ preventScroll: true });
          }}>{isAr ? 'إغلاق' : 'Dismiss'}</button>
        </div>
      )}
      <TurnTimer isStreaming={isStreaming} isAr={isAr} />
      {/* Floating Slash Commands Suggestion Menu */}
      {slashMenuOpen && (
        <div className="absolute bottom-full mb-2 start-4 z-50">
          <Suspense fallback={
            <div role="status" className="rounded-xl border px-3 py-2 text-xs shadow-xl" style={{ background: 'var(--ac-bg-elevated)', borderColor: 'var(--ac-border)', color: 'var(--ac-text-muted)' }}>
              {isAr ? 'جارٍ تحميل الأوامر…' : 'Loading commands…'}
            </div>
          }>
            <SlashCommandsMenu
              inputRef={textareaRef}
              query={text}
              onSelect={handleSelectSlashCommand}
              onClose={() => setSlashMenuOpen(false)}
              onSelectionChange={setCommandSelection}
            />
          </Suspense>
        </div>
      )}

      {/* Floating '@' File Autocomplete Popover */}
      {fileMenuOpen && (
        <div
          className="absolute bottom-full mb-2 start-4 w-80 max-w-[calc(100%-2rem)] max-h-60 rounded-xl overflow-hidden shadow-2xl z-50 flex flex-col border animate-slideDown"
          style={{
            background: 'var(--ac-bg-elevated)',
            borderColor: 'var(--ac-border)',
            boxShadow: '0 14px 36px var(--ac-shadow)',
          }}
        >
          <div
            className="flex items-center justify-between px-3 py-1.5 border-b text-[11px] font-mono select-none"
            style={{
              background: 'var(--ac-bg-surface)',
              borderColor: 'var(--ac-border)',
              color: 'var(--ac-text-dim)',
            }}
          >
            <div className="flex items-center gap-1.5" style={{ color: 'var(--ac-text)' }}>
              <AtSign size={12} style={{ color: 'var(--ac-gold)' }} />
              <span className="font-semibold">{isAr ? 'الملفات المرجعية' : 'Mention File'}</span>
            </div>
            <span>{matchingFiles.length} {isAr ? 'ملف' : 'files'}</span>
          </div>

          <div ref={fileListRef} id={fileListId} role="listbox" aria-label={isAr ? 'ملفات المشروع' : 'Project files'} className="overflow-y-auto p-1 space-y-0.5">
            {matchingFiles.map((file, idx) => {
              const isSelected = idx === selectedFileIdx;
              const fileName = file.split(/[\\/]/).pop() || file;
              const dirName = file.includes('/') || file.includes('\\') ? file.slice(0, file.lastIndexOf(file.includes('/') ? '/' : '\\')) : '';

              return (
                <button
                  key={file}
                  type="button"
                  id={`${fileListId}-${idx}`}
                  role="option"
                  aria-selected={isSelected}
                  tabIndex={-1}
                  onMouseDown={event => event.preventDefault()}
                  onClick={() => handleSelectFile(file)}
                  onMouseEnter={() => setSelectedFileIdx(idx)}
                  className="w-full flex items-center justify-between px-2.5 py-1.5 rounded-lg text-start transition-all cursor-pointer font-mono text-xs hover:bg-[var(--ac-control-hover)]"
                  style={
                    isSelected
                      ? { background: 'var(--ac-gold-soft)', color: 'var(--ac-gold)', fontWeight: 700 }
                      : { color: 'var(--ac-text-muted)' }
                  }
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <FileCode
                      size={13}
                      style={{ color: isSelected ? 'var(--ac-gold)' : 'var(--ac-text-dim)' }}
                    />
                    <span className="truncate">{fileName}</span>
                  </div>
                  {dirName && (
                    <span
                      className="text-[10px] truncate max-w-[110px] ms-2"
                      style={{ color: 'var(--ac-text-dim)' }}
                    >
                      {dirName}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
          {matchingFiles.length === 0 && (
            <p role="status" className="px-3 py-2 text-xs text-[var(--ac-text-muted)]">
              {fileLoadState === 'loading' ? (isAr ? 'جارٍ البحث عن الملفات…' : 'Finding files…')
                : fileLoadState === 'error' ? (isAr ? 'تعذر تحميل الملفات. يمكنك كتابة المسار مباشرة.' : 'Could not load files. You can type the path directly.')
                  : (isAr ? 'لا توجد ملفات مطابقة.' : 'No matching files.')}
            </p>
          )}
        </div>
      )}

      {/* Main Composer Box */}
      {workspaceBlocked && showWorkspaceBlockedNotice && (
        <div
          className="mb-2.5 flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 rounded-xl border"
          style={{
            background: 'var(--ac-gold-soft)',
            borderColor: 'var(--ac-border-glow)',
          }}
        >
          <div className="flex items-center gap-2 text-xs font-semibold" style={{ color: 'var(--ac-gold)' }}>
            <FolderOpen size={15} className="shrink-0" />
            <span>
              {isAr
                ? 'افتح مجلد مشروع للدردشة مع الوكيل؛ يظل التحكم بالتطبيقات متاحًا عبر /desktop'
                : 'Open a project to chat with the agent; desktop control is still available through /desktop'}
            </span>
          </div>
          <button
            type="button"
            onClick={handleOpenFolder}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-bold transition-all cursor-pointer hover:brightness-110 active:scale-95"
            style={{
              background: 'var(--ac-gold)',
              color: 'var(--ac-gold-text)',
            }}
          >
            <FolderOpen size={13} />
            <span>{isAr ? 'فتح مجلد…' : 'Open Folder…'}</span>
          </button>
        </div>
      )}

      <div
        className="ac-composer-editor rounded-2xl overflow-visible transition-colors"
        data-busy={isStreaming || undefined}
      >
        {/* Toolbar row */}
        <div className="flex items-center gap-2 px-3 pt-2.5 pb-1.5 flex-wrap">
          {/* Model chooser */}
          <div
            ref={modelPickerRef}
            className="relative min-w-0"
            onBlur={event => {
              if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setModelOpen(false);
            }}
            onKeyDown={event => {
              if (!modelOpen || event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229) return;
              if (event.key === 'Escape') {
                event.preventDefault();
                setModelOpen(false);
                modelToggleRef.current?.focus();
                return;
              }
              if (event.ctrlKey || event.metaKey || event.altKey) return;
              const options = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[data-model-option]:not(:disabled)'));
              if (!options.length) return;
              const index = options.indexOf(document.activeElement as HTMLButtonElement);
              if (event.key === 'Enter' && event.target instanceof HTMLInputElement) {
                event.preventDefault();
                options[0].click();
                return;
              }
              let next: number;
              if (event.key === 'ArrowDown') next = (index + 1) % options.length;
              else if (event.key === 'ArrowUp') next = index <= 0 ? options.length - 1 : index - 1;
              else if (event.key === 'Home' && index >= 0) next = 0;
              else if (event.key === 'End' && index >= 0) next = options.length - 1;
              else return;
              event.preventDefault();
              options[next].focus({ preventScroll: true });
              options[next].scrollIntoView({ block: 'nearest' });
            }}
          >
            <button
              ref={modelToggleRef}
              onClick={() => setModelOpen(v => !v)}
              aria-expanded={modelOpen}
              aria-controls={modelOpen ? 'composer-model-picker' : undefined}
              aria-haspopup="dialog"
              className="ac-model-trigger flex items-center gap-1.5 cursor-pointer"
            >
              <span className="max-w-[180px] truncate">
                {connection === 'connected' && selectedModel ? selectedModel.name : modelStatus}
              </span>
              {modelsLoading && (
                <Loader2 size={12} className="animate-spin shrink-0" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true" />
              )}
              {selectedModel?.provider && !selectedModel.name.toLowerCase().includes(selectedModel.provider.toLowerCase()) && (
                <span className="hidden sm:inline text-[11px] font-normal" style={{ color: 'var(--ac-text-dim)' }}>
                  {selectedModel.provider}
                </span>
              )}
              {modelOpen ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
            </button>

            {modelOpen && (
              <div
                id="composer-model-picker"
                role="dialog"
                aria-label={isAr ? 'اختيار النموذج' : 'Choose a model'}
                className="ac-menu-panel ac-model-menu absolute bottom-full mb-1.5 start-0 w-[min(21rem,calc(100vw-3rem))] z-50 overflow-hidden slide-down"
              >
                <div className="ac-model-search flex items-center gap-2 px-3">
                  <Search size={14} aria-hidden="true" style={{ color: 'var(--ac-text-dim)' }} />
                  <input
                    autoFocus
                    type="text"
                    value={modelSearch}
                    onChange={e => setModelSearch(e.target.value)}
                    aria-label={t('modelSearch')}
                    placeholder={t('modelSearch')}
                    className="flex-1 bg-transparent text-sm outline-none"
                    style={{ color: 'var(--ac-text)' }}
                  />
                </div>
                <div className="max-h-[min(18rem,40dvh)] overflow-y-auto p-1">
                  {filteredModels.length === 0 && modelsLoading ? (
                    <div role="status" aria-live="polite" className="space-y-1.5 px-2 py-2.5">
                      <span className="sr-only">{isAr ? 'جاري تحميل النماذج…' : 'Loading models…'}</span>
                      {[72, 56, 64].map(width => (
                        <div key={width} aria-hidden="true" className="ac-skeleton ac-skeleton--shimmer h-8 rounded-md" style={{ width: `${width}%` }} />
                      ))}
                    </div>
                  ) : filteredModels.length === 0 ? (
                    <div className="px-3 py-4 text-center text-xs" style={{ color: 'var(--ac-text-dim)' }}>
                      {modelList.length === 0
                        ? modelStatus
                        : (isAr ? 'لا توجد نماذج مطابقة' : 'No matching models')}
                      {modelInfo.catalogAvailable && modelList.length === 0 && connection === 'connected' && (
                        <button type="button" onClick={() => {
                          setModelOpen(false);
                          openSettingsSection('providers');
                        }} className="mx-auto mt-2 block rounded-md px-2 py-1 text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)]">
                          {isAr ? 'فتح إعدادات المزوّدين' : 'Open provider settings'}
                        </button>
                      )}
                    </div>
                  ) : (
                    modelGroups.groups.map(([provider, items]) => (
                        <div key={provider || 'models'} role="group" aria-label={provider || undefined}>
                          {modelGroups.showHeaders && provider && <div className="ac-model-group">{provider}</div>}
                          {items.map(m => {
                            const current = m.id === model;
                            return (
                              <button
                                key={m.key}
                                type="button"
                                data-model-option
                                disabled={modelControlsDisabled}
                                aria-current={current || undefined}
                                onClick={() => {
                                  void updateModelSettings(() => bridge.switchModel(m.id, undefined, m.route));
                                  setModelOpen(false);
                                  setModelSearch('');
                                  modelToggleRef.current?.focus();
                                }}
                                className="ac-model-option w-full text-start cursor-pointer flex items-center justify-between gap-2"
                              >
                                <span className="truncate">{m.label}</span>
                                {current && <Check size={14} aria-hidden="true" className="shrink-0" />}
                                {!modelGroups.showHeaders && m.provider && !current && (
                                  <span className="shrink-0 text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>{m.provider}</span>
                                )}
                              </button>
                            );
                          })}
                        </div>
                    ))
                  )}
                </div>
              </div>
            )}
          </div>

          <div
            role="group"
            aria-label={isAr ? 'جهد الاستدلال' : 'Reasoning effort'}
            aria-busy={modelsLoading || undefined}
            className="ac-effort flex items-center gap-0.5"
            title={modelHasNoEffort ? (isAr ? 'هذا النموذج لا يدعم ضبط جهد الاستدلال' : 'This model has no reasoning-effort setting') : undefined}
          >
            {modelsLoading && (
              <div role="status" aria-live="polite" className="flex items-center gap-1 px-1">
                <span className="sr-only">{isAr ? 'جاري تحميل مستويات التفكير…' : 'Loading reasoning levels…'}</span>
                {[28, 40, 34].map(width => (
                  <span key={width} aria-hidden="true" className="ac-skeleton ac-skeleton--shimmer h-4 rounded" style={{ width }} />
                ))}
              </div>
            )}
            {!modelsLoading && EFFORTS.filter(e => e !== 'None' || supportedEfforts?.includes('none')).map(e => {
              const isSelected = effort === e;
              const unsupported = e !== 'Auto' && supportedEfforts !== undefined && !supportedEfforts.includes(e.toLowerCase());
              return (
                <button
                  key={e}
                  disabled={modelControlsDisabled || unsupported || (modelHasNoEffort && e !== 'Auto')}
                  title={unsupported && !modelHasNoEffort ? (isAr ? 'غير مدعوم في هذا النموذج' : 'Not supported by this model') : undefined}
                  aria-pressed={isSelected}
                  onClick={() => void updateModelSettings(() => bridge.switchEffort(e.toLowerCase()))}
                  className="ac-effort-btn cursor-pointer"
                >
                  {effortLabels[e]}
                </button>
              );
            })}
          </div>

          {/* Quick Tools Trigger Button */}
          <button
            type="button"
            onClick={() => setToolsCatalogOpen(true)}
            className="ac-model-trigger flex items-center gap-1.5 cursor-pointer"
            style={{ color: 'var(--ac-text-muted)' }}
            title={isAr ? 'تصفح أدوات ومهارات AlphaCode (Ctrl+T)' : 'Browse AlphaCode Tools & Skills (Ctrl+T)'}
          >
            <Wrench size={12} aria-hidden="true" />
            <span>{toolCount > 0 ? `${toolCount} ${isAr ? 'أداة' : 'Tools'}` : (isAr ? 'الأدوات' : 'Tools')}</span>
          </button>

          <div className="flex-1" />

          {waitingForModel && (
            <span role="status" className="text-xs text-[var(--ac-text-muted)]">
              {isAr ? 'جارٍ تحميل معلومات النموذج — يمكنك إرسال رسالتك الآن' : 'Loading model details — you can send your message now'}
            </span>
          )}
          {isTooLarge && (
            <span id="prompt-limit" role="status" className="text-xs" style={{ color: 'var(--ac-danger)' }}>
              {isAr ? 'تتجاوز الرسالة والمرفقات النصية ٣ ميبيبايت. اختصر الرسالة أو أزل ملفًا.' : 'The message and text attachments exceed 3 MiB. Shorten the message or remove a file.'}
            </span>
          )}
          {hasUnsupportedImages && (
            <span id="prompt-image-limit" role="status" className="text-xs text-[var(--ac-danger)]">
              {isAr ? 'أزل مرفقات الصور للإرسال في هذه المحادثة.' : 'Remove image attachments to send in this conversation.'}
            </span>
          )}
        </div>

        {queuedSteers.length > 0 && (
          <div
            role="group"
            aria-label={isAr ? 'رسائل توجيه في الانتظار' : 'Queued steering messages'}
            className="flex flex-wrap items-center gap-2 px-3.5 pb-2"
          >
            <span
              className="text-[11px] font-semibold uppercase tracking-wide"
              style={{ color: 'var(--ac-gold)' }}
            >
              {isAr ? 'في الانتظار' : 'Queued'}
            </span>
            {queuedSteers.map((steer, index) => (
              <span
                key={`${index}-${steer.slice(0, 24)}`}
                title={steer}
                className="max-w-56 truncate rounded-lg border border-[var(--ac-border)] bg-[var(--ac-control)] px-2 py-1 text-xs text-[var(--ac-text)]"
              >
                {steer}
              </span>
            ))}
            <button
              type="button"
              disabled={clearingSteers || queuePending}
              aria-busy={clearingSteers}
              onClick={async () => {
                if (clearingSteers) return;
                setClearingSteers(true);
                try {
                  await bridge.clearSteers();
                } catch (error) {
                  setComposerError(errorMessage(error, isAr ? 'تعذر مسح رسائل التوجيه المنتظرة.' : 'Could not clear queued guidance.'));
                } finally {
                  setClearingSteers(false);
                }
              }}
              title={clearingSteers
                ? (isAr ? 'جارٍ مسح رسائل التوجيه' : 'Clearing steering messages')
                : (isAr ? 'مسح رسائل التوجيه المنتظرة' : 'Clear queued steering messages')}
              aria-label={clearingSteers
                ? (isAr ? 'جارٍ مسح رسائل التوجيه المنتظرة' : 'Clearing queued steering messages')
                : (isAr ? 'مسح رسائل التوجيه المنتظرة' : 'Clear queued steering messages')}
              className="rounded-md px-1.5 py-1 text-[11px] font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] disabled:cursor-wait disabled:opacity-50"
            >
              {clearingSteers ? (isAr ? 'جارٍ المسح…' : 'Clearing…') : (isAr ? 'مسح الكل' : 'Clear all')}
            </button>
          </div>
        )}

        {attachments.length > 0 && (
          <ul aria-label={isAr ? 'المرفقات' : 'Attachments'} className="flex flex-wrap gap-2 px-3.5 pb-2">
            {attachments.map(file => {
              const isImage = 'image' in file;
              const KindIcon = 'cadPath' in file ? Box : isImage ? Paperclip : FileText;
              return (
                <li key={file.id} className="ac-attachment-chip">
                  {isImage ? (
                    <img
                      src={`data:${file.image[0]};base64,${file.image[1]}`}
                      alt=""
                      className="size-9 shrink-0 rounded-lg object-cover"
                    />
                  ) : (
                    <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-[var(--ac-bg-elevated)] text-[var(--ac-text-muted)]">
                      <KindIcon size={16} aria-hidden="true" />
                    </span>
                  )}
                  <span className="min-w-0">
                    <span className="block max-w-48 truncate text-xs font-medium text-[var(--ac-text)]" title={file.name}>{file.name}</span>
                    <span className="block text-[10px] text-[var(--ac-text-dim)]">
                      {isImage ? (isAr ? 'صورة' : 'Image') : 'cadPath' in file ? 'CAD' : (isAr ? 'نص' : 'Text')}
                      {' · '}
                      {formatBytes(file.bytes)}
                    </span>
                  </span>
                  <button
                    type="button"
                    aria-label={isAr ? `إزالة ${file.name}` : `Remove ${file.name}`}
                    title={isAr ? 'إزالة' : 'Remove'}
                    onClick={() => setAttachments(previous => previous.filter(item => item.id !== file.id))}
                    className="shrink-0 rounded-md p-1.5 text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-danger)]"
                  >
                    <X size={13} aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ul>
        )}

        {/* Textarea */}
        <div className="px-3.5 pb-2">
          <textarea
            ref={textareaRef}
            role={fileMenuOpen || (slashMenuOpen && commandSelection?.expanded) ? 'combobox' : undefined}
            aria-autocomplete={fileMenuOpen || slashMenuOpen ? 'list' : undefined}
            aria-expanded={fileMenuOpen || (slashMenuOpen && commandSelection?.expanded) || undefined}
            aria-controls={fileMenuOpen ? fileListId : slashMenuOpen && commandSelection?.expanded ? commandSelection.listId : undefined}
            aria-activedescendant={fileMenuOpen
              ? matchingFiles[selectedFileIdx] ? `${fileListId}-${selectedFileIdx}` : undefined
              : slashMenuOpen ? commandSelection?.selectedId : undefined}
            value={text}
            aria-describedby={[
              isTooLarge && 'prompt-limit',
              hasUnsupportedImages && 'prompt-image-limit',
            ].filter(Boolean).join(' ') || undefined}
            aria-label={isAr ? 'رسالة' : 'Message'}
            onSelect={event => setCursorPosition(event.currentTarget.selectionStart)}
            onBlur={() => {
              setFileMenuOpen(false);
              setSlashMenuOpen(false);
            }}
            onChange={e => {
              // A recalled prompt is a read-only preview until the user edits
              // it. Switch back to the editable draft before applying input,
              // otherwise the preview value keeps masking the new text.
              if (historyIndex !== null) setPreview(null);
              if (speechRecognizer.current || nativeDictationStarting.current || nativeDictationSession.current) {
                speechDraftEdited.current = true;
                speechBaseDraft.current = e.target.value;
              }
              setText(e.target.value);
              if (composerError) setComposerError('');
            }}
            onPaste={event => {
              // A pasted screenshot or copied file attaches like a dropped one.
              // Text wins when both are present (rich-text copies often carry a preview image too).
              const pasted = event.clipboardData.getData('text');
              const files = pasted ? [] : pastedFiles(event.clipboardData.files);
              if (files.length) {
                event.preventDefault();
                if (dropReason) setComposerError(dropReason);
                else void addAttachments(files);
                return;
              }
              if (!shouldFoldPaste(pasted)) return;
              // Fold large pastes into a pasted-content attachment at paste
              // time — before the text ever lands in the draft — so the
              // composer never renders, encodes, or persists it inline
              // (that was the whole-GUI lag, and it made the paste feel
              // impossible to delete). The chip is removable like any
              // attachment; its text is expanded into the prompt at send.
              event.preventDefault();
              if (attachments.length >= ATTACHMENT_LIMIT) {
                setComposerError(isAr
                  ? 'وصلت إلى الحد الأقصى للمرفقات. أزل مرفقًا للصق المزيد من المحتوى.'
                  : 'The composer already has the maximum number of attachments. Remove one to paste more content.');
                return;
              }
              const pastedCount = attachments.filter(
                file => 'text' in file && file.name.startsWith('Pasted content'),
              ).length;
              setAttachments(previous => [
                ...previous,
                {
                  id: crypto.randomUUID(),
                  name: pastedCount ? `Pasted content ${pastedCount + 1}` : 'Pasted content',
                  bytes: utf8ByteLength(pasted),
                  text: pasted,
                },
              ]);
            }}
            onKeyDown={handleKeyDown}
            dir={text ? 'auto' : isAr ? 'rtl' : 'ltr'}
            placeholder={
              !hasWorkspace
                ? isAr
                  ? 'افتح مجلد مشروع للدردشة، أو استخدم /desktop للتحكم بالتطبيقات…'
                  : 'Open a project to chat, or use /desktop to control apps…'
                : isAr
                  ? 'اسأل عن مشروعك أو صف المهمة…'
                  : 'Ask about your project or describe a task…'
            }
            rows={1}
            className={cn(
              'w-full bg-transparent text-sm outline-none resize-none leading-relaxed',
              'placeholder:text-[var(--ac-text-dim)]',
            )}
            style={{
              color: 'var(--ac-text)',
              minHeight: '44px',
              maxHeight: 'min(40dvh, 280px)',
              fontFamily: 'var(--ac-font-ui)',
              padding: '2px 0',
            }}
          />
        </div>

        {/* Send row */}
        <div
          className="ac-composer-send-row flex items-center justify-between gap-2 px-3 pb-2.5 pt-2"
        >
          <input
            ref={attachmentInput}
            type="file"
            multiple
            hidden
            accept={[TEXT_FILE_TYPES, CAD_FILE_TYPES, ...(canAttachImages ? IMAGE_FILE_TYPES : [])].join(',')}
            onChange={event => {
              const files = Array.from(event.currentTarget.files ?? []);
              event.currentTarget.value = '';
              void addAttachments(files);
            }}
          />
          <button
            type="button"
            aria-label={attachmentLabel}
            title={attachmentLabel}
            disabled={!hasWorkspace || isLoadingChat || isStreaming || readingFiles || attachments.length >= ATTACHMENT_LIMIT}
            onClick={() => attachmentInput.current?.click()}
            className="flex min-h-11 shrink-0 items-center gap-1.5 rounded-lg px-3 py-2 text-xs font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] disabled:opacity-45"
          >
            <Paperclip size={16} aria-hidden="true" />
            <span className="hidden sm:inline">{attachmentLabel}</span>
            {attachments.length > 0 && (
              <span className="tabular-nums text-[10px] text-[var(--ac-text-dim)]" aria-label={isAr ? `${attachments.length} من ${ATTACHMENT_LIMIT} مرفقات` : `${attachments.length} of ${ATTACHMENT_LIMIT} attachments`}>
                {attachments.length}/{ATTACHMENT_LIMIT}
              </span>
            )}
          </button>
          <button
            type="button"
            aria-label={dictationStarting
              ? (isAr ? 'جارٍ بدء الإملاء الصوتي' : 'Starting voice dictation')
              : dictationStopping
              ? (isAr ? 'جارٍ تحويل التسجيل إلى نص' : 'Transcribing voice input')
              : dictating
                ? (isAr ? 'إيقاف الإملاء الصوتي' : 'Stop voice dictation')
                : (isAr ? 'بدء الإملاء الصوتي' : 'Start voice dictation')}
            aria-pressed={dictating}
            aria-description={isAr
              ? 'يستخدم التعرف المباشر عند توفره، ثم [dictation].command؛ وعلى Windows يستخدم التعرف المحلي عند عدم ضبط أمر. تُنفذ أوامر computer وعبارات open أو launch أو start للتطبيق مباشرة عند اكتمالها؛ اضغط مرة أخرى لإيقاف الالتقاط وإدراج النص.'
              : 'Uses live speech recognition when available, then [dictation].command; Windows uses local system speech recognition when no command is configured. Complete computer commands, common desktop shortcuts, and bare open/launch/start app phrases run directly; click again to stop and insert other speech.'}
            title={dictationStarting
              ? (isAr ? 'جارٍ فتح الميكروفون… اضغط للإلغاء' : 'Opening the microphone… click to cancel')
              : dictationStopping
              ? (isAr ? 'جارٍ إنهاء الإملاء وإدراج النص…' : 'Finishing dictation and inserting the transcript…')
              : dictating
                ? (isAr ? 'اضغط لإيقاف الإملاء وإدراج النص. تتم معالجة الصوت وفق خدمة التعرف المستخدمة.' : 'Click to stop dictation and insert the transcript. Audio is processed according to the speech service in use.')
                : (isAr ? 'اضغط لبدء الإملاء الصوتي، ثم اضغط مرة أخرى لإيقافه. يستخدم [dictation].command عند ضبطه، أو التعرف المحلي في Windows عند عدم ضبطه.' : 'Click to start dictation, then click again to stop. A configured [dictation].command is used as fallback; Windows uses local system speech recognition when no command is configured.')}
            disabled={dictationStopping}
            onClick={() => {
              if (dictating || dictationStarting) stopDictation(true);
              else if (!dictationStopping) startDictation();
            }}
            className="flex min-h-11 shrink-0 items-center gap-1.5 rounded-lg px-3 py-2 text-xs font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)]"
            style={dictating ? {
              color: 'var(--ac-danger)',
              background: 'color-mix(in srgb, var(--ac-danger) 10%, transparent)',
            } : undefined}
          >
            <Mic size={16} aria-hidden="true" />
            <span className="hidden sm:inline">{dictationStarting
              ? (isAr ? 'جارٍ البدء…' : 'Starting…')
              : dictationStopping
              ? (isAr ? 'جارٍ التحويل…' : 'Transcribing…')
              : dictating
                ? (isAr ? 'استمع…' : 'Listening…')
                : (isAr ? 'إملاء' : 'Dictate')}</span>
          </button>
          {readingFiles && (
            <span role="status" className="text-xs text-[var(--ac-text-muted)]">
              {isAr ? 'جارٍ قراءة الملفات…' : 'Reading files…'}
            </span>
          )}
          {dictating && (
            <span role="status" aria-live="polite" className="text-xs text-[var(--ac-danger)]">
              {speechInterim
                ? (isAr
                  ? `جارٍ سماع: ${speechInterim} · قد تتم معالجة الصوت خارج الجهاز`
                  : `Hearing: ${speechInterim} · audio may be processed off-device`)
                : (isAr
                  ? 'الإملاء الصوتي يعمل — اضغط زر الميكروفون للإيقاف. قد تتم معالجة الصوت خارج الجهاز.'
                  : 'Voice dictation is listening — click the microphone button to stop. Audio may be processed off-device.')}
            </span>
          )}
          <span className="text-xs hidden sm:inline" style={{ color: 'var(--ac-text-dim)' }}>
            {isLoadingChat
              ? (isAr ? 'جاري فتح المحادثة…' : 'Opening conversation…')
              : connection !== 'connected'
              ? (isAr ? 'يمكنك متابعة كتابة المسودة أثناء إعادة الاتصال.' : 'You can keep writing while the engine reconnects.')
              : isStreaming
              ? hasDraft
                ? (isAr ? 'Enter يوجّه رسالة إلى الدور الجاري' : 'Enter queues a steering message for the running turn')
                : (isAr ? 'الوكيل يعمل — اكتب لتوجيهه' : 'Agent is working — type to steer it')
              : activeWorkspacePath
              ? (isAr ? 'Enter للإرسال · Shift+Enter لسطر جديد' : 'Enter to send · Shift+Enter for a new line')
              : (isAr ? 'يلزم فتح مجلد مشروع قبل الإرسال' : 'A project folder must be open to send')}
          </span>

          {text.length >= CHAR_COUNT_MIN && (
            <span className="ms-auto tabular-nums text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
              {text.length.toLocaleString()} {isAr ? 'حرف' : 'characters'}
            </span>
          )}

          {showSendBlockReason ? (
            <span id={sendBlockReasonId} role="status" className="min-w-0 text-xs text-[var(--ac-text-dim)]" title={sendBlockReason}>
              {sendBlockReason}
            </span>
          ) : sendBlockReason ? (
            <span id={sendBlockReasonId} className="sr-only">{sendBlockReason}</span>
          ) : null}

          <div className={cn('flex items-center', text.length < CHAR_COUNT_MIN && 'ms-auto')}>
            {composerPrimaryAction(isStreaming, hasDraft) === 'stop' ? (
              <button
                type="button"
                onClick={onStop}
                title={isAr ? 'إيقاف الوكيل' : 'Stop the agent'}
                aria-label={isAr ? 'إيقاف الوكيل' : 'Stop the agent'}
                className="flex min-h-11 items-center gap-1.5 px-4 py-2 rounded-xl text-xs font-bold transition-all shadow-md active:scale-95 cursor-pointer hover:brightness-110"
                style={{
                  background: 'var(--ac-danger-solid)',
                  color: 'var(--ac-on-danger)',
                  boxShadow: '0 4px 14px color-mix(in srgb, var(--ac-danger-solid) 35%, transparent)',
                }}
              >
                <Square size={12} fill="currentColor" />
                <span>{t('stop')}</span>
              </button>
            ) : composerPrimaryAction(isStreaming, hasDraft) === 'queue' ? (
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={onStop}
                  title={isAr ? 'إيقاف الوكيل' : 'Stop the agent'}
                  aria-label={isAr ? 'إيقاف الوكيل' : 'Stop the agent'}
                  className="flex min-h-11 items-center gap-1.5 px-3 py-2 rounded-xl text-xs font-bold transition-all active:scale-95 cursor-pointer hover:brightness-110"
                  style={{
                    background: 'var(--ac-bg-elevated)',
                    color: 'var(--ac-danger)',
                    border: '1px solid var(--ac-border)',
                  }}
                >
                  <Square size={12} fill="currentColor" />
                  <span>{t('stop')}</span>
                </button>
                <button
                  type="button"
                  onClick={handleQueueSteer}
                  disabled={!canSend || queuePending || clearingSteers}
                  aria-busy={queuePending || clearingSteers}
                  aria-describedby={sendBlockReason ? sendBlockReasonId : undefined}
                  aria-label={queuePending
                    ? (isAr ? 'جارٍ وضع الرسالة في الانتظار' : 'Queueing message')
                    : clearingSteers
                      ? (isAr ? 'جارٍ مسح رسائل التوجيه' : 'Clearing queued steering messages')
                      : (isAr ? 'إضافة رسالة توجيه للدور الجاري' : 'Queue a message for the running turn')}
                  title={clearingSteers
                    ? (isAr ? 'جارٍ مسح رسائل التوجيه' : 'Clearing queued steering messages')
                    : canSend
                      ? (isAr ? 'إضافة رسالة توجيه للدور الجاري (Enter)' : 'Queue for the running turn (Enter)')
                      : (sendBlockReason || undefined)}
                  className="flex min-h-11 items-center gap-1.5 px-4 py-2 rounded-xl text-xs font-bold transition-all disabled:opacity-45 active:scale-95 cursor-pointer hover:brightness-105"
                  style={{
                    background: 'var(--ac-gold)',
                    color: 'var(--ac-gold-text)',
                    boxShadow: '0 4px 16px color-mix(in srgb, var(--ac-gold) 28%, transparent)',
                  }}
                >
                  {queuePending || clearingSteers ? <Loader2 size={12} className="animate-spin" aria-hidden="true" /> : <Send size={12} aria-hidden="true" />}
                  <span>{queuePending
                    ? (isAr ? 'جارٍ التوجيه…' : 'Queueing…')
                    : clearingSteers
                      ? (isAr ? 'جارٍ المسح…' : 'Clearing…')
                      : (isAr ? 'توجيه' : 'Steer')}</span>
                </button>
              </div>
            ) : (
              <button
                type="button"
                onClick={handleSend}
                disabled={!canSend}
                aria-describedby={sendBlockReason ? sendBlockReasonId : undefined}
                title={canSend ? (isAr ? 'إرسال (Enter)' : 'Send (Enter)') : (sendBlockReason || undefined)}
                aria-label={isAr ? 'إرسال الرسالة' : 'Send message'}
                aria-keyshortcuts="Enter"
                className="flex min-h-11 items-center gap-1.5 px-4 py-2 rounded-xl text-xs font-bold transition-all disabled:opacity-45 active:scale-95 cursor-pointer hover:brightness-105"
                style={
                  canSend
                    ? {
                        background: 'var(--ac-gold)',
                        color: 'var(--ac-gold-text)',
                        boxShadow: '0 4px 16px color-mix(in srgb, var(--ac-gold) 28%, transparent)',
                      }
                    : {
                        background: 'var(--ac-bg-elevated)',
                        color: 'var(--ac-text-dim)',
                        border: '1px solid var(--ac-border)',
                      }
                }
              >
                <Send size={12} />
                <span>{t('send')}</span>
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
});
