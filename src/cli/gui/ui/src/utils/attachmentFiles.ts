/** Deciding what the composer does with files that are picked, pasted or dropped onto it. Pure, so it is tested on its own. */

export const TEXT_EXTENSIONS = [
  'txt', 'md', 'csv', 'tsv', 'json', 'jsonl', 'log', 'yaml', 'yml', 'xml',
  'toml', 'ini', 'rs', 'py', 'js', 'jsx', 'ts', 'tsx', 'css', 'html', 'sql',
  'java', 'cs', 'c', 'cpp', 'h', 'go', 'sh', 'ps1', 'diff', 'patch',
];
export const TEXT_BASENAMES = new Set([
  'readme', 'license', 'copying', 'notice', 'authors', 'contributors', 'makefile', 'dockerfile',
  'gemfile', 'rakefile', 'procfile', 'justfile', 'brewfile', 'vagrantfile', 'cargo.lock',
  'package.lock', 'yarn.lock', 'pnpm-lock.yaml', 'composer.lock', 'poetry.lock', 'pipfile.lock',
  '.gitignore', '.gitattributes', '.editorconfig', '.dockerignore', '.npmrc', '.env', '.env.example',
  '.env.sample', '.env.template', '.env.local', '.prettierrc', '.eslintrc', '.stylelintrc',
  '.clang-format', '.clang-tidy',
]);
export const IMAGE_MIME_TYPES = ['image/png', 'image/jpeg', 'image/webp'];
export const DOCUMENT_EXTENSIONS = [
  'pdf', 'docx', 'docm', 'dotx', 'dotm', 'xlsx', 'xlsm', 'xltx', 'xltm',
  'pptx', 'pptm', 'potx', 'potm', 'ppsx', 'ppsm', 'odt', 'ods', 'odp',
];
/** Formats that the browser cannot unpack here; preserve them for the agent's file tools. */
export const ARCHIVE_UPLOAD_EXTENSIONS = ['zip', 'tar', 'gz', 'tgz', '7z', 'rar', 'bz2', 'xz', 'zst'];

export type AttachmentKind = 'image' | 'cad' | 'document' | 'text';
export type RejectionReason =
  | 'empty'
  | 'too-large'
  | 'images-unsupported'
  | 'unsupported'
  | 'limit-count'
  | 'limit-images'
  | 'unreadable'
  | 'failed';

export interface FileLike {
  name: string;
  type: string;
  size: number;
}

export interface PlanOptions {
  canAttachImages: boolean;
  isCad: (name: string) => boolean;
  /** Largest text file that can be inlined into the prompt, in bytes. */
  textLimit: number;
  cadLimit: number;
  /** Total bytes of images the prompt may carry. */
  imageTotalLimit: number;
  maxAttachments: number;
}

export interface ExistingAttachments {
  count: number;
  imageBytes: number;
}

export type Verdict = { ok: true; kind: AttachmentKind } | { ok: false; reason: RejectionReason };

export function classifyAttachment(file: FileLike, opts: PlanOptions): Verdict {
  if (file.size <= 0) return { ok: false, reason: 'empty' };
  const extension = file.name.slice(file.name.lastIndexOf('.') + 1).toLowerCase();
  // CAD is decided by extension before any MIME check: reported types for these formats are unreliable.
  if (opts.isCad(file.name)) {
    return file.size > opts.cadLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'cad' };
  }
  if (DOCUMENT_EXTENSIONS.includes(extension)) {
    return file.size > opts.cadLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'document' };
  }
  if (ARCHIVE_UPLOAD_EXTENSIONS.includes(extension)) {
    return file.size > opts.cadLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'document' };
  }
  if (IMAGE_MIME_TYPES.includes(file.type)) {
    if (!opts.canAttachImages) return { ok: false, reason: 'images-unsupported' };
    return file.size > opts.imageTotalLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'image' };
  }
  const basename = file.name.split(/[\\/]/).pop()?.toLowerCase() ?? '';
  if (file.type.startsWith('text/') || TEXT_EXTENSIONS.includes(extension) || TEXT_BASENAMES.has(basename)) {
    return file.size > opts.textLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'text' };
  }
  return { ok: false, reason: 'unsupported' };
}

/** Path-backed files that can be reattached without reading their contents in the browser. */
export function classifyReusableBinaryName(name: string): 'cad' | 'document' | null {
  const extension = name.slice(name.lastIndexOf('.') + 1).toLowerCase();
  if (['dxf', 'ifc', 'stl', 'obj', 'svg'].includes(extension)) return 'cad';
  if (DOCUMENT_EXTENSIONS.includes(extension) || ARCHIVE_UPLOAD_EXTENSIONS.includes(extension)) return 'document';
  return null;
}

export function isReusableImageName(name: string): boolean {
  return /\.(?:png|jpe?g|webp)$/i.test(name);
}

export interface AttachmentPlan<T extends FileLike> {
  accepted: Array<{ file: T; kind: AttachmentKind }>;
  rejected: Array<{ name: string; reason: RejectionReason }>;
  /** Original file objects for rejected items, kept for identity-sensitive recovery. */
  rejectedFiles: T[];
}

/** Split a batch of files into the ones that can be attached and the ones that cannot, with a reason each,
 *  respecting what is already attached. A bad file no longer sinks the whole batch. */
export function planAttachments<T extends FileLike>(
  files: T[],
  existing: ExistingAttachments,
  opts: PlanOptions,
): AttachmentPlan<T> {
  const accepted: AttachmentPlan<T>['accepted'] = [];
  const rejected: AttachmentPlan<T>['rejected'] = [];
  const rejectedFiles: T[] = [];
  let count = existing.count;
  let imageBytes = existing.imageBytes;
  for (const file of files) {
    const verdict = classifyAttachment(file, opts);
    if (!verdict.ok) {
      rejected.push({ name: file.name, reason: verdict.reason });
      rejectedFiles.push(file);
      continue;
    }
    if (count >= opts.maxAttachments) {
      rejected.push({ name: file.name, reason: 'limit-count' });
      rejectedFiles.push(file);
      continue;
    }
    if (verdict.kind === 'image') {
      if (imageBytes + file.size > opts.imageTotalLimit) {
        rejected.push({ name: file.name, reason: 'limit-images' });
        rejectedFiles.push(file);
        continue;
      }
      imageBytes += file.size;
    }
    count += 1;
    accepted.push({ file, kind: verdict.kind });
  }
  return { accepted, rejected, rejectedFiles };
}

const REASONS_EN: Record<RejectionReason, string> = {
  empty: 'is empty',
  'too-large': 'exceeds the size limit; choose a smaller file or split it',
  'images-unsupported': "can't be attached to this conversation",
  unsupported: 'is not a supported attachment type; try text or code, an image, a document, CAD, ZIP/TAR/GZIP/TAR.GZ, or an intact 7z/RAR/BZIP2/XZ/Zstandard archive',
  'limit-count': 'was skipped because the attachment limit is full; remove an attached file, then try again',
  'limit-images': 'was skipped: images are limited to 4 MiB in total',
  unreadable: 'could not be read as UTF-8 text',
  failed: 'could not be attached',
};

const REASONS_AR: Record<RejectionReason, string> = {
  empty: 'ملف فارغ',
  'too-large': 'يتجاوز حد الحجم؛ اختر ملفًا أصغر أو قسّمه',
  'images-unsupported': 'لا يمكن إرفاقه بهذه المحادثة',
  unsupported: 'نوع المرفق غير مدعوم؛ جرّب نصًا أو شيفرة أو صورة أو مستندًا أو CAD أو أرشيف ZIP أو TAR أو GZIP أو TAR.GZ أو أرشيف 7z أو RAR أو BZIP2 أو XZ أو Zstandard كما هو',
  'limit-count': 'تم تخطيه لبلوغ الحد الأقصى للمرفقات؛ أزل مرفقًا ثم حاول مرة أخرى',
  'limit-images': 'تم تخطيه: الصور محدودة بـ ٤ ميبيبايت إجمالًا',
  unreadable: 'تعذّرت قراءته كنص UTF-8',
  failed: 'تعذّر إرفاقه',
};

/** One friendly sentence for the composer's inline error. */
export function rejectionSummary(rejected: Array<{ name: string; reason: RejectionReason }>, isAr: boolean): string {
  if (rejected.length === 0) return '';
  const reasons = isAr ? REASONS_AR : REASONS_EN;
  const shown = rejected.slice(0, 3).map(item => (isAr ? `«${item.name}» — ${reasons[item.reason]}` : `"${item.name}" ${reasons[item.reason]}`));
  const more = rejected.length - shown.length;
  const tail = more > 0 ? (isAr ? ` و${more} آخر` : ` and ${more} more`) : '';
  return isAr
    ? `لم تتم إضافة بعض الملفات: ${shown.join('؛ ')}${tail}.`
    : `Some files were not attached: ${shown.join('; ')}${tail}.`;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

/** True when a drag carries files (as opposed to dragged text or a link). */
export function isFileDrag(types: ReadonlyArray<string> | null | undefined): boolean {
  return Boolean(types && Array.from(types).includes('Files'));
}

/** Files carried by a paste: screenshots and copied files, but not text. */
export function pastedFiles(files: ArrayLike<File> | null | undefined): File[] {
  return files ? Array.from(files).filter(file => file.size > 0) : [];
}
