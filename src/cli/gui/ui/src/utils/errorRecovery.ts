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
}

const PROVIDER_ISSUE_RE =
  /provider|api[ _-]?key|model (?:is |was )?(?:unavailable|not found|not supported)|built without|feature [`'"]?[a-z0-9_-]+[`'"]? disabled|bedrock|failed to send|retry limit reached|endpoint:|rate limit|quota|billing|unauthorized|forbidden|authentication|credential|oauth|token expired|overloaded|\b(?:401|403|429|529)\b/i;

const CONTEXT_LIMIT_RE =
  /context (?:length|window|limit|size|capacity)|(?:max(?:imum)?|exceed(?:ed|s)?) context (?:length|window|limit|size|capacity)|too many tokens|input (?:is )?too large|request too large|prompt (?:is (?:too long|too large)|too long|too large|size|length)(?: limit)?|(?:max(?:imum)?|exceed(?:ed|s)?) prompt(?: size)?|token limit(?: exceeded)?|exceeds? (?:the )?(?:max|maximum) (?:context|token)|context (?:length|window|limit|size|capacity) exceed(?:ed|s)?/i;

const WORKSPACE_ISSUE_RE =
  /open a project folder|workspace (?:is )?(?:unavailable|not found)|working directory/i;

export function classifyErrorRecovery(rawContent: string): ErrorRecoveryHint {
  const text = (rawContent || '').trim();
  return {
    isProviderIssue: PROVIDER_ISSUE_RE.test(text),
    isContextLimit: CONTEXT_LIMIT_RE.test(text),
    isWorkspaceIssue: WORKSPACE_ISSUE_RE.test(text),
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
