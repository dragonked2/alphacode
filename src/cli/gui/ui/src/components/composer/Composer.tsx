import {
  useRef,
  useState,
  useCallback,
  useMemo,
  useEffect,
  useLayoutEffect,
  useId,
  KeyboardEvent,
} from 'react';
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
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { useApp } from '../../context/AppContext';
import { cn, isRTLText } from '../../utils/helpers';
import { SlashCommandsMenu, type SlashCommand, type CommandSuggestionSelection } from '../workbench/SlashCommandsMenu';
import { bridge, type ModelInfo, type PromptImage } from '../../services/bridge';
import { loadDrafts, saveDrafts, sessionDraftStorage, setDraft } from '../../utils/draftStore';
import { insertFileMention } from '../../utils/composerText';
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

const EFFORTS = ['Auto', 'None', 'Low', 'Medium', 'High'] as const;
type Effort = (typeof EFFORTS)[number];
const IMAGE_BYTE_LIMIT = 4 * 1024 * 1024;
const ATTACHMENT_LIMIT = 6;
const TEXT_EXTENSIONS = [
  'txt', 'md', 'csv', 'tsv', 'json', 'jsonl', 'log', 'yaml', 'yml', 'xml',
  'toml', 'ini', 'rs', 'py', 'js', 'jsx', 'ts', 'tsx', 'css', 'html', 'sql',
  'java', 'cs', 'c', 'cpp', 'h', 'go', 'sh', 'ps1', 'diff', 'patch',
];
const TEXT_FILE_TYPES = ['text/*', ...TEXT_EXTENSIONS.map(ext => `.${ext}`)].join(',');
const IMAGE_FILE_TYPES = ['image/png', 'image/jpeg', 'image/webp'];
type DraftAttachment =
  | { id: string; name: string; bytes: number; text: string }
  | { id: string; name: string; bytes: number; image: PromptImage; restored?: boolean }
  // CAD models are saved to disk by the daemon at attach time and enter
  // the prompt only as a path reference for `cad_inspect` — never inlined.
  | { id: string; name: string; bytes: number; cadPath: string };
const EMPTY_ATTACHMENTS: DraftAttachment[] = [];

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
  const chunkCount = cadChunkCount(file.size);
  let savedPath = '';
  for (let index = 0; index < chunkCount; index++) {
    const start = index * CAD_UPLOAD_CHUNK_BYTES;
    const data = await readBlobBase64(file.slice(start, start + CAD_UPLOAD_CHUNK_BYTES));
    const result = await bridge.saveUploadChunk({
      fileName: file.name,
      uploadId,
      chunkIndex: index,
      chunkCount,
      data,
    });
    if (result.path) savedPath = result.path;
  }
  if (!savedPath) throw new Error(file.name);
  return { path: savedPath };
}

interface ComposerProps {
  chatId: string | null;
  canAttachImages: boolean;
  isStreaming: boolean;
  isLoadingChat?: boolean;
  hasWorkspace: boolean;
  showWorkspacePrompt?: boolean;
  activeWorkspacePath?: string;
  onOpenWorkspace: (path: string) => Promise<boolean>;
  onSend: (content: string, model: string, effort: string, images?: PromptImage[]) => boolean;
  onStop: () => void;
}

export function Composer({
  chatId,
  canAttachImages,
  isStreaming,
  isLoadingChat = false,
  hasWorkspace,
  showWorkspacePrompt = true,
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
  const text = drafts[draftKey] || '';
  const setText = useCallback((value: string) => {
    setDrafts(previous => setDraft(previous, draftKey, value));
  }, [draftKey]);
  // Keep storage serialization out of the input event and React updater.
  // Flush on lifecycle boundaries so debouncing never loses a pending draft.
  const latestDrafts = useRef(drafts);
  latestDrafts.current = drafts;
  useEffect(() => {
    const timer = window.setTimeout(() => saveDrafts(sessionDraftStorage(), drafts), 250);
    return () => window.clearTimeout(timer);
  }, [drafts]);
  useEffect(() => {
    const flush = () => saveDrafts(sessionDraftStorage(), latestDrafts.current);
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
      flush();
    };
  }, []);
  const [modelInfo, setModelInfo] = useState<ModelInfo>(() => bridge.getModelInfo());
  const { model } = modelInfo;
  const effort = EFFORTS.find(value => value.toLowerCase() === modelInfo.effort.toLowerCase()) ?? 'Auto';
  const [modelPending, setModelPending] = useState(false);
  const modelUpdatePending = useRef(false);
  const [composerError, setComposerError] = useState('');
  // `undefined` means the backend didn't say (older build): leave every level enabled, as before.
  const supportedEfforts = modelInfo.efforts?.map(value => value.toLowerCase());
  const modelHasNoEffort = supportedEfforts !== undefined && supportedEfforts.length === 0;
  const modelControlsDisabled = modelPending || isStreaming || isLoadingChat || connection !== 'connected';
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
  const fileListRef = useRef<HTMLDivElement>(null);
  const [cursorPosition, setCursorPosition] = useState(0);

  // Prompt History state
  const [promptHistory, setPromptHistory] = useState<string[]>([]);
  const [historyIndex, setHistoryIndex] = useState<number | null>(null);

  const draftBeforeHistory = useRef('');
  const modelToggleRef = useRef<HTMLButtonElement>(null);
  const modelPickerRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const attachmentInput = useRef<HTMLInputElement>(null);
  const [attachmentsByDraft, setAttachmentsByDraft] = useState<Record<string, DraftAttachment[]>>({});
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
  useEffect(() => {
    setHistoryIndex(null);
    setComposerError('');
  }, [draftKey]);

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
  const canSend = hasWorkspace && connection === 'connected' && !isLoadingChat && !modelPending
    && hasDraft && !isTooLarge && !readingFiles && !hasUnsupportedImages;
  const attachmentLabel = isAr ? 'إرفاق ملفات' : 'Attach files';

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
      const draft = textareaRef.current?.value || '';
      const next = detail.append && draft.trim() ? `${draft}

${detail.prompt}` : detail.prompt;
      if (detail.append && new TextEncoder().encode(next.trim()).length > PROMPT_BYTE_LIMIT) {
        setComposerError(isAr
          ? 'تتجاوز المخرجات والمسودة الحد الأقصى للرسالة. اختصر المسودة ثم أضف المخرجات مجددًا.'
          : 'The output and your draft exceed the message limit. Shorten the draft and add the output again.');
        return;
      }
      setComposerError('');
      setHistoryIndex(null);
      setText(next);
      if (Array.isArray(detail.images)) {
        let totalBytes = 0;
        const restored: DraftAttachment[] = [];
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
        setAttachments(() => restored);
      }
      if (detail.focus !== false) {
        window.setTimeout(() => {
          const ta = textareaRef.current;
          if (ta) {
            ta.focus();
            const len = ta.value.length;
            ta.setSelectionRange(len, len);
          }
        }, 20);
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
  }, [isAr, setText, setAttachments]);

  useEffect(() => {
    if (!modelOpen) return;
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !modelPickerRef.current?.contains(event.target)) setModelOpen(false);
    };
    window.addEventListener('pointerdown', dismiss);
    return () => window.removeEventListener('pointerdown', dismiss);
  }, [modelOpen]);

  const modelList = useMemo(() => buildModelChoices(modelInfo), [modelInfo]);

  const textDir = isRTLText(text) ? 'rtl' : 'ltr';

  // Detect slash commands and '@' file mentions in the input
  useEffect(() => {
    const ta = textareaRef.current;
    const cursorPos = ta ? ta.selectionStart : text.length;
    const beforeCursor = text.slice(0, cursorPos);

    // 1. Detect slash command at the very start of input e.g. "/goal"
    if (text.startsWith('/') && !text.includes(' ')) {
      setSlashMenuOpen(true);
      setFileMenuOpen(false);
      return;
    } else {
      setSlashMenuOpen(false);
    }

    // 2. Detect '@' file mention token before cursor e.g. "@src/mod"
    const atMatch = beforeCursor.match(/@([^\s]*)$/);
    if (atMatch) {
      const q = atMatch[1];
      let current = true;
      setMatchingFiles([]);
      setFileLoadState('loading');
      setFileMenuOpen(true);
      setSelectedFileIdx(0);

      // Query bridge files
      const timer = window.setTimeout(() => {
        void bridge.fetchFiles(q, activeWorkspacePath || bridge.getActiveWorkingDir())
        .then((files: string[]) => {
          if (current && Array.isArray(files)) {
            setMatchingFiles(files.slice(0, 15));
            setFileLoadState('ready');
          }
        })
        .catch(() => {
          if (current) {
            setMatchingFiles([]);
            setFileLoadState('error');
          }
        });
      }, 120);
      return () => { current = false; window.clearTimeout(timer); };
    } else {
      setFileMenuOpen(false);
      setMatchingFiles([]);
    }
  }, [text, activeWorkspacePath, cursorPosition]);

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

  // Auto-resize textarea
  useEffect(() => {
    const ta = textareaRef.current;
    if (!ta) return;
    const frame = window.requestAnimationFrame(() => {
      ta.style.height = 'auto';
      ta.style.height = Math.min(ta.scrollHeight, 200) + 'px';
    });
    return () => window.cancelAnimationFrame(frame);
  }, [text]);

  const handleOpenFolder = useCallback(async () => {
    try {
      const picked = await bridge.pickFolder();
      if (picked) {
        await onOpenWorkspace(picked);
      }
    } catch {
      openSettingsSection('workspace');
    }
  }, [onOpenWorkspace, openSettingsSection]);

  const updateModelSettings = useCallback(async (update: () => Promise<unknown>) => {
    if (modelUpdatePending.current) return;
    modelUpdatePending.current = true;
    setModelPending(true);
    setComposerError('');
    try {
      await update();
    } catch (error) {
      setComposerError(String(error));
    } finally {
      modelUpdatePending.current = false;
      setModelPending(false);
    }
  }, []);

  const addAttachments = async (files: File[]) => {
    if (!files.length || attachmentReads.current.has(draftKey)) return;
    const imageBytes = attachments.reduce((bytes, file) => bytes + ('image' in file ? file.bytes : 0), 0);
    const chosenImageBytes = files.reduce((bytes, file) => bytes + (IMAGE_FILE_TYPES.includes(file.type) ? file.size : 0), 0);
    if (files.length + attachments.length > ATTACHMENT_LIMIT || imageBytes + chosenImageBytes > IMAGE_BYTE_LIMIT) {
      setComposerError(isAr
        ? 'يمكن إرفاق ستة ملفات كحد أقصى، بحجم إجمالي للصور لا يزيد على ٤ ميبيبايت.'
        : 'Attach up to six files. Images can total up to 4 MiB.');
      return;
    }
    // CAD files are classified by extension, before any MIME-based branch:
    // their reported types are unreliable, and a DXF that reports as text
    // must still take the save-to-disk path, never the inline-text path.
    const oversizedCad = files.find(file => isCadFileName(file.name) && file.size > CAD_BYTE_LIMIT);
    if (oversizedCad) {
      setComposerError(isAr
        ? `يتجاوز «${oversizedCad.name}» حد ٦٤ ميبيبايت لملفات CAD. ضع الملف في مجلد المشروع وأشر إليه بمساره بدلًا من ذلك.`
        : `"${oversizedCad.name}" exceeds the 64 MiB CAD limit. Place the file in the workspace folder and reference it by path instead.`);
      return;
    }
    const emptyCad = files.find(file => isCadFileName(file.name) && file.size === 0);
    if (emptyCad) {
      setComposerError(isAr
        ? `«${emptyCad.name}» ملف فارغ ولا يمكن إرفاقه.`
        : `"${emptyCad.name}" is empty and cannot be attached.`);
      return;
    }

    attachmentReads.current.add(draftKey);
    setReadingDrafts(previous => new Set(previous).add(draftKey));
    setComposerError('');
    try {
      const selected = await Promise.all(files.map(async file => {
        const details = { id: crypto.randomUUID(), name: file.name, bytes: file.size };
        if (isCadFileName(file.name)) {
          const saved = await uploadCadFile(file);
          return { ...details, cadPath: saved.path };
        }
        if (canAttachImages && IMAGE_FILE_TYPES.includes(file.type) && file.size > 0) {
          return { ...details, image: await readImage(file) };
        }
        const extension = file.name.split('.').pop()?.toLowerCase() ?? '';
        const isText = file.type.startsWith('text/') || TEXT_EXTENSIONS.includes(extension);
        if (isText && file.size <= PROMPT_BYTE_LIMIT) {
          const textData = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
          if (!textData.includes('\u0000')) return { ...details, text: textData };
        }
        throw new Error(file.name);
      }));
      setAttachments(previous => [...previous, ...selected]);
    } catch (error) {
      if (activeDraftKey.current === draftKey) {
        const detail = error instanceof Error ? ` ${error.message}` : '';
        setComposerError((isAr
          ? 'تعذر قراءة المرفق. اختر ملف نص UTF-8 صغيرًا أو صورة مدعومة أو ملف CAD حتى ٦٤ ميبيبايت.'
          : 'Could not read the attachment. Choose a small UTF-8 text file, a supported image, or a CAD file up to 64 MiB.') + detail);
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

  const handleSend = useCallback(() => {
    const trimmed = text.trim();
    if (!canSend || isStreaming) return;

    // Record into prompt history
    setPromptHistory(prev => {
      const filtered = prev.filter(p => p !== trimmed);
      return trimmed ? [...filtered, trimmed] : prev;
    });
    setHistoryIndex(null);

    const modelCmdMatch = trimmed.match(/^\/model(?:\s+(.+))?$/i);
    if (modelCmdMatch) {
      if (attachments.length) {
        setComposerError(isAr ? 'أزل المرفقات قبل استخدام أمر /model.' : 'Remove attachments before using /model.');
        return;
      }
      setText('');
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
    setText('');
    setSlashMenuOpen(false);
    setFileMenuOpen(false);
  }, [canSend, isStreaming, text, attachments, isAr, modelList, updateModelSettings, onSend, buildPrompt, setText, setAttachments]);

  // Steering: while a turn runs, Send becomes Queue — the message goes to
  // the server's soft-interrupt queue and the model receives it at the
  // turn's next safe point, exactly like a mid-turn send in the CLI.
  const [queuePending, setQueuePending] = useState(false);
  const handleQueueSteer = useCallback(() => {
    if (!canSend || !isStreaming || queuePending) return;
    const content = buildPrompt();
    if (!content) return;
    const images = attachments.flatMap(file => 'image' in file ? [file.image] : []);
    setQueuePending(true);
    bridge
      .queueSteer(content, images.length ? images : undefined)
      .then(() => {
        setAttachments(() => []);
        setText('');
        setSlashMenuOpen(false);
        setFileMenuOpen(false);
      })
      .catch(error =>
        setComposerError(error instanceof Error ? error.message : String(error)),
      )
      .finally(() => setQueuePending(false));
  }, [canSend, isStreaming, queuePending, buildPrompt, attachments, setAttachments, setText]);

  const [queuedSteers, setQueuedSteers] = useState<string[]>(() => bridge.getQueuedSteers());
  useEffect(() => bridge.onQueuedSteers(setQueuedSteers), []);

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
    setTimerNow(Date.now());
    const interval = window.setInterval(() => setTimerNow(Date.now()), 500);
    return () => window.clearInterval(interval);
  }, [isStreaming, phase, turnTiming.startedAt]);
  const timerElapsedMs = phase === 'working'
    ? Math.max(0, timerNow - (turnTiming.startedAt ?? fallbackTurnStart.current ?? timerNow))
    : turnTiming.durationMs ?? 0;
  const timerLabel = elapsedLabel(phase, timerElapsedMs, isAr);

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
        } else if (e.key === 'Escape') {
          e.preventDefault();
          setFileMenuOpen(false);
          return;
        }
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

      if (e.key === 'ArrowUp' && isCursorAtStart && promptHistory.length > 0) {
        e.preventDefault();
        if (historyIndex === null) draftBeforeHistory.current = text;
        const nextIdx = historyIndex === null ? promptHistory.length - 1 : Math.max(0, historyIndex - 1);
        setHistoryIndex(nextIdx);
        setText(promptHistory[nextIdx]);
        return;
      } else if (e.key === 'ArrowDown' && historyIndex !== null) {
        e.preventDefault();
        const nextIdx = historyIndex + 1;
        if (nextIdx >= promptHistory.length) {
          setHistoryIndex(null);
          setText(draftBeforeHistory.current);
        } else {
          setHistoryIndex(nextIdx);
          setText(promptHistory[nextIdx]);
        }
        return;
      }

      // 4. Submit on Enter (without Shift). While a turn is running the
      // same key queues a steering message into the turn instead.
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        if (isStreaming) handleQueueSteer();
        else handleSend();
      }
    },
    [
      fileMenuOpen,
      matchingFiles,
      selectedFileIdx,
      handleSelectFile,
      slashMenuOpen,
      text,
      promptHistory,
      historyIndex,
      handleSend,
      handleQueueSteer,
      isStreaming,
      setText,
    ]
  );

  const selectedModel =
    modelList.find(m => m.id === model) || (model ? { id: model, key: model, name: model, label: model, provider: modelInfo.provider || '' } : null);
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
    const query = modelSearch.trim().toLowerCase();
    return modelList.filter(m => m.label.toLowerCase().includes(query)
      || m.id.toLowerCase().includes(query) || m.provider.toLowerCase().includes(query));
  }, [modelList, modelSearch]);

  const effortLabels: Record<Effort, string> = {
    Auto: t('effortAuto'),
    None: t('effortNone'),
    Low: t('effortLow'),
    Medium: t('effortMed'),
    High: t('effortHigh'),
  };

  if (!hasWorkspace && !showWorkspacePrompt) return null;

  return (
    <div
      className="ac-composer shrink-0 px-4 pb-4 pt-2.5 relative"
      style={{ background: 'var(--ac-bg-canvas)', borderTop: '1px solid var(--ac-border)' }}
    >
      {composerError && (
        <div className="ac-inline-error mb-2">
          <span role="alert">{composerError}</span>
          <button type="button" onClick={() => setComposerError('')}>{isAr ? 'إغلاق' : 'Dismiss'}</button>
        </div>
      )}
      {timerLabel && (
        <div
          role="timer"
          aria-live="off"
          className="mb-2 text-xs font-medium tabular-nums"
          style={{
            color:
              phase === 'failed'
                ? 'var(--ac-danger)'
                : phase === 'cancelled'
                  ? 'var(--ac-warning)'
                  : phase === 'finished'
                    ? 'var(--ac-success)'
                    : 'var(--ac-gold)',
          }}
        >
          {timerLabel}
        </div>
      )}
      {/* Floating Slash Commands Suggestion Menu */}
      {slashMenuOpen && (
        <div className="absolute bottom-full mb-2 start-4 z-50">
          <SlashCommandsMenu
            inputRef={textareaRef}
            query={text}
            onSelect={handleSelectSlashCommand}
            onClose={() => setSlashMenuOpen(false)}
            onSelectionChange={setCommandSelection}
          />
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
      {!hasWorkspace && showWorkspacePrompt && (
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
                ? 'افتح مجلد مشروع أولاً لبدء المحادثة'
                : 'Open a project folder first to start chatting'}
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
        style={{
          background: 'var(--ac-bg-surface)',
          border: '1px solid var(--ac-border)',
          boxShadow: 'var(--ac-composer-glow)',
        }}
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
              {selectedModel?.provider && (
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
                  {filteredModels.length === 0 ? (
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
                    (() => {
                      const groups = new Map<string, typeof filteredModels>();
                      for (const m of filteredModels) {
                        const key = m.provider || '';
                        groups.set(key, [...(groups.get(key) ?? []), m]);
                      }
                      const showHeaders = groups.size > 1;
                      return [...groups.entries()].map(([provider, items]) => (
                        <div key={provider || 'models'} role="group" aria-label={provider || undefined}>
                          {showHeaders && provider && <div className="ac-model-group">{provider}</div>}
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
                                {!showHeaders && m.provider && !current && (
                                  <span className="shrink-0 text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>{m.provider}</span>
                                )}
                              </button>
                            );
                          })}
                        </div>
                      ));
                    })()
                  )}
                </div>
              </div>
            )}
          </div>

          <div
            role="group"
            aria-label={isAr ? 'جهد الاستدلال' : 'Reasoning effort'}
            className="ac-effort flex items-center gap-0.5"
            title={modelHasNoEffort ? (isAr ? 'هذا النموذج لا يدعم ضبط جهد الاستدلال' : 'This model has no reasoning-effort setting') : undefined}
          >
            {EFFORTS.filter(e => e !== 'None' || supportedEfforts?.includes('none')).map(e => {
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

          {/* History prompt indicator hint */}
          {promptHistory.length > 0 && !text && (
            <span className="hidden sm:inline-block text-[10px] font-mono" style={{ color: 'var(--ac-text-dim)' }}>
              (↑ {isAr ? 'السجل' : 'history'})
            </span>
          )}

          <div className="flex-1" />

          {waitingForModel && (
            <span role="status" className="text-xs text-[var(--ac-text-muted)]">
              {isAr ? 'جارٍ الاتصال بالمحادثة — يمكنك إرسال رسالتك الآن' : 'Connecting to chat — you can send your message now'}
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
              onClick={() =>
                void bridge
                  .clearSteers()
                  .catch(error =>
                    setComposerError(error instanceof Error ? error.message : String(error)),
                  )
              }
              className="rounded-md px-1.5 py-1 text-[11px] font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)]"
            >
              {isAr ? 'مسح الكل' : 'Clear all'}
            </button>
          </div>
        )}

        {attachments.length > 0 && (
          <ul aria-label={isAr ? 'المرفقات' : 'Attachments'} className="flex flex-wrap gap-2 px-3.5 pb-2">
            {attachments.map(file => (
              <li key={file.id} className="flex max-w-full items-center gap-1.5 rounded-lg border border-[var(--ac-border)] bg-[var(--ac-control)] ps-2 text-xs text-[var(--ac-text)]">
                <Paperclip size={12} className="shrink-0" aria-hidden="true" />
                <span className="truncate" title={file.name}>{file.name}</span>
                <span className="shrink-0 text-[10px] text-[var(--ac-text-dim)]">
                  {'image' in file ? (isAr ? 'صورة' : 'Image') : 'cadPath' in file ? 'CAD' : (isAr ? 'نص' : 'Text')}
                  {' · '}
                  {file.bytes < 1024
                    ? `${file.bytes} B`
                    : file.bytes < 1024 * 1024
                      ? `${(file.bytes / 1024).toFixed(1)} KiB`
                      : `${(file.bytes / (1024 * 1024)).toFixed(1)} MiB`}
                </span>
                <button
                  type="button"
                  aria-label={isAr ? `إزالة ${file.name}` : `Remove ${file.name}`}
                  onClick={() => setAttachments(previous => previous.filter(item => item.id !== file.id))}
                  className="shrink-0 rounded-md p-1.5 hover:bg-[var(--ac-control-hover)]"
                >
                  <X size={13} aria-hidden="true" />
                </button>
              </li>
            ))}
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
            disabled={!hasWorkspace}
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
              setHistoryIndex(null);
              setText(e.target.value);
            }}
            onPaste={event => {
              const pasted = event.clipboardData.getData('text');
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
            dir={textDir}
            placeholder={
              !hasWorkspace
                ? isAr
                  ? 'افتح مجلد مشروع أولاً لبدء المحادثة…'
                  : 'Open a project folder first to start chatting…'
                : isAr
                  ? 'اسأل عن مشروعك أو صف المهمة…'
                  : 'Ask about your project or describe a task…'
            }
            rows={1}
            className={cn(
              'w-full bg-transparent text-sm outline-none resize-none leading-relaxed',
              'placeholder:text-[var(--ac-text-dim)]',
              !hasWorkspace && 'opacity-50 cursor-not-allowed'
            )}
            style={{
              color: 'var(--ac-text)',
              minHeight: '38px',
              maxHeight: '200px',
              fontFamily: 'var(--ac-font-ui)',
            }}
          />
        </div>

        {/* Send row */}
        <div
          className="flex items-center justify-between gap-2 px-3 pb-2.5 pt-1.5"
          style={{ borderTop: '1px solid var(--ac-border-subtle)' }}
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
            className="flex shrink-0 items-center gap-1.5 rounded-lg px-2 py-1.5 text-xs font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] disabled:opacity-45"
          >
            <Paperclip size={16} aria-hidden="true" />
            <span className="hidden sm:inline">{attachmentLabel}</span>
          </button>
          {readingFiles && (
            <span role="status" className="text-xs text-[var(--ac-text-muted)]">
              {isAr ? 'جارٍ قراءة الملفات…' : 'Reading files…'}
            </span>
          )}
          <span className="text-[11px] hidden sm:inline" style={{ color: 'var(--ac-text-dim)' }}>
            {isLoadingChat
              ? (isAr ? 'جاري فتح المحادثة…' : 'Opening conversation…')
              : connection !== 'connected'
              ? (isAr ? 'يمكنك متابعة كتابة المسودة أثناء إعادة الاتصال.' : 'You can keep writing while the engine reconnects.')
              : isStreaming
              ? hasDraft
                ? (isAr ? 'Enter يوجّه رسالة إلى الدور الجاري' : 'Enter queues a steering message for the running turn')
                : (isAr ? 'الوكيل يعمل — اكتب لتوجيهه' : 'Agent is working — type to steer it')
              : activeWorkspacePath
              ? (isAr ? 'Enter للإرسال · Shift+Enter لسطر جديد' : 'Enter to send · Shift+Enter for newline')
              : (isAr ? 'يلزم فتح مجلد مشروع قبل الإرسال' : 'A project folder must be open to send')}
          </span>

          <div className="flex items-center ms-auto">
            {composerPrimaryAction(isStreaming, hasDraft) === 'stop' ? (
              <button
                onClick={onStop}
                className="flex items-center gap-1.5 px-4 py-1.5 rounded-xl text-xs font-bold transition-all shadow-md active:scale-95 cursor-pointer hover:brightness-110"
                style={{
                  background: 'var(--ac-danger-solid)',
                  color: 'var(--ac-on-danger)',
                  boxShadow: '0 4px 14px rgba(225, 29, 72, 0.35)',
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
                  className="flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-bold transition-all active:scale-95 cursor-pointer hover:brightness-110"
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
                  disabled={!canSend || queuePending}
                  className="flex items-center gap-1.5 px-4 py-1.5 rounded-xl text-xs font-bold transition-all disabled:opacity-45 active:scale-95 cursor-pointer hover:brightness-105"
                  style={{
                    background: 'var(--ac-gold)',
                    color: 'var(--ac-gold-text)',
                    boxShadow: '0 4px 16px rgba(245, 196, 81, 0.28)',
                  }}
                >
                  <Send size={12} />
                  <span>{isAr ? 'توجيه' : 'Queue'}</span>
                </button>
              </div>
            ) : (
              <button
                onClick={handleSend}
                disabled={!canSend}
                className="flex items-center gap-1.5 px-4 py-1.5 rounded-xl text-xs font-bold transition-all disabled:opacity-45 active:scale-95 cursor-pointer hover:brightness-105"
                style={
                  canSend
                    ? {
                        background: 'var(--ac-gold)',
                        color: 'var(--ac-gold-text)',
                        boxShadow: '0 4px 16px rgba(245, 196, 81, 0.28)',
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
}
