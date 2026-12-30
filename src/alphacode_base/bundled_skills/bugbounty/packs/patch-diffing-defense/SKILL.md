---
name: pack-patch-diffing-defense
description: Defensive decision pack for the patch-diffing race — authorized variant analysis on patched code, patch-completeness testing, regression tests, and rollout-speed verification.
---

# Pack: Patch-Diffing Defense (Variant Analysis & Rollout)

Attackers diff patches to find the bug the patch fixes, then race unpatched deployments.
This pack is the defender's side of that race: given a patch — yours or an upstream
dependency's — prove the fix is complete, hunt authorized variants in code you own or
are engaged to test, lock the class down with regression tests, and verify rollout
actually reached every deployment. It produces fixes and tests, not exploits for use
against third parties.

Decision summary:

| Question | Answer rule |
|---|---|
| Patch merged — done? | No. Completeness, variants, rollout remain. |
| Variant found in own code — finding? | Yes, with regression test and fix path. |
| Diff reveals bug class — publish PoC? | Follow disclosure policy; defenders first. |
| One deployment still unpatched? | Exposure window is open; severity by reach. |
| Test passes on patched code only? | Incomplete: must fail pre-patch too. |

## 1. Scope & safety gate

- Authorized code only: repositories, forks, and deployments you own or are explicitly
  engaged to test, plus public upstream diffs read for defensive analysis. No probing
  third-party systems to check whether they are patched.
- Variant hunting targets the patched codebase and its siblings in scope. A variant in
  someone else's product is a coordinated-disclosure report, not a test target.
- Proof standard is a failing regression test or a bounded local reproduction on your
  own build — not a weaponized exploit, not shellcode, not a bypass packaged for reuse
  against others.
- Handle diff-derived knowledge as sensitive until rollout completes: restrict
  circulation, avoid public detail that shortens the attacker's race, follow the
  project's disclosure timeline.
- Production verification is version/config attestation and benign health checks on your
  own deployments; no exploit attempts against production, even your own, without
  explicit written approval and a maintenance window.
- Respect embargoes: pre-release patches shared under embargo stay inside the embargoed
  group; variant results go to the vendor first.
- Time-box the race work: the goal is a complete fix shipped fast, not an open-ended
  research project while deployments sit exposed.

Gate output: in-scope repos/deployments, patch/diff under analysis, disclosure
constraints, proof standard, rollout owner, deadline.

## 2. Threat model & invariant

Invariant: when a security patch lands, (a) the root-cause class is fixed everywhere it
occurs in scope, not only at the reported site; (b) a regression test fails on the
vulnerable code and passes on the patched code; (c) every deployment reaches the fixed
version inside a window proportionate to exploitability; (d) detection exists for
attempts against the class during and after the window.

Failure shapes:

- Site fix, class alive: patch guards the reported call site; sibling call sites,
  overloads, or copy-pasted code keep the bug.
- Incomplete validation: fix checks one encoding, type, length, or path; variants route
  around the check (the classic patch bypass).
- Fix in one branch only: main patched; release/LTS/backport branches or vendored copies
  missed.
- Rollout lag: fix released but deployments, containers, appliances, or customer
  installs update slowly or never; diff tells attackers exactly where to look meanwhile.
- Silent non-deployment: version claims updated, but config, feature flag, or cached
  artifact keeps vulnerable code path live.
- Test theatre: regression test passes both before and after the patch, proving nothing;
  or tests the mock, not the real path.
- Advisory without detection: patch ships with no logging/alerting for exploitation
  attempts against unpatched instances.
- Dependency shadow: direct dependency updated; transitive or shaded/ vendored copy of
  the vulnerable code remains in the build.
- Reintroduction: later refactor or merge reverts the guard; no test notices because the
  regression test was never added.

Attacker model (for prioritization): a fast follower who diffs public patches,
identifies the bug class within hours, and scans for unpatched or incompletely patched
deployments. Assume the diff is public the moment the patch is; defence is completeness
plus speed.

## 3. Surface inventory (where it hides, signals)

Inventory patch surfaces, not just the diff. For each: root-cause class, sibling sites,
branches, deployment fleet, detection.

Surfaces to enumerate:

- The diff itself: files/functions changed, validation added, error paths altered, tests
  added (or conspicuously absent).
- Sibling code: same helper called elsewhere, parallel implementations (v1/v2 APIs,
  sync/async paths, language ports), copy-paste clusters.
- Input variants of the class: alternate encodings, types, sizes, orderings, locales,
  protocol versions reaching the same sink.
- Branches and artifacts: release branches, LTS, containers, VM/ appliance images,
  desktop/mobile builds, vendored/shaded copies.
- Dependency graph: direct and transitive instances, lockfile vs actually-built
  artifact, plugins bundling their own copy.
- Deployment fleet: version distribution, auto-update coverage, customer-managed
  installs, forgotten staging/demo instances.
- Detection surface: logs that would show attempts, WAF/IDS rules for the class,
  crash/telemetry signals from unpatched instances.

Signals: patch touches validation but adds no test; fix is a denylist entry; commit
message vaguer than the diff; multiple CVEs in the same component in sequence (variant
pressure); version skew across fleet; advisory published before fleet coverage is high.

Incident evidence (hackingincidents.ai dataset, MIT-licensed, updated 2026-12-21, 346
records; dataset counts, not incidence rates): AI-role exploit-dev 43 (26 CONFIRMED) and
vuln-research 23 (18 CONFIRMED) — high confirmed share; theme vulnerability exploitation
59 (39 CONFIRMED, highest confirmed share). Overall grades: CONFIRMED 155, STRONG 128,
SUSPECTED 63; 68% single-source, so non-confirmed counts are leads. The analysis lesson:
diffing patches and variant hunting outpace slow remediation; defenders need variant
analysis and fast rollout. This pack operationalizes that lesson.

## 4. Detection workflow (ordered experiments, controls)

1. Diff comprehension: state the root-cause class in one sentence — sink, missing/weak
   check, attacker-controlled input. If the class cannot be stated, variant hunting is
   not yet possible; read the advisory, tests, and surrounding code until it can.
2. Pre/post reproduction (local, own build): regression test or bounded harness that
   fails on the vulnerable revision and passes on the patched revision. This pair is the
   control for everything after; a test passing on both invalidates the setup.
3. Sibling sweep: search scope for the same sink/helper/pattern — callers, parallel
   implementations, ports, vendored copies. List every site; classify guarded /
   unguarded / not reachable.
4. Variant generation (defensive): mutate the triggering input along the dimensions the
   fix checks — encoding, type, boundary values, ordering, alternate routes to the sink
   — and run each against the patched build locally. A variant that still triggers is a
   patch-completeness finding, reported with its regression test.
5. Branch/artifact audit: verify the fix (or equivalent) exists on every supported
   branch and in every built artifact; check vendored and transitive copies by version
   and by code presence, not by lockfile alone.
6. Rollout measurement: fleet version distribution over time from your own
   telemetry/inventory; time-to-50%/90%/100% coverage; identify the long tail
   (customer-managed, offline, forgotten).
7. Deployment-truth check: on your own deployments, attest running version and
   config/flag state; confirm the patched code path is the live one (no cached artifact,
   no flag bypass).
8. Detection check: confirm logs/alerts fire on a benign local simulation of the attempt
   pattern in staging; define the hunt query for the exposure window and run it over
   retained logs.
9. Reintroduction guard: regression tests wired into CI on every branch that carries the
   fix; a revert of the guard turns CI red.

Controls: vulnerable-revision failure (positive control), patched-revision pass,
unrelated-input pass (test is not trivially failing), and a known-guarded sibling site
classified correctly by the sweep method. Without the pre/post pair, variant results are
uninterpretable.

## 5. Probe families (safe, local, authorized-testing only)

Families by completeness question; all run on own builds/fixtures.

- Sibling-site probes: same sink reached through other callers, APIs, protocol versions,
  or ports, each with the regression harness.
- Encoding variants: alternate character/URL/Unicode/serialization encodings of the
  triggering input against the patched check.
- Boundary variants: lengths, counts, integer edges, empty/null, duplicate fields,
  ordering permutations around the fixed check.
- Type variants: string/number/boolean/array/object confusion where the fix assumes one
  type.
- Route variants: alternate endpoints, methods, content types, or import paths reaching
  the same sink without the patched guard.
- State variants: authenticated vs anonymous, feature-flag states, config permutations,
  cached vs fresh artifact.
- Branch variants: the harness run against each supported branch and each artifact type
  (container, package, appliance image).
- Fleet probes: version attestation queries over own inventory; benign health/version
  checks on own deployments only.

Forbidden in this pack: exploit development for third-party targets, scanning others for
unpatched instances, public PoC release ahead of disclosure policy, production
exploitation attempts, and withholding a variant from the vendor/project to preserve it.
Variants found in scope are fixed or disclosed, promptly, through the proper channel.

## 6. Proof packet (exact artifacts required to claim)

- Patch identification: project, versions/commits, advisory/CVE if any, diff summary,
  root-cause class statement.
- Pre/post pair: regression test or harness, failure output on the vulnerable revision,
  pass output on the patched revision, exact commands and revisions for both.
- Sibling inventory: every site searched, method (queries/patterns), classification per
  site, and evidence for unguarded/reachable calls.
- Variant results: each variant family run, which triggered on the patched build,
  minimized local reproduction for any that did.
- Branch/artifact matrix: fix presence per branch/artifact/vendored copy, with version
  and code-presence evidence.
- Rollout data: fleet coverage over time, long-tail list, exposure window from patch
  publication to coverage milestones.
- Detection evidence: log/alert fired in staging simulation, hunt query and results over
  the exposure window.
- Disclosure record: vendor/project notified of variants, timeline, embargo constraints
  observed.
- Restraint note: local/own-build testing only, no third-party probing, no public PoC
  ahead of policy.

"Patch merged" supports none of the completeness claims. Each claim — class fixed,
variants closed, fleet covered, detection live — needs its own artifact above.

## 7. False-positive guards (look-alikes and how to kill them)

- Sibling site not reachable: same pattern, but input is not attacker-controlled there.
  Kill: reachability trace from entry point to sink; classify unreachable with evidence,
  keep in inventory.
- Variant blocked downstream: patched check bypassed, but a second control stops
  exploitation. Kill: end-to-end harness on patched build; report as defence-in-depth
  note, not completeness failure, only if downstream block is proven, not assumed.
- Test passes pre-patch: harness does not exercise the bug. Kill: pre/post pair
  requirement; fix the harness before trusting variants.
- Version string updated, code not: backport with different version numbering, or
  version bump without the fix. Kill: code-presence check for the guard, not version
  comparison alone.
- Fleet telemetry blind spot: unmanaged installs invisible to rollout metrics. Kill:
  state coverage denominator honestly; unknown fleet is unmeasured exposure, not
  covered.
- Advisory severity vs local reachability: upstream critical, but the vulnerable feature
  is disabled/unreachable in your deployment. Kill: config/feature evidence; still
  patch, rate local exposure separately from upstream severity.
- Duplicate variants, one root cause. Kill: dedup by missing check; one finding, variant
  families listed as evidence.
- Flaky harness: intermittent failure read as variant success. Kill: repeat runs,
  deterministic fixture, unrelated-input control.

## 8. Severity & impact calibration

- Critical: patch bypass/variant reachable in current release with the original impact,
  or fleet largely unpatched past the window while exploitation of the class is known to
  be active.
- High: unguarded sibling site reachable with meaningful impact; supported
  branch/artifact missing the fix; long-tail deployments internet-facing and unpatched.
- Medium: variant requiring unusual config/auth/state; rollout slow but internal-only
  exposure; detection absent during window.
- Low: sibling sites unreachable or downstream-blocked (proven); test gaps without a
  live variant; minor version skew closing fast.
- Informative/none: class fixed at all sites, pre/post tests in CI, fleet coverage
  complete inside window, detection verified.

Modifiers: exploitability of the original class, internet exposure of unpatched
instances, time since patch publication (diff is public), auto-update coverage, and
whether the same component has a history of variant CVEs. Dataset counts above show
attacker investment in exploit development; they do not raise a specific deployment's
rating without exposure evidence.

## 9. Chaining (what it combines with)

- Incomplete patch + public diff → attacker variant race; completeness work in §4 is the
  direct counter.
- Slow rollout + internet-facing fleet → mass exploitation window; prioritize coverage
  over additional features until closed.
- Variant in sibling API + weaker auth there → impact upgrade; see `pack-api` /
  `pack-auth` for the auth-side claim.
- Vendored copy missed + supply-chain trust → fix appears applied while shipped artifact
  stays vulnerable; see model/dependency supply-chain packs where present.
- No detection + long window → silent compromise assumption; hunt retained logs before
  declaring the window clean.
- Regression test absent + refactor → reintroduction; CI guard is the chain-breaker.
- Advisory detail + unpatched customer installs → disclosure timing must balance
  defender warning against attacker roadmap; follow project policy, push update
  mechanisms, not exploit detail.
- Exposed AI service running unpatched framework → see `pack-exposed-ai-services` for
  exposure proof ceilings.

Chain discipline: each link evidenced — variant reproduction, fleet data, reachability —
never chained on "attackers are fast" alone.

## 10. Remediation & retest verification

Expected fix shapes:

- Fix the class at the shared sink/helper, not per call site, where architecture allows;
  guard every sibling site the sweep found.
- Allowlist-style validation over denylist additions; canonicalize before checking;
  check type, length, and encoding explicitly.
- Regression tests for the original trigger and each variant family, failing pre-patch,
  passing post-patch, running in CI per branch.
- Backport to all supported branches; rebuild all artifacts; update vendored/transitive
  copies; verify by code presence in artifacts.
- Rollout acceleration: auto-update where possible, staged-but-fast fleet push, customer
  notification with deadline, mitigation guidance (config/feature workaround) for those
  who cannot update yet.
- Detection shipped with the patch: log line, alert rule, hunt query for the exposure
  window, retained-log review completed.
- Post-window review: coverage timeline, variant findings, sweep method gaps; feed the
  pattern into secure-code guidelines and static-analysis rules so the class is caught
  pre-release next time.

Retest: pre/post pair still discriminates; variant families re-run against the final
patched build; sibling inventory reclassified all-guarded/unreachable; branch/artifact
matrix complete; fleet coverage at target with long tail named and mitigated; detection
fires in staging. Record what was retested vs assumed.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: patch × site (reported site, each sibling, each branch/ artifact, each
fleet segment) × claim (fixed, variant-closed, tested, rolled out, detected). Sites
sharing one helper are listed, not double-counted as independent coverage.

States:

- `complete`: fix + pre/post test + variants closed + rolled out + detection verified
  for that unit.
- `fixed-unproven`: patch present; pre/post pair or variant run missing. Not a negative.
- `variant-open`: variant or sibling still triggers on patched build; proof packet
  attached, disclosure/fix in motion.
- `rollout-open`: fix available; fleet segment below coverage target; exposure window
  clock running.
- `unreachable-proven`: sibling site classified unreachable with reachability evidence.
- `parked-embargo`: analysis constrained by disclosure embargo; cite timeline, revisit
  at publication.
- `unmeasured-fleet`: deployments exist outside telemetry; coverage unknown, stated as
  such.
- `untested`: patch inventoried, workflow not run.
- `out-of-scope`: code/deployment excluded; cite authorization.

Coverage summary: counts per state, exposure-window duration, and units never swept.
"Patch handled" requires every sibling site, branch, artifact, and fleet segment
resolved or explicitly parked; a merged fix on main alone is the start of the race, not
the finish.
