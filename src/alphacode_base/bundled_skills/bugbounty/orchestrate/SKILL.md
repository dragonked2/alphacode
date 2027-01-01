---
name: orchestrate
description: "Run the bounded reconnaissance/scanner task graph, retain execution audits, and continue candidate investigation and proof collection."
---

# Bug Bounty Orchestrator

The orchestrator provides automated workflow management for bug bounty assessments.

## Usage

```
alphacode bugbounty orchestrate TARGET [OPTIONS]
```

## Options

- `--output <DIR>` — Output directory (default: bugbounty_output)
- `--silent` — Silent mode (less output)
- `--json` — JSON output
- `--dry-run` — Preview mode
- `--resume` — Resume previous run

## Workflow

This command runs a bounded, mostly static task graph; it is not an adaptive
autonomous pentest, and it does not mean every listed tool will run. First verify
the installed engagement scope, exclusions, method/rate limits, and target
allowlist. The operator's target argument is not permission to probe every
discovered hostname. Keep out-of-scope or unverified discoveries quarantined;
never pass them into active stages until the installed policy explicitly allows
them.

The default graph may schedule passive asset discovery, DNS/HTTP observations,
URL collection/crawling, and configured scanners. The exact tasks, dependencies,
tool availability, input hydration, and partial-coverage audit are authoritative
in the run's state and `coverage/` artifacts, not in this example. Scanner stages
are discovery signals only. There is no generic “exploitation” phase that should
automatically escalate a candidate: choose the smallest authorized discriminating
experiment for a specific hypothesis, use owned fixtures and controls, and stop
once the permitted impact is demonstrated. Avoid state-changing or high-volume
tests unless the engagement explicitly permits them and the experiment requires
them.

After each stage, continue without asking the user for another “go” when there is
clear, already-authorized, bounded work. A missing tool, account, credential,
policy detail, or fixture blocks only tests that require it: diagnose once, record
the exact gap, then continue independent passive, source, artifact, or permitted
read-only work. Ask one specific question only when that missing prerequisite
blocks all useful remaining work or changes authorization, impact, cost, or
irreversible state. Never claim a blocked stage is a negative result.

Resume only after reconciling the saved target, scope-policy version, identity,
tool state, artifacts, and interrupted calls. Do not treat a stale task result as
current if the deployment, policy, account, object state, or relevant configuration
changed. Check for side effects before retrying an interrupted mutation.

At every phase boundary, reconcile pending, partial, failed, blocked, and untested
coverage. Continue with the highest-value next experiment, not necessarily the
next numbered phase. The graph's “complete” state means only that its scheduled
tasks are resolved; it does not establish exhaustive coverage or a clean target.
The static graph does not autonomously verify every candidate or synthesize a
submission-ready report. Continue independent applicable coverage after a finding
is proven, and keep discovery, validation, severity, and program eligibility
separate.

## Tool Chaining

Some configured task dependencies resemble these example tool routes:

```
subfinder → httpx → katana → nuclei
amass → httpx → feroxbuster → nuclei
gau → waybackurls → unfurl → qsreplace → dalfox
```

## Coverage and continuation

There is no never-miss guarantee. Track every planned task with an outcome:
tested, not applicable with evidence, inconclusive, or blocked with a reason.
Keep pending work visible and continue authorized applicable tasks across phases.
Do not ask for another "go" after reconnaissance or stop the assessment because
one finding has sufficient proof. Report progress while continuing. End only at
resolved planned coverage, a blocker affecting all remaining tasks, the agreed
budget, or the user's stop request. Do not equate an empty generated task queue
with exhaustive security coverage.

Identical-failure cap: the same tool/action failing the same way twice is a
blocker to record (capture error, apply hint once, then switch tool/approach or
record blocker with reopen condition) ? never loop. Closure is mandatory: every
run ends with confirmed findings (0 or N), ruled-out classes with controls,
blocked items with reopen conditions, and next action; a named deliverable means
INCOMPLETE until the artifact exists at the intended path.

Tool names below are examples, not proof they are installed or needed. Choose
available tools and tests from the actual surface and request budget. Static
sites require script/DOM and integration analysis; generic SQL scanning without
a reachable query surface is not useful coverage.

Workflow mechanics:
- Each phase has explicit entry and exit criteria
- Tool results are validated before proceeding
- Failed tasks remain explicit; choose an alternative only after reviewing the
  failure, scope, budget and any possible prior side effects
- Progress is tracked and reported
- Task ordering and scanner output do not prove scope, exploitability, or impact.

## Output

The orchestrator produces a Markdown run summary, state/coverage JSON and bounded
raw tool output. Candidate details are unverified until supported by proof.
Produce remediation recommendations only for established defects.

## Execution audit and resume

The executor writes `coverage.json` plus `coverage/` input manifests, per-call
returned transcripts and interruption journals. `state.json` also retains task
attempt coverage. Failed, deferred, in-flight and output-limited work is visible
separately from task completion. A completed task can still have partial coverage.
An interrupted call is indeterminate; inspect actual state before repeating a
write. Tool-internal capture limits and hydration seed caps still apply. Existing
historical tasks without an audit have unknown call coverage. These artifacts
can contain sensitive engagement data and need the same handling as raw evidence.

Load `investigation-control` when resuming or reconciling discovered inventory
against manual tests and remaining clues. The static scanner task graph cannot
replace that coverage map; reuse already-loaded guidance instead of reloading it
every phase.

## Fixtures and controls the graph cannot supply

The static graph schedules tools; it cannot manufacture the prerequisites that
make tool output interpretable. Before treating any scanner stage as coverage,
confirm the run has:

- **Two controlled identities** with recorded roles and tenants, plus an
  anonymous baseline. Scanner stages run unauthenticated by default; an
  authenticated surface tested only anonymously is untested, not clean.
- **Owned fixtures with canaries** on the target (disposable objects whose
  protected content is a synthetic string). Without a canary, a cross-account
  response cannot be attributed to a boundary failure.
- **A session-validity control** per identity at run start and after any long
  stage. A stage that "found nothing" while its session was expired produced
  no coverage; the audit must say so.
- **A known-positive control** where the program permits one (a deliberately
  weak test object or a documented test endpoint). If every stage returns
  zero signal, the control distinguishes a hard target from a broken harness.

Provision fixtures yourself (two identities, canaries, sessions) where the
program allows; record any you cannot provision as parked prerequisites in
the coverage artifacts, naming exactly which task families they gate, and
continue independent breadth. Do not silently downgrade the run to
anonymous-only and report it as a full assessment, and never ask the
operator for accounts or tokens.

## Worked example — reading a finished run honestly

A run completes all scheduled tasks. `coverage.json` shows the SQLi scanner
task `completed`, the IDOR task family `blocked: no second account`, and two
httpx inputs `deferred` after an interruption. The honest summary is:

- Recon and unauthenticated surface: **tested**.
- Injection scanning: **ran, no signal** — a discovery result, not a proof of
  absence; no query surface was confirmed reachable, so weight it as low.
- Authorization testing: **not performed** — blocked on a fixture, with the
  unblocking condition (a second controlled account) stated.
- The two deferred inputs: **unknown coverage**, listed by name, not folded
  into the completion percentage.

The dishonest summary — "graph complete, no findings" — is the failure mode
this skill exists to prevent. Completion of the graph is a statement about
the scheduler, never about the target.

## False-positive traps in orchestration

- **Tool success ≠ test success.** A scanner exiting 0 with an empty result
  file may have been fed zero hydrated inputs. Check the input manifest
  count before crediting the stage.
- **Stage ordering illusions.** A crawl stage that ran before authentication
  was configured harvested only public URLs; later stages inherit that
  shallow inventory and look thorough.
- **Duplicate candidates, one root cause.** Ten nuclei hits on sibling
  endpoints behind one missing control are one candidate. Deduplicate by
  failed invariant before spending proof budget (see `evidence-locker`).
- **Resume amnesia.** A resumed run that re-credits pre-interruption results
  without checking deployment or fixture drift reports stale coverage as
  current. Reconcile first, per the resume rules above.
- **Rate-limit silence.** A stage throttled to near-zero requests completes
  "successfully" with almost no traffic. Compare request counts against the
  stage's intended budget before accepting its negatives.

## Phase-exit reporting checklist

```
[ ] Every planned task has an outcome: tested / not applicable (with
    evidence) / inconclusive / blocked (with the exact prerequisite)
[ ] Authenticated coverage states which identities and fixtures were used;
    anonymous-only runs are labeled as such
[ ] Scanner negatives are weighted by confirmed reachable surface, not
    reported as absence of the vulnerability class
[ ] Deferred, failed, and in-flight inputs are listed by name, excluded
    from completion claims
[ ] Candidates are deduplicated by root cause before proof work begins
[ ] Blockers name the smallest unblocking condition and what work
    continued despite them
[ ] The summary never equates graph completion with a clean target
```
