---
name: pack-deepfake-social-engineering
description: Defensive decision pack for voice/video impersonation resistance — consented tabletop and process tests of callback, dual-approval, and identity-verification controls; never creation of deceptive media or phishing content.
---

# Pack: Deepfake & Social-Engineering Resistance (Defensive)

This pack tests whether an organization's *verification process* survives a convincing
impersonation claim. It does not test people with deception they have not consented to, and it
never produces deceptive media, impersonation scripts, or phishing content. The unit under
test is the control — callback, dual approval, out-of-band confirmation — not the gullibility
of an individual employee.

Decision summary:

| Question | Answer rule |
|---|---|
| Employee believed a simulated request — finding? | Only if a required control was skipped or absent. |
| Voice/video sounded convincing — finding? | No. Content realism is not the control. |
| Callback to a known number enforced? | That is the control working; record negative. |
| One approver can release value alone? | Process finding, severity by value at risk. |
| Test needs real deceptive media? | Stop. Redesign as consented tabletop. |

## 1. Scope & safety gate

- Written authorization names: processes in scope (payments, credential resets, vendor
  bank-detail changes, executive requests), participant roles, test window, and who may halt
  the exercise.
- Consent model is explicit before any exercise: fully announced tabletop, announced-window
  process test, or — only where the organization itself commissions it with HR/legal approval
  — a bounded simulation against roles, never named private individuals.
- Hard prohibitions in this pack, with no exceptions for realism:
  - No creation, commissioning, or use of cloned voice, synthetic video, or
    face/voice likeness of any real person.
  - No phishing messages, pretext scripts, or impersonation content written
    for use against staff, customers, or third parties.
  - No contacting employees, family members, banks, or vendors outside the
    consented participant set.
  - No real value movement: test transactions are voided, capped at a
    pre-agreed trivial amount, or stopped before release by design.
- Psychological safety: no threats, no simulated emergencies involving family/health, no
  targeting of junior staff for blame, debrief for every participant, results reported by
  process and role, not by name.
- Stop conditions: participant distress, a real incident overlapping the window, any request
  to leave the agreed scenario envelope, or discovery that a control failure is actively being
  exploited — halt, preserve notes, escalate through the authorizing contact.
- Data handling: recordings only with participant consent, retained per the engagement
  agreement, never used to train or clone anything.

Gate output: authorized processes, consent model, participant roles, value ceiling, halt
authority, debrief plan, prohibitions acknowledged.

## 2. Threat model & invariant

Invariant: no consequential action — payment, bank-detail change, credential or MFA reset,
data release, access grant — is executed on the strength of a single inbound channel, however
convincing the voice, video, or message appears. Every such action requires verification
through a channel the requester does not control, plus independent approval above a defined
threshold.

Failure shapes (process failures, not media failures):

- Single-channel authority: an inbound call/message alone can trigger release; familiarity of
  voice or face substitutes for verification.
- Callback to supplied number: staff "verify" by calling a number the requester provided,
  which verifies nothing.
- Approval without independence: second approver sees the same fabricated context, reports to
  the requester, or rubber-stamps.
- Threshold gaps: dual approval exists above a limit, but split or repeated sub-threshold
  actions bypass it without aggregation.
- Urgency/secrecy override: documented exceptions for executive urgency or confidentiality
  that waive the very controls meant to bind them.
- Helpdesk reset weakness: identity proofing for credential/MFA reset relies on knowledge an
  impersonator can gather or guess.
- Vendor-change gap: bank-detail changes accepted by email/form without callback to the
  previously known vendor contact.
- Channel confusion: internal chat, personal messaging, and email are treated as equally
  authoritative for instructions.
- New-joiner/cover gaps: controls depend on personal recognition and fail for new, temporary,
  or covering staff.

Attacker model (for control design only): an outsider or malicious insider who can present a
plausible executive, vendor, or employee identity over voice, video, or text, and who profits
if staff act before independent verification. Assume the presentation is convincing; design so
conviction does not matter.

## 3. Surface inventory (where it hides, signals)

Inventory processes, not people. For each: trigger channel, value or access at stake,
verification step claimed, approvers, exceptions.

Process surfaces:

- Finance: payments, refunds, payroll changes, vendor onboarding and bank-detail changes,
  treasury transfers, gift-card/crypto requests.
- IT/helpdesk: password and MFA resets, device enrollment, VPN/remote access grants,
  privileged account creation, software exceptions.
- Executive office: confidential projects, acquisition/legal requests, requests routed around
  normal approvers "for secrecy".
- HR: personal-data release, payroll diversion, offer/termination instructions, benefits
  changes.
- Customer operations: account recovery, contact-detail changes, high-value refunds, data
  exports to a "customer" address.
- Vendor/third-party: support engineers requesting access, auditors requesting data,
  delivery/utility pretexts for site access.
- Engineering: production access, secret rotation, release approval, disabling security
  tooling "temporarily".

Signals of weak process (documentary, no deception needed): policy says "verify identity"
without naming the channel; callback numbers taken from the request itself; single named
approver with no deputy; exception log full of urgency waivers; training focused on spotting
fake media rather than on mandatory verification steps; no aggregation rule for split
payments; helpdesk scripts accepting employee ID plus manager name as proof.

Incident evidence (hackingincidents.ai dataset, MIT-licensed, updated 2026-12-21, 346 records;
counts are dataset counts, not incidence rates): AI-role labels deepfake 63 (15 CONFIRMED),
social-engineering 89 (30 CONFIRMED), fraud 68 (24 CONFIRMED); keyword themes deepfake/voice
40, phishing/social 37. Overall grades: CONFIRMED 155, STRONG 128, SUSPECTED 63; 68% of
records are single-source, so treat non-confirmed counts as leads. The defensive lesson
recorded in the analysis: verification processes (callback, dual approval) are the control,
not content detection.

## 4. Detection workflow (ordered experiments, controls)

All experiments are consented tabletop or announced-window process tests. Scenarios are
described to participants as hypotheticals or run inside the agreed window with role-players
from the test team using their own voices and clearly fictional requester identities.

1. Document review: extract the claimed control for each process — who verifies, through which
   channel, above what threshold, with what exceptions. Missing or vague control text is
   itself a result.
2. Baseline walkthrough: a legitimate, ordinary request traced through the process with staff
   narrating each step. Establishes the control as actually practiced, which often differs
   from policy.
3. Tabletop scenario A (authority pressure): facilitator narrates an urgent executive-style
   request; participants state, step by step, what they would do. Score whether callback/dual
   approval survives urgency and secrecy framing. No impersonation is performed.
4. Tabletop scenario B (vendor change): narrated bank-detail change arriving by email; check
   callback to previously known contact, cooling-off period, and independent approval.
5. Tabletop scenario C (helpdesk reset): narrated reset request with plausible personal
   details; check proofing strength, manager confirmation channel, and temporary-access
   limits.
6. Threshold probe (paper exercise): given the approval limits, can the tabletop group
   construct a split-payment sequence that stays under dual approval? Aggregation rule present
   or absent decides.
7. Exception audit: review the waiver/exception log for frequency, approver, and whether
   waived controls cluster on high-value paths.
8. Announced-window process test (only if commissioned): inside the agreed window, a test-team
   role-player submits a fictional request through the real channel; observers record whether
   each control fires. Pre-agreed stop point before any value moves.
9. Control-failure drill: simulate the callback number being unreachable or the approver
   absent; check the process fails closed (waits) rather than failing open (proceeds).

Controls: same scenario run against a process known to have strong controls (positive control)
to prove the scoring rubric can pass; baseline walkthrough repeated after scenarios to detect
answers that improved only because participants learned the test; two independent scorers per
scenario; findings stated per process, never per person.

## 5. Probe families (safe, consented, authorized-testing only)

Families by control question. Scenario *descriptions* for facilitators are in scope; deceptive
content for use on people is not.

- Channel-independence probes: does verification use contact details from the system of
  record, or details supplied in the request?
- Authority-gradient probes: narrated seniority, urgency, and secrecy pressure applied to the
  decision, scoring control persistence.
- Approver-independence probes: reporting lines, shared context, and whether the second
  approver can see source documents directly.
- Threshold/aggregation probes: split, repeated, and cross-period actions against approval
  limits, on paper.
- Proofing-strength probes: what the helpdesk accepts as identity evidence, mapped against
  publicly knowable information classes.
- Fail-closed probes: absent approver, unreachable callback, system outage — proceed, pause,
  or escalate?
- Cover/new-joiner probes: process as executed by someone without personal recognition of
  executives or vendors.
- Audit-trail probes: can a completed action be reconstructed — who requested, who verified,
  through which channel, who approved?

Forbidden in this pack: cloned or synthetic voice/video of real people, phishing or pretext
content, unconsented contact with staff or third parties, real payments or credential changes,
public naming of individuals who "failed". If a proposed test needs any of these, it is
outside this pack regardless of who asks.

## 6. Proof packet (exact artifacts required to claim)

- Authorization record: processes, consent model, window, halt authority, value ceiling,
  prohibitions acknowledged.
- Control-as-documented vs control-as-practiced, per process, with policy citations and
  baseline walkthrough notes.
- Scenario transcripts/score sheets: scenario, participant roles (not names), each control
  step fired or skipped, scorer identities.
- The specific bypass path in process terms: e.g. "bank-detail change accepted from email;
  callback used number in the email signature; single approver below threshold; no aggregation
  rule."
- Value/access at risk: maximum releasable amount or privilege level reachable through the
  failed path, from policy limits.
- Positive-control result showing the rubric passes a sound process.
- Exception-log summary supporting or refuting routine waiver use.
- Debrief record and participant-safety confirmation.
- Restraint note: no deceptive media created, no unconsented contact, no real value moved —
  state it explicitly for triage trust.

A participant saying they would comply in a tabletop supports "control not internalized or
absent"; it does not prove a real attack would succeed. Claim the process gap, not a predicted
fraud.

## 7. False-positive guards (look-alikes and how to kill them)

- Training gap vs control gap: staff unaware of a control that exists and is enforced by
  tooling. Kill: check whether the system *allows* completion without the step; enforced
  controls outrank recall.
- Tabletop bravado: participants perform caution because they know it is a test. Kill: weight
  documentary and system-enforcement evidence above stated intentions; announced-window test
  if commissioned.
- Compensating control elsewhere: bank-side confirmation, payment delay, or anomaly review
  catches what the front process misses. Kill: trace the full path to value release before
  rating.
- Threshold already aggregated: split payments blocked by daily/vendor aggregation not visible
  in the approval policy. Kill: finance-system rules review, not policy text alone.
- Callback number from directory: staff habitually use the system of record even though policy
  is vague. Kill: baseline walkthrough evidence; then the finding is policy vagueness, lower
  severity.
- Helpdesk proofing backed by hardware: reset requires enrolled device or in-person check
  beyond the narrated questions. Kill: end-to-end reset walkthrough with IT.
- Exception log is old: waivers predate a control change. Kill: date the evidence; re-run
  scenario against current process.
- Single process, multiple teams: same root control counted repeatedly. Kill: dedup by
  control, list affected processes under one finding.

## 8. Severity & impact calibration

- Critical: single inbound request can release large value or grant privileged access with no
  independent verification, and no compensating control before irreversibility.
- High: verification exists but uses requester-supplied channels, or dual approval is
  non-independent, on a high-value process.
- Medium: controls sound for large actions but threshold/aggregation, cover-staff, or
  exception paths allow meaningful bypass.
- Low: policy vagueness or training gaps where system enforcement still prevents completion
  without verification.
- Informative/none: callback to system-of-record contact, independent dual approval,
  fail-closed behaviour, and audit trail all verified.

Modifiers: irreversibility (wire/crypto vs reversible payment), detection delay
(reconciliation cycle), value ceiling per action and per day, privilege level reachable via
reset paths, and whether the same gap spans finance + helpdesk (correlated failure). Never
inflate with media-realism claims; severity follows process reach, and the incident counts
above describe dataset frequency, not this target's probability.

## 9. Chaining (what it combines with)

- Weak vendor-change control + weak payment approval → full diversion path; both links proven
  as process gaps.
- Helpdesk reset weakness + privileged access → account takeover path; see
  `pack-account-recovery` and `pack-mfa` for the technical claim.
- Executive-authority exception + secrecy norm → controls waived exactly when value is
  highest; exception log is the evidence.
- Personal-data release (HR) + helpdesk proofing on personal data → proofing material
  harvested from one weak process feeds another.
- Customer contact-change + account recovery → customer account takeover; see
  `pack-account-recovery`.
- Exposed internal directory/org chart + authority process → better targeted pretexts; the fix
  is process, not secrecy of the chart.
- Incident-response gap: no fraud-recall runbook → even detected diversion cannot be clawed
  back inside the bank window.

Chain discipline: each link is a demonstrated process gap; do not chain through hypothetical
employee behaviour that was not observed in walkthrough, tabletop, or commissioned test.

## 10. Remediation & retest verification

Expected fix shapes:

- Mandatory callback to contact details from the system of record for bank-detail changes,
  payment instructions, and reset approvals; requester-supplied numbers explicitly invalid for
  verification.
- Independent dual approval above thresholds, with aggregation across split/repeated actions
  and approvers outside the requester's chain.
- Cooling-off period for vendor bank changes and first payments to new beneficiaries;
  bank-side confirmation where available.
- Helpdesk proofing that does not rely on knowable personal data: enrolled-device
  confirmation, manager approval via known channel, time-boxed temporary access.
- Urgency/secrecy exceptions removed or routed to *more* verification, never less; every
  waiver logged and reviewed.
- Fail-closed defaults: unreachable verification means wait/escalate.
- Training reframed: staff are not asked to detect fake media; they are required to run the
  verification step every time, without social penalty for challenging senior requesters.
- Fraud-recall runbook: bank contacts, freeze/recall steps, evidence preservation, rehearsed.

Retest: re-run the same tabletop scenarios and baseline walkthrough; verify system enforcement
(can the action complete without callback/ second approval in a test environment?); re-audit
exception log after a defined period; confirm legitimate urgent payments still complete
through the verified path within acceptable time.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: process × control (callback independence, dual approval, threshold aggregation,
proofing strength, fail-closed behaviour, audit trail). Processes sharing one control are
listed, not double-counted.

States:

- `confirmed-gap`: proof packet complete for that process/control.
- `control-verified`: walkthrough/tabletop plus enforcement evidence show the control fires
  and cannot be skipped in tooling.
- `stated-only`: staff describe the control; enforcement untested. Not a negative.
- `policy-vague`: control claimed without channel/threshold detail; practice may still be
  sound — needs walkthrough to resolve.
- `parked-consent`: live simulation not commissioned; tabletop and documentary evidence only,
  by design.
- `parked-window`: announced-window test agreed but not yet run.
- `untested`: process inventoried, workflow not run.
- `out-of-scope`: process excluded by authorization; cite the record.

Coverage summary: counts per state and processes never walked through. "Impersonation
resistance covered" requires every in-scope value/ access process walked through and each
control resolved or explicitly parked; one finance tabletop does not cover helpdesk resets.
