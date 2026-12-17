/**
 * Provider sign-in helpers shared by the header banner and the Settings modal.
 *
 * The CLI prints its OAuth/device prompts to stderr and the desktop forwards
 * that stream into `provider_connection.detail`. Both surfaces need the same
 * three answers from that text — the login URL, a one-line summary, and whether
 * the CLI is now blocked waiting for the user to type something — so they live
 * here once instead of as two regexes that drift apart.
 */

/** First http(s) URL in the output (the provider's authorization page). */
export const OAUTH_URL_RE = /https:\/\/[^\s]+/i;

/**
 * Cues that the CLI has stopped and is reading from stdin.
 *
 * These are the literal prompt strings the login flows emit immediately before
 * `read_line` (`src/cli/login.rs`): the manual callback paste, the Google OAuth
 * client-id/secret paste, the numbered `Choose [1/2]` menus, and the
 * "Press Enter when…" pauses.
 *
 * Deliberately **excluded**: the device-code line `Enter code: XXXX`. That is
 * informational — the device flow polls the provider and never reads stdin, so
 * matching it popped an input box the user had nothing to type into.
 */
const MANUAL_INPUT_CUES: RegExp[] = [
  /callback url/i,
  /authorization code/i,
  /verification code/i,
  /enter (?:the )?(?:authorization|verification|auth) code/i,
  /paste (?:the |your |a )?[a-z ]*\b(?:code|url|id|secret|path)\b/i,
  /choose \[\d/i,
  /press enter/i,
];

/**
 * Whether the sign-in output shows the CLI waiting for user input.
 *
 * `phase` wins when the backend already knows (`waiting_input`); otherwise the
 * text is inspected, because a backend built before that phase existed only
 * reports `connecting` while it is in fact blocked on stdin.
 */
export function needsManualAuthInput(detail?: string | null, phase?: string | null): boolean {
  if (phase && !['connecting', 'waiting_input'].includes(phase)) return false;
  if (phase === 'waiting_input') return true;
  const text = (detail || '').trim();
  if (!text) return false;
  return MANUAL_INPUT_CUES.some(cue => cue.test(text));
}

/**
 * Split the forwarded CLI output into the login URL (if any) and the single
 * most useful line to show as a summary.
 *
 * Lines that are pure noise — the raw URL, the launcher's own
 * "--no-browser"/"not required" notices, and banner separators — are dropped so
 * the summary reads as a sentence rather than a fragment of a URL.
 */
export function parseProviderConnectionBanner(detail?: string): {
  authUrl: string | null;
  summary: string;
} {
  const text = (detail || '').trim();
  const urlMatch = text.match(OAUTH_URL_RE);
  const authUrl = urlMatch ? urlMatch[0] : null;
  const lines = text
    .split(/\r?\n/)
    .map(line => line.trim())
    .filter(
      line =>
        line &&
        line !== '>' &&
        !OAUTH_URL_RE.test(line) &&
        !line.includes('--no-browser') &&
        !line.includes('alphacode desktop app is not required') &&
        !line.includes('will prompt for the callback URL instead') &&
        !/^[-=_*·•\s]+$/.test(line),
    );
  const summary =
    lines[lines.length - 1] ||
    (authUrl ? 'Complete sign-in in your browser…' : 'Connecting…');
  return { authUrl, summary };
}

/**
 * Whether a connection record belongs to the provider panel currently shown.
 *
 * The backend keeps one connection slot, so after finishing a sign-in for
 * provider A and then selecting provider B, A's terminal status would otherwise
 * render under B. An empty provider (an idle/unset slot) matches nothing.
 */
export function connectionMatchesProvider(
  connection: { provider?: string | null } | null | undefined,
  providerId: string | null | undefined,
): boolean {
  const owner = (connection?.provider || '').trim();
  const wanted = (providerId || '').trim();
  return Boolean(owner) && owner === wanted;
}
