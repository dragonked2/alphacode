---
name: coding-playbooks
description: "Decision playbooks for writing, debugging, refactoring, testing, and optimizing code. Routes to one language playbook (Rust, TypeScript, Python, Go, PHP, Java) plus cross-cutting playbooks (debugging, refactoring, testing, performance, concurrency, API contracts). Use for any non-trivial coding task: implementing a feature, fixing a bug, chasing a stack trace or failing test, restructuring code, or making code faster or safer under concurrency."
auto-invoke: true
triggers:
  - coding
  - write code
  - frontend code
  - implement
  - fix the bug
  - fix this bug
  - debugging
  - debug this
  - refactor
  - refactoring
  - stack trace
  - failing test
  - tests fail
  - compile error
  - type error
  - runtime error
  - race condition
  - deadlock
  - memory leak
  - optimize this code
  - code review
  - pull request review
  - unit tests
---

# Coding Playbooks — Router

This skill is an index, not a method. Its job is to get exactly the right
playbook(s) loaded before code is touched, then get out of the way. The
playbooks are decision guides: mental models, defect classes with their
symptoms, and verification gates with exact commands. They deliberately do
not repeat the lifecycle material in `backend-dev`/`frontend-dev`, the
generic methodology in `debug`/`testing`/`code-review`, or the workflow
rules in `engineering-workflow`. When those and a playbook disagree on a
language-specific fact, the playbook wins; on process, `engineering-workflow`
wins.

## How to select

Load playbooks by name with the skill loader (`coding-rust`,
`coding-debugging`, …). Selection is two-axis: one language axis, one
task axis. Load at most one language playbook and at most two task
playbooks; more than that means the task is not yet understood well enough
to route — narrow it first.

### Axis 1 — language (pick by the files you will edit, not the repo name)

| Signal in the tree | Playbook |
|---|---|
| `Cargo.toml`, `*.rs` | `coding-rust` |
| `tsconfig.json`, `*.ts`/`*.tsx` | `coding-typescript` |
| `pyproject.toml`, `setup.py`, `*.py` | `coding-python` |
| `go.mod`, `*.go` | `coding-go` |
| `composer.json`, `*.php` | `coding-php` |
| `pom.xml`, `build.gradle*`, `*.java` | `coding-java` |

- Polyglot repo: pick the language of the failing test or the file named
  in the request. Load a second language playbook only when the change
  genuinely crosses the boundary (FFI, generated client, shared schema).
- No listed language (C, C++, Ruby, Kotlin, Swift, SQL-only, shell):
  load the task playbook(s) only, and apply their language-neutral parts.
  Do not force-fit the nearest language playbook; its commands will be
  wrong and its defect table misleading.
- Generated code (protobuf, OpenAPI clients, ORM models): route by the
  generator's input file, not the output. Editing generated output is
  almost always the wrong move; the playbooks say where to check.

### Axis 2 — task (pick by what "done" looks like)

| Task shape | Playbook |
|---|---|
| Unknown cause, wrong output, crash, flaky failure | `coding-debugging` |
| Behavior must stay identical, structure must change | `coding-refactoring` |
| Writing, fixing, or judging tests; coverage questions | `coding-testing` |
| Latency, throughput, memory, CPU, allocation budget | `coding-performance` |
| Threads, async, locks, queues, ordering, cancellation | `coding-concurrency` |
| Public API, schema, versioning, compatibility, clients | `coding-api-contracts` |

- "Fix the bug" with a known cause and a one-line fix: language playbook
  only. `coding-debugging` is for when the cause is not yet proven.
- "Make it faster" without a number: `coding-performance` first — it
  forces a baseline before any edit. Never start optimizing on a hunch.
- "Clean this up" where behavior change is acceptable: that is a rewrite,
  not a refactor. Say so, then use `coding-refactoring` for the safety
  nets anyway.
- New feature in an existing codebase: language playbook only, unless it
  adds a public surface (`coding-api-contracts`) or shared mutable state
  (`coding-concurrency`).

### Combinations that recur

- Flaky test under load → `coding-debugging` + `coding-concurrency`.
- Slow endpoint → `coding-performance` + language playbook (the profiler
  and the usual suspects differ per runtime).
- API breaking-change review → `coding-api-contracts` + `coding-testing`
  (contract tests are the enforcement mechanism).
- Large rename/move across a monorepo → `coding-refactoring` + language
  playbook (each language has a different mechanical-move tool).
- Deadlock / hang / goroutine or thread leak → `coding-concurrency` +
  `coding-debugging` (capture the dump before restarting anything).
- "Works locally, fails in CI" → `coding-debugging`; the divergence
  checklist there is ordered by base rate.

## The loop every playbook assumes

1. **Recon before edits.** Each language playbook opens with a recon
   checklist (toolchain version, build graph, test command that actually
   runs, lint/format gate). Run it; do not assume the README is current.
2. **Reproduce or baseline.** A bug needs a failing reproduction; a
   performance claim needs a before-number; a refactor needs a green
   suite (or characterization tests). No reproduction, no edit.
3. **Smallest change that tests the hypothesis.** One variable at a time
   when diagnosing; one mechanical step at a time when refactoring.
4. **Verify with the playbook's gates.** Exact commands are listed per
   language. A gate that cannot run in this environment is reported as
   unverified, never silently skipped or claimed.
5. **Report change, command, result.** What changed, what was run, what
   it printed, what remains unverified. No "should work".

## Precedence and boundaries

- Security hunting, vulnerability validation, and bounty work route to
  `bugbounty`, not here — even when the target is source code. A request
  to *fix* a known vulnerability is coding work: load the language
  playbook plus `coding-testing` for the regression test.
- Architecture/lifecycle questions ("design a backend", "set up CI") route
  to `backend-dev`, `frontend-dev`, `devops`, `architecture-review`.
  These playbooks assume the architecture exists and the question is how
  to change code inside it safely.
- Reviewing someone else's diff: `code-review` for severity ordering,
  plus the language playbook's review checklist for language-specific
  traps the generic list misses.
- Database schema and query work: `database` skill owns it; the language
  playbooks only cover the client-side idioms (pooling, transactions,
  N+1 symptoms).
- Do not load a playbook "for background". Context spent on the wrong
  language's defect table is context not spent on the actual code.

## Index of references

Language playbooks — mental model, defect classes, idioms, gates:

- `rust/SKILL.md` (`coding-rust`) — ownership/borrowing decisions,
  error-type design, async pitfalls, clippy/fmt/test gates.
- `typescript/SKILL.md` (`coding-typescript`) — type-system escape
  hatches, async/event-loop traps, module resolution, tsc/lint/test gates.
- `python/SKILL.md` (`coding-python`) — dynamic-typing failure modes,
  mutable-default and late-binding traps, GIL/async decisions, pytest gates.
- `go/SKILL.md` (`coding-go`) — goroutine/channel discipline, error
  wrapping, interface design, race detector and vet gates.
- `php/SKILL.md` (`coding-php`) — loose-typing comparisons, framework
  lifecycle (Laravel/Symfony/WordPress), composer/PHPUnit gates.
- `java/SKILL.md` (`coding-java`) — JVM memory/GC symptoms, equals/hashCode
  and generics traps, Spring lifecycle, Maven/Gradle gates.

Task playbooks — cross-language method, with per-language tool notes:

- `debugging/SKILL.md` (`coding-debugging`) — reproduce → minimize →
  bisect → instrument; symptom-to-cause tables; CI/local divergence.
- `refactoring/SKILL.md` (`coding-refactoring`) — characterization tests,
  mechanical moves, strangler patterns, when not to refactor.
- `testing/SKILL.md` (`coding-testing`) — what to test at which level,
  property/contract/mutation testing, flakiness taxonomy, mock discipline.
- `performance/SKILL.md` (`coding-performance`) — baseline/profile/attribute
  discipline, percentile thinking, caching and batching decision rules.
- `concurrency/SKILL.md` (`coding-concurrency`) — shared-state inventory,
  happens-before reasoning, cancellation/timeout/backpressure design.
- `api-contracts/SKILL.md` (`coding-api-contracts`) — compatibility rules,
  versioning, idempotency, pagination, error contracts, deprecation.

## Worked routings

- "The Rust service deadlocks under load" → `coding-rust` +
  `coding-concurrency`. Capture thread dump / tokio task dump first;
  the concurrency playbook's lock-ordering audit applies, the Rust one
  names the guard-across-await trap.
- "This Python script is slow" → `coding-python` + `coding-performance`.
  Baseline with `py-spy`/`cProfile` before touching code; check for
  accidental O(n²) and per-row I/O first.
- "Rename this Go package everywhere" → `coding-go` +
  `coding-refactoring`. Mechanical move with `gopls`/`gorename`-style
  tooling, one commit, no behavior edits mixed in.
- "Clients broke after we added a field" → `coding-api-contracts` +
  `coding-testing`. Determine additive-vs-breaking by consumer behavior,
  not by intention; add the contract test that would have caught it.
- "Tests pass locally, fail in CI" → `coding-debugging` alone until the
  divergence class is known (env, ordering, timezone, resource limits),
  then add the language playbook for the specific fix.
- "Review this TypeScript PR" → `code-review` + `coding-typescript`.
  The TS checklist catches `any` leakage, floating promises, and
  `as`-cast laundering that generic review misses.

## Selection edge cases

- **Bug report without a language**: start with `coding-debugging`;
  add the language playbook once the failing frame's language is known.
- **Monorepo, shared schema change**: `coding-api-contracts` plus the
  language playbook of the producer; consumers' languages only if
  their code must change, not merely recompile.
- **Framework upgrade**: language playbook + `coding-refactoring`
  (mechanical migration) + `coding-testing` (suite as contract).
  Read the framework changelog before touching code.
- **"Rewrite it in X"**: that is a migration, not a refactor.
  `coding-refactoring` for strangler/parallel-run discipline,
  language playbook for the target, `coding-api-contracts` for the
  surface that must not change.
- **Security fix in existing code**: language playbook +
  `coding-testing` for the regression test; vulnerability hunting
  itself routes to `bugbounty`, fixing routes here.
- **Performance complaint without numbers**: `coding-performance`
  first; it will send you to the language playbook with a profile
  in hand instead of a guess.
- **Flaky CI**: `coding-debugging` for the divergence taxonomy,
  `coding-testing` for suite-level fixes; language playbook only
  once the flake class is known.
- **Code review of a large PR**: `code-review` for severity order,
  language playbook checklist for traps, `coding-api-contracts`
  if the diff touches a public surface.

## What "loaded" means

Loading a playbook means its recon checklist gets run and its
verification gates get reported — not that its text was skimmed.
If a gate cannot run in this environment (missing toolchain,
services, platform), the report names it as unverified with the
exact command that would verify it. Silence about a gate reads
as a pass and is treated as a false claim.

Playbooks are decision aids, not permission slips: where a
playbook's default conflicts with the codebase's established,
working convention, follow the codebase and note the divergence.
Consistency inside a codebase beats importing a foreign idiom
one file at a time. Where the codebase convention is the defect
(no strict mode, swallowed errors, unbounded queues), the
playbook's job is to name it as such with evidence, and the fix
is scoped and stated — not smuggled into an unrelated change.

## Reporting template

Every coding task report, whatever playbooks were loaded, states:

1. **Change**: what was modified, in which files, and why that
   layer owns the fix/feature.
2. **Evidence**: reproduction/baseline before, result after,
   with the exact commands run.
3. **Gates**: which verification gates ran and their outcomes;
   which did not run and why.
4. **Risk**: what else the change can affect, what remains
   unverified, and what would verify it.

## Anti-patterns this router exists to prevent

- Loading every playbook "to be safe" and then following none of them.
- Applying one language's idiom in another (exceptions-as-control-flow
  in Go, goroutine-per-request thinking in Python, `any` in TypeScript
  to silence the compiler instead of modeling the type).
- Starting a refactor, optimization, or bug fix with no reproduction,
  baseline, or green suite — the playbooks' first sections exist to
  block exactly this.
- Claiming verification from a command that did not run, ran on a
  different tree, or ran a subset while reporting the whole.
- Treating a compiler/linter warning as noise in a codebase that gates
  on it, or as a blocker in one that does not. Recon establishes which.

## Maintenance of these playbooks

Playbooks age: tool commands, framework defaults, and defect base
rates shift. When a playbook's command or claim proves wrong in
use, fix the playbook in the same change that discovered it, with
the evidence. A playbook that is wrong twice gets its section
rewritten, not patched with exceptions.

## When no playbook fits

Say which axis failed (unknown language, or task shape not listed), load
the closest task playbook, and state the substitution. A named gap is
useful; a silently wrong playbook produces confident, wrong commands.
