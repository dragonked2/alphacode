---
name: report
description: Bug bounty report writing driven by a structured finding analysis and a mandatory quality review. Adaptive report structure, evidence-linked claims, evidence-derived severity. Use when writing reports or preparing submissions.
---

# REPORT WRITING — ANALYSIS FIRST, THEN PROSE

A report is the last step of a chain, not the first. Before any prose is
written, the finding must exist as a structured analysis (Section 1). The
report is then written *from* that analysis, in a structure that fits the
finding (Section 3), and it is not ready until the quality review passes
(Section 6). A report that skips the analysis inherits whatever the writer
happened to be thinking about; a report written from an analysis can be
checked against it, claim by claim.

Nothing in this skill assigns severity, impact, or remediation by
vulnerability category. Every statement in a report must trace to the
finding's own recorded evidence. Where the evidence does not establish
something, the report says so precisely — it never fills the gap with the
category's usual story.

---

## PRE-SUBMISSION CHECKLIST

Before writing ANY report, verify the finding state:

```
FINDING STATE: VALIDATED (passed all 7 gates)
  Gate 1 (Scope): ✓ Asset in program scope
  Gate 2 (Boundary): ✓ Security boundary violation identified
  Gate 3 (Attacker): ✓ Realistic attacker capability
  Gate 4 (Reproducible): ✓ Repeatable evidence; measured conditions for timing-dependent issues
  Gate 5 (Impact): ✓ Concrete security impact
  Gate 6 (FP): ✓ Relevant benign explanations tested; remaining uncertainty disclosed
  Gate 7 (Program): ✓ Checked against available program eligibility rules

IF ANY GATE FAILED → DO NOT WRITE A SUBMISSION REPORT
```

These gates govern submission-ready vulnerability claims. A failed or unknown
gate still belongs in internal candidate notes or the assessment's limitations;
do not hide unresolved work or claim that the program has accepted a report.
For intermittent behavior, include controlled trials, successes/attempts, timing,
settled state and negative controls rather than inventing deterministic results.

Attach a compact evidence index: finding ID -> original artifact -> actor/tenant
and fixture -> baseline/treatment -> observed invariant violation. Redact secrets
from the report while preserving reproducible request structure. Separate observed
impact from conditional chain extensions. Group variants by demonstrated root
cause, and keep independent authorization failures separate when the fix differs.

When supplying a structured HTTP proof, set its `effect` to an exact observable
from the controlled response pair. Use `{"source":"json_field","pointer":"/data/content","value":"owned-private-marker"}`,
`{"source":"header","name":"Location","value":"https://owned.example/nonce"}`,
or `{"source":"body_marker","marker":"owned-private-marker"}` as appropriate.
The exact value must occur in the tested capture and differ in the control.
Select the affected field itself. For asynchronous or write effects, use the
independent read-back, callback record, or settled state as evidence. A
response difference still requires verification of the protected boundary,
actor, causality, and actual impact. Keep non-HTTP artifacts and their
reproduction instructions in the evidence index.

Close the assessment with completed coverage under exact tested conditions,
failed/skipped/inconclusive work and its retry prerequisites, cleanup status and
remaining high-value questions. Tool completion and request volume are not proof
of exhaustive coverage.

---

## 1. THE STRUCTURED ANALYSIS (BEFORE ANY PROSE)

For every finding, establish these points from the recorded evidence —
not from the vulnerability's category — and keep them distinct:

1. **What was discovered** — the specific behavior, stated as an observation.
2. **Affected component and behavior** — where it happens, under what input.
3. **Underlying weakness** — the missing or incorrect control, in the
   technology's own terms.
4. **Supporting evidence** — the artifacts (exchanges, outputs, captures)
   that establish each claim, by evidence ID.
5. **Required conditions** — authentication state, privileges, interaction,
   configuration, timing: only the ones the evidence shows are needed.
6. **Demonstrated capability** — what the tester actually did, end to end.
7. **Impact, classified** — each consequence labelled as one of:
   *demonstrated* (observed), *reasonable potential* (follows from the
   demonstrated behavior without new assumptions), *speculative* (needs an
   additional unproven step), or *not established*.
8. **Limitations** — what was not tested, what could not be verified, and
   which benign explanations remain open.
9. **Reproducibility** — how many times, under what variation, with what
   controls; or why reproduction is partial.
10. **What would raise confidence** — the specific missing evidence, named
    concretely (the severity engine computes this list for scored findings).

Distinguish, in the analysis and in the report: raw observations,
application-specific identifiers, standardized classifications (CWE,
taxonomy categories), technical evidence, inferred behavior, and
demonstrated impact. They are different kinds of statement and a report
must never present one as another.

The analysis is also where grouping is decided: multiple observations that
share one demonstrated root cause are one finding; observations with
different fixes are separate findings even when they share a category.

Recording convention the engine reads: on the finding record, prefix
notes so the severity assessment and report can use them correctly —
`chain:` or `hypothetical:` for plausible-but-unverified consequences,
`mitigation:` for existing mitigations or recovery mechanisms,
`remediation:` for the recommended fix. Unprefixed notes are treated as
observations and are never promoted into impact, chains, or remediation.

---

## 2. WRITING STANDARD

Reports are written for a knowledgeable engineering reader who was not
present during testing. The standard:

- Native-quality English: correct grammar, natural sentence construction,
  no awkward machine-generated phrasing.
- Precise technical vocabulary, used consistently — one term per concept,
  throughout the report.
- Logical progression: behavior → observation → weakness → consequence.
- Concise paragraphs that each carry information. No filler, no padding,
  no restating the same fact in summary, description, and impact.
- Professional, neutral tone. No exaggeration, no marketing language, no
  claims stronger than the evidence.
- Depth follows the finding: a simple, well-evidenced issue gets a short
  report; a complex one gets the full treatment. Length is an output of
  the analysis, never a target.
- Two reports about different findings should not read as the same text
  with the names swapped. If they do, the writing is being driven by a
  template instead of by the analyses.

---

## 3. ADAPTIVE STRUCTURE

There is no fixed section list. Build the report from the analysis,
including what this finding needs and omitting what it does not:

- **Always**: a specific title; a short summary (what, where, demonstrated
  effect); the affected component; reproduction that a stranger can
  follow; the evidence, linked by ID; demonstrated impact; severity with
  its reasoning; remediation that addresses the demonstrated weakness.
- **When the analysis supports them**: preconditions (only if non-obvious),
  baseline/control comparisons (when the proof is differential),
  quantification (only with measured counts and their basis stated),
  chain notes (clearly labelled, unscored, in their own note),
  limitations (whenever anything material is unverified — which is most
  of the time), program-policy notes (when the program's own matrix
  differs from the technical assessment, one factual sentence).
- **Never**: sections present only because a template has them; generic
  category definitions standing in for an explanation of this finding;
  impact language copied from the category's reputation.

Platform field requirements (what the submission form asks for) are a
checklist to satisfy at submission time, not a prose structure:

- **HackerOne**: summary, weakness (CWE), steps, PoC, impact, remediation,
  severity (researcher-proposed CVSS where the program uses it).
- **Bugcrowd**: VRT category/subcategory for classification, P-rating
  proposed from demonstrated impact, description, steps, PoC, remediation.
- **Immunefi**: affected protocol/chain, demonstrated financial or
  protocol impact, PoC; theoretical impact is discounted — demonstrated
  only.
- **Intigriti / others**: follow the program's published fields and
  severity policy where one exists.

Classification labels (VRT, CWE) describe the finding for routing; they
never set its severity.

---

## 4. SEVERITY

Severity comes from the severity engine, not from this skill and not from
the category:

- The engine derives the proposed severity from the evidence tier, the
  demonstrated impact, and — when complete base metrics were recorded —
  the computed CVSS score. The category's typical rating is recorded as a
  triage anchor only; it is not the score, and the assessment says when
  the two diverge.
- CVSS in AlphaCode is **computed** from the recorded base metrics
  (exact CVSS v3.1 arithmetic in the severity engine) — never estimated,
  never arithmetic done in prose. Incomplete metrics are reported as an
  unscored vector, not rounded into a number.
- If a program scores with CVSS v4.0, record the v4.0 metrics the same
  way and compute with the official calculator; report the vector and
  the score together.
- Report demonstrated impact at its demonstrated severity. Chains are
  analyst notes, never scored. Confidence is reported separately from
  severity — a high-confidence Low is a Low.
- Where the program publishes its own severity matrix, state the
  technical assessment and, in one sentence, where it lands in the
  program's terms. Do not argue with the matrix.

### Severity filtering

When the user scopes the report ("Critical only", "High and above"):

1. Parse the filter at assessment start and record it in the scope
   file (see scope skill) — e.g. `Severity focus: Critical only`.
2. Tag EVERY finding with its assessed severity DURING testing, not at
   report time.
3. At report time, include only matching findings. State explicitly
   what was tested but filtered out:
   `Tested: XSS, open redirect, headers (below Critical threshold — excluded).`
4. Never inflate a finding to fill a filtered report — report "no
   findings at the requested severity" with the no-finding checklist
   (see runbook 10.9) instead.

---

## 5. EVIDENCE IN THE REPORT

Every finding ships with request + response + status code + impact
analysis (full standard in the evidence-locker skill):

- Each claim in the report names the evidence that supports it.
  Unsupported claims are removed or moved to limitations — never left
  standing as fact.
- Original evidence is preserved verbatim. Redaction removes secrets and
  real user data; it never edits the behavior the evidence demonstrates,
  and synthetic canary values are shown, not masked — they exist to be
  matched byte-for-byte.
- Auth findings: demonstrated with real authenticated requests — an
  unauthenticated observation without authed impact is not a finding.
- Code execution: the actual command output, not a description of it.
- Data exposure: the exposed data class and why it is sensitive, with
  real personal data minimized.
- Conflicting observations are reported as conflicts, with the current
  best explanation — not silently resolved in the finding's favor.
- Inconclusive results are labelled inconclusive, with the retry
  condition named.

---

## 6. QUALITY REVIEW (MANDATORY BEFORE "READY")

A report is ready when the review passes, not when its sections are
filled. The deterministic review (`report_review` in the severity/report
layer) checks, and the writer must resolve or explicitly accept, every
finding it raises:

- **Technical correctness** — claims match the structured analysis.
- **Evidence completeness** — every load-bearing claim is linked to
  evidence; missing reproduction information is named.
- **Reproducibility** — ordered steps, prerequisites stated, expected vs
  observed results distinguishable, conclusions traceable to steps.
- **Severity justification** — the stated severity equals the assessed
  severity; any divergence from the category anchor is explained by
  evidence, not by preference.
- **Impact accuracy** — demonstrated-impact text contains no speculative
  language ("could", "potentially", "may allow") presented as fact;
  potential consequences live in their own labelled place.
- **Remediation quality** — the recommendation addresses the demonstrated
  weakness in the affected technology; a restatement of the problem is
  not a remediation.
- **Internal consistency** — title, summary, impact, and severity agree;
  no section contradicts another.
- **English quality** — read the report once as its recipient: natural,
  precise, no filler, no repeated facts.

The review's readiness verdict measures exactly the checks above — it is
a completeness-and-consistency verdict over the report's own evidence,
not a prediction of program acceptance. Auto-revision is permitted for
mechanical issues (structure, labelling, consistency) while preserving
the original evidence and showing the user what changed; substantive
claims are never auto-revised into existence.

---

## 7. COMMON MISTAKES TO AVOID

1. **Vague titles** — "Security Issue" vs a title naming the behavior,
   the component, and the demonstrated effect.
2. **Category severity** — rating the label instead of the demonstration.
3. **Missing impact** — technical details without demonstrated consequence.
4. **Unreproducible steps** — steps that only work with the tester's
   unstated state.
5. **Sensitive data** — including real PII or live credentials.
6. **Walls of text** — structure exists to be navigated; use it.
7. **Duplicate submissions** — not checking the program's disclosed
   reports and known issues first.
8. **Out of scope** — testing or reporting excluded assets.
9. **Theoretical impact as fact** — "could potentially" written where
   "did" belongs, or the reverse.
10. **Template voice** — every report sounding identical.

---

## 8. EVIDENCE CLEANING

```bash
# Remove PII from screenshots
# Blur names, emails, phone numbers
# Use placeholder data

# Clean request/response pairs
# Remove session tokens
# Remove real credentials
# Use [REDACTED] for sensitive values

# Sanitize logs
# Remove IP addresses
# Remove usernames
# Use generic placeholders
```

Redaction is for submission copies. The evidence locker keeps the
original, hashed; the report notes what was redacted and why.

---

## REPORT REVIEW CHECKLIST

Before submitting:
- [ ] Structured analysis exists and the report matches it
- [ ] Title names behavior, component, and demonstrated effect
- [ ] Summary is one short paragraph: what, where, demonstrated effect
- [ ] Steps are reproducible by a stranger, in order
- [ ] Every load-bearing claim links to evidence
- [ ] Evidence is clean (no PII, no live credentials) and originals preserved
- [ ] Impact is demonstrated impact; potential is labelled as potential
- [ ] Severity equals the assessed severity, with its reasoning shown
- [ ] Remediation addresses the demonstrated weakness
- [ ] Limitations name everything material that is unverified
- [ ] Quality review passed or its findings explicitly accepted
- [ ] Duplicate check completed
- [ ] Program rules followed
- [ ] All 7 gates passed (documented in finding state)

## Closure / no-retry-loop discipline
- Identical-failure cap: the same tool/action failing the same way twice is a blocker to record (capture error, apply hint once, then switch tool/approach or record blocker with reopen condition) ? never loop.
- Closure is mandatory: every run ends with confirmed findings (0 or N), ruled-out classes with controls, blocked items with reopen conditions, and next action. A named deliverable is INCOMPLETE until the artifact exists at the intended path.
