---
name: pack-xss
description: Decision pack for XSS — execution-proof gates, context inventory, victim-model and CSP calibration, severity and ledger states above hunt-xss.
---

# Pack: Cross-Site Scripting (XSS)

This pack is the decision layer. `hunt-xss` owns payloads by context, WAF
and CSP technique; this file owns when reflection becomes a finding, what
execution evidence counts, and how victim model drives severity. Load
both. Claim thresholds here override technique enthusiasm there.

Decision summary:

| Question | Answer rule |
|---|---|
| Is unescaped reflection a finding? | No. Execution in a victim context is the finding. |
| Is self-XSS reportable? | Only with a delivery mechanism that removes victim action. |
| Does CSP presence kill severity? | Only if it actually blocks the proven execution path. |
| Is `alert(1)` enough? | As execution proof yes; impact still needs a victim model. |
| DOM sink with no source? | Lead. Source-to-sink in a real route is the claim. |

## 1. Scope & safety gate

- Stored probes go only into fields on accounts/objects you own, with a
  unique canary marker, and are deleted or neutralized after proof. A
  stored payload left live in a shared surface is an incident, not
  evidence.
- Never fire a payload at another user's session, an admin panel you do
  not operate, or a support/moderation queue staffed by real people.
  Victim simulation uses your second fixture account in a clean browser
  profile.
- Payloads must be inert beyond proof: marker execution, DOM canary
  write, or callback to your own listener with a token. No credential
  capture, no session exfiltration, no persistence mechanisms, no
  worming/self-propagation tests.
- Email/notification XSS: send only to mailboxes you control; rendering
  in a third-party mail client you do not own is out of method.
- File-upload XSS (SVG/HTML): upload to your own account, view via your
  own session, check serving origin and content-type; do not share the
  link outside fixtures.
- Respect program rules on automated scanning and on stored content;
  some programs forbid stored payloads entirely — then reflected/DOM
  only, and stored cells are parked, not negative.
- Clean-up is part of the gate: list every stored canary location before
  testing so removal can be verified at the end.

Gate output: permitted XSS types, canary convention, victim fixture,
cleanup list location, callback listener ownership.

## 2. Threat model & invariant

Invariant: data supplied by one principal is never interpreted as code,
markup, or a dangerous URL in another principal's browsing context,
unless the product explicitly offers rich content and sanitizes it to a
safe subset. Encoding is contextual: HTML body, attribute, URL,
JavaScript string, CSS, and JSON-in-HTML each have different rules, and
a correct escape in one context is a hole in another.

Failure shapes:

- Reflected: payload in request, executed in response page. Needs victim
  to visit attacker-crafted link; severity rides on that delivery.
- Stored: payload persisted, executed for every viewer. Victim model is
  passive; usually the highest of the three.
- DOM: source (fragment, postMessage, storage, URL) reaches a sink
  (`innerHTML`, `document.write`, `eval`-family, unsafe framework APIs)
  without server involvement. Proof lives entirely in the browser.
- Mutation XSS (mXSS): sanitizer output is safe as parsed once, unsafe
  after browser re-serialization/reparse, classically via foreign
  content (SVG/MathML) and template/clobbering interactions.
- DOM clobbering: attacker-controlled ids/names shadow globals the app
  trusts, steering later code; a gadget-dependent chain, not standalone
  execution.
- Second-order/stored-via-file: SVG, HTML upload, markdown rendering,
  PDF/CSV export opened in a browser, log viewers, admin consoles.
- postMessage: listener trusts origin-agnostic messages and writes them
  to a sink; attacker page is the delivery vehicle.

Attacker model: unauthenticated or low-privilege user who can get a
victim (peer, admin, support agent) to view content or click a link.
If execution requires the victim to paste code, disable protections, or
use a non-default browser, the model collapses — say so.

## 3. Surface inventory (where it hides, signals)

Inventory contexts, not just parameters. For each input record: where it
is stored, where it renders, in whose browser, under what CSP.

Input surfaces:

- Profile fields, display names, bios, avatars (SVG), signatures.
- Comments, posts, messages, tickets, reviews, markdown everywhere.
- Search queries, error pages, 404 reflections, redirect parameters.
- Filenames, document titles, metadata (EXIF, PDF fields) rendered in UI.
- Admin/support consoles rendering user content — highest-value victim.
- Email templates, notification previews, PDF generators with HTML input.
- Import flows: CSV, contacts, calendar invites, RSS/feed ingestion.
- URL fragments and query params consumed by SPA routers and analytics.

Rendering signals:

- Framework escape hatches: `dangerouslySetInnerHTML`, `v-html`,
  `[innerHTML]`, `bypassSecurityTrust*`, `|safe`, `raw`, `html_safe`.
- Markdown pipelines with raw-HTML passthrough or unsafe link schemes.
- Sanitizer present but configured with broad allowlists, or applied on
  input instead of output (double-context bug).
- JSON embedded in HTML without `<` escaping; `</script>` breakout.
- Attribute contexts with unquoted values; URL contexts accepting
  `javascript:`/`data:` schemes; event-handler attributes built from data.
- CSP absent, report-only, or with `unsafe-inline`/broad host allowlists
  — record as impact modifier, not as the bug itself.
- Trusted Types absent where DOM sinks are fed by URL data.

Prioritize: stored + admin victim > stored + peer victim > reflected on
authenticated page > DOM with shareable URL > self-only contexts.

## 4. Detection workflow (ordered experiments, controls)

1. Canary reflection mapping: submit a unique inert marker containing
   context probes (quotes, angle brackets, backtick, slash) and locate
   every render point; classify each context before choosing payloads.
2. Encoding verdict per context: which characters survive, which are
   entity-encoded, stripped, or rejected. A WAF block is not encoding;
   note the layer that stopped you.
3. Minimal execution test in the classified context, in your own
   session first. Marker execution only.
4. Victim-context test: second fixture (peer, then admin-role fixture
   if self-provisionable) views the stored content or opens the crafted
   link in a clean profile. This step converts lead to finding.
5. Delivery realism: reflected — does the link survive the product's own
   sharing/redirect flow; stored — is viewing passive in normal use;
   DOM — is the source attacker-controllable via a shareable URL.
6. CSP/Trusted Types check on the exact page that executed: record the
   policy, whether it blocked anything, and whether execution depended
   on an allowlisted gadget. Do not bypass-hunt beyond proving the
   proven path; deeper CSP work is a separate cell.
7. Persistence check for stored: reload, other views (list, detail,
   search snippet, email, export), edit round-trip. Note every surface
   that executes; each is impact evidence, one report.
8. Cleanup: remove canary, verify removal in each executing surface.

Controls: marker without payload renders inertly (proves the field is
the vector); payload in a known-safe field does not execute (proves the
browser/profile is not the cause); victim fixture has no attacker
session state. If execution only occurs with devtools, extensions, or
disabled browser protections, the experiment is void.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by decision purpose; concrete strings live in `hunt-xss`.

- Context probes: inert character sets to classify encoding, always
  before execution attempts.
- HTML body execution: tag/event-handler canaries writing a DOM marker.
- Attribute breakout: quote-escape then handler injection, quoted and
  unquoted variants.
- URL context: dangerous-scheme links where click is required — label
  click-required honestly in severity; scheme checks on markdown links.
- JavaScript string context: quote/backslash escapes, template-literal
  interpolation, `</script>` sequence in JSON-in-HTML.
- DOM source→sink: fragment/query/postMessage canaries traced to sink;
  postMessage probes sent from your own test page with recorded origin.
- Sanitizer differentials: allowed-tag/attribute abuse, foreign-content
  (SVG/MathML) mutation cases, nesting depth, comment/CDATA edges —
  against your own stored canary only.
- File-borne: SVG with script, HTML upload; verdict depends on serving
  origin, content-type, `Content-Disposition`, and sandbox headers.
- Markdown: raw HTML passthrough, link/image scheme handling, reference
  definitions, autolink edge cases.
- Clobbering probes: id/name canaries checking whether app globals can
  be shadowed; claim only with a demonstrated gadget effect.

Escalation discipline: one working canary per context is proof; do not
build cookie-stealing or action-performing payloads to "show impact".
Impact is argued from victim role and page privileges, demonstrated at
most by a benign same-origin action on your own fixture (e.g. reading a
canary value from the victim fixture's page) where program rules allow.

## 6. Proof packet (exact artifacts required to claim)

- Vector: exact request/field storing or reflecting the canary, with
  marker value unique to the test.
- Execution evidence: screenshot or recording of marker execution in the
  victim fixture's clean profile, URL and account identity visible;
  console/DOM evidence acceptable if it ties execution to the page.
- Context classification: where the payload landed (body/attribute/URL/
  JS/DOM sink) and the rendered HTML or DOM snippet showing why it ran.
- Victim model statement: who views it in normal product use, what
  action they must take (none/click/open link), what privileges their
  session holds on that page.
- CSP/headers of the executing page, verbatim, with verdict on whether
  they mitigate the proven path.
- For DOM: source, sink, and the route; browser and version.
- For stored: persistence locations and cleanup confirmation.
- Negative control: same field, inert marker, no execution; or same
  payload, safe context, no execution.
- Scope note: surface, account roles, whether admin victim was a
  fixture you provisioned or an inference. Inference labelled as such.

Missing victim-context execution = lead, however ugly the reflection.
Report leads as leads if the program accepts them; never as confirmed.

## 7. False-positive guards (look-alikes and how to kill them)

- Reflection inside a safely encoded context (entities, JSON string
  with proper escaping). Kill: context classification, not vibes.
- Execution only in your own session on your own content (self-XSS).
  Kill: victim fixture test; without delivery, informative at best.
- Payload executes in a sandboxed iframe / null origin / `sandbox`
  attribute without `allow-scripts` escape. Kill: check origin of
  execution and what it can reach; sandboxed execution may be by design
  (rich embeds, previews).
- Uploaded HTML/SVG served from a separate user-content domain with
  correct content-type and disposition. Kill: origin analysis; that is
  the standard mitigation working.
- CSP actually blocks the path in a default browser; scanner fired in a
  profile with CSP disabled. Kill: clean profile, record violations.
- Sanitizer strips the dangerous parts; remaining markup is inert.
  Kill: DOM inspection of what actually rendered, not what was sent.
- Click-required `javascript:` link where the product warns or the
  scheme is stripped on render for others. Kill: victim-fixture render.
- DOM sink reachable only with attacker already controlling the page
  (console paste, extension). Kill: source must be attacker-deliverable.
- Error-page reflection behind authentication with no shareable route.
  Kill: delivery realism step; may still be low, not medium.
- Duplicate of a known sanitizer bypass in a library version the target
  does not run. Kill: version evidence from the actual render.

## 8. Severity & impact calibration

- High: stored execution for admin/support victims, or stored for many
  peers on a privileged page; session actions available same-origin
  (account settings, billing, API keys) reachable from executing page.
- Medium: stored peer-to-peer on ordinary pages; reflected on
  authenticated page with plausible link delivery; DOM via shareable
  URL on authenticated route.
- Low: reflected requiring unusual victim action, click-required scheme
  injection, execution in low-privilege/isolated origin with limited
  reach, self-XSS with a credible but convoluted delivery.
- Informative/none: self-only, sandboxed-by-design, CSP-blocked in
  default browsers with no bypass shown, reflection without execution.

Modifiers: HttpOnly cookies limit session theft but not same-origin
action forgery — do not let HttpOnly talk you out of severity, and do
not claim cookie theft against HttpOnly. CSP that blocks inline but
allows the proven gadget path is no mitigation. Victim count (one peer
vs every viewer of a public page) and persistence raise; short-lived
reflected on a logout page lowers. Admin victim inferred, not fixtured,
caps the claim at the peer-proven level with the inference stated.

## 9. Chaining (what it combines with)

- XSS + CSRF-token readability: script reads token, performs state
  change as victim; demonstrate on fixture with a benign action.
- XSS in admin console + admin functions → full compromise path; the
  console surface is the multiplier, prove victim role honestly.
- Stored XSS + IDOR: payload planted in an object only reachable via
  broken authorization; two findings, linked (see `pack-idor`).
- DOM clobbering + gadget → execution; neither half alone is the claim.
- Open redirect / login-page reflection → credential phishing realism;
  keep phishing claims modest and mechanism-based.
- XSS + weak CSP allowlist gadget → bypass; report the pair, credit
  which layer failed.
- postMessage listener flaw + XSS sink: attacker page delivers, sink
  executes; origin-check absence is root cause.
- Markdown/sanitizer mXSS + stored surface: sanitizer is root cause,
  surface determines victim model.

No worming, no mass-notification payloads, no real-user targeting to
prove a chain. Fixtures carry the whole demonstration.

## 10. Remediation & retest verification

Expected fix shapes:

- Contextual output encoding at render, framework auto-escape restored,
  escape hatches removed or fed only sanitized content.
- Allowlist sanitizer (maintained library) for rich text, applied on
  output, with foreign-content handling current.
- URL scheme allowlist for links/images; attribute quoting enforced.
- DOM: text-content APIs instead of HTML sinks; Trusted Types with a
  strict policy where sinks remain; postMessage origin validation.
- Defence in depth: CSP without `unsafe-inline`, nonce/hash based;
  user-content served from isolated origin with safe content-type and
  disposition; HttpOnly session cookies.

Retest: replay the exact canary in the exact context and victim fixture;
then probe sibling contexts of the same field (list/detail/email/export
renders) and the same sink fed by other sources. Confirm legitimate
rich content still renders (formatting, links, images) — a fix that
strips all markup may be accepted by the program but note the trade-off.
Verify stored canaries from before the fix are neutralized, not just
new submissions blocked. Record browser, CSP header, and sanitizer
behaviour observed.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: input field × render context × victim role. A field tested
in list view is not tested in email view; a peer victim is not an admin
victim.

States:

- `confirmed`: victim-fixture execution with proof packet complete.
- `lead-reflection`: unescaped reflection or sink reached, execution in
  victim context not shown. Never summarized as a finding.
- `negative`: context classified, encoding/sanitizer verified with
  probes, execution attempts in that context failed in clean profile.
- `self-only`: executes solely for the author; delivery mechanism
  absent after workflow step 5.
- `parked-policy`: stored testing forbidden, admin fixture unavailable,
  or mail-client rendering out of method; name the blocker.
- `parked-csp`: execution blocked by CSP, bypass not attempted or
  inconclusive; distinct from negative because code flaw may exist.
- `untested`: inventoried surface not probed.
- `out-of-scope`: excluded surface; cite rule.

Coverage summary: counts per state, plus explicit list of stored fields
and admin-rendered surfaces still untested or parked. "XSS covered"
requires every stored field resolved and every admin-rendered user
content surface at least lead-or-negative, with parked blockers named.
