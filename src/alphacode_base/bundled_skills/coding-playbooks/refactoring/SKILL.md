---
name: coding-refactoring
description: "Refactoring decision playbook: characterization tests, mechanical-move discipline, strangler and branch-by-abstraction patterns, behavior-preservation proof, when not to refactor. Load via coding-playbooks when structure must change but behavior must not."
---

# Refactoring Playbook

Refactoring = structure change, behavior preserved. If behavior is
supposed to change, say so and treat it as a rewrite/feature with its
own tests. The generic `refactor` skill lists smells and patterns;
this is the decision and safety procedure. Pair with the language
playbook for mechanical-move tooling.

## Mental model & invariants

- Behavior includes more than outputs: error types and messages,
  ordering, timing, resource usage, log lines, and public API shape
  are behavior for someone. Decide explicitly which are preserved.
- The test suite is the contract. Green before, green after, same
  tests — a refactor that edits tests to pass has changed the contract
  and must argue why.
- Mechanical and behavioral changes never share a commit. Reviewers
  and `git bisect` both depend on being able to tell them apart.
- Small steps with verification between them beat big-bang rewrites:
  each step compiles, passes tests, and could ship alone.
- Duplication is cheaper than the wrong abstraction. Extract on the
  third occurrence with the same reason to change, not the second
  occurrence with similar shape.
- Refactoring serves a named goal: enable a feature, remove a defect
  class, cut change cost in a hot area. "Cleaner" alone does not
  justify risk in code that works and rarely changes.
- Legacy code is code without tests. The first refactor step is
  always creating the safety net, not moving the code.

## Recon checklist

- [ ] Goal stated in one sentence, with the behavior-preservation scope.
- [ ] Test coverage of the target area: which behaviors are pinned,
      which are untested? Run the suite; note pre-existing failures.
- [ ] Callers and consumers: internal call sites, public API users,
      string-based references (config, reflection, serialization,
      routing tables, job payloads).
- [ ] Change frequency and defect history of the area (`git log`):
      hot, buggy code justifies more investment than cold code.
- [ ] Mechanical tooling available: IDE/language-server rename/move,
      codemods (jscodeshift, ast-grep, comby, Rector, OpenRewrite).
- [ ] Deployment constraints: rolling deploys, serialized data in
      flight, DB schema coupling, feature-flag infrastructure.
- [ ] Baseline metrics if performance-sensitive: benchmark or profile
      before, so "refactor made it slower" is measurable, not arguable.

## Defect classes refactoring introduces (symptom → cause → guard)

| Symptom | Cause | Guard |
|---|---|---|
| Subtle behavior change nobody intended | Edge case lived in the old structure (ordering, defaults, error path) | Characterization tests incl. edge/error cases before moving |
| Renamed thing breaks at runtime only | String references: config, DI bindings, reflection, serialized names | Grep old name as string across repo + config; contract tests |
| Circular dependency after extraction | Extracted module needs its origin; layering violated | Extract lower-level pieces first; invert dependency via interface |
| Performance regression | Abstraction added allocation/indirection in hot path; N+1 via new boundary | Baseline benchmark; profile the hot path after |
| Merge hell / lost work | Long-lived refactor branch diverging from main | Trunk-based small steps; branch by abstraction, not by branch |
| Tests pass, production breaks | Tests mocked the boundary that changed; contract not pinned | Integration/contract tests at real boundaries |
| Half-migrated codebase forever | Strangler started, old path never deleted | Deletion criteria and owner agreed before starting |
| Abstraction nobody can change | Generalized from one example; wrong axis of variation | Wait for third use; inline back if it fights changes |

## Debugging a refactor gone wrong

1. Reproduce the divergence as a failing test against old behavior
   (characterization test should already exist — if not, write it
   against the old code via `git stash`/worktree).
2. Bisect the refactor commits: mechanical steps should each pass;
   the first failing step contains the behavior change.
3. Compare old vs new on the failing input directly: run both
   implementations side by side (parallel run/shadow) and diff outputs.
4. Instrument boundaries: log inputs/outputs at the moved seam in both
   versions; first divergence is the defect.
5. Decide explicitly: old behavior was a bug (change contract, update
   tests with rationale) or new behavior is the bug (fix the refactor).
   Record the decision where reviewers will see it.

## Strategies, by situation

### Mechanical moves (rename, move, extract, inline)

- Use language-aware tooling; verify with compiler + tests + string grep.
- One kind of move per commit; formatting changes separate from moves.
- Extract function when a block has one reason to change and a name
  that explains it; parameter count exploding means a missing object.
- Inline when an abstraction has one caller and obscures more than it
  explains. Deleting indirection is refactoring too.

### Untangling conditionals and state

- Flag clusters → enum/discriminated union/sealed type; exhaustive
  matching then enumerates every site for future states.
- Nested conditionals → guard clauses, early returns, lookup tables,
  polymorphism when behavior varies by type and grows.
- Boolean parameters → named options/enum at call sites; two booleans
  are four states, most of them unnamed.

### Duplication and abstraction

- Rule of three, same reason to change. Parameterize differences;
  if the parameter list becomes flags selecting behavior, the
  duplication was coincidental — split back.
- Extract interface at the point of a second implementation or a
  test-double need, defined by the consumer, minimal surface.

### Large-scale: strangler and branch by abstraction

- Strangler fig: route new traffic/calls to the new implementation
  incrementally (flag, facade, proxy), compare outputs, delete the
  old path when traffic reaches zero. Never big-bang replace a
  working subsystem without a parallel-run period.
- Branch by abstraction: introduce an abstraction over the old
  implementation, migrate callers in small commits, swap the
  implementation, remove the abstraction if it earned nothing.
- Expand–migrate–contract for schemas/APIs: add new shape, dual-write
  or backfill, migrate readers, remove old shape. Each phase deployable.
- Feature flags guard the switch, with removal criteria and date;
  permanent flags are unowned branches in production.

### Legacy code without tests

1. Characterization tests: pin current behavior, including bugs,
   at the narrowest seam you can test (approval/snapshot tests for
   large outputs).
2. Find seams: places behavior can be altered without editing the
   legacy core (dependency injection, subclass, wrapper) to get
   tests around it.
3. Sprout/wrap: new behavior in new tested code called from legacy,
   rather than editing legacy internals untested.
4. Refactor in small steps, tests green throughout; only then fix
   the pinned bugs as separate behavioral commits.

## When not to refactor

- Code that works, rarely changes, and has no tests: risk without payoff.
- Immediately before a release or during an incident: freeze structure.
- As a substitute for understanding: if you cannot state current
  behavior, characterization comes first or the refactor is a rewrite.
- To chase a style preference against codebase convention: consistency
  with the surrounding code beats personal taste; change convention
  repo-wide with tooling or not at all.
- Performance-critical code without a baseline: measure first.

## Test strategy for refactoring

- Characterization/approval tests before, unchanged during; they are
  the preservation proof. New-behavior tests belong to behavioral commits.
- Run the narrowest suite per step, full suite at milestones; keep
  step size small enough that a red suite localizes the mistake.
- Contract tests at public boundaries (API shape, serialization,
  events) when internals move behind them.
- Property tests for pure logic being restructured: invariants survive
  restructuring better than example tables.
- Coverage of the target area measured before; refactor must not
  reduce it, and new seams should raise it where cheap.

## Performance pitfalls

- Abstraction boundaries can add allocation, copying, serialization,
  or network hops (extracting a service). Baseline first, compare after.
- Extracting a method called in a hot loop is usually free (inlining);
  extracting across a process/DB boundary never is. Know which you did.
- Caching added during refactor changes consistency semantics;
  treat as behavioral change with its own justification.
- Report before/after with the same workload; "should be equivalent"
  is a hypothesis until measured on hot paths.

## Concurrency & error-handling preservation

- Moving code across async/thread boundaries changes ordering,
  cancellation, and error propagation. Preserve or explicitly
  re-decide each; tests must cover cancellation and error paths.
- Lock scope changes during extraction are behavior changes:
  extracted helpers must not widen or narrow critical sections silently.
- Error type/message changes break callers that match on them;
  treat as API change (see `coding-api-contracts`).
- Retry/timeout placement moving layers can double-apply effects;
  idempotency must survive the move.

## Decision heuristics

- Refactor where change is coming: preparatory refactoring in the
  area of the next feature pays; speculative cleanup elsewhere
  mostly creates merge conflicts.
- The boy-scout rule bounded: leave touched code slightly better,
  never expand scope mid-task without naming it.
- If a refactor needs a flag day (everyone must merge/rebase),
  shrink it or sequence it with expand–migrate–contract.
- Estimate refactor cost including review and regression risk,
  not just editing time; mechanical diffs still need human review
  of the non-mechanical residue.
- Delete code aggressively when ownership allows: dead code is
  refactor debt with no upside. Version control remembers it.

## Worked scenario: "extract payments from the monolith module"

1. Map callers, shared tables, transactions spanning the boundary,
   and string references (job names, event names, config keys).
2. Characterization/contract tests at the module's public seam;
   query-count and latency baseline for hot paths.
3. Branch by abstraction: introduce the payments interface over
   the existing implementation; migrate callers in small commits.
4. Move implementation behind the interface; split tables via
   expand–migrate–contract if data ownership moves too.
5. Delete the old path and the abstraction if it earned nothing;
   verify contract tests, baselines, and grep for old references.

## Anti-patterns

- Renaming everything to personal taste in a codebase with its
  own consistent convention.
- Extracting a shared library from one consumer "for reuse" —
  reuse is proven by the second consumer, not predicted.
- Refactoring tests and production in the same commit, leaving
  no fixed point to judge behavior preservation against.
- Big-bang rewrite justified by frustration; the old system's
  quirks encode requirements nobody wrote down.
- Leaving the strangler half-done: two paths, no owner, no
  deletion date — strictly worse than either endpoint.

## Sequencing multi-step migrations

| Phase | Change | Deployable alone? | Proof |
|---|---|---|---|
| Expand | Add new structure beside old | Yes | Old behavior untouched, tests green |
| Dual-write/backfill | Populate new from old, keep both current | Yes | Row/record counts and checksums match |
| Migrate readers | Switch reads to new, one consumer at a time | Yes, per consumer | Contract tests per consumer |
| Contract | Remove old structure and dual-write | Yes | Zero-usage telemetry for old path |

- Each phase is its own commit/deploy with its own rollback story;
  collapsing phases re-creates the big-bang risk the sequence avoids.
- Backfills are idempotent and resumable; a backfill that cannot
  restart safely will eventually need to.
- Dual-write divergence is monitored (counts, checksums, sampled
  comparisons), not assumed away; divergence found late is data repair.
- The contract phase has an owner and a date agreed at expand time;
  migrations without a scheduled ending become permanent dual systems.

## Judging whether it worked

- Change cost in the target area before/after: files touched per
  feature, defect rate, review size. Refactoring that does not move
  these was cosmetic — say so in the retrospective.
- Deleted code and removed flags count as deliverables; report them.
- If the goal was enabling a feature, the feature landing cleanly is
  the evidence; do not claim victory at the refactor merge.

## Communicating the change

- PR description states goal, preservation scope, step sequence,
  and how preservation was verified; reviewers should not have to
  reverse-engineer intent from a large mechanical diff.
- Separate commits let reviewers approve mechanical steps quickly
  and spend attention on the behavioral residue.
- Announce wide mechanical changes (renames, moves) to the team
  before landing to minimize collision with in-flight branches.

## Review checklist

- [ ] Goal and preservation scope stated; mechanical vs behavioral split?
- [ ] Characterization tests exist for previously untested behavior?
- [ ] String references, serialized names, config bindings grepped?
- [ ] Each commit compiles and passes tests independently?
- [ ] Old path deletion criteria/owner for strangler/flag work?
- [ ] Performance baseline compared where the path is hot?
- [ ] Error/ordering/cancellation semantics preserved or re-decided?
- [ ] No test edited to match new behavior without stated rationale?

## Verification gates

```bash
<full test suite command>            # green before AND after, same tests
<typecheck/lint command>             # no new warnings introduced
grep -rn "<old_name>" .              # string references to renamed/moved things
git log --oneline <base>..HEAD       # mechanical/behavioral commits separable
# performance-sensitive areas: same benchmark before/after, recorded numbers
```

Report: goal, steps taken, preservation evidence (tests, comparisons),
anything deliberately not preserved and why, and remaining migration
work with its deletion criteria.
