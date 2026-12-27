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
  useDeferredValue,
  useId,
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
  Eye,
  EyeOff,
  ExternalLink,
  Box,
  Upload,
  Loader2,
  Clock,
  Mic,
  Archive,
  FileDown,
} from 'lucide-react';
import { useTranslation } from '../../i18n/useTranslation';
import { ErrorNotice } from '../ErrorNotice';
import { useApp } from '../../context/AppContext';
import { cn, copyTextToClipboard, errorMessage } from '../../utils/helpers';
import type { SlashCommand, CommandSuggestionSelection } from '../workbench/SlashCommandsMenu';
import { bridge, type ModelInfo, type PromptImage } from '../../services/bridge';
import {
  acknowledgeDraft, loadDrafts, recordPrompt, removeSubmittedFiles,
  saveDrafts, sessionDraftStorage, setDraft, type PromptHistoryItem,
} from '../../utils/draftStore';
import { insertFileMention, mentionStart } from '../../utils/composerText';
import { normalizeWorkspaceKey } from '../../utils/workspaceNavigation';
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
  documentAttachmentReference,
  isCadFileName,
  shouldFoldPaste,
  utf8ByteLength,
} from '../../utils/composerState';
import { elapsedLabel, turnPhase, type TurnTiming } from '../../utils/turnTiming';
import type { SentAttachment } from '../../utils/userMessage';
import {
  DOCUMENT_EXTENSIONS,
  ARCHIVE_UPLOAD_EXTENSIONS,
  IMAGE_MIME_TYPES,
  TEXT_BASENAMES,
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
const TEXT_FILE_TYPES = [
  'text/*',
  ...TEXT_EXTENSIONS.map(ext => `.${ext}`),
  ...[...TEXT_BASENAMES].filter(name => name.startsWith('.')),
].join(',');
const IMAGE_FILE_TYPES = IMAGE_MIME_TYPES;
const DOCUMENT_FILE_TYPES = DOCUMENT_EXTENSIONS.map(ext => `.${ext}`);
const ARCHIVE_FILE_TYPES = ['.zip', '.tar', '.gz', '.tgz'];
const PRESERVED_ARCHIVE_FILE_TYPES = ARCHIVE_UPLOAD_EXTENSIONS.map(ext => `.${ext}`);
const ARCHIVE_UNPACKED_LIMIT = 16 * 1024 * 1024;
const ARCHIVE_ENTRY_LIMIT = 24;
const ARCHIVE_RECORD_LIMIT = 128;
const ARCHIVE_SELECTION_RECORD_LIMIT = 128;
const NESTED_ARCHIVE_DEPTH_LIMIT = 2;
const COMPOSER_ATTACHMENT_PREVIEW_CHARS = 48 * 1024;
const ARCHIVE_BUNDLE_FILE_COUNT = /\((\d+) files?\)\.txt$/;
const PROMPT_TEXT_STORAGE_KEY = 'alphacode:composer-prompt-text:v1';
const UPLOAD_CLEANUP_STORAGE_KEY = 'alphacode:composer-upload-cleanup:v1';
/** Show the character count only once a draft is long enough for it to matter. */
const CHAR_COUNT_MIN = 1500;
const CHARACTER_SEGMENTER = new Intl.Segmenter(undefined, { granularity: 'grapheme' });

function countCharacters(text: string): number {
  let count = 0;
  for (const _segment of CHARACTER_SEGMENTER.segment(text)) count++;
  return count;
}

type DraftAttachment =
  | { id: string; name: string; bytes: number; text: string; persisted?: boolean; reused?: boolean; archiveSource?: string; archiveOmitted?: number }
  | { id: string; name: string; bytes: number; image: PromptImage; restored?: boolean; reused?: boolean; archiveSource?: string }
  // CAD models are saved to disk by the daemon at attach time and enter
  // the prompt only as a path reference for `cad_inspect` — never inlined.
  | { id: string; name: string; bytes: number; cadPath: string; uploadId?: string; uploadSessionId?: string; reused?: boolean; archiveSource?: string }
  | { id: string; name: string; bytes: number; documentPath: string; uploadId?: string; uploadSessionId?: string; reused?: boolean; archiveSource?: string; archiveOmitted?: number };
type StoredDraftAttachment = {
  id: string;
  name: string;
  bytes: number;
  text?: string;
  cadPath?: string;
  documentPath?: string;
  uploadId?: string;
  uploadSessionId?: string;
  reused?: boolean;
  archiveSource?: string;
  archiveOmitted?: number;
};
type ZipByteStream = {
  on(event: 'data', handler: (chunk: Uint8Array) => void): ZipByteStream;
  on(event: 'error', handler: (error: Error) => void): ZipByteStream;
  on(event: 'end', handler: () => void): ZipByteStream;
  pause(): void;
  resume(): void;
};
const EMPTY_ATTACHMENTS: DraftAttachment[] = [];

type PendingUpload = { sessionId: string; uploadId: string };

/** Failed daemon cleanup must remain retryable after a composer remount. */
function loadPendingUploadCleanup(): Record<string, PendingUpload[]> {
  try {
    const raw = window.sessionStorage.getItem(UPLOAD_CLEANUP_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const restored: Record<string, PendingUpload[]> = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (!Array.isArray(value)) continue;
      const uploads = value.filter((upload): upload is PendingUpload =>
        Boolean(upload) && typeof upload === 'object' &&
        typeof upload.sessionId === 'string' && upload.sessionId.length > 0 &&
        typeof upload.uploadId === 'string' && upload.uploadId.length > 0);
      if (uploads.length) restored[key] = uploads;
    }
    return restored;
  } catch {
    return {};
  }
}

/** Restore folded prompt text and daemon-saved paths. Browser file and image
 *  handles stay in memory because they cannot be reconstructed after reload. */
function loadPromptTextAttachments(): Record<string, DraftAttachment[]> {
  try {
    const raw = window.sessionStorage.getItem(PROMPT_TEXT_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const restored: Record<string, DraftAttachment[]> = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (!Array.isArray(value)) continue;
      const items = value.filter((item): item is {
        id: string; name: string; bytes: number; text?: string; cadPath?: string; documentPath?: string; reused?: boolean; archiveSource?: string; archiveOmitted?: number;
        uploadId?: string; uploadSessionId?: string;
      } =>
        Boolean(item) && typeof item === 'object' &&
        typeof item.id === 'string' && typeof item.name === 'string' &&
        Number.isFinite(item.bytes) && (
          typeof item.text === 'string' ||
          (typeof item.cadPath === 'string' && item.cadPath.length > 0) ||
          (typeof item.documentPath === 'string' && item.documentPath.length > 0)
        ));
      const attachments = items.map(item => {
        const archiveSource = typeof item.archiveSource === 'string' ? item.archiveSource : undefined;
        const archiveOmitted = Number.isSafeInteger(item.archiveOmitted) && item.archiveOmitted! > 0 ? item.archiveOmitted : undefined;
        const reused = item.reused === true ? { reused: true } : {};
        if (typeof item.text === 'string') return { id: item.id, name: item.name, bytes: item.bytes, text: item.text, persisted: true, ...reused, archiveSource, archiveOmitted };
        const uploadMeta = typeof item.uploadId === 'string' && typeof item.uploadSessionId === 'string'
          ? { uploadId: item.uploadId, uploadSessionId: item.uploadSessionId } : {};
        if (item.cadPath) return { id: item.id, name: item.name, bytes: item.bytes, cadPath: item.cadPath, ...uploadMeta, ...reused, archiveSource };
        return { id: item.id, name: item.name, bytes: item.bytes, documentPath: item.documentPath!, ...uploadMeta, ...reused, archiveSource, archiveOmitted };
      });
      if (attachments.length) restored[key] = attachments;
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

export async function unpackChatArchive(file: File, readEntries: (file: File) => Promise<Array<{
  name: string;
  directory?: boolean;
  uncompressedSize?: number;
  read: (onChunk: (chunk: Uint8Array) => void) => Promise<void>;
}>>, unpackedLimit = ARCHIVE_UNPACKED_LIMIT): Promise<File[]> {
  const archiveName = file.name.toLowerCase();
  if (!archiveName.endsWith('.zip') && !archiveName.endsWith('.tar') && !archiveName.endsWith('.gz') && !archiveName.endsWith('.tgz')) {
    throw new Error('Only ZIP, TAR, GZIP, and gzip-compressed TAR archives are supported in chat right now.');
  }
  if (file.size > CAD_BYTE_LIMIT) throw new Error('Archive exceeds the 64 MiB upload limit.');
  if (archiveName.endsWith('.gz') && !archiveName.endsWith('.tar.gz')) {
    const contents = await decompressGzipBytes(file, unpackedLimit);
    const name = safeArchiveEntryName(file.name.slice(0, -3) || 'decompressed-file');
    if (!name) throw new Error('GZIP file has an unsafe or invalid restored filename.');
    const basename = name.split(/[\\/]/).pop()?.toLowerCase() || '';
    const type = TEXT_BASENAMES.has(basename) ? 'text/plain' : '';
    return [new File([contents.buffer as ArrayBuffer], name, { type })];
  }
  const records = await readEntries(file);
  if (records.length > ARCHIVE_RECORD_LIMIT) throw new Error(`Archive has too many entries; the limit is ${ARCHIVE_RECORD_LIMIT}.`);
  const entries = records.filter(entry => !entry.directory);
  if (entries.length > ARCHIVE_ENTRY_LIMIT) throw new Error(`Archive has ${entries.length} files; the limit is ${ARCHIVE_ENTRY_LIMIT}.`);
  let declaredTotal = 0;
  for (const entry of entries) {
    if (entry.uncompressedSize !== undefined) {
      if (!Number.isSafeInteger(entry.uncompressedSize) || entry.uncompressedSize < 0) throw new Error('Archive contains an invalid file size.');
      declaredTotal += entry.uncompressedSize;
      if (declaredTotal > unpackedLimit) throw unpackedArchiveLimitError(unpackedLimit);
    }
  }
  const output: File[] = [];
  let total = 0;
  for (const entry of entries) {
    const name = safeArchiveEntryName(entry.name);
    if (!name) continue;
    const chunks: Uint8Array[] = [];
    let entryBytes = 0;
    await entry.read(chunk => {
      entryBytes += chunk.byteLength;
      total += chunk.byteLength;
      if (total > unpackedLimit) throw unpackedArchiveLimitError(unpackedLimit);
      chunks.push(chunk.slice());
    });
    if (entry.uncompressedSize !== undefined && entryBytes !== entry.uncompressedSize) {
      throw new Error(`Archive size mismatch for ${name}.`);
    }
    const extension = name.slice(name.lastIndexOf('.') + 1).toLowerCase();
    const mime = extension === 'png' ? 'image/png'
      : ['jpg', 'jpeg'].includes(extension) ? 'image/jpeg'
        : extension === 'webp' ? 'image/webp' : '';
    output.push(new File(chunks.map(chunk => chunk.buffer as ArrayBuffer), name, { type: mime }));
  }
  if (!output.length) throw new Error('No files were found in this archive.');
  return output;
}

function unpackedArchiveLimitError(limit: number): Error {
  return new Error(limit === ARCHIVE_UNPACKED_LIMIT
    ? 'Unpacked archive exceeds the 16 MiB limit.'
    : 'Combined archive contents exceed the 16 MiB total selection limit.');
}

async function decompressGzipBytes(file: Blob, unpackedLimit = ARCHIVE_UNPACKED_LIMIT): Promise<Uint8Array> {
  if (typeof DecompressionStream === 'undefined') throw new Error('This runtime cannot open GZIP-compressed files.');
  const reader = file.stream().pipeThrough(new DecompressionStream('gzip')).getReader();
  const chunks: Uint8Array[] = [];
  let length = 0;
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      length += value.byteLength;
      if (length > unpackedLimit) throw unpackedArchiveLimitError(unpackedLimit);
      chunks.push(value.slice());
    }
  } catch (error) {
    await reader.cancel().catch(() => undefined);
    if (error instanceof Error && /16 MiB/.test(error.message)) throw error;
    throw new Error('GZIP file is malformed or incomplete.');
  } finally {
    reader.releaseLock();
  }
  const output = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    output.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return output;
}

type TarRecord = {
  name: string;
  directory?: boolean;
  uncompressedSize?: number;
  read: (onChunk: (chunk: Uint8Array) => void) => Promise<void>;
};

function tarRecordsFromBytes(tar: Uint8Array): TarRecord[] {
  const decoder = new TextDecoder('utf-8', { fatal: true });
  const records: Array<{ name: string; directory?: boolean; uncompressedSize?: number; read: (onChunk: (chunk: Uint8Array) => void) => Promise<void> }> = [];
  let offset = 0;
  let headerCount = 0;
  let pendingPath: string | undefined;
  let globalPath: string | undefined;
  const paxPath = (data: Uint8Array, global: boolean) => {
    let index = 0;
    while (index < data.length) {
      const space = data.indexOf(32, index);
      if (space < 0) throw new Error('TAR archive contains malformed path metadata.');
      const recordLength = Number.parseInt(decoder.decode(data.subarray(index, space)), 10);
      const end = index + recordLength;
      if (!Number.isSafeInteger(recordLength) || recordLength <= space - index + 1 || end > data.length || data[end - 1] !== 10) {
        throw new Error('TAR archive contains malformed path metadata.');
      }
      const record = decoder.decode(data.subarray(space + 1, end - 1));
      const equals = record.indexOf('=');
      if (equals > 0) {
        const key = record.slice(0, equals);
        const value = record.slice(equals + 1);
        if (key === 'path') {
          if (global) globalPath = value;
          else pendingPath = value;
        }
        if (key === 'size' || key === 'SCHILY.realsize' || key.startsWith('GNU.sparse.')) {
          throw new Error('TAR archive uses unsupported size or sparse metadata. Use ZIP format for this archive.');
        }
      }
      index = end;
    }
  };
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every(byte => byte === 0)) break;
    if (++headerCount > ARCHIVE_RECORD_LIMIT) throw new Error(`Archive has too many entries; the limit is ${ARCHIVE_RECORD_LIMIT}.`);
    const checksumField = decoder.decode(header.subarray(148, 156)).replace(/\0.*$/, '').trim();
    const expectedChecksum = Number.parseInt(checksumField || '0', 8);
    let checksum = 0;
    for (let index = 0; index < header.length; index++) checksum += index >= 148 && index < 156 ? 32 : header[index];
    if (!Number.isSafeInteger(expectedChecksum) || checksum !== expectedChecksum) throw new Error('TAR archive contains an invalid header.');
    const sizeField = decoder.decode(header.subarray(124, 136)).replace(/\0.*$/, '').trim();
    if (sizeField && !/^[0-7]+$/.test(sizeField)) throw new Error('TAR archive contains an invalid file size.');
    const size = sizeField ? Number.parseInt(sizeField, 8) : 0;
    const dataStart = offset + 512;
    const paddedSize = Math.ceil(size / 512) * 512;
    if (!Number.isSafeInteger(size) || size < 0 || dataStart + paddedSize > tar.length) throw new Error('TAR archive contains an invalid file size.');
    const textField = (start: number, end: number) => {
      const field = header.subarray(start, end);
      const terminator = field.indexOf(0);
      return decoder.decode(field.subarray(0, terminator < 0 ? field.length : terminator)).replace(/ +$/, '');
    };
    const headerName = [textField(345, 500), textField(0, 100)].filter(Boolean).join('/');
    const type = header[156];
    if (type === 120 || type === 103 || type === 76) {
      const metadata = tar.subarray(dataStart, dataStart + size);
      if (type === 120 || type === 103) paxPath(metadata, type === 103);
      else {
        const terminator = metadata.indexOf(0);
        pendingPath = decoder.decode(metadata.subarray(0, terminator < 0 ? metadata.length : terminator)).replace(/\n$/, '');
      }
      offset = dataStart + paddedSize;
      continue;
    }
    const directory = type === 53;
    if (type === 0 || type === 48 || directory) {
      const data = tar.subarray(dataStart, dataStart + size);
      records.push({ name: pendingPath ?? globalPath ?? headerName, directory, uncompressedSize: directory ? 0 : size, read: async onChunk => { if (!directory && data.length) onChunk(data); } });
    }
    pendingPath = undefined;
    offset = dataStart + paddedSize;
  }
  if (offset !== tar.length && tar.subarray(offset).some(byte => byte !== 0)) throw new Error('TAR archive is truncated or malformed.');
  return records;
}

export async function tarGzipRecords(file: File, unpackedLimit = ARCHIVE_UNPACKED_LIMIT): Promise<TarRecord[]> {
  return tarRecordsFromBytes(await decompressGzipBytes(file, unpackedLimit));
}

export async function tarRecords(file: File): Promise<TarRecord[]> {
  return tarRecordsFromBytes(new Uint8Array(await file.arrayBuffer()));
}

async function unpackArchive(file: File, unpackedLimit = ARCHIVE_UNPACKED_LIMIT): Promise<File[]> {
  const name = file.name.toLowerCase();
  if (name.endsWith('.tar.gz') || name.endsWith('.tgz')) {
    return unpackChatArchive(file, source => tarGzipRecords(source, unpackedLimit), unpackedLimit);
  }
  if (name.endsWith('.tar')) {
    return unpackChatArchive(file, tarRecords, unpackedLimit);
  }
  if (name.endsWith('.gz')) return unpackChatArchive(file, async () => [], unpackedLimit);
  const JSZip = (await import('jszip')).default;
  return unpackChatArchive(file, async source => {
    // Load the central directory first; entries are streamed by unpackChatArchive
    // after record count and declared-size checks, with a second byte limit on
    // every streamed chunk for archives whose metadata underreports the size.
    const archive = await JSZip.loadAsync(source);
    return Object.values(archive.files).map(entry => ({
      name: entry.name,
      directory: entry.dir,
      uncompressedSize: entry.dir ? 0 : (entry as unknown as { _data?: { uncompressedSize?: number } })._data?.uncompressedSize,
      read: onChunk => new Promise<void>((resolve, reject) => {
        const stream = (entry as unknown as { internalStream(type: 'uint8array'): ZipByteStream }).internalStream('uint8array');
        let settled = false;
        stream.on('data', chunk => {
          try {
            onChunk(chunk);
          } catch (error) {
            stream.pause();
            settled = true;
            reject(error);
          }
        });
        stream.on('error', error => {
          if (settled) return;
          settled = true;
          reject(error);
        });
        stream.on('end', () => {
          if (settled) return;
          settled = true;
          resolve();
        });
        stream.resume();
      }),
    }));
  }, unpackedLimit);
}

export function archiveErrorMessage(error: unknown, isAr: boolean): string {
  const message = error instanceof Error ? error.message
    : typeof error === 'string' ? error
      : isAr ? 'تعذّر قراءة الملف المضغوط.' : 'Could not read the archive.';
  if (/encrypted zip are not supported|password.protected|encrypted archive/i.test(message)) {
    return isAr
      ? 'لا يدعم فك ملفات ZIP المحمية بكلمة مرور. فك حماية الأرشيف ثم أرفق الملفات أو أنشئ ZIP عاديًا.'
      : 'Password-protected ZIP files cannot be unpacked here. Extract them first, then attach the files or create a standard ZIP.';
  }
  if (/multi.volumes zip are not supported|multi.volume/i.test(message)) {
    return isAr
      ? 'لا يدعم فك أرشيفات ZIP متعددة الأجزاء. أعد تجميع الأجزاء في ملف ZIP واحد ثم أرفقه.'
      : 'Multi-volume ZIP archives cannot be unpacked here. Recombine the parts into one ZIP file, then attach it.';
  }
  if (!isAr) return message;
  if (/only zip, tar, gzip/i.test(message)) return 'يدعم إرفاق أرشيفات ZIP وTAR وGZIP وTAR.GZ.';
  if (/cannot open GZIP-compressed files|cannot open gzip-compressed TAR archives/i.test(message)) return 'لا يدعم إصدار التطبيق الحالي فتح ملفات GZIP.';
  if (/GZIP file is malformed|unsafe or invalid restored filename/i.test(message)) return 'ملف GZIP تالف أو يحتوي على اسم ملف غير صالح.';
  if (/64 MiB/i.test(message)) return 'حجم الملف المضغوط يتجاوز الحد البالغ ٦٤ ميبيبايت.';
  if (/combined archive contents exceed the \d+ file limit/i.test(message)) return 'تتجاوز الأرشيفات المحددة مجتمعةً حد ١٢٨ ملفًا. أزل أرشيفًا أو أرفق الأرشيفات على دفعات أصغر.';
  if (/combined archive contents/i.test(message)) return 'يتجاوز إجمالي محتوى الأرشيفات المحددة بعد فك الضغط الحد البالغ ١٦ ميبيبايت. أزل أرشيفًا أو اختر ملفات أصغر.';
  if (/16 MiB/i.test(message)) return 'يتجاوز حجم محتوى الأرشيف بعد فك الضغط الحد البالغ ١٦ ميبيبايت.';
  if (/too many entries|128/i.test(message)) return 'يحتوي الأرشيف على عدد كبير جدًا من السجلات (الحد ١٢٨).';
  if (/limit is 24|files; the limit/i.test(message)) return 'يحتوي الأرشيف على ملفات كثيرة جدًا (الحد ٢٤ ملفًا).';
  if (/invalid file size|size mismatch/i.test(message)) return 'تبدو أحجام الملفات داخل الأرشيف غير سليمة.';
  if (/no files/i.test(message)) return 'لا يحتوي الأرشيف على ملفات قابلة للإرفاق.';
  if (/size or sparse metadata/i.test(message)) return 'يستخدم TAR بيانات حجم أو ملفات متفرقة غير مدعومة. استخدم تنسيق ZIP لهذا الأرشيف.';
  if (/malformed path metadata/i.test(message)) return 'يحتوي TAR على بيانات مسار تالفة.';
  if (/TAR archive contains an invalid|TAR archive is truncated/i.test(message)) return 'يبدو أرشيف TAR تالفًا أو غير مكتمل.';
  return 'تعذّر فك الأرشيف. تأكد من سلامته ثم حاول مرة أخرى.';
}

function binaryUploadErrorMessage(error: unknown, isAr: boolean): string {
  const message = error instanceof Error ? error.message.trim() : typeof error === 'string' ? error.trim() : '';
  if (!isAr || !message) return message;
  if (/64 MiB/i.test(message)) return 'حجم الملف يتجاوز حد الرفع البالغ ٦٤ ميبيبايت.';
  if (/not supported for binary upload/i.test(message)) return 'نوع هذا الملف غير مدعوم للرفع.';
  if (/invalid upload file name/i.test(message)) return 'اسم الملف غير صالح للرفع.';
  if (/invalid session id|invalid upload id|out-of-order upload|upload chunk|already completed/i.test(message)) {
    return 'تعذّر إكمال رفع الملف. حاول إرفاقه مرة أخرى.';
  }
  return `تعذّر رفع الملف: ${message}`;
}

export function safeArchiveEntryName(entryName: string): string | null {
  const normalized = entryName.replace(/\\/g, '/');
  if (normalized.startsWith('/') || /^[a-z]:/i.test(normalized)) return null;
  const parts = normalized.split('/').filter(part => part && part !== '.');
  if (!parts.length || parts.some(part =>
    part === '..'
    || part.length > 255
    || /[\u0000-\u001f<>:"|?*]/.test(part)
    || /[. ]$/.test(part)
    || /^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[1-9¹²³]|LPT[1-9¹²³])(?:\..*)?$/i.test(part)
  )) return null;
  const name = parts.join('/');
  return name.length <= 4096 ? name : null;
}

export async function bundleArchiveTextFiles(
  archiveName: string,
  files: File[],
  bundleByteLimit = Math.floor(PROMPT_BYTE_LIMIT * 0.75),
  isCancelled: () => boolean = () => false,
): Promise<{
  bundle?: File;
  unreadable: File[];
  omitted: number;
  bytes: number;
}> {
  const sections: string[] = [];
  const unreadable: File[] = [];
  const bundleContentLimit = Math.max(0, bundleByteLimit - 256);
  let bundleBytes = 0;
  let omitted = 0;
  for (const file of files) {
    if (isCancelled()) throw new DOMException('Attachment processing cancelled', 'AbortError');
    const start = `--- FILE ${JSON.stringify(file.name)} ---\n`;
    const end = `\n--- END FILE ${JSON.stringify(file.name)} ---`;
    const boundaryBytes = utf8ByteLength(start) + utf8ByteLength(end) + (sections.length ? 2 : 0);
    // Valid UTF-8 cannot become larger when decoded and re-encoded. Skip
    // clearly oversized files before allocating an ArrayBuffer or string.
    if (bundleBytes + boundaryBytes + file.size > bundleContentLimit) {
      omitted += 1;
      continue;
    }
    try {
      const contents = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
      if (isCancelled()) throw new DOMException('Attachment processing cancelled', 'AbortError');
      if (contents.includes('\u0000')) {
        unreadable.push(file);
        continue;
      }
      const sectionBytes = utf8ByteLength(start) + utf8ByteLength(contents) + utf8ByteLength(end) + (sections.length ? 2 : 0);
      if (bundleBytes + sectionBytes > bundleContentLimit) {
        omitted += 1;
        continue;
      }
      sections.push(`${start}${contents}${end}`);
      bundleBytes += sectionBytes;
    } catch (error) {
      if (error instanceof DOMException && error.name === 'AbortError') throw error;
      unreadable.push(file);
    }
  }
  if (!sections.length) return { unreadable, omitted, bytes: 0 };
  const safeArchiveName = archiveName.replace(/[\u0000-\u001f]/g, '').slice(0, 180) || 'archive.zip';
  const unavailableTextFiles = omitted + unreadable.length;
  const contents = sections.join('\n\n') + (unavailableTextFiles
    ? `\n\n--- ARCHIVE NOTE ---\n${unavailableTextFiles} text file${unavailableTextFiles === 1 ? '' : 's'} could not be included in this readable preview. Inspect the original archive if it was attached.`
    : '');
  const bytes = utf8ByteLength(contents);
  return {
    bundle: new File([contents], `contents — ${safeArchiveName} (${sections.length} ${sections.length === 1 ? 'file' : 'files'}).txt`, { type: 'text/plain' }),
    unreadable,
    omitted,
    bytes,
  };
}

/** Save a binary attachment through the bridge in sequential base64 chunks
 *  and return the daemon's absolute path. Bytes are never decoded as text,
 *  so document and CAD formats survive intact. */
async function uploadBinaryFile(
  file: File,
  sessionId: string,
  isCancelled: () => boolean,
  onCleanupFailure?: (sessionId: string, uploadId: string) => void,
  onProgress?: (completedChunks: number, totalChunks: number) => void,
): Promise<{ path: string; uploadId: string; sessionId: string }> {
  const uploadId = crypto.randomUUID();
  const chunkCount = cadChunkCount(file.size);
  let savedPath = '';
  try {
    for (let index = 0; index < chunkCount; index++) {
      if (isCancelled()) throw new DOMException('Attachment processing cancelled', 'AbortError');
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
      onProgress?.(index + 1, chunkCount);
    }
    if (isCancelled()) throw new DOMException('Attachment processing cancelled', 'AbortError');
    if (!savedPath) throw new Error('The upload finished without returning a saved file path.');
  } catch (error) {
    if (error instanceof DOMException && error.name === 'AbortError') {
      // Wait for cleanup on an intentional cancel so the UI doesn't report
      // completion while a temporary binary upload still exists.
      try {
        await bridge.discardUpload(sessionId, uploadId);
      } catch {
        onCleanupFailure?.(sessionId, uploadId);
      }
    } else {
      // A failed save may have left a partial upload behind. Keep its identity
      // if cleanup also fails so the user can retry once the engine reconnects.
      void bridge.discardUpload(sessionId, uploadId).catch(() => {
        onCleanupFailure?.(sessionId, uploadId);
      });
    }
    throw error;
  }
  return { path: savedPath, uploadId, sessionId };
}

const nativeFieldSizing = typeof CSS !== 'undefined' && CSS.supports('field-sizing', 'content');

const TurnTimer = memo(function TurnTimer({ isStreaming, isAr, latestDurationMs }: { isStreaming: boolean; isAr: boolean; latestDurationMs?: number }) {
  // W-4: per-turn elapsed readout. The bridge supplies the owned turn's
  // real start timestamp and, at the terminal event, its exact duration
  // and outcome; this component only ticks the display while working.
  const [turnTiming, setTurnTiming] = useState<TurnTiming>(() => bridge.getTurnTiming());
  useEffect(() => bridge.onTurnTiming(setTurnTiming), []);
  const [timerNow, setTimerNow] = useState(() => Date.now());
  const fallbackTurnStart = useRef<number | null>(null);
  const phase = turnPhase(isStreaming, turnTiming, latestDurationMs);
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
  isStopping?: boolean;
  isLoadingChat?: boolean;
  hasWorkspace: boolean;
  desktopModeArmed?: boolean;
  latestDurationMs?: number;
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
  isStopping = false,
  isLoadingChat = false,
  hasWorkspace,
  desktopModeArmed = false,
  latestDurationMs,
  showWorkspaceBlockedNotice = true,
  activeWorkspacePath,
  onOpenWorkspace,
  onSend,
  onStop,
}: ComposerProps) {
  const { t, lang } = useTranslation();
  const isAr = lang === 'ar';
  const L = (en: string, ar: string) => (isAr ? ar : en);
  const formatCount = (value: number) => value.toLocaleString(isAr ? 'ar' : 'en');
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
  const voiceConversationActive = useRef(false);
  const voiceSubmittedText = useRef('');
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
  // Combobox highlight: the row Enter will select. Always rendered
  // (data-highlighted) so Enter never blindly picks the first match.
  const [highlightedModelIdx, setHighlightedModelIdx] = useState(0);
  const modelListboxId = useId();
  const effortHintId = useId();
  const [toolCount, setToolCount] = useState(() => bridge.getCapabilities().tools.length);

  // Autocomplete states
  const [slashMenuOpen, setSlashMenuOpen] = useState(false);
  const [fileMenuOpen, setFileMenuOpen] = useState(false);
  const [dismissedSlashDraft, setDismissedSlashDraft] = useState<{ key: string; text: string } | null>(null);
  const [dismissedFileDraft, setDismissedFileDraft] = useState<{ key: string; text: string } | null>(null);
  const [matchingFiles, setMatchingFiles] = useState<string[]>([]);
  const [selectedFileIdx, setSelectedFileIdx] = useState(0);
  const [fileLoadState, setFileLoadState] = useState<'loading' | 'ready' | 'error'>('ready');
  const [commandSelection, setCommandSelection] = useState<CommandSuggestionSelection | null>(null);
  const fileListId = useId();
  const attachmentPreviewId = useId();
  const sendBlockReasonId = useId();
  const attachmentDisabledReasonId = useId();
  const fileListRef = useRef<HTMLDivElement>(null);
  const [cursorPosition, setCursorPosition] = useState(0);

  const modelToggleRef = useRef<HTMLButtonElement>(null);
  const modelSearchInputRef = useRef<HTMLInputElement>(null);
  const modelPickerRef = useRef<HTMLDivElement>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const attachmentInput = useRef<HTMLInputElement>(null);
  const attachmentButtonRef = useRef<HTMLButtonElement>(null);
  const attachmentRemoveButtons = useRef(new Map<string, HTMLButtonElement>());
  const rootRef = useRef<HTMLDivElement>(null);
  const [dragActive, setDragActive] = useState(false);
  const dragDepth = useRef(0);
  const [attachmentsByDraft, setAttachmentsByDraft] = useState<Record<string, DraftAttachment[]>>(
    loadPromptTextAttachments,
  );
  const [uploadCleanupPending, setUploadCleanupPending] = useState<ReadonlySet<string>>(() => new Set());
  const [previewAttachmentId, setPreviewAttachmentId] = useState<string | null>(null);
  const [showFullAttachmentPreview, setShowFullAttachmentPreview] = useState(false);
  useEffect(() => setPreviewAttachmentId(null), [draftKey]);
  const [attachmentSaveFailed, setAttachmentSaveFailed] = useState(false);
  useEffect(() => {
    const stored = Object.fromEntries(Object.entries(attachmentsByDraft)
      .map(([key, files]) => [key, files.flatMap<StoredDraftAttachment>(file => {
        if ('text' in file && file.persisted) return [{ id: file.id, name: file.name, bytes: file.bytes, text: file.text, reused: file.reused, archiveSource: file.archiveSource, archiveOmitted: file.archiveOmitted }];
        if ('cadPath' in file) return [{ id: file.id, name: file.name, bytes: file.bytes, cadPath: file.cadPath, uploadId: file.uploadId, uploadSessionId: file.uploadSessionId, reused: file.reused, archiveSource: file.archiveSource }];
        if ('documentPath' in file) return [{ id: file.id, name: file.name, bytes: file.bytes, documentPath: file.documentPath, uploadId: file.uploadId, uploadSessionId: file.uploadSessionId, reused: file.reused, archiveSource: file.archiveSource, archiveOmitted: file.archiveOmitted }];
        return [];
      })] as const)
      .filter(([, files]) => files.length > 0));
    try {
      if (Object.keys(stored).length) {
        window.sessionStorage.setItem(PROMPT_TEXT_STORAGE_KEY, JSON.stringify(stored));
      } else {
        window.sessionStorage.removeItem(PROMPT_TEXT_STORAGE_KEY);
      }
      setAttachmentSaveFailed(false);
    } catch {
      // Keep editing available, but surface that attachment references may
      // not survive a webview reload so the user can copy a backup.
      setAttachmentSaveFailed(true);
    }
  }, [attachmentsByDraft]);
  const [readingDrafts, setReadingDrafts] = useState<ReadonlySet<string>>(() => new Set());
  const [attachmentProgress, setAttachmentProgress] = useState<Record<string, string>>({});
  const [attachmentNotice, setAttachmentNotice] = useState<Record<string, string>>({});
  const [pendingUploadCleanup, setPendingUploadCleanup] = useState<Record<string, PendingUpload[]>>(loadPendingUploadCleanup);
  useEffect(() => {
    try {
      if (Object.keys(pendingUploadCleanup).length) {
        window.sessionStorage.setItem(UPLOAD_CLEANUP_STORAGE_KEY, JSON.stringify(pendingUploadCleanup));
      } else {
        window.sessionStorage.removeItem(UPLOAD_CLEANUP_STORAGE_KEY);
      }
    } catch {
      // Cleanup retry remains available for the lifetime of this composer.
    }
  }, [pendingUploadCleanup]);
  const [cleanupRetryPending, setCleanupRetryPending] = useState<ReadonlySet<string>>(() => new Set());
  const attachmentReads = useRef(new Set<string>());
  const cancelledAttachmentDrafts = useRef(new Set<string>());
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
  const previewAttachment = attachments.find((file): file is Extract<DraftAttachment, { text: string }> => file.id === previewAttachmentId && 'text' in file);
  const previewIsTruncated = Boolean(previewAttachment && previewAttachment.text.length > COMPOSER_ATTACHMENT_PREVIEW_CHARS);
  const uploadCleanupInProgress = attachments.some(file => uploadCleanupPending.has(file.id));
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
  const replacementKeepRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (replacement?.key === draftKey) {
      replacementKeepRef.current?.focus({ preventScroll: true });
    }
  }, [replacement, draftKey]);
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
        if (voiceConversationActive.current && onSend(dictatedText, modelInfo.model, modelInfo.effort)) {
          speechBaseDraft.current = '';
          setText('');
          voiceSubmittedText.current = dictatedText;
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
          if (voiceConversationActive.current && !isStreaming && attachments.length === 0
            && onSend(unconsumedText, modelInfo.model, modelInfo.effort)) {
            nativeDictationConsumedText.current = fullTranscript;
            speechBaseDraft.current = '';
            voiceSubmittedText.current = unconsumedText;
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
          if (voiceConversationActive.current && !isStreaming && attachments.length === 0) {
            const phraseText = phrases.join(' ').trim();
            if (phraseText && onSend(phraseText, modelInfo.model, modelInfo.effort)) {
              speechBaseDraft.current = '';
              voiceSubmittedText.current = phraseText;
              setText('');
            }
          } else {
            const prefix = speechBaseDraft.current;
            speechBaseDraft.current = [prefix, ...phrases].filter(Boolean).join(' ');
          }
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
  useEffect(() => {
    if (!isStreaming && voiceConversationActive.current && voiceSubmittedText.current) {
      voiceSubmittedText.current = '';
      if (!speechRecognizer.current && !nativeDictationStarting.current && !nativeDictationSession.current
        && !nativeDictationStopping.current && !dictationStopping) {
        startDictation();
      }
    }
  }, [dictationStopping, isStreaming, startDictation]);

  const hasDraft = Boolean(text.trim() || attachments.length);
  // The composed prompt is materialized only at send time. Joining a
  // multi-megabyte attachment back into a string on every render — and
  // re-encoding the whole thing just to measure it — made the composer
  // lag on large pastes; the size gate below measures the parts instead.
  const buildPrompt = useCallback(() => {
    const attachmentText = attachments.flatMap(file => {
      const name = JSON.stringify(file.name);
      if ('text' in file) return [`Attachment ${name}\n${file.archiveSource ? `Extracted from archive: ${JSON.stringify(file.archiveSource)}\n` : ''}${file.text}`];
      if ('cadPath' in file) return [cadAttachmentReference(file.name, file.cadPath, file.bytes, file.archiveSource)];
      if ('documentPath' in file) return [documentAttachmentReference(file.name, file.documentPath, file.bytes, file.archiveSource, file.archiveOmitted)];
      return file.restored ? [] : [`Image attachment ${name}`];
    }).join('\n\n');
    return [text.trim(), attachmentText].filter(Boolean).join('\n\n');
  }, [text, attachments]);
  const promptBytes = useMemo(
    () =>
      composedPromptBytes(
        text,
        attachments.map(file =>
          'text' in file
            ? { name: file.name, bytes: file.bytes, kind: 'text' as const, archiveSource: file.archiveSource }
            : 'cadPath' in file
              ? { name: file.name, bytes: file.bytes, kind: 'cad' as const, path: file.cadPath, archiveSource: file.archiveSource }
              : 'documentPath' in file
                ? { name: file.name, bytes: file.bytes, kind: 'document' as const, path: file.documentPath, archiveSource: file.archiveSource, archiveOmitted: file.archiveOmitted }
              : {
                  name: file.name,
                  bytes: file.bytes,
                  kind: file.restored ? ('restored-image' as const) : ('image' as const),
                },
        ),
      ),
    [text, attachments],
  );
  const characterCount = useMemo(
    () => text.length >= CHAR_COUNT_MIN ? countCharacters(text) : 0,
    [text],
  );
  const isTooLarge = promptBytes > PROMPT_BYTE_LIMIT;
  const promptBudgetPercent = Math.min(100, Math.round((promptBytes / PROMPT_BYTE_LIMIT) * 100));
  const showPromptBudget = hasDraft && !isTooLarge && promptBudgetPercent >= 75;
  const promptLimitMessage = isAr
    ? `الحجم الإجمالي للرسالة ومرفقاتها ${formatBytes(promptBytes)}؛ الحد ${formatBytes(PROMPT_BYTE_LIMIT)}. اختصر النص أو أزل مرفقًا.`
    : `Message and attachment prompt size: ${formatBytes(promptBytes)}; limit: ${formatBytes(PROMPT_BYTE_LIMIT)}. Shorten the text or remove an attachment.`;
  const hasUnsupportedImages = !canAttachImages && attachments.some(file => 'image' in file);
  const waitingForModel = hasWorkspace && connection === 'connected' && !model.trim();
  const stopLabel = isStopping
    ? (isAr ? 'جارٍ إيقاف الوكيل…' : 'Stopping the agent…')
    : (isAr ? 'إيقاف الوكيل' : 'Stop the agent');
  const directDesktopDraft = attachments.length === 0 && (desktopModeArmed
    || directAppLaunchTarget(text) !== null
    || directAppCloseTarget(text) !== null
    || directAppSwitchTarget(text) !== null
    || directDesktopShortcut(text) !== null
    || /^(?:computer[,:]?\s+\S[\s\S]*|\/desktop(?:\s+quick)?(?:\s+(?:drive\s+)?\S[\s\S]*)?)$/i.test(text.trim()));
  const canSend = !queuePending && !uploadCleanupInProgress && (hasWorkspace || directDesktopDraft) && connection === 'connected' && !isLoadingChat
    && (directDesktopDraft || !modelPending)
    && hasDraft && !isTooLarge && !readingFiles && !hasUnsupportedImages;
  // Tell the user why the primary action is unavailable instead of leaving
  // a disabled button with only a generic tooltip.
  const sendBlockReason = queuePending
    ? (isAr ? 'جارٍ إضافة الرسالة إلى قائمة الانتظار…' : 'Adding your message to the queue…')
    : uploadCleanupInProgress
      ? (isAr ? 'انتظر حتى يكتمل تنظيف الملف…' : 'Wait for file cleanup to finish…')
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
                    ? promptLimitMessage
                    : hasUnsupportedImages
                      ? (isAr ? 'لا تدعم هذه المحادثة إرسال الصور. أزل مرفقات الصور للمتابعة.' : 'This conversation can’t send images. Remove image attachments to continue.')
                      : '';
  const showSendBlockReason = !canSend && hasDraft && !!sendBlockReason && !composerError;
  const attachmentLabel = isAr
    ? 'أرفق حتى ٦ ملفات. تُفك أرشيفات ZIP وTAR وGZIP تلقائيًا ضمن حد ١٦ ميبيبايت و١٢٨ ملفًا بعد الفك، و٢٤ ملفًا لكل أرشيف ومستويين من الأرشيفات المتداخلة؛ ملفات الأرشيف المضغوطة حتى ٦٤ ميبيبايت. عند حذف نص من المعاينة، تُعطى الأولوية لإرفاق الأرشيف الأصلي ضمن حدود الحجم وعدد الملفات. تُرفع أرشيفات 7z وRAR وBZIP2 وXZ وZstandard كما هي، وقد تحتاج إلى فكها محليًا قبل أن يتمكن الوكيل من قراءة محتواها.'
    : 'Attach up to 6 files. ZIP, TAR, GZIP, and TAR.GZ unpack within 16 MiB expanded and 128 extracted files per selection, 24 files per archive, and two nested levels; compressed archives can be up to 64 MiB. When text is omitted from a bundle, the original archive is prioritized within the file-count and upload-size limits. 7z, RAR, BZIP2, XZ, and Zstandard are uploaded intact; extract them locally if the agent needs to read their contents.';
  const attachmentButtonLabel = isAr ? 'إرفاق ملفات' : 'Attach files';
  const attachmentCountLabel = isAr
    ? `${attachments.length} من ${ATTACHMENT_LIMIT} مرفقات`
    : `${attachments.length} of ${ATTACHMENT_LIMIT} attachments`;
  const attachmentLimitHint = attachments.length >= ATTACHMENT_LIMIT
    ? (isAr ? 'بلغت الحد الأقصى. أزل مرفقًا لإضافة ملف آخر.' : 'Attachment limit reached. Remove a file to add another.')
    : '';
  const attachmentDisabledReason = !hasWorkspace
    ? (isAr ? 'افتح مجلد مشروع لإرفاق الملفات.' : 'Open a project folder before attaching files.')
    : isLoadingChat
      ? (isAr ? 'انتظر حتى تنتهي المحادثة من الفتح.' : 'Wait for the conversation to finish opening.')
      : isStreaming
        ? (isAr ? 'أوقف الرد الجاري أو انتظر حتى يكتمل لإرفاق الملفات.' : 'Wait for the response to finish before attaching files.')
        : readingFiles
          ? (isAr ? 'انتظر تجهيز المرفقات الحالية.' : 'Wait for the current attachments to finish processing.')
          : uploadCleanupInProgress || cleanupRetryPending.has(draftKey)
            ? (isAr ? 'انتظر اكتمال تنظيف الرفع المؤقت.' : 'Wait for temporary upload cleanup to finish.')
            : attachmentLimitHint;
  const attachmentAccessibleLabel = `${attachmentButtonLabel} (${attachmentCountLabel})`;
  const hasArchiveAttachment = attachments.some(file => Boolean(file.archiveSource)
    || ('documentPath' in file && [...PRESERVED_ARCHIVE_FILE_TYPES, ...ARCHIVE_FILE_TYPES].some(extension => file.name.toLowerCase().endsWith(extension))));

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
      const detail = (event as CustomEvent<{
        prompt?: string;
        focus?: boolean;
        append?: boolean;
        images?: string[];
        reusableAttachments?: SentAttachment[];
        chatId?: string | null;
        workingDir?: string;
        imageNames?: string[];
        onAccepted?: () => void;
      }>).detail;
      if (!detail || typeof detail.prompt !== 'string') return;
      if (activeDraftKey.current !== draftKey) return;
      if (Object.prototype.hasOwnProperty.call(detail, 'chatId') && detail.chatId !== chatId) return;
      if (detail.workingDir && normalizeWorkspaceKey(detail.workingDir) !== normalizeWorkspaceKey(activeWorkspacePath)) return;
      const incomingAttachmentCount = (Array.isArray(detail.images) ? detail.images.length : 0)
        + (Array.isArray(detail.reusableAttachments) ? detail.reusableAttachments.length : 0);
      if (!detail.append && incomingAttachmentCount > ATTACHMENT_LIMIT) {
        setComposerError(isAr
          ? `يحتوي الطلب على ${formatCount(incomingAttachmentCount)} مرفقات، والحد الأقصى ${formatCount(ATTACHMENT_LIMIT)}. لم تتم إضافته؛ قلّل عدد الملفات ثم أعد المحاولة.`
          : `This request contains ${formatCount(incomingAttachmentCount)} attachments; the limit is ${formatCount(ATTACHMENT_LIMIT)}. Nothing was added. Remove some files and try again.`);
        return;
      }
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
            name: detail.imageNames?.[restored.length] || `${isAr ? 'صورة' : 'Image'} ${restored.length + 1}`,
            bytes,
            image: [match[1], data],
            restored: true,
          });
        }
      }
      if (Array.isArray(detail.reusableAttachments)) {
        for (const file of detail.reusableAttachments.slice(0, ATTACHMENT_LIMIT - restored.length)) {
          if (!file || typeof file.name !== 'string' || !file.name.trim()) continue;
          const archiveSource = typeof file.archiveSource === 'string' && file.archiveSource ? file.archiveSource : undefined;
          if (file.kind === 'text' && typeof file.text === 'string') {
            restored.push({ id: crypto.randomUUID(), name: file.name, bytes: utf8ByteLength(file.text), text: file.text, persisted: true, reused: true, archiveSource });
          } else if (file.kind === 'cad' && typeof file.path === 'string' && file.path.trim() && Number.isSafeInteger(file.bytes) && file.bytes! > 0 && file.bytes! <= CAD_BYTE_LIMIT) {
            restored.push({ id: crypto.randomUUID(), name: file.name, bytes: file.bytes!, cadPath: file.path, reused: true, archiveSource });
          } else if (file.kind === 'document' && typeof file.path === 'string' && file.path.trim() && Number.isSafeInteger(file.bytes) && file.bytes! > 0 && file.bytes! <= CAD_BYTE_LIMIT) {
            restored.push({ id: crypto.randomUUID(), name: file.name, bytes: file.bytes!, documentPath: file.path, reused: true, archiveSource });
          }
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
      detail.onAccepted?.();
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
  }, [isAr, draftKey, chatId, activeWorkspacePath, loadReplacement]);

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
    const slashDismissed = dismissedSlashDraft?.key === draftKey && dismissedSlashDraft.text === text;
    const fileDismissed = dismissedFileDraft?.key === draftKey && dismissedFileDraft.text === text;

    // 1. Detect slash command at the very start of input e.g. "/goal"
    if (text.startsWith('/') && !/\s/.test(text) && !slashDismissed) {
      setSlashMenuOpen(true);
      setFileMenuOpen(false);
      return;
    } else {
      setSlashMenuOpen(false);
      if (!slashDismissed && dismissedSlashDraft) setDismissedSlashDraft(null);
    }

    // 2. Detect '@' file mention token before cursor e.g. "@src/mod"
    const start = mentionStart(text, cursorPos);
    if (start >= 0) {
      const q = text.slice(start + 1, cursorPos);
      let current = true;
      setMatchingFiles(previous => previous.length ? [] : previous);
      setFileLoadState('loading');
      setFileMenuOpen(!fileDismissed);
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
      }, 260);
      return () => { current = false; window.clearTimeout(timer); };
    } else {
      setFileMenuOpen(false);
      setMatchingFiles(previous => previous.length ? [] : previous);
      if (!fileDismissed && dismissedFileDraft) setDismissedFileDraft(null);
    }
  }, [text, activeWorkspacePath, cursorPosition, draftKey, dismissedSlashDraft, dismissedFileDraft]);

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
    if (!files.length || attachmentReads.current.has(draftKey) || cleanupRetryPending.has(draftKey)) return;
    // Archive expansion and text reads may yield while the user switches chats.
    // Bind all binary uploads to the draft's owning session before that work.
    const uploadSessionId = bridge.getActiveSessionId();
    const formatCount = (value: number) => value.toLocaleString(isAr ? 'ar' : 'en');
    cancelledAttachmentDrafts.current.delete(draftKey);
    const reportError = (message: string) => {
      if (activeDraftKey.current === draftKey) setComposerError(message);
    };
    const trackUploadCleanupFailure = (sessionId: string, uploadId: string) => {
      setPendingUploadCleanup(previous => {
        const current = previous[draftKey] ?? [];
        if (current.some(upload => upload.sessionId === sessionId && upload.uploadId === uploadId)) return previous;
        return { ...previous, [draftKey]: [...current, { sessionId, uploadId }] };
      });
    };
    attachmentReads.current.add(draftKey);
    setReadingDrafts(previous => new Set(previous).add(draftKey));
    setComposerError('');
    const setProgress = (message: string) => setAttachmentProgress(previous => ({ ...previous, [draftKey]: message }));
    const setCancelledNotice = (keptCompletedAttachments = false) => {
      setAttachmentNotice(previous => ({
        ...previous,
        [draftKey]: isAr
          ? keptCompletedAttachments
            ? 'تم إلغاء تجهيز المرفقات. احتُفظ بالمرفقات المكتملة، وحاول التطبيق تنظيف الرفع غير المكتمل.'
            : 'تم إلغاء تجهيز المرفقات قبل إضافة ملفات جديدة. احتُفظ بالمرفقات الموجودة، وحاول التطبيق تنظيف الرفع المؤقت.'
          : keptCompletedAttachments
            ? 'Attachment processing cancelled. Completed attachments were kept; temporary upload cleanup was attempted.'
            : 'Attachment processing cancelled before any new files were attached. Existing attachments were kept; temporary upload cleanup was attempted.',
      }));
    };
    const throwIfCancelled = () => {
      if (cancelledAttachmentDrafts.current.has(draftKey)) {
        throw new DOMException('Attachment processing cancelled', 'AbortError');
      }
    };
    setProgress(isAr ? `جارٍ تجهيز ${formatCount(files.length)} ملفات…` : `Preparing ${formatCount(files.length)} files…`);
    try {
      const expanded: File[] = [];
      const fallbackArchives: File[] = [];
      const persistentArchiveBundles = new WeakSet<File>();
      const archiveSources = new WeakMap<File, string>();
      const archiveRoots = new WeakMap<File, File>();
      const archiveBundleOmissions = new WeakMap<File, number>();
      // Reserve prompt space for the current draft and any plain-text files in
      // this batch. Binary attachments add only short path references later.
      const newTextAttachmentBytes = files.reduce((total, file) => {
        const name = file.name.toLowerCase();
        if (ARCHIVE_FILE_TYPES.some(extension => name.endsWith(extension))
          || ARCHIVE_UPLOAD_EXTENSIONS.some(extension => name.endsWith(`.${extension}`))) return total;
        const extension = name.slice(name.lastIndexOf('.') + 1);
        return file.type.startsWith('text/') || TEXT_EXTENSIONS.includes(extension) ? total + file.size : total;
      }, 0);
      let archiveBundleBudget = Math.max(0, PROMPT_BYTE_LIMIT - promptBytes - newTextAttachmentBytes - 8192);
      const archiveDetails: string[] = [];
      let archiveUnpackedRemaining = ARCHIVE_UNPACKED_LIMIT;
      let processedArchiveEntries = 0;
      const pendingFiles = files.map(file => ({ file, archiveDepth: 0 }));
      for (let pendingIndex = 0; pendingIndex < pendingFiles.length; pendingIndex += 1) {
        if (cancelledAttachmentDrafts.current.has(draftKey)) break;
        const { file, archiveDepth } = pendingFiles[pendingIndex];
        if (!ARCHIVE_FILE_TYPES.some(ext => file.name.toLowerCase().endsWith(ext))) { expanded.push(file); continue; }
        setProgress(isAr
          ? `جارٍ فك ضغط ${file.name}…`
          : `Unpacking ${file.name}…`);
        try {
          const extracted = await unpackArchive(file, archiveUnpackedRemaining);
          throwIfCancelled();
          if (extracted.length === 0) {
            fallbackArchives.push(file);
            archiveDetails.push(isAr
              ? `${file.name}: لا يحتوي الأرشيف على ملفات قابلة للاستخراج؛ أُرفق الأرشيف الأصلي كما هو.`
              : `${file.name}: the archive contains no extractable files; the original archive was attached intact.`);
            continue;
          }
          processedArchiveEntries += extracted.length;
          if (processedArchiveEntries > ARCHIVE_SELECTION_RECORD_LIMIT) {
            throw new Error(`Combined archive contents exceed the ${ARCHIVE_SELECTION_RECORD_LIMIT} file limit.`);
          }
          archiveUnpackedRemaining -= extracted.reduce((total, entry) => total + entry.size, 0);
          const standaloneGzip = file.name.toLowerCase().endsWith('.gz') && !file.name.toLowerCase().endsWith('.tar.gz');
          const gzipText = standaloneGzip && extracted.length === 1 && (
            TEXT_EXTENSIONS.includes(extracted[0].name.slice(extracted[0].name.lastIndexOf('.') + 1).toLowerCase()) ||
            TEXT_BASENAMES.has(extracted[0].name.split(/[\\/]/).pop()?.toLowerCase() || '')
          ) ? extracted[0] : undefined;
          if (gzipText && gzipText.size > archiveBundleBudget) {
            fallbackArchives.push(file);
            archiveDetails.push(isAr
              ? `${file.name}: لا تتسع معاينة النص للحد المتبقي من الرسالة؛ أُرفق الأرشيف الأصلي كما هو.`
              : `${file.name}: its readable text does not fit the remaining prompt budget; the original archive was attached intact.`);
            continue;
          }
          if (gzipText) archiveBundleBudget = Math.max(0, archiveBundleBudget - gzipText.size);
          const parentArchive = archiveSources.get(file);
          const archiveSource = parentArchive ? `${parentArchive} → ${file.name}` : file.name;
          const archiveRoot = archiveRoots.get(file) ?? file;
          extracted.forEach(entry => {
            archiveSources.set(entry, archiveSource);
            archiveRoots.set(entry, archiveRoot);
          });
          const archiveTextFiles: File[] = [];
          let nestedInsertionIndex = pendingIndex + 1;
          for (const entry of extracted) {
            if (ARCHIVE_FILE_TYPES.some(ext => entry.name.toLowerCase().endsWith(ext))) {
              if (archiveDepth < NESTED_ARCHIVE_DEPTH_LIMIT) {
                pendingFiles.splice(nestedInsertionIndex, 0, { file: entry, archiveDepth: archiveDepth + 1 });
                nestedInsertionIndex += 1;
              } else {
                expanded.push(entry);
                archiveDetails.push(isAr
                  ? `${entry.name}: بلغ الأرشيف حد التداخل (مستويان). أرفق هذا الأرشيف منفردًا.`
                  : `${entry.name}: nested archive depth is limited to two levels. Attach this archive separately.`);
              }
              continue;
            }
            const extension = entry.name.slice(entry.name.lastIndexOf('.') + 1).toLowerCase();
            const basename = entry.name.split(/[\\/]/).pop()?.toLowerCase() || '';
            if (TEXT_EXTENSIONS.includes(extension) || TEXT_BASENAMES.has(basename)) archiveTextFiles.push(entry);
            else expanded.push(entry);
          }
          if (archiveTextFiles.length) {
            const bundled = await bundleArchiveTextFiles(
              file.name,
              archiveTextFiles,
              archiveBundleBudget,
              () => cancelledAttachmentDrafts.current.has(draftKey),
            );
            archiveBundleBudget = Math.max(0, archiveBundleBudget - bundled.bytes);
            const unavailableTextFiles = bundled.omitted + bundled.unreadable.length;
            if (unavailableTextFiles) {
              archiveBundleOmissions.set(file, unavailableTextFiles);
              fallbackArchives.push(file);
            }
            if (bundled.bundle) {
              persistentArchiveBundles.add(bundled.bundle);
              archiveSources.set(bundled.bundle, archiveSource);
              if (unavailableTextFiles) archiveBundleOmissions.set(bundled.bundle, unavailableTextFiles);
              expanded.push(bundled.bundle);
            }
          }
        }
        catch (error) {
          if (cancelledAttachmentDrafts.current.has(draftKey)) break;
          // If local extraction is unavailable, keep the user-selected archive
          // intact so the agent can still inspect it with workspace tools.
          // planAttachments applies the normal size and six-item limits below.
          fallbackArchives.push(file);
          archiveDetails.push(`${file.name}: ${archiveErrorMessage(error, isAr)}`);
        }
      }
      // Keep originals needed to recover omitted archive text ahead of the
      // optional readable bundles when the six-attachment cap is reached.
      files = [...fallbackArchives, ...expanded];
      if (!files.length) {
        if (cancelledAttachmentDrafts.current.has(draftKey)) setCancelledNotice();
        return;
      }
      const imageBytes = attachments.reduce((bytes, file) => bytes + ('image' in file ? file.bytes : 0), 0);
      // One unsupported file never discards the rest of a dropped batch.
      let plan = planAttachments(files, { count: attachments.length, imageBytes }, {
        canAttachImages, isCad: isCadFileName, textLimit: PROMPT_BYTE_LIMIT,
        cadLimit: CAD_BYTE_LIMIT, imageTotalLimit: IMAGE_BYTE_LIMIT,
        maxAttachments: ATTACHMENT_LIMIT,
      });
      // A successfully unpacked archive can still contain files that the
      // attachment planner rejects (unsupported kinds, size, or slot count).
      // Keep its source archive intact when the same planner limits permit it.
      const recoveryArchives = new Set<File>();
      const recoveryArchiveCandidates: File[] = [];
      for (const file of plan.rejectedFiles) {
        const original = archiveRoots.get(file);
        if (original) recoveryArchives.add(original);
      }
      const newFallbackArchives = [...recoveryArchives].filter(file => !fallbackArchives.includes(file));
      if (newFallbackArchives.length) {
        fallbackArchives.push(...newFallbackArchives);
        files = [...fallbackArchives, ...expanded];
        plan = planAttachments(files, { count: attachments.length, imageBytes }, {
          canAttachImages, isCad: isCadFileName, textLimit: PROMPT_BYTE_LIMIT,
          cadLimit: CAD_BYTE_LIMIT, imageTotalLimit: IMAGE_BYTE_LIMIT,
          maxAttachments: ATTACHMENT_LIMIT,
        });
        for (const archive of recoveryArchives) {
          if (plan.accepted.some(item => item.file === archive)) {
            recoveryArchiveCandidates.push(archive);
          }
        }
      }
      const skipped: Array<{ name: string; reason: RejectionReason }> = [...plan.rejected];
      if (plan.accepted.length === 0) {
        if (cancelledAttachmentDrafts.current.has(draftKey)) setCancelledNotice();
        reportError([rejectionSummary(skipped, isAr), ...archiveDetails].filter(Boolean).join('\n'));
        return;
      }

      let finishedFiles = 0;
      if (!cancelledAttachmentDrafts.current.has(draftKey)) {
        setProgress(isAr ? `جارٍ إرفاق ${formatCount(plan.accepted.length)} ملفات…` : `Attaching ${formatCount(plan.accepted.length)} files…`);
      }
      const binaryUploadChunks = new Map<File, { completed: number; total: number }>();
      let totalBinaryChunks = 0;
      for (const accepted of plan.accepted) {
        if (accepted.kind !== 'cad' && accepted.kind !== 'document') continue;
        const total = cadChunkCount(accepted.file.size);
        totalBinaryChunks += total;
        binaryUploadChunks.set(accepted.file, { completed: 0, total });
      }
      const reportBinaryUploadProgress = (file: File, completed: number, total: number) => {
        binaryUploadChunks.set(file, { completed, total });
        const completedChunks = [...binaryUploadChunks.values()].reduce((sum, item) => sum + item.completed, 0);
        setProgress(isAr
          ? `جارٍ رفع الملفات · الجزء ${formatCount(completedChunks)} من ${formatCount(totalBinaryChunks)}`
          : `Uploading files · chunk ${formatCount(completedChunks)} of ${formatCount(totalBinaryChunks)}`);
      };
      const results = await Promise.all(plan.accepted.map(async ({ file, kind }) => {
        const details = {
          id: crypto.randomUUID(), name: file.name, bytes: file.size,
          ...(archiveSources.get(file) ? { archiveSource: archiveSources.get(file) } : {}),
          ...(archiveBundleOmissions.get(file) ? { archiveOmitted: archiveBundleOmissions.get(file) } : {}),
        };
        try {
          throwIfCancelled();
          if (kind === 'cad') {
            const uploaded = await uploadBinaryFile(
              file,
              uploadSessionId,
              () => cancelledAttachmentDrafts.current.has(draftKey),
              trackUploadCleanupFailure,
              (completed, total) => reportBinaryUploadProgress(file, completed, total),
            );
            return { ok: true as const, sourceFile: file, item: { ...details, cadPath: uploaded.path, uploadId: uploaded.uploadId, uploadSessionId: uploaded.sessionId } };
          }
          if (kind === 'document') {
            const uploaded = await uploadBinaryFile(
              file,
              uploadSessionId,
              () => cancelledAttachmentDrafts.current.has(draftKey),
              trackUploadCleanupFailure,
              (completed, total) => reportBinaryUploadProgress(file, completed, total),
            );
            return { ok: true as const, sourceFile: file, item: { ...details, documentPath: uploaded.path, uploadId: uploaded.uploadId, uploadSessionId: uploaded.sessionId } };
          }
          if (kind === 'image') {
            const image = await readImage(file);
            throwIfCancelled();
            return { ok: true as const, sourceFile: file, item: { ...details, image } };
          }
          const textData = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
          throwIfCancelled();
          if (textData.includes('\u0000')) return { ok: false as const, sourceFile: file, name: file.name, reason: 'unreadable' as const };
          return { ok: true as const, sourceFile: file, item: { ...details, text: textData, ...(persistentArchiveBundles.has(file) ? { persisted: true } : {}) } };
        } catch (error) {
          if (cancelledAttachmentDrafts.current.has(draftKey)) {
            return { ok: false as const, sourceFile: file, cancelled: true as const };
          }
          return {
            ok: false as const,
            sourceFile: file,
            name: file.name,
            reason: (kind === 'text' ? 'unreadable' : 'failed') as RejectionReason,
            detail: kind === 'cad' || kind === 'document' ? binaryUploadErrorMessage(error, isAr) : '',
          };
        } finally {
          finishedFiles += 1;
          if (!cancelledAttachmentDrafts.current.has(draftKey)) {
            setProgress(isAr
              ? `جارٍ إرفاق الملفات (${formatCount(finishedFiles)}/${formatCount(plan.accepted.length)})…`
              : `Attaching files (${formatCount(finishedFiles)}/${formatCount(plan.accepted.length)})…`);
          }
        }
      }));
      const selected: DraftAttachment[] = [];
      const successfullyProcessedFiles = new Set<File>();
      const uploadDetails: string[] = [];
      for (const result of results) {
        if ('cancelled' in result && result.cancelled) continue;
        if (result.ok) {
          selected.push(result.item);
          successfullyProcessedFiles.add(result.sourceFile);
        }
        else {
          skipped.push({ name: result.name, reason: result.reason });
          if (result.detail) uploadDetails.push(`${result.name}: ${result.detail}`);
        }
      }
      for (const archive of recoveryArchiveCandidates) {
        if (successfullyProcessedFiles.has(archive)) {
          archiveDetails.push(isAr
            ? `تعذّر إرفاق بعض الملفات المستخرجة؛ أُرفق الأرشيف الأصلي ${archive.name} كما هو.`
            : `Some extracted files could not be attached; the original archive ${archive.name} was attached intact.`);
        }
      }
      if (selected.length) setAttachments(previous => [...previous, ...selected]);
      const wasCancelled = cancelledAttachmentDrafts.current.has(draftKey);
      if (wasCancelled) setCancelledNotice(selected.length > 0);
      if (skipped.length && activeDraftKey.current === draftKey) {
        const summary = rejectionSummary(skipped, isAr);
        const details = [summary, ...archiveDetails, ...uploadDetails].filter(Boolean).join('\n');
        if (selected.length > 0) {
          setComposerError('');
          setAttachmentNotice(previous => ({ ...previous, [draftKey]: isAr
            ? `${wasCancelled ? 'قبل الإلغاء، تم إرفاق' : 'تم إرفاق'} ${formatCount(selected.length)} عناصر؛ تم تخطي ${formatCount(skipped.length)}. ${details}`
            : `${formatCount(selected.length)} items ${wasCancelled ? 'attached before cancellation' : 'attached'}; ${formatCount(skipped.length)} skipped. ${details}` }));
        } else {
          setComposerError(details);
        }
      } else if (selected.length > 0) {
        if (wasCancelled && activeDraftKey.current === draftKey) {
          setAttachmentNotice(previous => ({ ...previous, [draftKey]: isAr
            ? `تم الإلغاء بعد إرفاق ${formatCount(selected.length)} ملفات مكتملة. احتُفظ بها وبالمرفقات الموجودة؛ وحاول التطبيق تنظيف الرفع غير المكتمل.`
            : `Cancelled after ${formatCount(selected.length)} files completed. Those files and existing attachments were kept; temporary upload cleanup was attempted.` }));
        } else if (archiveDetails.length && activeDraftKey.current === draftKey) {
          setAttachmentNotice(previous => ({ ...previous, [draftKey]: isAr
            ? `تم إرفاق ${formatCount(selected.length)} ملفات. راجع تفاصيل معالجة الأرشيفات؛ يُرفق الأصل كما هو عند تعذّر الفك إذا سمحت حدود الرفع. ${archiveDetails.join(' ')}`
            : `${formatCount(selected.length)} files attached. Review the archive handling details; originals are kept intact when unpacking fails if upload limits allow. ${archiveDetails.join(' ')}` }));
        } else {
          setAttachmentNotice(previous => {
            if (!(draftKey in previous) || (pendingUploadCleanup[draftKey]?.length ?? 0) > 0) return previous;
            const next = { ...previous };
            delete next[draftKey];
            return next;
          });
        }
      }
    } finally {
      setAttachmentProgress(previous => {
        if (!(draftKey in previous)) return previous;
        const next = { ...previous };
        delete next[draftKey];
        return next;
      });
      attachmentReads.current.delete(draftKey);
      cancelledAttachmentDrafts.current.delete(draftKey);
      setReadingDrafts(previous => {
        const next = new Set(previous);
        next.delete(draftKey);
        return next;
      });
    }
  };

  const focusAfterAttachmentRemoval = useCallback((removedId: string) => {
    const index = attachments.findIndex(file => file.id === removedId);
    const nextId = attachments[index + 1]?.id ?? attachments[index - 1]?.id;
    window.requestAnimationFrame(() => {
      const nextButton = nextId ? attachmentRemoveButtons.current.get(nextId) : undefined;
      if (nextButton?.isConnected) {
        nextButton.focus({ preventScroll: true });
      } else if (attachmentButtonRef.current && !attachmentButtonRef.current.disabled) {
        attachmentButtonRef.current.focus({ preventScroll: true });
      } else {
        textareaRef.current?.focus({ preventScroll: true });
      }
    });
  }, [attachments]);

  const cancelAttachmentProcessing = (key: string) => {
    if (!attachmentReads.current.has(key)) return;
    cancelledAttachmentDrafts.current.add(key);
    setAttachmentProgress(previous => ({
      ...previous,
      [key]: isAr ? 'جارٍ إيقاف تجهيز المرفقات بعد العملية الحالية…' : 'Stopping after the current file operation…',
    }));
  };

  const retryPendingUploadCleanup = async (key: string) => {
    const pending = pendingUploadCleanup[key] ?? [];
    if (!pending.length || cleanupRetryPending.has(key) || connection !== 'connected') return;
    setCleanupRetryPending(previous => new Set(previous).add(key));
    try {
      const failed = await Promise.all(pending.map(async upload => {
        try {
          await bridge.discardUpload(upload.sessionId, upload.uploadId);
          return false;
        } catch {
          return true;
        }
      }));
      const remaining = pending.filter((_, index) => failed[index]);
      setPendingUploadCleanup(previous => {
        const next = { ...previous };
        const attempted = new Set(pending.map(upload => `${upload.sessionId}\n${upload.uploadId}`));
        const addedDuringRetry = (previous[key] ?? []).filter(
          upload => !attempted.has(`${upload.sessionId}\n${upload.uploadId}`),
        );
        const stillPending = [...remaining, ...addedDuringRetry];
        if (stillPending.length) next[key] = stillPending;
        else delete next[key];
        return next;
      });
      if (!remaining.length) {
        setAttachmentNotice(previous => ({
          ...previous,
          [key]: previous[key] || (isAr
            ? 'انتهت محاولة تنظيف الملفات المؤقتة.'
            : 'Temporary upload cleanup attempt finished.'),
        }));
      }
    } finally {
      setCleanupRetryPending(previous => {
        const next = new Set(previous);
        next.delete(key);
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
      : (uploadCleanupInProgress || cleanupRetryPending.has(draftKey))
          ? (isAr ? 'جارٍ تنظيف الملفات المؤقتة…' : 'Cleaning up temporary uploads…')
          : attachments.length >= ATTACHMENT_LIMIT
            ? (isAr ? 'بلغت الحد الأقصى للمرفقات. أزل ملفًا لإضافة ملفات أخرى.' : 'Attachment limit reached. Remove a file before adding more.')
          : readingFiles
            ? (isAr ? 'جارٍ قراءة ملفات أخرى…' : 'Still reading other files…')
            : '';
  const attachmentSlotsRemaining = Math.max(0, ATTACHMENT_LIMIT - attachments.length);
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
  }, [canSend, isStreaming, queuePending, clearingSteers, attachments, text, onStop, setText, preview, draftKey, setDrafts, buildPrompt, setAttachments, isAr]);

  const [queuedSteers, setQueuedSteers] = useState<string[]>(() => bridge.getQueuedSteers());
  useEffect(() => bridge.onQueuedSteers(setQueuedSteers), []);

  const handleKeyDown = useCallback(
    (e: KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229) return;
      if (fileMenuOpen && e.key === 'Escape') {
        e.preventDefault();
        setDismissedFileDraft({ key: draftKey, text });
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
          setDismissedSlashDraft({ key: draftKey, text });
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
        if (isStreaming) {
          handleQueueSteer();
        } else if (speechRecognizer.current || nativeDictationStarting.current || nativeDictationSession.current) {
          voiceConversationActive.current = false;
          stopDictation(true);
        } else {
          handleSend();
        }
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
      setDismissedSlashDraft,
      setDismissedFileDraft,
      promptHistory,
      attachments.length,
      readingFiles,
      draftKey,
      historyIndex,
      handleSend,
      handleQueueSteer,
      stopDictation,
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

  const modelIndexByKey = useMemo(
    () => new Map(filteredModels.map((item, index) => [item.key, index])),
    [filteredModels],
  );
  const highlightedModel = filteredModels[Math.min(highlightedModelIdx, filteredModels.length - 1)];
  // A new search re-targets Enter at the first match, visibly highlighted.
  useEffect(() => { setHighlightedModelIdx(0); }, [deferredModelSearch]);
  useEffect(() => {
    if (!modelOpen) return;
    modelPickerRef.current
      ?.querySelector('[data-model-option][data-highlighted="true"]')
      ?.scrollIntoView({ block: 'nearest' });
  }, [modelOpen, highlightedModelIdx, filteredModels]);
  const selectModel = (choice: (typeof filteredModels)[number]) => {
    if (modelControlsDisabled) return;
    void updateModelSettings(() => bridge.switchModel(choice.id, undefined, choice.route));
    setModelOpen(false);
    setModelSearch('');
    modelToggleRef.current?.focus();
  };
  const anyEffortUnsupported = !modelsLoading && supportedEfforts !== undefined
    && EFFORTS.some(e => e !== 'Auto' && !supportedEfforts.includes(e.toLowerCase()));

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
                  ? (isAr
                    ? `صور ومستندات وملفات نصية وشيفرة وCAD وأرشيفات مضغوطة · المساحة المتبقية ${formatCount(attachmentSlotsRemaining)} من ٦`
                    : `Images, documents, text, code, CAD, and compressed archives · ${formatCount(attachmentSlotsRemaining)} of 6 attachment slots left`)
                  : (isAr
                    ? `مستندات وملفات نصية وشيفرة وCAD وأرشيفات مضغوطة · المساحة المتبقية ${formatCount(attachmentSlotsRemaining)} من ٦`
                    : `Documents, text, code, CAD, and compressed archives · ${formatCount(attachmentSlotsRemaining)} of 6 attachment slots left`))}
            </span>
          </div>
        </div>,
        document.body,
      )}
      {(saveFailed || attachmentSaveFailed) && hasDraft && (
        <div className="mb-2 flex flex-wrap items-center gap-2 text-xs text-[var(--ac-warning)]">
          <span role="status" className="min-w-0 flex-1">
            {isAr
              ? 'تعذر حفظ بعض محتوى المسودة. انسخ النص ومراجع الملفات، واحفظ الصور منفصلة قبل إعادة التحميل؛ لا تتضمن النسخة النصية بيانات الصور.'
              : 'Some draft content could not be saved. Copy your text and file references, and save images separately before reloading; the text backup does not include image data.'}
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
                    ? [`Attachment ${JSON.stringify(file.name)}\n${file.archiveSource ? `Extracted from archive: ${JSON.stringify(file.archiveSource)}\n` : ''}${file.text}`]
                    : 'cadPath' in file
                      ? [cadAttachmentReference(file.name, file.cadPath, file.bytes, file.archiveSource)]
                      : 'documentPath' in file
                        ? [documentAttachmentReference(file.name, file.documentPath, file.bytes, file.archiveSource, file.archiveOmitted)]
                        : [`${isAr ? 'مرفق صورة' : 'Image attachment'} ${JSON.stringify(file.name)}\n${isAr ? 'الحجم' : 'Size'}: ${formatBytes(file.bytes)}. ${isAr ? 'لا تتضمن هذه النسخة النصية بيانات الصورة.' : 'Image data is not included in this text backup.'}`]),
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
                  ? (isAr ? 'تم نسخ النص ومراجع المرفقات' : 'Draft text and attachment references copied')
                  : (isAr ? 'تعذر نسخ المسودة' : 'Could not copy draft')}
            </span>
          )}
        </div>
      )}
      {replacement?.key === draftKey && (
        <div className="ac-composer-notice mb-2 flex flex-wrap items-center gap-2 rounded-lg border border-[var(--ac-border)] bg-[var(--ac-bg-surface)] px-3 py-2 text-xs">
          <div role="status" className="min-w-0 flex-1 basis-48">
            <strong>{isAr ? 'المسودة محفوظة' : 'Your draft is still here'}</strong>
            <div dir="auto" className="truncate text-[var(--ac-text-muted)]">
              {replacement.text.slice(0, 180) || (isAr ? 'صور' : 'Images')}
            </div>
            {attachments.length > 0 && (
              <div role="note" className="mt-1 whitespace-normal text-[var(--ac-warning)]">
                {isAr
                  ? `سيؤدي الاستبدال إلى إزالة ${formatCount(attachments.length)} من المرفقات الحالية.`
                  : `Replacing will remove ${formatCount(attachments.length)} current attachment${attachments.length === 1 ? '' : 's'}.`}
              </div>
            )}
            {replacement.files.length > 0 && (
              <div role="note" className="mt-1 break-words whitespace-normal text-[var(--ac-text-muted)]">
                {isAr
                  ? `ستتضمن المسودة الجديدة ${formatCount(replacement.files.length)} مرفقات: `
                  : `The new draft will include ${formatCount(replacement.files.length)} attachment${replacement.files.length === 1 ? '' : 's'}: `}
                {replacement.files.slice(0, 3).map(file => file.name).join(', ')}
                {replacement.files.length > 3 && (isAr ? `، و${formatCount(replacement.files.length - 3)} أخرى` : `, and ${formatCount(replacement.files.length - 3)} more`)}
              </div>
            )}
          </div>
          <button ref={replacementKeepRef} type="button" className="min-h-11 rounded-lg px-3 py-2 hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
            onClick={() => { setReplacement(null); textareaRef.current?.focus({ preventScroll: true }); }}>
            {isAr ? 'إبقاء المسودة' : 'Keep draft'}
          </button>
          <button type="button" disabled={readingFiles || queuePending}
            className="min-h-11 rounded-lg px-3 py-2 font-semibold text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] disabled:opacity-50"
            onClick={() => loadReplacement(replacement.text, replacement.files, true)}>
            {isAr ? 'استبدال المسودة' : 'Replace draft'}
          </button>
        </div>
      )}
      {historyIndex !== null && (
        <div className="ac-composer-notice mb-2 flex items-center justify-between gap-2 text-xs text-[var(--ac-text-muted)]">
          <span role="status">{isAr ? 'سجل الرسائل' : 'Prompt history'} {historyIndex + 1}/{promptHistory.length}</span>
          <button type="button" className="rounded px-2 py-1 text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)]"
            onClick={() => { setPreview(null); textareaRef.current?.focus(); }}>
            {isAr ? 'استعادة المسودة' : 'Restore draft'} <kbd>Esc</kbd>
          </button>
        </div>
      )}
      {composerError && (
        <ErrorNotice
          message={composerError}
          className="mb-2"
          onDismiss={() => {
            setComposerError('');
            textareaRef.current?.focus({ preventScroll: true });
          }}
        />
      )}
      <TurnTimer isStreaming={isStreaming} isAr={isAr} latestDurationMs={latestDurationMs} />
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
        <div className="ac-composer-toolbar flex items-center gap-2 px-3 pt-2.5 pb-1.5 flex-wrap">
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
              if (event.key === 'Tab') {
                // Focus trap: Tab cycles the panel's focusable controls
                // (search, empty-state actions) instead of closing the
                // picker by blurring out of it.
                const panel = event.currentTarget.querySelector('#composer-model-picker');
                const focusable = panel
                  ? Array.from(panel.querySelectorAll<HTMLElement>('input:not(:disabled), button:not(:disabled)'))
                  : [];
                if (!focusable.length) { event.preventDefault(); return; }
                const idx = focusable.indexOf(document.activeElement as HTMLElement);
                event.preventDefault();
                const next = idx === -1
                  ? (event.shiftKey ? focusable.length - 1 : 0)
                  : (idx + (event.shiftKey ? -1 : 1) + focusable.length) % focusable.length;
                focusable[next].focus({ preventScroll: true });
                return;
              }
              if (event.ctrlKey || event.metaKey || event.altKey) return;
              if (!filteredModels.length) return;
              if (event.key === 'Enter' && event.target instanceof HTMLInputElement) {
                event.preventDefault();
                if (highlightedModel) selectModel(highlightedModel);
                return;
              }
              let next: number;
              if (event.key === 'ArrowDown') next = (highlightedModelIdx + 1) % filteredModels.length;
              else if (event.key === 'ArrowUp') next = highlightedModelIdx <= 0 ? filteredModels.length - 1 : highlightedModelIdx - 1;
              else if (event.key === 'Home') next = 0;
              else if (event.key === 'End') next = filteredModels.length - 1;
              else return;
              event.preventDefault();
              setHighlightedModelIdx(next);
            }}
          >
            <button
              ref={modelToggleRef}
              onClick={() => {
                if (!modelOpen) {
                  const currentIdx = filteredModels.findIndex(item => item.id === model);
                  setHighlightedModelIdx(currentIdx >= 0 ? currentIdx : 0);
                }
                setModelOpen(v => !v);
              }}
              aria-expanded={modelOpen}
              aria-controls={modelOpen ? modelListboxId : undefined}
              aria-haspopup="listbox"
              aria-busy={modelsLoading || undefined}
              className="ac-model-trigger flex items-center gap-1.5 cursor-pointer"
            >
              <span className="max-w-[180px] truncate">
                {connection === 'connected' && selectedModel ? selectedModel.name : modelStatus}
              </span>
              {modelsLoading && (
                <Loader2 size={12} className="ac-spinner shrink-0" style={{ color: 'var(--ac-text-dim)' }} aria-hidden="true" />
              )}
              {selectedModel?.provider && !selectedModel.name.toLowerCase().includes(selectedModel.provider.toLowerCase()) && (
                <span className="hidden sm:inline text-[11px] font-normal" style={{ color: 'var(--ac-text-dim)' }}>
                  {selectedModel.provider}
                </span>
              )}
              {modelOpen ? <ChevronUp size={12} aria-hidden="true" /> : <ChevronDown size={12} aria-hidden="true" />}
            </button>
            {(modelsLoading || modelList.length === 0) && (
              <span role="status" aria-live="polite" className="sr-only">{modelStatus}</span>
            )}

            {modelOpen && (
              <div
                id="composer-model-picker"
                className="ac-menu-panel ac-model-menu absolute bottom-full mb-1.5 start-0 w-[min(21rem,calc(100vw-3rem))] z-50 overflow-hidden slide-down"
              >
                <div className="ac-model-search flex items-center gap-2 px-3">
                  <Search size={14} aria-hidden="true" style={{ color: 'var(--ac-text-dim)' }} />
                  <input
                    ref={modelSearchInputRef}
                    autoFocus
                    type="text"
                    role="combobox"
                    aria-expanded="true"
                    aria-controls={modelListboxId}
                    aria-autocomplete="list"
                    aria-activedescendant={highlightedModel ? `${modelListboxId}-opt-${modelIndexByKey.get(highlightedModel.key)}` : undefined}
                    value={modelSearch}
                    onChange={e => setModelSearch(e.target.value)}
                    aria-label={t('modelSearch')}
                    placeholder={t('modelSearch')}
                    className="flex-1 bg-transparent text-sm outline-none"
                    style={{ color: 'var(--ac-text)' }}
                  />
                </div>
                <div
                  id={modelListboxId}
                  role="listbox"
                  aria-label={t('modelPickerLabel')}
                  className="max-h-[min(18rem,40dvh)] overflow-y-auto p-1"
                >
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
                        : t('modelNoMatch')}
                      {modelList.length > 0 && (
                        <span className="mt-1 block">{t('emptyNextStep')}</span>
                      )}
                      {modelList.length === 0 && connection === 'connected' && (
                        <button type="button" onClick={() => {
                          setModelOpen(false);
                          openSettingsSection('providers');
                        }} className="mx-auto mt-2 block rounded-md px-2 py-1 text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-focus)]">
                          {modelInfo.catalogAvailable
                            ? (isAr ? 'فتح إعدادات المزوّدين' : 'Open provider settings')
                            : (isAr ? 'تحقق من إعدادات المزوّدين' : 'Check provider settings')}
                        </button>
                      )}
                      {modelList.length > 0 && (
                        <button type="button" onClick={() => {
                          setModelSearch('');
                          modelSearchInputRef.current?.focus();
                        }} className="mx-auto mt-2 block rounded-md px-2 py-1 font-medium text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                          {t('modelClearSearch')}
                        </button>
                      )}
                    </div>
                  ) : (
                    modelGroups.groups.map(([provider, items]) => (
                        <div key={provider || 'models'} role="group" aria-label={provider || undefined}>
                          {modelGroups.showHeaders && provider && <div className="ac-model-group">{provider}</div>}
                          {items.map(m => {
                            const current = m.id === model;
                            const optionIdx = modelIndexByKey.get(m.key) ?? -1;
                            const highlighted = highlightedModel?.key === m.key;
                            return (
                              <div
                                key={m.key}
                                id={`${modelListboxId}-opt-${optionIdx}`}
                                role="option"
                                data-model-option
                                data-highlighted={highlighted || undefined}
                                aria-selected={current}
                                aria-current={current || undefined}
                                aria-disabled={modelControlsDisabled || undefined}
                                title={highlighted ? t('modelEnterTarget') : undefined}
                                onMouseEnter={() => setHighlightedModelIdx(optionIdx)}
                                onClick={() => selectModel(m)}
                                className="ac-model-option w-full text-start cursor-pointer flex items-center justify-between gap-2"
                              >
                                <span className="truncate">{m.label}</span>
                                {current && <Check size={14} aria-hidden="true" className="shrink-0" />}
                                {!modelGroups.showHeaders && m.provider && !current && (
                                  <span className="shrink-0 text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>{m.provider}</span>
                                )}
                              </div>
                            );
                          })}
                        </div>
                    ))
                  )}
                </div>
                <div className="ac-model-picker-hint">{t('modelPickerHint')}</div>
              </div>
            )}
          </div>

          <div
            role="group"
            aria-label={t('effortLabel')}
            aria-busy={modelsLoading || undefined}
            aria-describedby={anyEffortUnsupported ? effortHintId : undefined}
            className="ac-effort flex items-center gap-0.5"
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
              // Unsupported levels stay focusable with aria-disabled (not
              // the disabled attribute) so keyboard/touch/SR users can reach
              // them and hear why via the visible hint below the toolbar.
              const unavailable = unsupported || (modelHasNoEffort && e !== 'Auto');
              return (
                <button
                  key={e}
                  type="button"
                  disabled={modelControlsDisabled}
                  aria-disabled={unavailable || undefined}
                  aria-describedby={unavailable ? effortHintId : undefined}
                  aria-pressed={isSelected}
                  onClick={() => {
                    if (unavailable) return;
                    void updateModelSettings(() => bridge.switchEffort(e.toLowerCase()));
                  }}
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
        </div>

        {anyEffortUnsupported && (
          <p id={effortHintId} className="ac-effort-hint px-3.5 pb-1.5">
            {modelHasNoEffort ? t('effortNoneHint') : t('effortUnsupportedHint')}
          </p>
        )}

        {queuedSteers.length > 0 && (
          <div
            role="group"
            aria-label={isAr ? `${queuedSteers.length} رسائل في الانتظار` : `${queuedSteers.length} queued messages`}
            className="ac-queued-steers flex flex-wrap items-center gap-2 px-3.5 pb-2"
          >
            <span
              className="text-[11px] font-semibold uppercase tracking-wide"
              style={{ color: 'var(--ac-gold)' }}
            >
              {isAr ? `في الانتظار · ${queuedSteers.length}` : `Queued · ${queuedSteers.length}`}
            </span>
            {queuedSteers.map((steer, index) => (
              <span
                key={`${index}-${steer.slice(0, 24)}`}
                title={steer}
                className="inline-flex max-w-56 min-w-0 items-center gap-1.5 truncate rounded-lg border border-[var(--ac-border)] bg-[var(--ac-control)] px-2 py-1 text-xs text-[var(--ac-text)]"
              >
                <span aria-hidden="true" className="shrink-0 font-mono text-[10px] text-[var(--ac-text-dim)]">{index + 1}.</span>
                <span className="min-w-0 truncate" dir="auto">{steer}</span>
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
              className="min-h-11 min-w-11 rounded-md px-2 py-1 text-[11px] font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] disabled:cursor-wait disabled:opacity-50"
            >
              {clearingSteers ? (isAr ? 'جارٍ المسح…' : 'Clearing…') : (isAr ? 'مسح الكل' : 'Clear all')}
            </button>
          </div>
        )}

        {attachments.length > 0 && (
          <ul aria-label={isAr ? `المرفقات (${attachments.length} من ${ATTACHMENT_LIMIT})` : `Attachments (${attachments.length} of ${ATTACHMENT_LIMIT})`} className="flex flex-wrap gap-2 px-3.5 pb-2">
            {attachments.map(file => {
              const isImage = 'image' in file;
              const archiveFileCount = 'text' in file ? ARCHIVE_BUNDLE_FILE_COUNT.exec(file.name)?.[1] : undefined;
              const localizedArchiveFileCount = archiveFileCount ? Number(archiveFileCount).toLocaleString(isAr ? 'ar' : 'en') : undefined;
              const localizedOmittedCount = 'archiveOmitted' in file && file.archiveOmitted
                ? file.archiveOmitted.toLocaleString(isAr ? 'ar' : 'en') : undefined;
              const extension = /\.(tar\.(?:gz|bz2|xz|zst))$/i.exec(file.name)?.[1].toUpperCase()
                ?? file.name.split(/[\\/]/).pop()?.split('.').pop()?.toUpperCase();
              const preservedArchive = ARCHIVE_UPLOAD_EXTENSIONS.some(archiveExtension => file.name.toLowerCase().endsWith(`.${archiveExtension}`));
              const KindIcon = 'cadPath' in file ? Box : preservedArchive || archiveFileCount ? Archive : 'documentPath' in file ? FileDown : isImage ? Paperclip : FileText;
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
                    <span className="block max-w-48 whitespace-normal break-words text-xs font-medium leading-snug text-[var(--ac-text)]" title={file.name}>{file.name}</span>
                    <span className="block text-[10px] text-[var(--ac-text-dim)]">
                      {isImage ? (isAr ? 'صورة' : 'Image') : 'cadPath' in file ? 'CAD' : 'documentPath' in file
                        ? `${preservedArchive ? (isAr ? 'أرشيف' : 'Archive') : (isAr ? 'مستند' : 'Document')}${extension ? ` · ${extension}` : ''}` : archiveFileCount
                        ? (isAr
                          ? `أرشيف · ${localizedArchiveFileCount} ${archiveFileCount === '1' ? 'ملف' : 'ملفات'}`
                          : `Archive · ${localizedArchiveFileCount} ${archiveFileCount === '1' ? 'file' : 'files'}`)
                        : (isAr ? 'نص' : 'Text')}
                      {' · '}
                      {formatBytes(file.bytes)}
                    </span>
                    {file.archiveSource && (
                      <span className="block max-w-48 whitespace-normal break-words text-[10px] leading-snug text-[var(--ac-info)]" title={isAr ? `مستخرج من ${file.archiveSource}` : `Extracted from ${file.archiveSource}`}>
                        {isAr ? `من ${file.archiveSource}` : `From ${file.archiveSource}`}
                      </span>
                    )}
                    {'archiveOmitted' in file && file.archiveOmitted ? (
                      <span className="block max-w-48 whitespace-normal break-words text-[10px] leading-snug text-[var(--ac-warning)]" title={'documentPath' in file
                        ? isAr ? `تم إرفاق الأرشيف الأصلي؛ لم تُضمّن ${localizedOmittedCount} ملفات في معاينة النص` : `The original archive is attached; ${localizedOmittedCount} text files could not be included in the readable bundle`
                        : isAr ? `لم تُضمّن ${localizedOmittedCount} ملفات من الأرشيف في معاينة النص` : `${localizedOmittedCount} archive text files could not be included in the readable bundle`}>
                        {'documentPath' in file
                          ? isAr ? `الأرشيف الأصلي مرفق · ${localizedOmittedCount} ملفات غير مضمّنة` : `Original archive attached · ${localizedOmittedCount} file${file.archiveOmitted === 1 ? '' : 's'} not bundled`
                          : isAr ? `${localizedOmittedCount} ملفات غير مضمّنة من الأرشيف` : `${localizedOmittedCount} archive file${file.archiveOmitted === 1 ? '' : 's'} not bundled`}
                      </span>
                    ) : null}
                    {file.reused && (
                      <span className="block text-[10px] leading-snug text-[var(--ac-text-dim)]" title={isAr ? 'يُعاد استخدام الملف من رسالة سابقة؛ لا تُنشأ نسخة جديدة' : 'Reusing the file from a sent message; no new copy is uploaded'}>
                        {isAr ? 'من رسالة مرسلة سابقًا' : 'Reused from sent message'}
                      </span>
                    )}
                  </span>
                  {'cadPath' in file || 'documentPath' in file ? (
                    <button
                      type="button"
                      aria-label={isAr ? `فتح ${file.name}` : `Open ${file.name}`}
                      title={isAr ? 'فتح الملف بالتطبيق الافتراضي' : 'Open with the default app'}
                      onClick={() => void bridge.openPath('cadPath' in file ? file.cadPath : file.documentPath)
                        .catch(error => setComposerError(errorMessage(error, isAr ? 'تعذر فتح الملف.' : 'Could not open the file.')))}
                      className="inline-flex min-h-11 min-w-11 shrink-0 items-center justify-center rounded-md text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                    >
                      <ExternalLink size={14} aria-hidden="true" />
                    </button>
                  ) : null}
                  {'text' in file && (
                    <button
                      type="button"
                      aria-expanded={previewAttachmentId === file.id}
                      aria-controls={previewAttachmentId === file.id ? attachmentPreviewId : undefined}
                      aria-label={previewAttachmentId === file.id
                        ? (isAr ? `إخفاء معاينة ${file.name}` : `Hide preview of ${file.name}`)
                        : (isAr ? `معاينة ${file.name}` : `Preview ${file.name}`)}
                      title={previewAttachmentId === file.id
                        ? (isAr ? 'إخفاء المعاينة' : 'Hide preview')
                        : (isAr ? 'معاينة النص قبل الإرسال' : 'Preview text before sending')}
                      onClick={() => {
                        setShowFullAttachmentPreview(false);
                        setPreviewAttachmentId(previous => previous === file.id ? null : file.id);
                      }}
                      className="inline-flex min-h-11 min-w-11 shrink-0 items-center justify-center rounded-md text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]"
                    >
                      {previewAttachmentId === file.id
                        ? <EyeOff size={14} aria-hidden="true" />
                        : <Eye size={14} aria-hidden="true" />}
                    </button>
                  )}
                  <button
                    type="button"
                    aria-label={isAr ? `إزالة ${file.name}` : `Remove ${file.name}`}
                    title={uploadCleanupPending.has(file.id)
                      ? (isAr ? 'جارٍ تنظيف الملف…' : 'Cleaning up file…')
                      : (isAr ? 'إزالة' : 'Remove')}
                    aria-busy={uploadCleanupPending.has(file.id) || undefined}
                    disabled={uploadCleanupPending.has(file.id)}
                    onClick={() => {
                      if (('cadPath' in file || 'documentPath' in file) && file.uploadId && file.uploadSessionId) {
                        setComposerError('');
                        setUploadCleanupPending(previous => new Set(previous).add(file.id));
                        void bridge.discardUpload(file.uploadSessionId, file.uploadId)
                          .then(() => {
                            setAttachments(previous => previous.filter(item => item.id !== file.id));
                            focusAfterAttachmentRemoval(file.id);
                          })
                          .catch(error => {
                            if (activeDraftKey.current === draftKey) {
                              setComposerError(errorMessage(error, isAr ? 'تعذر تنظيف الملف المرفوع. حاول الإزالة مجددًا.' : 'Could not clean up the uploaded file. Try removing it again.'));
                            }
                          })
                          .finally(() => setUploadCleanupPending(previous => {
                            const next = new Set(previous);
                            next.delete(file.id);
                            return next;
                          }));
                        return;
                      }
                      setAttachments(previous => previous.filter(item => item.id !== file.id));
                      focusAfterAttachmentRemoval(file.id);
                    }}
                    ref={element => {
                      if (element) attachmentRemoveButtons.current.set(file.id, element);
                      else attachmentRemoveButtons.current.delete(file.id);
                    }}
                    className="inline-flex min-h-11 min-w-11 shrink-0 items-center justify-center rounded-md text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-danger)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)] disabled:cursor-wait disabled:opacity-50"
                  >
                    <X size={13} aria-hidden="true" />
                  </button>
                </li>
              );
            })}
            {attachments.length >= ATTACHMENT_LIMIT && (
              <li role="status" className="ac-attachment-limit-hint self-center px-2 text-[11px] leading-snug text-[var(--ac-warning)]">
                {isAr ? 'بلغت الحد الأقصى. أزل مرفقًا لإضافة ملف آخر.' : 'Attachment limit reached. Remove a file to attach another.'}
              </li>
            )}
          </ul>
        )}
        {previewAttachment && 'text' in previewAttachment && (
          <section id={attachmentPreviewId} aria-label={isAr
            ? `معاينة ${previewAttachment.name}${previewAttachment.archiveSource ? ` من ${previewAttachment.archiveSource}` : ''}`
            : `Preview of ${previewAttachment.name}${previewAttachment.archiveSource ? ` from ${previewAttachment.archiveSource}` : ''}`}
            className="mx-3.5 mb-2 min-w-0 overflow-hidden rounded-lg border"
            style={{ borderColor: 'var(--ac-border)', background: 'var(--ac-bg-code)' }}>
            <div className="flex min-w-0 items-center justify-between gap-2 border-b px-3 py-2 text-xs"
              style={{ borderColor: 'var(--ac-border-subtle)', color: 'var(--ac-text-muted)' }}>
              <span className="flex min-w-0 max-w-[55%] flex-col">
                <span className="truncate font-medium" title={previewAttachment.name} dir="auto">{previewAttachment.name}</span>
                {previewAttachment.archiveSource && (
                  <span className="whitespace-normal break-words text-[10px] leading-snug" title={isAr ? `مستخرج من ${previewAttachment.archiveSource}` : `Extracted from ${previewAttachment.archiveSource}`} dir="auto">
                    {isAr ? `من ${previewAttachment.archiveSource}` : `From ${previewAttachment.archiveSource}`}
                  </span>
                )}
              </span>
              <span className="max-w-[42%] shrink-0 text-end text-[10px] leading-snug">
                {previewAttachment.archiveOmitted
                  ? isAr ? `${previewAttachment.archiveOmitted.toLocaleString('ar')} ملفات من الأرشيف غير ظاهرة في هذه المعاينة` : `${previewAttachment.archiveOmitted.toLocaleString('en')} archive files are not shown in this preview`
                  : previewIsTruncated
                  ? showFullAttachmentPreview
                    ? isAr ? 'تُعرض المعاينة كاملة · سيُرسل الملف كاملًا' : 'Full preview shown · full file will be sent'
                    : isAr ? 'المعاينة مختصرة · سيُرسل الملف كاملًا' : 'Preview shortened · full file will be sent'
                  : isAr ? 'سيُرسل الملف كاملًا' : 'Full file will be sent'}
              </span>
            </div>
            <pre dir="auto" tabIndex={0} aria-label={isAr ? 'محتوى معاينة الملف' : 'Attachment preview content'}
              className={`${showFullAttachmentPreview ? 'max-h-[60vh]' : 'max-h-48'} overflow-auto whitespace-pre-wrap p-3 font-mono text-[11px] leading-relaxed`}
              style={{ color: 'var(--ac-text)', fontFamily: 'var(--ac-font-code)' }}>
              {showFullAttachmentPreview ? previewAttachment.text : previewAttachment.text.slice(0, COMPOSER_ATTACHMENT_PREVIEW_CHARS)}
              {previewIsTruncated && !showFullAttachmentPreview ? '\n\n…' : ''}
            </pre>
            {previewIsTruncated && (
              <button type="button" aria-controls={attachmentPreviewId} aria-expanded={showFullAttachmentPreview}
                onClick={() => setShowFullAttachmentPreview(value => !value)}
                className="ms-2 mb-1 inline-flex min-h-11 items-center gap-1 rounded-md px-3 text-xs font-medium text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-gold)]">
                {showFullAttachmentPreview ? <ChevronUp size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
                {showFullAttachmentPreview ? isAr ? 'عرض المعاينة المختصرة' : 'Show preview only' : isAr ? 'عرض الملف كاملًا' : 'Show full attachment'}
              </button>
            )}
          </section>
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
            aria-describedby={sendBlockReason ? sendBlockReasonId : undefined}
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
            accept={[TEXT_FILE_TYPES, CAD_FILE_TYPES, DOCUMENT_FILE_TYPES.join(','), ARCHIVE_FILE_TYPES.join(','), PRESERVED_ARCHIVE_FILE_TYPES.join(','), ...(canAttachImages ? IMAGE_FILE_TYPES : [])].join(',')}
            onChange={event => {
              const files = Array.from(event.currentTarget.files ?? []);
              event.currentTarget.value = '';
              void addAttachments(files);
            }}
          />
          {attachmentDisabledReason && (
            <span id={attachmentDisabledReasonId} className="sr-only">
              {attachmentDisabledReason}
            </span>
          )}
          <button
            ref={attachmentButtonRef}
            type="button"
            aria-label={attachmentAccessibleLabel}
            aria-describedby={[
              attachmentDisabledReason ? attachmentDisabledReasonId : undefined,
            ].filter(Boolean).join(' ') || undefined}
            title={attachmentDisabledReason || attachmentLabel}
            disabled={!hasWorkspace || isLoadingChat || isStreaming || readingFiles || uploadCleanupInProgress || cleanupRetryPending.has(draftKey) || attachments.length >= ATTACHMENT_LIMIT}
            onClick={() => attachmentInput.current?.click()}
            className="flex min-h-11 shrink-0 items-center gap-1.5 rounded-lg px-3 py-2 text-xs font-medium text-[var(--ac-text-muted)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] disabled:opacity-45"
          >
            <Paperclip size={16} aria-hidden="true" />
            <span>{attachmentButtonLabel}</span>
            <span aria-hidden="true" className="tabular-nums text-[10px] text-[var(--ac-text-dim)]">
              {attachments.length}/{ATTACHMENT_LIMIT}
            </span>
          </button>
          <span hidden={hasArchiveAttachment} aria-hidden="true" className="ac-attachment-format-hint basis-full px-1 text-[10px] leading-tight text-[var(--ac-text-dim)]">
            {isAr ? 'تُفك ZIP/TAR/GZIP محليًا · يُرفق الأصل عند تعذّر الفك ضمن حدود الرفع · تُعطى الأولوية للأصل عند حذف نص المعاينة · قد تحتاج 7z/RAR/BZIP2/XZ/Zstandard إلى فك محلي' : 'ZIP/TAR/GZIP unpack locally · originals kept intact on failure within upload limits · prioritized if preview text is omitted · 7z/RAR/BZIP2/XZ/Zstandard may need local extraction'}
          </span>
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
              if (dictating || dictationStarting) {
                voiceConversationActive.current = false;
                stopDictation(true);
              } else if (!dictationStopping) {
                voiceConversationActive.current = true;
                startDictation();
              }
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
            <div className="flex min-w-0 items-center gap-2" data-attachment-processing>
              <span role="status" aria-live="polite" className="min-w-0 flex-1 break-words text-xs text-[var(--ac-text-muted)]">
                {attachmentProgress[draftKey] || (isAr ? 'جارٍ تجهيز المرفقات…' : 'Preparing attachments…')}
              </span>
              <span
                role="progressbar"
                aria-label={isAr ? 'تقدم تجهيز المرفقات' : 'Attachment processing progress'}
                aria-valuetext={attachmentProgress[draftKey] || (isAr ? 'جارٍ تجهيز المرفقات' : 'Preparing attachments')}
                className="ac-attachment-progress"
              >
                <span aria-hidden="true" />
              </span>
              <button
                type="button"
                onClick={() => cancelAttachmentProcessing(draftKey)}
                disabled={cancelledAttachmentDrafts.current.has(draftKey)}
                className="min-h-11 shrink-0 rounded-md px-2 text-xs font-semibold text-[var(--ac-danger)] hover:bg-[var(--ac-danger-bg)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-focus)] disabled:cursor-wait disabled:opacity-60"
              >
                {cancelledAttachmentDrafts.current.has(draftKey)
                  ? (isAr ? 'جارٍ الإلغاء…' : 'Cancelling…')
                  : (isAr ? 'إلغاء' : 'Cancel')}
              </button>
            </div>
          )}
          {!readingFiles && (attachmentNotice[draftKey] || pendingUploadCleanup[draftKey]?.length) && (
            <div className="flex min-w-0 flex-wrap items-center gap-1.5">
              {attachmentNotice[draftKey] && (
                <span role="status" aria-live="polite" className="min-w-0 flex-1 break-words text-xs text-[var(--ac-text-muted)]">
                  {attachmentNotice[draftKey]}
                </span>
              )}
              {(pendingUploadCleanup[draftKey]?.length ?? 0) > 0 && (
                <span role="alert" className="min-w-0 break-words text-xs text-[var(--ac-danger)]">
                  {isAr ? 'تعذّر تنظيف رفع مؤقت. أعد المحاولة.' : 'Temporary upload cleanup failed. Retry it.'}
                </span>
              )}
              {(pendingUploadCleanup[draftKey]?.length ?? 0) > 0 && connection !== 'connected' && (
                <span role="status" className="min-w-0 break-words text-xs text-[var(--ac-text-muted)]">
                  {isAr
                    ? 'أعد الاتصال بالمحرك قبل إعادة محاولة التنظيف.'
                    : 'Reconnect the engine before retrying cleanup.'}
                </span>
              )}
              {(pendingUploadCleanup[draftKey]?.length ?? 0) > 0 && (
                <button
                  type="button"
                  onClick={() => { void retryPendingUploadCleanup(draftKey); }}
                  disabled={connection !== 'connected' || cleanupRetryPending.has(draftKey)}
                  aria-busy={cleanupRetryPending.has(draftKey)}
                  className="inline-flex min-h-11 shrink-0 items-center gap-1 rounded-md px-2 text-xs font-semibold text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-focus)] disabled:cursor-wait disabled:opacity-60"
                >
                  {cleanupRetryPending.has(draftKey) && <Loader2 size={12} aria-hidden="true" className="ac-spinner" />}
                  {isAr ? 'إعادة تنظيف الرفع' : 'Retry cleanup'}
                </button>
              )}
              {!pendingUploadCleanup[draftKey]?.length && (
                <button
                  type="button"
                  aria-label={isAr ? 'إغلاق إشعار المرفقات' : 'Dismiss attachment notice'}
                  title={isAr ? 'إغلاق' : 'Dismiss'}
                  onClick={() => {
                    setAttachmentNotice(previous => {
                      if (!(draftKey in previous)) return previous;
                      const next = { ...previous };
                      delete next[draftKey];
                      return next;
                    });
                    window.requestAnimationFrame(() => {
                      if (attachmentButtonRef.current && !attachmentButtonRef.current.disabled) {
                        attachmentButtonRef.current.focus({ preventScroll: true });
                      } else textareaRef.current?.focus({ preventScroll: true });
                    });
                  }}
                  className="grid size-11 shrink-0 place-items-center rounded-md text-[var(--ac-text-dim)] hover:bg-[var(--ac-control-hover)] hover:text-[var(--ac-text)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-focus)]"
                >
                  <X size={13} aria-hidden="true" />
                </button>
              )}
            </div>
          )}
          {dictating && (
            <span role="status" aria-live="polite" className="text-xs text-[var(--ac-danger)]">
              {speechInterim
                ? (isAr
                  ? `مسودة: ${speechInterim} · تتم معالجة الصوت وفق خدمة التعرف المستخدمة`
                  : `Draft: ${speechInterim} · audio processing depends on the recognition service`)
                : (isAr
                  ? 'الإملاء الصوتي يعمل — اضغط زر الميكروفون للإيقاف. تتم معالجة الصوت وفق خدمة التعرف المستخدمة.'
                  : 'Voice dictation is listening — click the microphone button to stop. Audio processing depends on the recognition service.')}
            </span>
          )}
          <span className="w-full text-xs leading-relaxed sm:w-auto" style={{ color: 'var(--ac-text-dim)' }}>
            {isLoadingChat
              ? (isAr ? 'جاري فتح المحادثة…' : 'Opening conversation…')
              : connection !== 'connected'
              ? (isAr ? 'يمكنك متابعة كتابة المسودة أثناء إعادة الاتصال.' : 'You can keep writing while the engine reconnects.')
              : isStreaming
              ? hasDraft
                ? (isAr ? 'Enter يوجّه رسالة إلى الدور الجاري' : 'Enter queues a steering message for the running turn')
                : (isAr ? 'الوكيل يعمل — اكتب لتوجيهه' : 'Agent is working — type to steer it')
              : activeWorkspacePath
              ? `${isAr ? 'Enter للإرسال · Shift+Enter لسطر جديد' : 'Enter to send · Shift+Enter for a new line'} · ${t('composerHints')}`
              : (isAr ? 'يلزم فتح مجلد مشروع قبل الإرسال' : 'A project folder must be open to send')}
          </span>

          {characterCount >= CHAR_COUNT_MIN && (
            <span className="ms-auto tabular-nums text-[11px]" style={{ color: 'var(--ac-text-dim)' }}>
              {characterCount.toLocaleString()} {isAr ? 'حرف' : 'characters'}
            </span>
          )}

          {showPromptBudget && (
            <div className="flex min-w-0 items-center gap-2 text-[11px] tabular-nums" style={{ color: 'var(--ac-text-dim)' }}>
              <span>{isAr ? `استخدمت ${formatBytes(promptBytes)} من ${formatBytes(PROMPT_BYTE_LIMIT)}` : `${formatBytes(promptBytes)} of ${formatBytes(PROMPT_BYTE_LIMIT)} used`}</span>
              <div
                role="progressbar"
                aria-label={isAr ? 'استخدام حد حجم الرسالة' : 'Prompt size limit used'}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={promptBudgetPercent}
                className="h-1.5 w-14 overflow-hidden rounded-full bg-[var(--ac-control)]"
              >
                <div className="h-full rounded-full bg-[var(--ac-gold)]" style={{ width: `${promptBudgetPercent}%` }} />
              </div>
            </div>
          )}

          {showSendBlockReason ? (
            <>
              <span id={sendBlockReasonId} role="status" className={cn('min-w-0 text-xs text-[var(--ac-text-dim)]', (isTooLarge || hasUnsupportedImages) && 'text-[var(--ac-danger)]')} title={sendBlockReason}>
                {sendBlockReason}
              </span>
              {hasUnsupportedImages && (
                <button
                  type="button"
                  className="min-h-11 shrink-0 rounded-md px-2 text-xs font-semibold text-[var(--ac-gold)] hover:bg-[var(--ac-control-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--ac-focus)]"
                  onClick={() => {
                    const lastImage = [...attachments].reverse().find(file => 'image' in file);
                    if (!lastImage) return;
                    setAttachments(previous => previous.filter(file => !('image' in file)));
                    focusAfterAttachmentRemoval(lastImage.id);
                  }}
                >
                  {isAr ? 'إزالة الصور' : 'Remove images'}
                </button>
              )}
            </>
          ) : sendBlockReason ? (
            <span id={sendBlockReasonId} className="sr-only">{sendBlockReason}</span>
          ) : null}

          <div className={cn('flex items-center', characterCount < CHAR_COUNT_MIN && 'ms-auto')}>
            {composerPrimaryAction(isStreaming, hasDraft) === 'stop' ? (
              <button
                type="button"
                onClick={onStop}
                disabled={isStopping}
                aria-busy={isStopping || undefined}
                title={stopLabel}
                aria-label={stopLabel}
                className="flex min-h-11 items-center gap-1.5 px-4 py-2 rounded-xl text-xs font-bold transition-all shadow-md active:scale-95 cursor-pointer hover:brightness-110 disabled:cursor-not-allowed disabled:opacity-70"
                style={{
                  background: 'var(--ac-danger-solid)',
                  color: 'var(--ac-on-danger)',
                  boxShadow: '0 4px 14px color-mix(in srgb, var(--ac-danger-solid) 35%, transparent)',
                }}
              >
                {isStopping ? <Loader2 size={12} className="ac-spinner" aria-hidden="true" /> : <Square size={12} fill="currentColor" />}
                <span>{isStopping ? (isAr ? 'جارٍ الإيقاف…' : 'Stopping…') : t('stop')}</span>
              </button>
            ) : composerPrimaryAction(isStreaming, hasDraft) === 'queue' ? (
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={onStop}
                  disabled={isStopping}
                  aria-busy={isStopping || undefined}
                  title={stopLabel}
                  aria-label={stopLabel}
                  className="flex min-h-11 items-center gap-1.5 px-3 py-2 rounded-xl text-xs font-bold transition-all active:scale-95 cursor-pointer hover:brightness-110 disabled:cursor-not-allowed disabled:opacity-70"
                  style={{
                    background: 'var(--ac-bg-elevated)',
                    color: 'var(--ac-danger)',
                    border: '1px solid var(--ac-border)',
                  }}
                >
                  {isStopping ? <Loader2 size={12} className="ac-spinner" aria-hidden="true" /> : <Square size={12} fill="currentColor" />}
                  <span>{isStopping ? (isAr ? 'جارٍ الإيقاف…' : 'Stopping…') : t('stop')}</span>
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
                      : (isAr ? 'إضافة الرسالة إلى قائمة انتظار الدور الجاري (Enter)' : 'Queue a message for the running turn (Enter)')}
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
                  {queuePending || clearingSteers ? <Loader2 size={12} className="ac-spinner" aria-hidden="true" /> : <Send size={12} aria-hidden="true" />}
                  <span>{queuePending
                    ? (isAr ? 'جارٍ الإضافة…' : 'Queueing…')
                    : clearingSteers
                      ? (isAr ? 'جارٍ المسح…' : 'Clearing…')
                      : (isAr ? 'أضف للانتظار' : 'Queue')}</span>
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
