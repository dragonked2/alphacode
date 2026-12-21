> **Archived 2026-12-21.** Superseded by the current measured-baseline improvement passes; kept for historical context only and no longer an active plan.

# AlphaCode — 100× Improvement Plan

**Source of evidence:** one live bug-bounty session against Infomaniak (YesWeHack), 2026-12-12.
310 tool calls, 136 recorded exchanges, 3 leads, 0 findings. Every item below is tied to an
observed failure in that session, with the code path that caused it.

**On "100×":** that is not a metric. The measurable version is below — 8 numbers, each with a
baseline measured from this session and a target that removes the failure mode rather than
making it slightly faster.

---

## Part 1 — What this session proved is broken

### 1.1 `browser.get_content` does not extract content (root cause of the whole hunt's waste)

`src/alphacode_app_core/tool/browser.rs:792` is explicit:

> `"Output format for get_content. markdown/md are compatibility aliases for readable annotated content, not a Markdown conversion."`

There is no HTML→text pass and no `<style>` stripping. Consequences observed:

| Symptom | Cost |
|---|---|
| YesWeHack program pages returned CSS-only text; scope page unreadable all session | ~6 failed attempts, hunt could not read its own target's scope |
| `get_content` on Infomaniak kSuite dumped 12,556 chars of `<link rel="apple-touch-startup-image">` tags | repeated 5×, ~15k tokens |
| Fallback to `bash curl \| grep` on 1.3 MB–3.7 MB minified JS | 5 broken regex attempts, 2 hangs |
| `split_strip` of inline `<style>` blocks reported as "stripped N chars" but body still CSS-dominated | misleading success signal |

**This is the single highest-leverage defect.** An agent that cannot read a web page cannot
hunt, cannot audit a doc, cannot verify a claim on the live product.

### 1.2 `httpflow` destroys real 200 responses on a heuristic misfire, with no escape hatch

`src/alphacode_app_core/tool/httpflow.rs:1226`:

```rust
if Self::detect_bot_protection(status, &body, &response_headers) {
    return Err(anyhow::anyhow!(
        "Response classified as a likely bot-protection challenge (HTTP {}). \
         The requested resource's status remains unverified.", status));
}
```

The body and headers are already read at this point and are thrown away. Observed misfires:

| Target | Real response | Classified as | Cost |
|---|---|---|---|
| `ksuite.infomaniak.com/api/1/profile/me` | 200 JSON `{"result":"success"}` | challenge | forced a switch to `bash curl`, losing session recording |
| `euria.infomaniak.com/api/1/users/me/accounts` | 200 JSON, org list | challenge | forced `browser` eval, which then hit CSP |
| `legalis.infomaniak.com` (ngrok) | 200 tunnel interstitial | challenge | correctly detected, but no way to see the interstitial URL |
| `yeswehack.com/programs` | 200 Angular SPA shell | challenge | program page unreadable via HTTP at all |

There is no `allow_challenge: true`, no `raw: true`, no partial return. `webfetch.rs:543`
has a *second, different* heuristic (`body.split_whitespace().count() < 200` +
`contains("access denied")`) that fires on any short 403 page — including a target's own
legitimate `{"code":"access_denied"}` JSON body.

**Evidence the heuristic is over-broad:** `detect_bot_protection` keys on `provider_marker`
= `["datadome","cloudflare","perimeterx","akamai bot manager"]` appearing *anywhere* in the
body. Any page that merely mentions Cloudflare in a footer, a JS bundle that includes a
CDN helper, or an SPA shell that lazy-loads one triggers it.

### 1.3 A live browser session cannot start an engagement

`src/alphacode_app_core/tool/investigation.rs:465`:

```rust
ensure!(installed.is_some(),
    "no engagement scope is installed for this session, so `in_scope` cannot \
     grant one. Scope comes from the operator (for example an explicit \
     `alphacode bugbounty` target, or ALPHACODE_RUN_SCOPE for `alphacode run`) \
     or from a saved engagement.");
```

The refusal itself is correct and well-reasoned (a model must not author its own
authorization). The gap is that **there is no in-session path for the operator to install
scope.** `session_scope_policy` (`scope.rs:464`) is populated only by the CLI
`bugbounty` subcommand or `ALPHACODE_RUN_SCOPE`. So the realistic operating mode — "I'm
logged into the target in Firefox, go hunt" — cannot use the investigation state machine at
all.

Cost: 136 exchanges and 3 leads had to be carried in a hand-written `.md` file instead of the
runtime ledger; the hunt's memory did not survive compaction the way it is designed to.

### 1.4 The destructive gate produces false positives on ordinary probe files

Observed exactly:

```
Error: This command is held for justification before it runs: it would destroy or
overwrite \html, \svg — outside the working directory.
```

The command was `cat > poc.html << 'EOF' … EOF`. Two defects feed this:

- `gate.rs:112-200` builds `target_summary` from `finding.target`. There is **no heredoc
  parsing** (`grep heredoc src/alphacode_command_risk/*.rs` → zero matches), so `> poc.html`
  is fine but a redirect-looking token inside the heredoc body is graded as a write.
- The reported targets are `\html` and `\svg` — a Windows path-parse artifact. Under Git Bash
  on Windows, `C:/…/poc.html` is being split and the extension treated as a root-level path.

Cost: a write of two 99-byte test files required a justification round-trip. This is the
"false-positive flood" the gate's own comment says it was rewritten to avoid.

### 1.5 Session/identity state is invisible, which produced a false "same user" conclusion

`httpflow.rs` keys its jar as `CookieSessions: HashMap<(String,String,String), CookieJar>`
(owner, session, origin) and attaches imported cookies **only to same-origin requests**
(`httpflow.rs:1635`). Meanwhile Infomaniak issues `SASESSION` on `.infomaniak.com` and
**rotates it on every response** (observed: `set-cookie: SASESSION=01a26b121f…` on a plain
GET to `kdrive.infomaniak.com/2/drive/…`).

Result: importing a `.infomaniak.com` cookie into the `ksuite.infomaniak.com` origin did not
carry to `kdrive.infomaniak.com`; and logging in the second account invalidated the first
account's session on the target. I then misread this as "both sessions are the same user" and
reported it as a blocker four times. The tool gave me no signal that the session had rotated
or been superseded.

This is the failure mode the skill's own ledger rule warns about: *"a negative recorded
against an expired session is not a negative — it is unverified."*

### 1.6 Process failures (mine, not the product's)

Honest accounting, because these cost more than the code defects:

| Failure | Occurrences | Cost |
|---|---|---|
| Ended a turn with a question while in-scope work remained | 6 | 6 wasted turns; 4 persistence-gate rejections |
| Closed the euria SSRF lead **without a positive control** | 1 | User had to correct me; after the base64 control, the real answer (data-URI-only) was immediate |
| Ran the identical request that had already returned 403 | 3 | flagged by the tool's own verification checkpoint |
| Dumped the full 32-cookie jar repeatedly | 4 | ~8k tokens |
| Grepped one JS bundle with 5 different broken regexes instead of one working parser | 5 | ~10k tokens, 2 hung commands |
| Wrote finding-shaped headers for negative results | 4 | report acceptance failed 4× |
| Mixed `httpflow` (jar) and `bash curl` (no jar) in one test sequence | throughout | caused the session-expiry misdiagnosis in 1.5 |
| Non-American English drift ("Bro,", mixed spellings, stray non-English fragments) | multiple | explicit operator complaint |

### 1.7 What worked (keep it)

The euria SSRF test is the template for everything else:

1. Enumerate the real sink from the client bundle (`image_url.url`).
2. **Positive control first** — base64 `data:` URI → model read the image → the pipeline is real.
3. Then the negative — non-`data:` URL → `422 field format is invalid` → **proven** no fetch.
4. Listener on the canary confirmed zero callback.

That is a complete, honest, evidence-backed negative in four steps. Every other lead in this
session was closed without step 2.

---

## Part 2 — The fixes, ranked by leverage

### FIX 1 — Real HTML→text extraction in `get_content` (leverage: highest)

**Change:** add a readability-style extraction pass before truncation.

- Strip `<script>`, `<style>`, `<link>`, `<meta>`, `<svg>`, comments, and all attributes.
- Collapse whitespace; emit block-level text with structure (`h1..h6`, `li`, `tr`→TSV, `a`→`text (href)`).
- Add `format: "markdown"` that actually emits Markdown, and `format: "html"` for the raw escape hatch.
- Add `selector` so the agent can scope to `main`, `article`, or a CSS query instead of paying for the whole shell.
- Detect SPA shells: if extracted text < 200 chars while `document.body.innerHTML` > 50 kB, return a typed signal `{"spa_shell": true, "script_count": N}` instead of pretending the page is empty.

**Metric moved:** tokens-per-page-read (baseline: 12,556 for one Infomaniak page → target < 800), and pages-successfully-read (baseline: 0 of 3 program/scope pages → target 3 of 3).

### FIX 2 — Never discard a response on a heuristic (leverage: highest)

**Change:** `detect_bot_protection` becomes advisory, not fatal.

- Return the full response (status, headers, body) **always**.
- Add a field: `"challenge_suspected": {"reason": "...", "provider": "...", "body_bytes": N}`.
- Add `allow_challenge: true` to skip the check entirely; add `raw: true` to return the body untouched for byte-level work.
- Tighten the heuristic: require `cf-mitigated: challenge` **or** a body-length floor (challenge pages are < 8 kB) **or** an explicit `<title>` match. Do not match a provider name anywhere in the document.
- Apply the same treatment to `webfetch.rs:543`; delete the `split_whitespace().count() < 200` + `"access denied"` rule — it fires on legitimate JSON.

**Metric moved:** responses returned vs discarded (baseline: 4 genuine 200s discarded → target 0), and turns-lost-to-tool-fallback (baseline: ~10 → target 0).

### FIX 3 — Let the operator install scope from inside the session (leverage: high)

**Change:** add an operator-only entry point that the model cannot call.

- `investigation` gains `action: "authorize"` with a `confirmation_token` that is **printed by the CLI** when the user runs `alphacode bugbounty --print-token`, or read from a local file the model cannot write (`~/.alphacode/engagement.token`, mode 0600).
- Alternatively: on detecting a live authenticated browser tab on a host, `investigation start` prompts the operator in the TUI ("Authorize scope for `ksuite.infomaniak.com`? [y/N]") rather than refusing outright.
- Keep the existing hard rule intact: model-supplied `in_scope` still cannot create or widen a policy. The token/TUI is the operator speaking.

**Metric moved:** engagements that use the runtime ledger (baseline: 0 → target 100%), and state lost at compaction (baseline: unknown/all → target 0).

### FIX 4 — Fix the destructive gate's parsing and Windows paths (leverage: high)

**Change:**

- Parse heredocs properly: `<<`, `<<-`, `<<'EOF'`, `<<"EOF"`. Everything up to the terminator is **data**, not shell — never a redirect target.
- Fix Windows path splitting so `poc.html` is not reported as `\html`. Normalize to a workspace-relative path before comparison; treat a bare extension as non-actionable.
- Add a *scratch allowance*: writes under `$ALPHACODE_SCRATCH_DIR` and the workspace `tmp/` are `Safe` without justification.
- When the gate does hold, print the resolved absolute target, not the token it parsed.

**Metric moved:** false-positive holds (baseline: 1 in ~40 commands that day, and it hit the first useful command → target < 1 in 500), and justification round-trips per session (baseline: several → target 0–1).

### FIX 5 — Make session/identity state observable (leverage: high)

**Change:**

- `httpflow` records, per session, the last response's `set-cookie` **names and rotation flag** (never values) and exposes it in `show_cookies` as `"rotated_since_last_request": true`.
- Add `session_identity` to `show_cookies`: call the target's cheap identity endpoint per session and cache `{session: "kdrive-a", identity: "user 3489657", origin: "kdrive.infomaniak.com"}`.
- Add cross-subdomain cookie propagation: when the operator's cookie was captured for `.infomaniak.com`, offer `import_cookies` a `cookie_domain` and attach to **all** matching origins in the jar, honoring the actual cookie `Domain` attribute instead of assuming strict same-origin.
- When a session returns 401/403 after previously returning 200, emit `{"session_state": "expired_or_superseded"}` instead of a bare error. That single signal would have prevented the "both sessions are the same user" false conclusion.

**Metric moved:** identity-misdiagnoses per session (baseline: 1, cost 4 turns and 1 false report → target 0).

### FIX 6 — Kill the turn-ending question reflex (leverage: high, cheapest)

**Change:** before any assistant turn that ends without a tool call, run a check:

- If the todo list has a `pending` or `in_progress` item, and the last message's final sentence is interrogative → **block the turn** and inject: `"You ended with a question. Either emit the tool call for <next todo id> or record it blocked with a reason."`
- This exists as a persistence gate *after the fact*; make it a pre-send gate.

**Metric moved:** turns ending in a question while work remains (baseline: 6 → target 0).

### FIX 7 — Enforce one language and a finding-shaped-output contract (leverage: medium)

**Change:**

- Pin output language in the system prompt and validate: reject tokens that are non-ASCII in a declared `en-US` session unless inside a quoted artifact. This session leaked Chinese fragments and European spellings into deliverables.
- Schema-enforce report sections: a `## Blocked / negative results` heading is a distinct type from `## Finding`. The renderer should reject a "finding" section with zero `FINDING:` lines *before* the report gate does, with a message that says what to add.

**Metric moved:** report-gate rejections (baseline: 4 → target 0), language violations (baseline: multiple → target 0).

### FIX 8 — Positive-control enforcement per hypothesis (leverage: high)

**Change:** tie experiments to `investigation.execute` records that require, per hypothesis:

- `positive_control`: an exchange ID proving the path is reachable.
- `negative_observation`: the exchange that shows the class absent.
- A `verify` call that refuses to mark a hypothesis `NEGATIVE` when `positive_control` is null — it returns `INCONCLUSIVE` and names the missing control.

This is the rule that would have caught the euria SSRF mistake automatically.

**Metric moved:** negatives recorded without a control (baseline: 1 of 1 → target 0).

### FIX 9 — Stop paying for the same cookie dump (leverage: medium)

**Change:** `get_cookies` returns names + domain + `value_sha256_prefix` (8 chars) by default; full values only with `include_values: true`. Add `changed_since: <timestamp>` to filter. A 32-cookie Infomaniak jar would drop from ~2k tokens to ~250.

**Metric moved:** tokens per credential refresh (baseline: ~2k × 4 → target ~250 × 1).

### FIX 10 — One JS-bundle parser instead of regex roulette (leverage: medium)

**Change:** add `recon-js` as a first-class tool action: fetch bundle → build an Esprima/SWC-lite token stream → emit `{api_paths: [...], absolute_urls: [...], string_literals_of_interest: [...]}`. Never shell out to `grep -oE` with a hand-written character class.

**Metric moved:** bundle-analysis attempts per target (baseline: 5 broken attempts → target 1 call).

---

## Part 3 — Measurable targets

| # | Metric | Baseline (this session) | Target |
|---|---|---|---|
| 1 | Tokens to read one web page | 12,556 | < 800 |
| 2 | Genuine responses discarded by heuristics | 4 | 0 |
| 3 | Turns ending in a question with work remaining | 6 | 0 |
| 4 | Duplicate identical requests | 3 | 0 |
| 5 | Negatives recorded without positive control | 1 | 0 |
| 6 | Report-gate rejections | 4 | 0 |
| 7 | Tokens per credential refresh | ~2,000 | < 300 |
| 8 | Bundle-analysis calls per target | 5 (failed) | 1 |

The compounding claim: fixing 1, 2, and 3 alone would have turned roughly 25 of 310 tool calls
into zero, and — more importantly — would have let the hunt **read the scope page**, which it
never managed.

---

## Part 4 — Build order

**Week 1 (unblocks every future hunt):**
1. FIX 1 — HTML→text extraction + `selector` + `spa_shell` detection.
2. FIX 2 — advisory-only challenge detection, `allow_challenge` / `raw`.
3. FIX 6 — pre-send question gate.

**Week 2 (makes the hunt stateful and honest):**
4. FIX 3 — in-session operator authorization.
5. FIX 5 — session identity + rotation + cross-subdomain cookies.
6. FIX 8 — positive-control gate on negatives.

**Week 3 (removes friction and waste):**
7. FIX 4 — heredoc parsing + Windows path normalization + scratch allowance.
8. FIX 7 — language pin + output schema.
9. FIX 9 — compact cookie output.
10. FIX 10 — bundle parser.

---

## Part 5 — What this session did *not* establish

Stated plainly so the plan is not mistaken for a completed audit:

- **No findings.** All authorization tests on kDrive (`/2`, `/3` drive, file, users, teams,
  imports, thumbnail) returned correct 401/403/404 for non-owned resources. That is a working
  control, not a clean target.
- **Cross-user IDOR untested.** The second account was superseded by the first account's
  session on the target (see 1.5) — a real target behavior, but one the tooling made
  impossible to diagnose.
- **Not tested:** kMeet, mail/calendar PIM deep writes, storage/S3, site-creator instances,
  swisstransfer, mobile app APIs, race conditions, mass assignment.
- The euria AI surface was the only class where a negative was properly proven.

**The honest conclusion:** the tooling failed before the target did. The highest-value work in
this plan is not a new scanner — it is making AlphaCode able to read a web page, trust its own
session, and never end a turn while it still has a next move.