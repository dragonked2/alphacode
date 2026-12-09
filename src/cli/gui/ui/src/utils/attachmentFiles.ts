/** Deciding what the composer does with files that are picked, pasted or dropped onto it. Pure, so it is tested on its own. */

export const TEXT_EXTENSIONS = [
  'txt', 'md', 'csv', 'tsv', 'json', 'jsonl', 'log', 'yaml', 'yml', 'xml',
  'toml', 'ini', 'rs', 'py', 'js', 'jsx', 'ts', 'tsx', 'css', 'html', 'sql',
  'java', 'cs', 'c', 'cpp', 'h', 'go', 'sh', 'ps1', 'diff', 'patch',
];
export const IMAGE_MIME_TYPES = ['image/png', 'image/jpeg', 'image/webp'];

export type AttachmentKind = 'image' | 'cad' | 'text';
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
  // CAD is decided by extension before any MIME check: reported types for these formats are unreliable.
  if (opts.isCad(file.name)) {
    return file.size > opts.cadLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'cad' };
  }
  if (IMAGE_MIME_TYPES.includes(file.type)) {
    if (!opts.canAttachImages) return { ok: false, reason: 'images-unsupported' };
    return file.size > opts.imageTotalLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'image' };
  }
  const dot = file.name.lastIndexOf('.');
  const extension = dot >= 0 ? file.name.slice(dot + 1).toLowerCase() : '';
  if (file.type.startsWith('text/') || TEXT_EXTENSIONS.includes(extension)) {
    return file.size > opts.textLimit ? { ok: false, reason: 'too-large' } : { ok: true, kind: 'text' };
  }
  return { ok: false, reason: 'unsupported' };
}

export interface AttachmentPlan<T extends FileLike> {
  accepted: Array<{ file: T; kind: AttachmentKind }>;
  rejected: Array<{ name: string; reason: RejectionReason }>;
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
  let count = existing.count;
  let imageBytes = existing.imageBytes;
  for (const file of files) {
    const verdict = classifyAttachment(file, opts);
    if (!verdict.ok) {
      rejected.push({ name: file.name, reason: verdict.reason });
      continue;
    }
    if (count >= opts.maxAttachments) {
      rejected.push({ name: file.name, reason: 'limit-count' });
      continue;
    }
    if (verdict.kind === 'image') {
      if (imageBytes + file.size > opts.imageTotalLimit) {
        rejected.push({ name: file.name, reason: 'limit-images' });
        continue;
      }
      imageBytes += file.size;
    }
    count += 1;
    accepted.push({ file, kind: verdict.kind });
  }
  return { accepted, rejected };
}

const REASONS_EN: Record<RejectionReason, string> = {
  empty: 'is empty',
  'too-large': 'is too large',
  'images-unsupported': "can't be sent: this model doesn't read images",
  unsupported: 'is not a supported file type',
  'limit-count': 'was skipped: attachment limit reached',
  'limit-images': 'was skipped: images are limited to 4 MiB in total',
  unreadable: 'could not be read as UTF-8 text',
  failed: 'could not be attached',
};

const REASONS_AR: Record<RejectionReason, string> = {
  empty: 'ملف فارغ',
  'too-large': 'حجمه كبير جدًا',
  'images-unsupported': 'لا يمكن إرساله: هذا النموذج لا يقرأ الصور',
  unsupported: 'نوع الملف غير مدعوم',
  'limit-count': 'تم تخطيه: بلغت الحد الأقصى للمرفقات',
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
