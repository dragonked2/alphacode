/**
 * Error recovery classification and bounded pane-local dismissal tracking.
 *
 * Dismissing an error hides that specific `(scope, message)` fingerprint in
 * the current view without discarding server truth or suppressing future
 * distinct errors.
 */

export interface ErrorRecoveryHint {
  isProviderIssue: boolean;
  isContextLimit: boolean;
  isWorkspaceIssue: boolean;
  /** Transient provider 5xx (incl. bare reason prose): work is saved, resume. */
  isServerError: boolean;
}

const PROVIDER_ISSUE_RE =
  /provider|api[ _-]?key|model (?:is |was )?(?:unavailable|not found|not supported)|built without|feature [`'"]?[a-z0-9_-]+[`'"]? disabled|bedrock|failed to send|retry limit reached|endpoint:|rate limit|quota|billing|unauthorized|forbidden|authentication|credential|oauth|token expired|overloaded|internal server error|bad gateway|gateway timeout|service unavailable|upstream (?:error|unavailable)|\b(?:401|403|429|500|502|503|504|529)\b/i;

const CONTEXT_LIMIT_RE =
  /context (?:length|window|limit|size|capacity)|(?:max(?:imum)?|exceed(?:ed|s)?) context (?:length|window|limit|size|capacity)|too many tokens|input (?:is )?too large|request too large|prompt (?:is (?:too long|too large)|too long|too large|size|length)(?: limit)?|(?:max(?:imum)?|exceed(?:ed|s)?) prompt(?: size)?|token limit(?: exceeded)?|exceeds? (?:the )?(?:max|maximum) (?:context|token)|context (?:length|window|limit|size|capacity) exceed(?:ed|s)?/i;

const WORKSPACE_ISSUE_RE =
  /open a project folder|workspace (?:is )?(?:unavailable|not found)|working directory/i;

/**
 * Coarse error class for localized summaries. The UI shows a friendly
 * catalog string per kind and keeps the raw engine text as expandable,
 * copyable detail — Arabic users no longer get raw English as the headline,
 * and bug reports still carry the exact original message.
 */
export type ErrorKind = 'network' | 'auth' | 'rate-limit' | 'context' | 'unknown';

const RATE_LIMIT_RE =
  /rate[ _-]?limit|too many requests|quota (?:exceeded|exhausted)|usage limit|overloaded|\b429\b|\b529\b/i;

const AUTH_RE =
  /unauthorized|forbidden|authentication|invalid api[ _-]?key|api[ _-]?key (?:is )?(?:invalid|missing|required|not (?:set|configured))|credential|oauth|token expired|sign[ -]?in (?:required|failed)|permission denied|\b401\b|\b403\b/i;

const SERVER_ERROR_RE =
  /internal server error|bad gateway|gateway timeout|service unavailable|upstream (?:error|unavailable)|\b(?:500|502|503|504|529)\b/i;

const NETWORK_RE =
  /network|failed to fetch|fetch failed|connection (?:refused|reset|closed|failed|timed out|error)|econnrefused|econnreset|etimedout|enotfound|dns|socket|websocket|timed? ?out|disconnected|offline|unreachable|broken pipe/i;

export function classifyErrorKind(rawContent: string): ErrorKind {
  const text = (rawContent || '').trim();
  if (!text) return 'unknown';
  // Context first: "request too large" also reads as a transport failure,
  // but the actionable fix (compact / new chat) is different.
  if (CONTEXT_LIMIT_RE.test(text)) return 'context';
  if (RATE_LIMIT_RE.test(text)) return 'rate-limit';
  if (AUTH_RE.test(text)) return 'auth';
  if (SERVER_ERROR_RE.test(text)) return 'network';
  if (NETWORK_RE.test(text)) return 'network';
  return 'unknown';
}

export function classifyErrorRecovery(rawContent: string): ErrorRecoveryHint {
  const text = (rawContent || '').trim();
  return {
    isProviderIssue: PROVIDER_ISSUE_RE.test(text),
    isContextLimit: CONTEXT_LIMIT_RE.test(text),
    isWorkspaceIssue: WORKSPACE_ISSUE_RE.test(text),
    isServerError: SERVER_ERROR_RE.test(text),
  };
}

export function errorFingerprint(scopeId: string, message: string): string {
  return `${scopeId.trim()}::${message.trim()}`;
}

export class ErrorDismissCache {
  private readonly maxEntries: number;
  private readonly dismissed = new Set<string>();

  constructor(maxEntries = 20) {
    this.maxEntries = Math.max(1, maxEntries);
  }

  dismiss(scopeId: string, message: string): void {
    const key = errorFingerprint(scopeId, message);
    this.dismissed.delete(key);
    this.dismissed.add(key);
    while (this.dismissed.size > this.maxEntries) {
      const oldest = this.dismissed.values().next().value;
      if (oldest === undefined) break;
      this.dismissed.delete(oldest);
    }
  }

  isDismissed(scopeId: string, message: string): boolean {
    return this.dismissed.has(errorFingerprint(scopeId, message));
  }

  clear(): void {
    this.dismissed.clear();
  }
}
