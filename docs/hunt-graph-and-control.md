# Hunt graph, control plane, and reasoning mindset

Legitimate defensive / authorized bug-bounty architecture, implemented in
`src/alphacode_security_core/hunt_graph.rs`, `hunt_control.rs`, and
`hunt_mindset.rs`, wired into `SecurityContext` (`hunt_graph` +
`hunt_mindset` fields, serde-default for old saves, `hunt_brief()` /
summary fields for the planner).

Explicitly out of scope and not implemented: C2, AV evasion/triaging,
malware, persistence, and implant patterns. Named here only to record the
exclusion.

## Gap table (AlphaCode 1.1.52 main vs the reference architecture)

| Capability | Before | This change |
|---|---|---|
| Asset graph with program-computed dedup + containment | Scope/host lists, no unified asset nodes | `AssetKind` root→subdomain→service/app→endpoint, normalized dedup keys (host/port/path/query-names), containment validation, observation merging |
| Exploration graph (goal/intent/fact/finding/hint + lineage edges) | Hypotheses/findings/chains as separate lists | Nodes + spawns/derived_from/yields/proves edges, cycle-safe lineage |
| Anchors + per-asset coverage denominator | Class/endpoint coverage tracker, no asset denominator | Anchors node→asset; tested = Done intent/Finding on asset or descendant; coverage in basis points, zero denominator never renders as 100% |
| Frontier dispatch (only uncovered directions) | Strategy directives in prose | `frontier()` / `claim_next_intent()`: prerequisite facts + untested in-scope asset required; empty frontier + full coverage is advisory state only, never a halt |
| Chain todolist gated by facts | Chain links without fact gating | Intent `requires` fact keys; dispatchable only when every fact recorded |
| Intent dedup across workers | Finding dedup only | Intent dedup by normalized title + anchored asset set |
| Shared worker trace search | Session search | Engagement-confined trace store, substring search, no caps/truncation |
| Evidence-bound verified findings | Proof objects, no verbatim-quote gate | `evaluate_binding`: bound exchange + every quote verbatim in decoded body (min length), differential level vs control; only verbatim/differential with zero defects is verified |
| Retest loop | Retest mentions in prose | `RetestRecord` + `apply_retest`: Fixed requires bound evidence or named conditions; original preserved |
| Noise telemetry (advisory) | Sweep governor (signalless attempts) | Per-host request/429/503 counters for the brief; never blocks, throttles, paces, or caps dispatch |
| No work limiters | Session budgets | No budget reserve, wrap-up gate, in-flight cap, backoff enforcement, or asset/node/trace caps anywhere in this change |
| Untrusted-output boundary | Prompt guidance | Nonce-tagged framing; payload marker collisions neutralized |
| Hypothesis ledger + Bayesian updating | Hypotheses as prose/status | Prior bp + log-likelihood-ratio evidence updates → posterior bp, uncertainty width, expected-value ranking (full list, never capped) |
| Uncertainty calibration | Confidence adjectives | Posterior frozen at resolution, Brier score over resolved hypotheses, explicit abstention that does not pollute calibration |
| Adversarial self-critique / proof-before-claim | Claimed-without-proof regressions | `claim_verdict`: verified claim requires evidence binding + alternative considered and ruled out + scope rechecked + control/differential |
| Plan decomposition + next-step selection | Strategy directives in prose | Dependency-gated plan steps, UCB exploration/exploitation ranking inside authorized scope, full ordered list |
| Failure reflection + learning loop | Session memory | Cause-classed lessons retrieved by tag; per-class resolved/confirmed stats set empirical priors for new hypotheses |
| Interception argv-prefix rules | Command-risk gate | `ArgvRule`: simple-command-only argv prefix match; shell structure/wrappers/assignments never match |

## Invariants

- Scope never widens from an untrusted observation: `in_scope` is set only
  by explicit operator/program declaration.
- Out-of-scope assets are recorded but excluded from coverage and frontier.
- A fabricated evidence quote cannot verify a finding, and proof alone
  cannot claim one: adversarial critique is required too.
- Beliefs are numbers: evidence moves posteriors by log-odds arithmetic,
  resolved posteriors are Brier-scored, and class outcomes set priors.
- State decides dispatch and verification — not model prose. Nothing in
  this change may halt, cap, throttle, or pace AlphaCode's work; noise
  counters are advisory telemetry only. Scope/proof/evidence gates stay
  because they are correctness, not limiters.

## Deferred (named, not silently skipped)

- Recording-proxy traffic store and browser-session capture integration
  (needs the HTTP/browser tool paths to bind exchanges automatically).
- Coverage-graph UI rendering in TUI/GUI.
- Planner loop consuming `frontier()` automatically in the orchestrator
  (state + brief are wired; autonomous dispatch policy is a separate,
  measured step).
- Gzip/deflate body decoding at capture time (binding checks the decoded
  body the caller supplies).
