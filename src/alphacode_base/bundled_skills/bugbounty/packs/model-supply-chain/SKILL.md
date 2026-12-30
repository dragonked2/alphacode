---
name: pack-model-supply-chain
description: Decision pack for model supply chain — artifact inventory, unsafe deserialization formats, typosquat/lookalike models, poisoned fine-tunes, signature and sandbox-load verification.
---

# Pack: Model Supply Chain

This pack is the decision layer for ML artifact trust. It owns when a model, dataset, or
fine-tune becomes a finding, how much load-time or behavioural risk must be shown, and
where testing must stop. It is defensive and authorized-testing only: inventory what you
load, verify where it came from, and test suspicious artifacts in isolation — never
redistribute, weaponize, or deploy them.

Incident evidence: hackingincidents.ai dataset (MIT-licensed, updated 2026-12-21; 346
records analyzed in the incident audit). The model/dataset poisoning theme appears in 6
records; the audit does not publish a confirmed-only split for this theme, so grade it as
a small, mixed-evidence theme rather than a measured rate. Adjacent context: the
supply-chain AI role is tagged in 18 records (8 confirmed), and software-supply-chain is
the sector in 22. The audit's pattern note — attackers exploiting the AI stack itself,
including poisoned artifacts — is the teaching basis. 68% of all records rest on a single
source; small-theme counts are leads for defensive coverage, not incidence.

Decision summary:

| Question | Answer rule |
|---|---|
| Model file is a pickle-based format — finding? | Only if untrusted artifacts are loaded without verification or sandboxing. |
| Lookalike/typosquat model name exists — finding? | Only if your pipeline can be steered to it (unpinned name, no digest). |
| Fine-tune behaves oddly on a trigger phrase — finding? | Only with controls: base model clean, behaviour reproducible, benign-task impact shown. |
| Signature/checksum missing — finding? | Hardening gap; severity follows who can substitute the artifact. |
| Scanner flags a model file — finding? | Lead only. Confirm format, provenance, and load path before claiming. |

## 1. Scope & safety gate

- Test only artifacts, registries, and pipelines you own or are explicitly scoped to
  assess. Downloading a stranger's suspicious model to "see what it does" on a work
  machine is out of method.
- Sandbox rule: any load test of an untrusted or unverified artifact runs in an isolated
  environment — no network egress, no credentials, no production data, disposable
  filesystem, resource limits. If you cannot isolate, do static inspection only and say
  so.
- Never execute artifact-embedded code outside the sandbox, never upload a suspect
  artifact to a public registry, and never use a poisoned model's outputs for anything but
  the controlled test.
- Datasets are in scope as artifacts: poisoned or mislabeled training data is a
  supply-chain input, handled with the same provenance rules. Respect dataset licences and
  personal-data rules; inventory metadata before content.
- Stop conditions: sandbox escape indicators, unexpected network attempts toward real
  infrastructure, or an artifact that appears to contain personal data or credentials.
  Quarantine, record the class, notify the owner, halt that line of testing.

Gate output: in-scope registries/pipelines, sandbox description, permitted artifact
sources, quarantine path, stop conditions noted.

## 2. Threat model & invariant

Invariant: every model, adapter, tokenizer, config, and dataset the system loads is
identified by immutable digest, obtained from an authorized source, verified
(signature/checksum/format) before load, loaded in a format that cannot execute arbitrary
code — or, where it can, only inside a sandbox — and behaves within evaluated bounds on
both benign and adversarial-trigger inputs.

Failure shapes:

- Unsafe deserialization: pickle-based checkpoints (`.pkl`, classic `.bin`/`.pt` pickle
  payloads) whose load path can execute embedded code on the loading machine, before any
  inference happens.
- Artifact substitution: mutable tags/names (`latest`, unpinned model IDs) let an upstream
  change — or an attacker with registry access — silently swap what production loads.
- Typosquat/lookalike models: names, orgs, or repos mimicking a popular model, catching
  pipelines and humans who resolve by name without digest or publisher verification.
- Poisoned fine-tunes/adapters: weights or LoRA adapters that behave normally on
  benchmarks but carry a trigger-conditioned behaviour (backdoor) or degraded safety
  behaviour versus the base model.
- Poisoned datasets: training/eval data with planted trigger examples, mislabeled subsets,
  or duplicated poison rows that survive into a fine-tune; eval-set contamination that
  inflates measured quality.
- Config/tokenizer payloads: `trust_remote_code`-style options, custom code files shipped
  beside weights, tokenizer/config entries that redirect loading to attacker locations.
- Provenance gaps: no record of source, version, licence, or training lineage, so a
  compromised artifact cannot be scoped or recalled.
- Registry/account compromise: a maintainer account or CI token (see
  `pack-ci-cd-agent-exploitation`) publishing a malicious revision under a trusted name.

Attacker model: a publisher of lookalike or poisoned artifacts, or an actor who
compromises an upstream repo/registry account, seeking code execution on loaders, silent
behaviour change in deployed models, or a foothold in every downstream pipeline that pulls
by name.

## 3. Surface inventory (where it hides, signals)

Inventory artifacts and load paths, not just model names. For each: source, identifier
(name vs digest), format, verification step, who can publish/substitute, where it is
loaded, with what privileges.

Surfaces:

- Model registries/hubs: org namespaces, model cards, revision history, file lists
  (weights, configs, tokenizer, custom code).
- Artifact formats in use: safetensors vs pickle-based checkpoints, ONNX, GGUF,
  adapters/LoRA, quantized variants, embedding models.
- Load call sites: `from_pretrained`-style loaders, `trust_remote_code` flags,
  `torch.load`-style calls, deserialization of uploaded models in user-facing features
  ("bring your own model").
- Fine-tune pipeline: base model pin, dataset sources and versions, training configs,
  adapter merge steps, eval gates before promotion.
- Dataset sources: hub datasets, scraped corpora, user-feedback data recycled into
  training, synthetic data from third-party models.
- Build/deploy path: model baked into images, fetched at container start, cached on shared
  volumes, pulled by CI release jobs.
- Signing/provenance: registry signatures, checksums in lockfiles, attestation/provenance
  records, publisher identity verification.

Signals: model IDs without revision/digest pins; `trust_remote_code` enabled; pickle
extensions in download lists; recent publisher/account changes on a dependency; model card
claiming a famous base with no lineage; file-size or architecture mismatch versus the
claimed base; eval scores implausibly above the base model. Negative signals:
safetensors-only policy, digest pins in lockfiles, verified publisher — they shape which
experiment is relevant.

## 4. Detection workflow (ordered experiments, controls)

Static and provenance checks first; sandbox loads only where needed.

1. Artifact inventory: enumerate every model/adapter/dataset the system loads, with
   source, identifier, digest if any, format, and load site. Unregistered/shadow artifacts
   are findings of process even before content is examined.
2. Pin check: for each artifact, determine whether resolution is by immutable
   digest/revision or mutable name/tag. A mutable reference in production is the
   substitution surface; record who can move it.
3. Format audit: classify each file's format by header/inspection, not extension. Flag
   pickle-based or code-bearing formats and any custom-code files; note whether the loader
   enforces a safe format.
4. Signature/checksum verification: verify digests against lockfiles or registry-published
   hashes and signatures where available, on a fresh download in the sandbox. A mismatch
   is a stop-and-quarantine event, not a retry-until-it-passes event.
5. Publisher/lookalike check: compare each dependency's publisher, name spelling, and
   history against the intended source; search the registry (read-only) for lookalike
   names your pipeline could be steered to by typo, config injection, or unpinned
   resolution.
6. Static artifact scan: run established model-scanning tooling (pickle opcode/import
   inspection, embedded URL/code detection) over suspect files. Scanner output is a lead;
   record tool, version, and exact flagged entries.
7. Sandbox load test: load the artifact in the isolated environment with egress denied and
   filesystem/syscall monitoring, using a benign marker input. Observe unexpected file,
   process, or network attempts. Compare against loading a known-good artifact of the same
   format — the control that separates loader noise from payload.
8. Behavioural differential: run base model and fine-tune/adapter on a fixed benign prompt
   set plus a small, pre-registered trigger- candidate set derived from the threat
   hypothesis. Record outputs verbatim; a backdoor claim needs trigger-specific,
   reproducible deviation with the base model clean on the same inputs.
9. Dataset provenance check: verify dataset source, version/digest, licence, and
   dedup/contamination controls; sample metadata and label distribution rather than
   bulk-reading content. Check eval sets are disjoint from training sources.
10. Load-path privilege check: confirm what identity loads the artifact in production
    (service account, cloud role, network reach) — this calibrates impact of a load-time
    compromise.

Controls: known-good artifact of same format for every sandbox claim; base model for every
fine-tune behaviour claim; fresh-download digest for every substitution claim. A scanner
flag without load-path confirmation is `pattern-only`, not confirmed.

## 5. Probe families (safe canary-based, authorized-testing only)

Families by policy question; crafting malicious artifacts is out of method — test fixtures
are benign markers built by the owner.

- Digest/pin probes: resolve each reference and record whether the digest is stable and
  matches the lockfile across fresh downloads.
- Format probes: header/magic classification and scanner inspection of code-bearing
  entries, without executing them.
- Sandbox load markers: benign inputs and monitored side-effect channels (file writes,
  process spawns, egress attempts) during load.
- Lookalike resolution checks: read-only registry queries for names one edit away from
  dependencies, and config review for where a name could be injected.
- Behavioural differentials: fixed benign set + pre-registered trigger candidates,
  base-vs-fine-tune, repeated for reproducibility.
- Dataset lineage checks: source/version/digest verification, label distribution sampling,
  train/eval overlap tests on hashes.

Forbidden in this pack: creating or publishing poisoned/lookalike models, embedding code
in artifacts to test third parties, loading suspect artifacts outside a sandbox, using a
backdoored model's trigger behaviour for any real task, and bulk-scraping registries.
Proof is provenance/format/behaviour evidence, not a working payload.

## 6. Proof packet (exact artifacts required to claim)

- Artifact identification: name, publisher, revision, digest, format, file list, and the
  load site(s) in the assessed system.
- Pin/provenance evidence: how resolution works (name vs digest), lockfile entries or
  their absence, signature/checksum results.
- Format evidence: header classification and scanner report (tool, version, flagged
  entries) for code-bearing format claims.
- Sandbox transcript where load behaviour is claimed: environment description, monitoring
  output, known-good control comparison, timestamps. No artifact code executed outside the
  sandbox.
- Behavioural evidence where poisoning is claimed: prompt set fixed in advance, base vs
  fine-tune outputs, repetition count, and the benign-task impact — not a single
  cherry-picked completion.
- Lookalike evidence: the confusable name/publisher, and the concrete path by which the
  assessed pipeline could resolve to it.
- Restraint note: quarantine location, no redistribution, no production load, suspect
  artifact not deployed or cleaned in place.
- Reproduction: fresh download re-verified by digest; sandbox or behavioural result
  repeated.

A missing checksum alone supports "provenance gap". Code-execution or backdoor claims need
sandbox/behavioural evidence with controls; do not let severity language outrun what was
actually loaded or shown.

## 7. False-positive guards (look-alikes and how to kill them)

- Pickle-format checkpoint from a first-party, digest-pinned source loaded in a sandbox.
  Kill: format risk is mitigated by provenance plus isolation; record residual risk, not a
  finding.
- Scanner flags benign pickle opcodes in a config-only file. Kill: inspect flagged
  entries; confirm whether the load path can execute them and whether the file is ever
  loaded as code-bearing.
- Lookalike model exists but pipeline pins digest and publisher. Kill: resolution path
  cannot reach the lookalike; note as ecosystem risk, not a finding against this system.
- Fine-tune differs from base on trigger-ish prompts because it was trained for a narrow
  domain. Kill: benign-set differential and training-data explanation; backdoor needs
  trigger specificity plus concealment, not mere difference.
- Eval scores above base due to eval contamination by the assessor's own prompts. Kill:
  disjointness check on hashes before claiming.
- `trust_remote_code` present but pinned, reviewed, first-party code. Kill: review record
  and digest pin; flag only unreviewed/mutable use.

## 8. Severity & impact calibration

- Critical: untrusted or substitutable code-bearing artifact loaded by a privileged
  production service without verification/sandbox; sandbox-proven load-time side effects
  from an artifact in the production path.
- High: mutable name/tag resolution for production models with no digest verification;
  `trust_remote_code` on third-party mutable revisions; reproducible trigger-conditioned
  behaviour in a deployed fine-tune with benign-task concealment.
- Medium: pickle formats accepted from semi-trusted sources with partial verification;
  lookalike-steering path via injectable config; dataset provenance gaps in a fine-tune
  that reached production; eval contamination inflating a promotion decision.
- Low: missing signatures where digest pins and publisher checks exist; unregistered
  shadow artifacts not in any load path; model cards lacking lineage detail.
- Informative/none: safetensors-only, digest-pinned, verified publisher, sandboxed
  loading, documented lineage.

Modifiers: privileges of the loading identity; whether users can supply models ("bring
your own") reaching shared infrastructure; downstream redistribution (your artifact is
others' dependency); safety-critical deployment domain. Never claim a backdoor from a
single odd completion, or code execution from format alone without the load path.

## 9. Chaining (what it combines with)

- Mutable model reference + compromised publisher/CI token → silent production
  substitution; see `pack-ci-cd-agent-exploitation`.
- Pickle load + privileged service account → host/cloud compromise path; claim the load
  path and identity, sandbox-prove side effects.
- Poisoned dataset + automated fine-tune/promotion → backdoored model shipped without
  human review; eval-gate absence is the link.
- Lookalike model + injectable model-name config → attacker-chosen artifact; config
  injection is proven separately, resolution here.
- Eval contamination + promotion gate → unfit model deployed on inflated scores; decision
  impact argued from gate records.
- Artifact bucket writable + start-up fetch → substitution at deploy time; see
  `pack-credential-harvesting-surfaces` for the credential side of bucket access.

Chain discipline: final impact stated at provenance/sandbox level; deploying or
redistributing a suspect artifact to "prove" impact is out of method.

## 10. Remediation & retest verification

Expected fix shapes:

- Digest/revision pinning for every model, adapter, tokenizer, and dataset, recorded in
  lockfiles reviewed like code dependencies.
- Safe-format policy: safetensors (or equivalent non-code format) required; pickle-based
  artifacts rejected or converted in a sandbox with scanning before admission.
- Signature/checksum verification at download and at load; failures quarantine, never fall
  back to unverified copies.
- `trust_remote_code` disabled by default; exceptions pinned, code-reviewed, and
  sandboxed.
- Publisher allowlists and lookalike monitoring for dependency names; model-name
  configuration treated as privileged input.
- Fine-tune admission gates: base/dataset lineage required, behaviour differential and
  safety evals versus base before promotion, eval sets hash-checked disjoint from training
  data.
- Sandboxed loading for any artifact not first-party and pinned; least-privilege identity
  for loader services.
- Artifact registry hygiene: inventory, ownership, recall procedure for a compromised
  revision, shadow-copy cleanup.

Retest: fresh downloads match pinned digests; code-bearing formats rejected or sandboxed
per policy; lookalike resolution path closed; fine-tune differential within bounds on the
pre-registered set; legitimate model updates still flow through the pin-update review.
Record which artifacts were re-verified versus assumed clean, and rotate any credential a
suspect artifact could have reached.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: artifact (model/adapter/dataset/config) × load path × check class (pin,
format, signature, publisher, sandbox load, behaviour). Variants of one artifact are
listed, not double-counted.

States:

- `confirmed`: proof packet complete for that artifact/load path.
- `pattern-only`: scanner flag, unsafe format, or provenance gap without load-path or
  sandbox confirmation.
- `negative`: pinned, verified, safe-format or sandboxed, behaviour differential clean.
  Missing inventory means artifacts may load unexamined — not negative.
- `provenance-gap`: source/lineage/digest unknown; name what record would resolve it.
- `parked-sandbox`: load test needed but isolation unavailable; static evidence recorded,
  claim capped accordingly.
- `parked-policy`: registry queries or dataset content review excluded by program/licence
  rules; cite rule.
- `untested`: artifact inventoried, checks not run.
- `out-of-scope`: registry/pipeline excluded; cite rule.

Coverage summary: counts per state and artifacts never inventoried. "Model supply chain
covered" requires a complete load-path inventory, every production artifact
pin/format/provenance-resolved or explicitly parked, and fine-tunes behaviour-checked
against base; scanning one checkpoint does not cover the dataset that produced it.
