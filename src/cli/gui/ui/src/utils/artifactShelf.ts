import type { WorkspaceArtifact } from '../services/bridge';

const ARTIFACT_STORAGE_KEY = 'alphacode.gui.artifacts';

type ArtifactReader = Pick<Storage, 'getItem'>;
type ArtifactWriter = Pick<Storage, 'setItem'>;

const ARTIFACT_SOURCES = new Set<WorkspaceArtifact['source']>([
  'saved-output',
  'assistant-deliverable',
  'workflow-output',
]);

function windowsWorkspacePath(workingDir: string): boolean {
  const normalized = workingDir.trim();
  return /^[a-z]:[\\/]/i.test(normalized) || normalized.includes('\\') || normalized.startsWith('//')
    || (!normalized.startsWith('/') && typeof navigator !== 'undefined' && /win/i.test(navigator.platform || navigator.userAgent));
}

function normalizedWorkspacePath(workingDir: string, windowsPath: boolean): string {
  const trimmed = workingDir.trim();
  let normalized = trimmed.replace(/[\\/]+$/, '');
  if (/^[a-z]:$/i.test(normalized)) normalized += '\\';
  else if (!normalized && /^[\\/]+$/.test(trimmed)) normalized = '/';
  normalized = normalized.replace(/\\/g, '/');
  return windowsPath ? normalized.toLowerCase() : normalized;
}

/** Return the path relative to a workspace, or null for an external absolute path. */
export function workspaceRelativeArtifactPath(path: string, workingDir: string): string | null {
  const absolute = /^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path) || path.startsWith('/');
  if (!absolute) return path;
  const windowsPath = windowsWorkspacePath(workingDir);
  const normalizedPath = path.replace(/\\/g, '/');
  const normalizedWorkspace = normalizedWorkspacePath(workingDir, windowsPath);
  const comparablePath = windowsPath ? normalizedPath.toLowerCase() : normalizedPath;
  if (comparablePath === normalizedWorkspace) return '';
  if (!comparablePath.startsWith(`${normalizedWorkspace.replace(/\/$/, '')}/`)) return null;
  return normalizedPath.slice(normalizedWorkspace.replace(/\/$/, '').length).replace(/^\/+/, '');
}

/** Show chat-owned handoffs only in their source conversation. Legacy records
 *  have no chat id, so keep them visible wherever the shelf is opened. */
export function artifactsForChat(artifacts: readonly WorkspaceArtifact[], chatId: string | null | undefined): WorkspaceArtifact[] {
  return artifacts.filter(item => !item.chatId || item.chatId === chatId);
}

/** Attach only explicitly handed-off files to the assistant message that mentions them. */
export function artifactsForMessage(
  artifacts: readonly WorkspaceArtifact[],
  message: string,
  messageId?: string,
): WorkspaceArtifact[] {
  const directlyAssociated = messageId
    ? artifacts.filter(file => file.messageId === messageId)
    : [];
  const hasHandoffCue = /\b(?:download(?:ed)?|open(?:ed)?|view(?:ed)?|preview(?:ed)?|attach(?:ed)?|sav(?:e|ed)|creat(?:e|ed)|generat(?:e|ed)|export(?:ed)?|deliver(?:ed)?|provid(?:e|ed)|here(?:'s| is| are)|deliverable|output|artifact|report|image|document|file)\b|(?:تم\s+(?:إنشاء|حفظ|تصدير|إرفاق)|(?:أنشأت|حفظت|صدّرت|أرفقت)\s+(?:الملف|ملفات|الصورة|التقرير)?|(?:إليك|تفضل|تحميل|تنزيل|تصدير|مرفق|تقرير|صورة|مستند|ملف))/i.test(message);
  if (!hasHandoffCue) return directlyAssociated;
  let decodedMessage = message;
  try { decodedMessage = decodeURIComponent(message); } catch { /* Keep literal text with malformed escapes. */ }
  const normalizedMessage = decodedMessage.replace(/\\/g, '/');
  const directlyAssociatedKeys = new Set(directlyAssociated.map(file => `${file.workingDir}\n${file.path}`));
  return artifacts.filter(file => {
    if (directlyAssociatedKeys.has(`${file.workingDir}\n${file.path}`)) return true;
    if (file.source !== 'assistant-deliverable' && file.source !== 'workflow-output') return false;
    const windowsPath = windowsWorkspacePath(file.workingDir);
    const comparableMessage = windowsPath ? normalizedMessage.toLowerCase() : normalizedMessage;
    const absolute = /^[a-z]:[\\/]/i.test(file.path) || /^\\\\/.test(file.path) || file.path.startsWith('/');
    const relative = workspaceRelativeArtifactPath(file.path, file.workingDir);
    if (absolute && relative === null) return false;
    const relativePath = relative ?? file.path;
    const candidates = new Set<string>([relativePath.replace(/\\/g, '/')]);
    const normalizedArtifactPath = file.path.replace(/\\/g, '/');
    candidates.add(normalizedArtifactPath);
    if (!absolute) {
      candidates.add(`${file.workingDir.replace(/[\\/]+$/, '').replace(/\\/g, '/')}/${relativePath.replace(/\\/g, '/')}`);
    }
    const normalize = (path: string): string | null => {
      if (/^[a-z]:[\\/]/i.test(path) || /^\\\\/.test(path) || path.startsWith('/')) {
        if (workspaceRelativeArtifactPath(path, file.workingDir) === null) return null;
      }
      const normalized = path.replace(/\\/g, '/');
      return windowsPath ? normalized.toLowerCase() : normalized;
    };
    for (const candidate of candidates) {
      const artifactPath = normalize(candidate);
      if (!artifactPath) continue;
      for (let index = comparableMessage.indexOf(artifactPath); index !== -1; index = comparableMessage.indexOf(artifactPath, index + 1)) {
        const before = index > 0 ? comparableMessage[index - 1] : '';
        const after = comparableMessage[index + artifactPath.length] ?? '';
        if (!/[a-z0-9._/-]/i.test(before) && !/[a-z0-9._/-]/i.test(after)) return true;
      }
    }
    return false;
  });
}

/** Match Windows paths case-insensitively and Unix paths case-sensitively. */
export function artifactIdentityKey(chatId: string | undefined, workingDir: string, path: string): string {
  const windowsPath = windowsWorkspacePath(workingDir);
  const normalizedWorkspace = normalizedWorkspacePath(workingDir, windowsPath);
  const normalizedPath = path.replace(/\\/g, '/');
  return `${chatId ?? ''}\n${normalizedWorkspace}\n${windowsPath ? normalizedPath.toLowerCase() : normalizedPath}`;
}

/** Restore only files that came from an explicit save action or assistant handoff.
 *  A path inside a reports/artifacts directory does not establish user intent. */
export function restoreWorkspaceArtifacts(value: unknown): WorkspaceArtifact[] {
  if (!Array.isArray(value)) return [];
  const restored = new Map<string, WorkspaceArtifact>();
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const candidate = item as Partial<WorkspaceArtifact>;
    if (typeof candidate.path !== 'string' || typeof candidate.workingDir !== 'string' ||
      !candidate.path.trim() || !candidate.workingDir.trim() || typeof candidate.updatedAt !== 'number' || !Number.isFinite(candidate.updatedAt) ||
      candidate.path.split(/[\\/]/).includes('..') || !['report', 'image', 'file'].includes(candidate.kind ?? '')) continue;
    if (!ARTIFACT_SOURCES.has(candidate.source as WorkspaceArtifact['source'])) continue;
    const artifact: WorkspaceArtifact = {
      path: candidate.path,
      workingDir: candidate.workingDir,
      ...(typeof candidate.chatId === 'string' && candidate.chatId.trim() ? { chatId: candidate.chatId } : {}),
      ...(typeof candidate.messageId === 'string' && candidate.messageId.trim() ? { messageId: candidate.messageId } : {}),
      updatedAt: candidate.updatedAt,
      kind: candidate.kind as WorkspaceArtifact['kind'],
      source: candidate.source as WorkspaceArtifact['source'],
    };
    const key = artifactIdentityKey(artifact.chatId, artifact.workingDir, artifact.path);
    const previous = restored.get(key);
    if (!previous || artifact.updatedAt > previous.updatedAt) restored.set(key, artifact);
  }
  return [...restored.values()].sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 250);
}

/** Load validated handoffs from local storage. Malformed JSON and restricted
 *  browser storage should not prevent the conversation from opening. */
export function loadWorkspaceArtifacts(storage?: ArtifactReader): WorkspaceArtifact[] {
  try {
    const source = storage ?? (typeof localStorage === 'undefined' ? undefined : localStorage);
    return source ? restoreWorkspaceArtifacts(JSON.parse(source.getItem(ARTIFACT_STORAGE_KEY) || '[]')) : [];
  } catch {
    return [];
  }
}

/** Persist the shelf metadata; artifact files remain at their workspace paths. */
export function saveWorkspaceArtifacts(artifacts: readonly WorkspaceArtifact[], storage?: ArtifactWriter): boolean {
  try {
    const target = storage ?? (typeof localStorage === 'undefined' ? undefined : localStorage);
    if (!target) return false;
    target.setItem(ARTIFACT_STORAGE_KEY, JSON.stringify(artifacts));
    return true;
  } catch {
    return false;
  }
}
