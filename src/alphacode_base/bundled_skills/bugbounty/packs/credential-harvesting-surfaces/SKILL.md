---
name: pack-credential-harvesting-surfaces
description: Decision pack for credential harvesting surfaces — secret sprawl in repos, CI, logs and artifacts, canary-token detection, scope-safe validation without using found secrets, and rotation proof.
---

# Pack: Credential Harvesting Surfaces

This pack is the decision layer for secret sprawl. It owns when an exposed credential
becomes a finding, how validity and blast radius are established without using the secret,
and where testing must stop. It is defensive and authorized-testing only: find where
secrets leak, prove exposure class with canaries and metadata, and drive rotation — never
authenticate with, harvest, or redistribute a found credential.

Incident evidence: hackingincidents.ai dataset (MIT-licensed, updated 2026-12-21; 346
records analyzed in the incident audit). Credential/ key/secret theft is the largest theme
in the dataset: 69 records, 33 of them CONFIRMED. The audit's pattern note is blunt:
"Credentials are the payload" — secret theft outranks every other theme, and CI secret
exfiltration plus package supply-chain compromise are small in count but high in blast
radius. Counts are dataset counts, not real-world incidence; 68% of records rest on a
single source, and the theme is a keyword scan, not adjudication of each record.

Decision summary:

| Question | Answer rule |
|---|---|
| Secret-shaped string in a repo — finding? | Only after FP kill: not a fixture, placeholder, or revoked canary. |
| Found a real-looking key — validate by using it? | Never. Validate by metadata, owner confirmation, or provider revocation status. |
| Secret in git history but removed from HEAD — finding? | Yes if ever pushed/shared; removal is not rotation. |
| Canary token triggered — finding? | Yes: something read and used a planted secret; the alert is the proof. |
| Secret in a build artifact/log — finding? | Yes if the artifact/log audience exceeds the secret's intended audience. |

## 1. Scope & safety gate

- Search only repositories, CI systems, log stores, artifact registries, and buckets named
  in scope. Public code search for a target's leaked secrets is in method only where the
  program explicitly permits it.
- Never use a found secret: no authentication attempts, no API calls, no "read-only
  check", no login to confirm validity. Validity is established by owner confirmation,
  provider metadata/revocation endpoints designed for that purpose, or format/entropy plus
  context.
- Never copy secret values into notes, tickets, chats, or reports beyond the minimum
  triage needs — ideally none: record location, type, prefix class, and a salted hash for
  deduplication. Redact in screenshots and transcripts by default.
- Canary tokens are the active probe: unique, worthless, alerting values planted by you or
  the owner in repos, CI variables, docs, or artifacts. A canary trigger proves
  reading/use without risking a real credential.
- If you encounter secrets belonging to third parties (customers, other tenants, unrelated
  orgs), stop that line, record the class and location only, and notify through the
  program. Do not enumerate them.

Gate output: in-scope surfaces, canary placement plan, redaction rule, owner-notification
path, stop conditions acknowledged.

## 2. Threat model & invariant

Invariant: every secret exists only in its designated store, is available only to the
identities that need it, never appears in code, history, logs, artifacts, images, or
tickets, is unique per environment, and can be rotated/revoked quickly with proof the old
value is dead.

Failure shapes:

- Committed secrets: keys in source, config, `.env` files, notebooks, infrastructure code,
  test fixtures that are real, mobile/desktop app bundles.
- History persistence: secret removed from HEAD but present in git history, forks, clones,
  or release tarballs — still exposed.
- CI exposure: secrets echoed in logs (masking bypassed by encoding/ splitting), available
  to untrusted jobs, stored in caches/artifacts, printed by debug modes. See
  `pack-ci-cd-agent-exploitation`.
- Artifact/image leakage: secrets baked into container layers, build artifacts, source
  maps, crash dumps, support bundles, backups.
- Log/telemetry leakage: Authorization headers, tokens in URLs, connection strings in
  error messages, third-party log aggregation widening the audience.
- Documentation/ticket sprawl: runbooks, wikis, chat messages, and screenshots carrying
  live credentials outside any store.
- Over-broad secrets: one key for all environments/tenants, long-lived static keys where
  short-lived scoped tokens exist, keys whose scope far exceeds the workload's need.
- Dormant-but-valid secrets: former employees'/vendors' keys, unused service accounts,
  never-rotated credentials nobody owns.
- Derived exposure: password hashes, signing keys, and session secrets whose disclosure
  enables offline attack or forgery, even without direct use.

Attacker model: anyone who can read a repo, artifact, log, or bundle — including
low-privilege insiders and outside contributors — turning a leaked value into
authenticated access at the secret's full scope, often long after the leak and far from
the leaking system.

## 3. Surface inventory (where it hides, signals)

Inventory secret-bearing surfaces and their audiences, not just repos. For each: what
secret classes it may hold, who can read it, retention.

Surfaces:

- Source repos: working tree, full history, forks, gists/snippets, wikis, issues/PRs,
  release assets and source archives.
- CI/CD: workflow definitions, variables/secrets stores, job logs, caches, artifacts, test
  reports, coverage uploads.
- Build outputs: container images and layers, packages, mobile app bundles, source maps,
  debug symbols, installer payloads.
- Runtime logs and telemetry: application logs, error trackers, APM traces, analytics
  events, support bundles, crash reports.
- Data stores: database dumps, backups, snapshots, exported reports, object-storage
  buckets with broad read policies.
- Collaboration sprawl: chat exports, tickets, runbooks, shared docs,
  screenshots/recordings in onboarding material.
- Client-side exposure: keys in frontend bundles, mobile apps, desktop clients —
  distinguish publishable keys from server secrets.
- Identity stores: service accounts, API keys, PATs, deploy keys, webhook signing secrets,
  each with owner, scope, last-used, age.

Signals: high-entropy strings with provider prefixes, `BEGIN ... PRIVATE KEY` blocks,
connection-string shapes, `Authorization:` in logs, `.env` in file listings,
secret-scanning alerts already firing (and being ignored). Negative signals: a real secret
manager in use, push protection enabled, short-lived OIDC tokens instead of static keys —
they shape where sprawl can still hide.

## 4. Detection workflow (ordered experiments, controls)

Detection is mostly search plus disciplined triage; active probes are canaries only.

1. Surface inventory: list in-scope repos, CI projects, artifact registries, log stores,
   buckets, and their read audiences. A surface nobody inventoried is the usual leak
   location.
2. Scanner baseline: run established secret-scanning tooling over working trees and full
   history; record tool, ruleset, and version. Plant a canary secret in a test location
   first and confirm the scanner finds it — the positive control for every negative claim.
3. History check: for each hit, determine first/last commit presence, whether it was
   pushed/shared, and whether forks/clones/releases carry it. HEAD-only cleanliness is not
   a negative.
4. Artifact/log sweep: scan build artifacts, image layers, and a bounded log window for
   the same patterns; compare audience of the artifact/log against the secret's intended
   audience.
5. FP triage per hit: fixture/placeholder/example? publishable key by design? already
   revoked? canary? Each kill needs evidence (docs, owner statement, revocation record),
   not vibes.
6. Scope/ownership attribution: for surviving hits, identify owning team, environment, and
   privilege class from metadata and naming — without using the value. Unknown owner is
   itself a finding input.
7. Validity without use: owner confirmation, provider revocation/ status metadata where a
   designed endpoint exists, or creation/ rotation records showing the value predates last
   rotation. State exactly which method established validity; "looks real" is capped
   severity.
8. Canary placement: plant unique canary tokens per surface (repo, CI variable, artifact,
   doc) with alerting on use; a trigger proves harvesting behaviour and identifies which
   surface leaked.
9. Access-audience check: verify who can actually read each surface (repo visibility,
   artifact permissions, log-store roles) from configuration, not assumption — audience
   defines exposure.
10. Rotation-readiness check: for each confirmed exposure, confirm a rotation/revocation
    path exists and who executes it; unrotatable secrets (hardcoded in shipped clients)
    change remediation shape.

Controls: planted canary found by scanner before trusting negatives; known-placeholder
file that must not alert as real; per-surface canary uniqueness so triggers are
attributable. A scanner run over HEAD only is a partial cell — ledger must say history was
or was not covered.

## 5. Probe families (safe canary-based, authorized-testing only)

Families by policy question; harvesting real values is out of method.

- Scanner sweeps: working tree, history, artifacts, image layers, bounded log windows,
  with ruleset/version recorded.
- Canary tokens: per-surface planted values with use-alerting, in formats resembling the
  secret classes that surface normally holds.
- Audience probes: permission/configuration reads establishing who can read each surface;
  test accounts at the lowest in-scope role.
- Metadata validity checks: owner confirmation, rotation records, provider status
  endpoints designed for leaked-key handling.
- Dedup hashing: salted hashes of found values to correlate the same secret across
  surfaces without storing the value.
- Masking checks: in a test CI job, confirm canary values are masked in logs including
  encoded/split forms the owner approves testing.

Forbidden in this pack: authenticating with found secrets, reading third-party/customer
credentials, bulk-downloading repos or logs beyond scope, publishing or trading leaked
values, and password- cracking leaked hashes. Proof is exposure class, audience, and
validity-by-metadata — never successful use.

## 6. Proof packet (exact artifacts required to claim)

- Location evidence: repo/file/commit, artifact digest/layer, log store and timestamp
  window, or doc/ticket reference — with the secret value redacted and a salted hash for
  dedup.
- Secret class: provider/type, environment, privilege scope as established from
  metadata/owner, and how scope was determined.
- Audience evidence: who can read that surface, from configuration (visibility, roles,
  sharing settings), including external/fork reach.
- Exposure window: first known presence, still-present or removed, and whether removal was
  accompanied by rotation.
- Validity basis: owner confirmation, rotation-record comparison, or provider status —
  explicitly not use. If validity is unestablished, say so and cap the claim.
- FP-kill record: why it is not a fixture, placeholder, publishable key, revoked value, or
  canary.
- Canary evidence where applicable: placement record and trigger alert (time, source
  class) proving harvesting from that surface.
- Restraint note: value never used, copied, or transmitted; third- party secrets not
  enumerated; notification path used.
- Rotation proof on closure: old value revoked/rotated per owner or provider record, new
  value in the designated store, surfaces cleaned.

A scanner hit alone supports "secret-shaped string present". Exposure claims need
audience; impact claims need scope and validity basis. Do not let severity language outrun
what metadata established.

## 7. False-positive guards (look-alikes and how to kill them)

- Test fixtures, examples, and documentation placeholders with fake values. Kill: fixture
  context plus owner/docs confirmation; check the value is not also live anywhere.
- Publishable/client keys designed for exposure (browser/mobile SDK keys with domain/app
  restrictions). Kill: provider docs plus restriction configuration; unrestricted
  publishable keys are a lesser but real finding.
- Already-revoked or rotated-away values in history. Kill: rotation record
  predating/covering the exposure; without it, assume live.
- Canary/honeytoken values planted by the owner. Kill: canary registry check with the
  owner — and note that your finding it proves the surface is readable, which may still
  matter.
- High-entropy non-secrets: hashes, UUIDs, checksums, public keys, encrypted blobs whose
  keys live elsewhere. Kill: format/context analysis; public keys and hashes are not
  credentials.
- Secrets in a private repo with tightly scoped read access and push protection. Kill:
  audience evidence; still hygiene, severity follows actual readership, not the word
  "committed".

## 8. Severity & impact calibration

- Critical: live production secret with broad scope (cloud admin, signing key, payment,
  database) readable by outsiders or a wide internal audience, validity established by
  metadata/owner.
- High: live secret for a sensitive system with meaningful scope and audience beyond its
  owners; canary trigger proving active harvesting from an in-scope surface; org/CI-level
  secret in artifacts or logs.
- Medium: live secret with narrow scope or limited audience; dormant but valid keys with
  no owner; history-only exposure where rotation is unproven; unrestricted publishable
  keys with abuse potential.
- Low: revoked values still present, placeholders that train people to ignore scanners,
  secrets in tightly-scoped private surfaces pending migration to a store.
- Informative/none: fixtures, public keys, hashes, properly restricted publishable keys,
  canaries in their registry.

Modifiers: audience size and externality; secret scope and environment (prod vs dev);
exposure window length; whether the same value is reused across environments; rotation
difficulty. Never claim account compromise from exposure alone — claim exposure, scope,
and window; use is the attacker's step you deliberately did not take.

## 9. Chaining (what it combines with)

- Leaked CI/org secret + workflow access → pipeline compromise; see
  `pack-ci-cd-agent-exploitation` for the trigger/trust side.
- Leaked registry/publishing token + package/model artifact → supply- chain substitution;
  see `pack-model-supply-chain` for artifact side.
- Leaked cloud key + broad scope → infrastructure access path; claim scope from metadata,
  never by authenticating.
- Secret in artifact + public artifact registry → outsider-readable exposure even if the
  repo is private; audience evidence links them.
- Session/signing secret + token forgery class → authentication bypass argued from secret
  role, not demonstrated by forging tokens.

Chain discipline: final impact stated at exposure/scope level; using a leaked value to
demonstrate the next step is out of method even when the value is plainly live.

## 10. Remediation & retest verification

Expected fix shapes:

- Rotate/revoke every exposed value first; cleaning surfaces without rotation leaves
  history, forks, and clones live. Rotation proof is part of closure, not a follow-up
  promise.
- Move secrets to a designated manager/store with scoped, short-lived issuance
  (OIDC/workload identity over static keys where possible); unique values per environment
  and workload.
- Push protection and pre-commit/CI secret scanning with the canary control proving the
  scanner actually fires; alert triage ownership.
- History/artifact cleanup after rotation: purge or accept-and-document history presence,
  rebuild artifacts/images, expire caches and logs containing values, tighten surface
  audiences.
- Log hygiene: redaction of Authorization/token fields, no secrets in URLs, masking
  verified with canaries including encoded forms.
- Key inventory governance: owner, scope, created/last-used, expiry for every key; dormant
  and ownerless keys revoked on schedule.
- Canary tokens retained in high-risk surfaces as harvesting alarms, with a response
  runbook for triggers.
- Client-shipped secrets redesigned: publishable keys with restrictions or server-side
  brokering; assume anything shipped is public.

Retest: scanner sweep (tree + history + artifacts) clean except documented revoked/canary
values; canary control still detected and masked; rotation records show old values dead;
audiences match policy; new secrets resolve from the store in a test deploy. Record which
surfaces were re-swept versus assumed clean, and the exposure window closed by rotation
for the incident record.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: surface (repo/history, CI, artifact/image, log store, bucket, doc space) ×
secret class × audience. The same secret across surfaces is one finding with locations
listed, not multiple coverage.

States:

- `confirmed`: proof packet complete — location, class, audience, validity basis, FP kills
  recorded.
- `scanner-hit`: secret-shaped string found, triage incomplete; capped claim until
  FP/validity work is done.
- `negative`: scanner canary control passed and sweep covered tree, history, and artifacts
  for that surface. HEAD-only sweeps are not negative; ledger names the uncovered layer.
- `revoked-present`: value present but rotation/revocation proven; hygiene cleanup tracked
  separately from exposure.
- `validity-unknown`: exposure and audience proven, validity not establishable without
  use; owner decision required.
- `parked-policy`: public-code search, log access, or third-party surface excluded by
  program rules; cite rule.
- `parked-access`: surface inventoried but read access for scanning not granted; name what
  would resolve it.
- `untested`: surface inventoried, sweep not run.
- `out-of-scope`: surface excluded; cite rule.

Coverage summary: counts per state, surfaces never swept, and canary placements with
trigger status. "Secret sprawl covered" requires every inventoried surface swept or
explicitly parked, scanner controls passing, and confirmed exposures rotated with proof; a
clean HEAD scan does not cover history, artifacts, or logs.
