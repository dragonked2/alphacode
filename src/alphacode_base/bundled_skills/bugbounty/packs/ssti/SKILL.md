---
name: pack-ssti
description: Decision layer for SSTI — reflection vs evaluation vs sandbox escape, canary arithmetic proof, intended-template false positives and severity gates.
---

# PACK: SERVER-SIDE TEMPLATE INJECTION (DECISION LAYER)

This pack decides *what a template probe result means*. `hunt-ssti`
holds engine fingerprints and payload families; this pack is the
adjudication layer between "49 appeared in the page" and a finding.
Three different bugs hide behind one probe: reflection, evaluation,
and sandbox escape. They have different proofs and different prices.
Never claim the third with evidence for the first.

## 1. Scope & safety gate

- Probe only inputs on your own account/session, with canary
  expressions whose output is a unique number or marker string.
- Stop at evaluation proof plus, at most, a harmless capability
  canary the program permits (reading a value you planted, or a
  configuration key name). Do not run operating-system commands,
  read credential files, or establish persistence to "prove RCE"
  unless the program explicitly authorises that depth — most
  programs pay on evaluation + engine/sandbox context.
- Stored-template surfaces (profile name rendered into email, PDF,
  invoice): ensure the rendered output goes only to you. Never
  plant a probe where other users or staff receive the render
  before you know what it does.
- Template editors are a feature in many products (email templates,
  report builders, CMS themes). If your role is *supposed* to author
  templates, injection is the product working; the finding, if any,
  is sandbox escape or cross-tenant reach — decide which before
  probing (§7).
- Error-based probing: a handful of malformed expressions, not a
  fuzzing campaign against a production renderer.
- Gate record: input, account, render audience, program depth
  allowance, canary values chosen.

## 2. Threat model & invariant

The invariant: **user input is template *data*, never template
*code*.** The renderer may substitute values; it must not parse,
evaluate, or traverse objects from user-controlled strings.

Classify every signal into exactly one level:

| Level | Meaning | Evidence shape |
|---|---|---|
| L0 Reflection | Input echoed verbatim | Probe string appears unchanged |
| L1 Evaluation | Expression computed by the engine | Unique arithmetic result, control differs |
| L2 Object access | Template can reach app objects/config | Planted/config canary value rendered |
| L3 Code execution | Engine escape to host code | Only with program-authorised harmless canary |

Decisions that follow from the level: L0 is XSS territory (hand to
that pack; check context/encoding). L1 is a genuine SSTI finding
whose severity depends on engine, sandbox, and audience. L2 raises
severity materially. L3 is claimed only when demonstrated within
program rules — otherwise state it as *likely consequence given
engine X unsandboxed*, clearly labelled as inference.

Two architectural variants change the threat model:

- **Direct:** your input is rendered in the response you receive.
  Proof is immediate; audience is yourself until stored.
- **Stored/second-order:** input saved now, rendered later into
  email, PDF, admin panel, export, or another user's page. Audience
  and privilege of the render context set severity; the delay
  demands marker-based tracking (§4).

Also distinguish *who controls the template*: fully user-authored
template (feature), user data inside a developer template (classic
SSTI when delimiters in data are parsed), and user-selected template
name/path (path traversal / template-choice flaw, different pack
judgement). Misclassifying the variant misprices the finding.

Threat model: a low-privilege user whose data reaches a server-side
renderer that parses it as code, in a context whose objects or
audience exceed the user's own privilege.

## 3. Surface inventory (where it hides, signals)

Inventory render points, not just search boxes. For each: input
field, render timing (immediate/stored), audience, likely engine.

- **Immediate renders:** search results, error pages echoing input,
  preview endpoints, name/greeting personalisation, 404 templates.
- **Email generation:** display name, company name, custom message
  fields rendered into transactional email — render audience is
  the recipient; use your own inbox as canary.
- **Document generation:** invoice/receipt fields, PDF export,
  report builders, certificate generators with user-supplied text.
- **Notification templates:** webhook payload templates, alert
  messages, chat-bot responses with user variables.
- **CMS/marketing:** landing-page builders, email campaign editors,
  theme customisation — intended-template territory; check role.
- **Admin/staff renders:** user data rendered in moderation queues,
  support consoles, audit exports — stored SSTI with privileged
  audience.
- **Error and debug pages:** framework error templates reflecting
  path/query; engine disclosure here is a fingerprint gift.
- **Filename/metadata renders:** uploaded file names, document
  titles, image captions flowing into generated documents.

Signals: framework fingerprints (Python/Jinja2/Twig/FreeMarker/
Handlebars/Pug/Mako shapes from `hunt-ssti`), template-ish error
messages, `{{ }}`/`{% %}`/`${ }`/`#{ }` handling differences between
fields, preview features, "personalisation tokens" documentation,
and fields that strip HTML but keep braces — someone thought about
XSS and not about the renderer.

Prioritise stored renders into privileged or external audiences and
direct renders on unauthenticated inputs; deprioritise self-only
previews in sandboxed logic-less engines until L1 is shown.

## 4. Detection workflow (ordered experiments, controls)

1. **Reflection baseline.** Submit a unique inert marker string.
   Confirm where and how it renders (encoded? verbatim? truncated?).
   This maps the render point and audience before any syntax.
2. **Delimiter probe.** Submit the engine-family delimiter shapes
   around the marker, one family at a time. Verbatim echo = L0 for
   that family; disappearance or error = parser attention, a signal
   to refine, not a finding.
3. **Arithmetic canary.** Use operands chosen so the result cannot
   occur naturally: two-digit × two-digit with a unique product,
   e.g. values whose product is a recognisable canary number.
   L1 requires the product rendered and the expression absent.
4. **Control pair.** Same field, same shape, operands changed:
   result must track the operands. Also a literal-text control:
   the product digits typed directly render as themselves. Tracking
   + literal control kills coincidence and caching explanations.
5. **String-operation canary.** A concatenation/repetition probe
   producing a unique marker string confirms evaluation in a second
   operation family — protects against a calculator feature or
   search-engine arithmetic answering your probe instead.
6. **Context mapping.** Determine render context: HTML body,
   attribute, email subject/body, PDF text, JSON value. Context
   decides whether L0 was ever XSS and who the audience is.
7. **Stored-render tracking.** For second-order surfaces, plant
   distinct markers per field, trigger each render (send yourself
   the email, generate the PDF), and record which field evaluated
   in which artifact. One marker per field, or attribution is lost.
8. **Sandbox characterisation (bounded).** If L1 confirmed and the
   program allows depth: test whether a planted/config canary
   value is reachable (L2) using the mildest probe that answers
   yes/no. Stop at the first capability answer; do not enumerate
   the object graph.
9. **Negative control.** A field known to be plain data (or the
   same field with delimiters escaped by you) must render
   literally. If everything "evaluates", your oracle is broken.

Decision points: arithmetic answered but string ops not — suspect
a formula/calculator feature (spreadsheet-like fields are intended
evaluation; classify under §7). Evaluation only in preview, not in
the real render — the preview renderer is still a surface, but
audience and severity change; prove which renderer production uses.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are canary expressions; engine-specific syntax lives in
`hunt-ssti`. Families, in escalation order — stop at the level the
program pays for:

- **Marker reflection probes:** unique string, no syntax.
- **Delimiter probes:** each engine family's delimiters around a
  marker, watching echo vs swallow vs error.
- **Arithmetic canaries:** unique-operand multiplication/addition
  pairs, plus the changed-operand control.
- **String canaries:** concatenation/repetition yielding a unique
  marker, confirming a second operation family.
- **Conditional canaries:** expression rendering marker A or B
  depending on a comparison you control — proves logic evaluation,
  useful when arithmetic output is filtered.
- **Error differentials:** one malformed expression per family;
  error class names fingerprint the engine. Few, deliberate, logged.
- **Blind canaries:** where output is not visible (email to a
  system address, async PDF), use a conditional that changes an
  observable you own — delivery to your inbox, file size/name of
  your generated document, or a request to your own listener if
  the program permits OOB. Timing-only blind proof needs repeated
  trials with controls and is the weakest form; label it so.
- **Capability canary (L2, if authorised):** render a value you
  planted in your own profile/config-adjacent field through the
  template context, proving object reach without touching secrets.

Excluded: OS command execution, file reads of system/credential
paths, sandbox-escape chains beyond a yes/no capability answer,
and probes rendered to other users.

## 6. Proof packet (exact artifacts required to claim)

- Surface record: input field, render point, timing (immediate/
  stored), audience, account/role used.
- Reflection baseline showing the marker's normal rendering.
- Arithmetic canary pair: both operand sets, both products
  rendered, expressions absent — plus literal-text control.
- String/conditional canary result as second operation family.
- Engine identification evidence: error class, syntax behaviour,
  or framework fingerprint — stated as identified vs inferred.
- Level claimed (L1/L2/L3) with evidence matched to that level;
  L3 inference, if mentioned, labelled as inference with the
  engine/sandbox facts it rests on.
- For stored: the artifact (email/PDF/export) received by you,
  field-to-marker attribution, trigger steps to reproduce.
- Role analysis: why template authorship is not intended for this
  role, quoting product copy/permissions where available.
- Cleanup: stored probes removed from profile/fields, generated
  artifacts deleted where possible.

"49 in the page" alone — single operand pair, no control, no
context — is a signal. The packet above is the finding.

## 7. False-positive guards

- **Intended template authorship.** Email/report/theme editors for
  privileged roles: evaluation is the feature. Finding requires
  sandbox escape, cross-tenant reach, or a role that should not
  author templates reaching the editor.
- **Intended formula fields.** Spreadsheet-like, pricing-formula,
  and calculated-field features evaluate by design. The flaw would
  be reaching beyond the formula sandbox, not arithmetic working.
- **Client-side templating.** Angular/Vue/Mustache in the browser
  evaluating your input in your browser is self-XSS-shaped;
  confirm server-side rendering (response source, email/PDF
  artifact, second session) before claiming SSTI.
- **Search/calculator answers.** Search features that compute
  arithmetic queries mimic L1. The string-operation canary and
  delimiter behaviour separate them.
- **Reflection with encoding.** Delimiters echoed encoded or
  stripped is the control working; do not report attempted SSTI.
- **Sandboxed logic-less engines.** Mustache/Handlebars-style
  evaluation of variables without object traversal may be L1 with
  minimal impact; severity must reflect the sandbox, and some
  programs treat it as informational — say so plainly.
- **Admin-only self-render.** A super-admin injecting into their
  own render with no lower-privilege path is not a privilege
  boundary crossing. Name the boundary or drop the claim.
- **WAF/error-page artefacts.** Block pages reflecting probes are
  not the application renderer.

## 8. Severity & impact calibration

Severity = level × audience × engine/sandbox × reachability:

- **L1, self-audience, sandboxed logic-less:** low/informational.
- **L1, unsandboxed expressive engine (Jinja2/Twig/FreeMarker
  class), authenticated low-privilege:** medium, rising with
  stored/privileged audience; L2 object/config reach pushes high.
- **L1 unauthenticated or stored into staff/external renders:**
  high, because the render context exceeds attacker privilege.
- **L2 demonstrated:** high — data beyond the user's tenancy or
  application config is reachable.
- **L3 demonstrated within program rules:** critical. L3 *inferred*
  from unsandboxed engine: report severity as the demonstrated
  level with the inference stated; let the program price it.
- **Cross-tenant template reach** (your template renders another
  tenant's data): high regardless of level, on tenancy grounds.

Discounts: privileged role required, preview-only renderer,
aggressive sandbox with allowlisted filters, output encoding that
contains impact to the render artifact. Never price command
execution that was neither demonstrated nor clearly inferable
from a named unsandboxed engine.

## 9. Chaining

- SSTI → stored XSS context: evaluation producing unencoded HTML
  in others' browsers; prove audience here, script context there.
- SSTI + upload: filename/metadata fields rendered into generated
  documents — upload pack proves delivery, this pack proves render.
- SSTI + email/PDF generation: artifact leaving the platform
  (phishing-shaped documents from a trusted sender) is impact
  colour, demonstrated only with artifacts sent to yourself.
- SSTI as config disclosure stepping stone: L2 values feeding
  another class must be canary values you planted or key names,
  not harvested secrets.
- Template-choice/path flaws adjacent to SSTI: keep claims
  separated; choosing another tenant's template is authorisation,
  parsing your data as code is SSTI.
- Chain rule: each link proven at its own level; severity caps at
  the weakest proven link.

## 10. Remediation & retest verification

Fixes that close SSTI:

1. Never build templates from user input: developer-authored
   templates, user values passed as data with autoescaping on.
2. Where user templates are a feature: logic-less or sandboxed
   engine, allowlisted variables/filters, no object traversal,
   resource limits, per-tenant isolation.
3. Render stored user content through the same data-only path in
   every artifact (email, PDF, export, admin) — second-order
   renders are where fixes are forgotten.
4. Error pages that do not leak engine internals; delimiter
   filtering only as defence-in-depth, never the primary fix.

Non-fixes to name: HTML-escaping alone (does not stop evaluation),
blocklisting one delimiter pair, WAF rules as the sole control.

Retest: rerun marker, arithmetic pair + control, string canary,
and the stored-render trigger for each artifact type. Pass =
probes render literally everywhere, legitimate personalisation
still substitutes values, and previously stored probe content is
inert. Test a neighbouring field too — fixes often cover the
reported field only.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Render point + audience recorded | Baseline run |
| `reflection-only` | Marker renders, delimiters literal | Closed or new engine family |
| `signal` | Delimiter swallowed/error, no canary proof | Canary pair run |
| `evaluated` | L1 canary pair + control proven | Level/audience characterised |
| `confirmed` | Full proof packet (§6) complete | Report filed |
| `intended-feature` | Template/formula authorship by design | Sandbox/tenancy check done |
| `blocked-scope` | Render surface excluded by program | Scope changes |
| `blocked-fixture` | No account/inbox/artifact access | Fixture obtained |
| `not-applicable` | No server-side rendering of user data | — |

Rules: each render artifact (page/email/PDF/admin) is its own row;
`evaluated` without audience characterisation is not yet a
severity claim; `intended-feature` rows record the sandbox check
result so the surface is not re-hunted blindly.
