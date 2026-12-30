---
name: pack-xxe
description: Decision layer for XXE — parser inventory, DTD-processing canaries, OOB correlation, file-read claim discipline and severity calibration.
---

# PACK: XML EXTERNAL ENTITY (DECISION LAYER)

This pack decides *what a parser's behaviour proves*. `hunt-xxe` holds
payload shapes and parser notes; this pack is the adjudication layer
between "the XML was accepted" and a finding. Three claims are
routinely conflated: the parser processes DTDs, the parser resolves
external entities, and the parser can read files or reach internal
services. Each needs its own canary. Claim only the rung you reached.

## 1. Scope & safety gate

- External-entity probes point only at a listener you control, with a
  unique token per probe so hits are attributable. Never point an
  entity at internal addresses, cloud metadata endpoints, or third
  parties to "see what happens" — reachability to your listener plus
  parser context is the proof; internal targeting is escalation the
  program must explicitly authorise.
- No entity-expansion load tests. Expansion behaviour is characterised
  with a tiny defined entity, never with nested expansion payloads.
- File-read proof, where a program requires it, uses a canary file
  the program provides or a universally harmless known-content file
  the program names — never credentials, configuration, or user data.
- Uploaded XML-bearing files (SVG, DOCX, XLSX) follow `pack-upload`
  canary and cleanup rules; delete artifacts after testing.
- SAML/SSO surfaces: test only with your own account and a test
  identity provider flow where available; do not submit malformed
  assertions against production SSO for other users.
- One parser at a time, few probes per parser. XML parsers sit in
  import pipelines where malformed input can poison queues; keep
  volumes trivial and note any async processing delay.
- Gate record: surface, parser guess, listener token scheme, program
  depth allowance (DTD proof vs OOB vs file canary), cleanup plan.

## 2. Threat model & invariant

The invariant: **XML input is data; the parser must not fetch,
expand, or include anything the document asks for.** Concretely:
no DTD processing of untrusted documents, or DTDs with external
entities, parameter entities, and XInclude all disabled, and entity
expansion bounded.

The claim ladder — locate your evidence on exactly one rung:

| Rung | Claim | Canary evidence |
|---|---|---|
| R1 | Parser accepts XML from you | Well-formed document processed |
| R2 | Parser processes internal DTD entities | Defined entity expands to your marker |
| R3 | Parser resolves external entities | Your listener receives tokenised request |
| R4 | Parser reads local files / reaches internal services | Program-approved canary content returned |

R1 is a surface, not a finding. R2 is a hardening finding whose
severity depends on parser and context. R3 is a confirmed XXE with
SSRF-shaped impact. R4 is claimed only as demonstrated. Reports
that assert R4 from R2 evidence get downgraded and remembered.

Variant distinctions that change judgement:

- **Direct XML body** (API accepts `application/xml`, SOAP): you
  control the whole document; DTD presence is your choice.
- **Embedded XML** (SVG, office documents, RSS/Atom import, config
  import): the format legitimately contains XML; the question is
  parser configuration in the processing pipeline.
- **SAML assertion:** XML from an identity provider; the trust
  question is whether an attacker can submit assertions at all.
- **XInclude / XSLT:** inclusion and transformation features with
  their own switches; a parser safe for entities may still process
  includes — separate ledger rows.

Threat model: a low-privilege user submits a document whose DTD
directs the server-side parser to fetch attacker-chosen resources
or disclose local content into a response, error, or stored field.

## 3. Surface inventory (where it hides, signals)

Inventory parsers, not just endpoints. The same product often runs
three XML stacks (API, import worker, document converter) with
three configurations. For each: input channel, sync/async, output
visibility, likely library.

- **APIs accepting XML:** REST endpoints with content negotiation
  (try XML where JSON is documented — negotiation may route to a
  different parser), SOAP services, XML-RPC, WebDAV.
- **Document uploads:** SVG, DOCX/XLSX/PPTX, ODT, EPUB, RSS/Atom
  feed import, OPML, GPX/KML, MusicXML — office formats are zip
  containers of XML parts.
- **Config/profile import:** workspace import, theme/plugin
  manifests, SAML metadata import, backup restore.
- **SAML SSO:** assertion consumer service, metadata endpoints.
- **Feed/URL import:** server fetches and parses remote XML —
  fetch link judged by SSRF rules, parse link judged here.
- **Converters:** HTML-to-PDF via XML pipelines, XSLT transforms
  with user-supplied stylesheet or document, XPath/XQuery inputs.
- **Legacy integrations:** EDI, HL7/FHIR XML, payment gateway
  callbacks, shipping/label APIs — old parsers, old defaults.

Signals: `Content-Type: application/xml` accepted anywhere, SOAP
WSDLs, `.xml`/`.svg`/office upload acceptance, feed-import features,
parser error messages naming libraries (libxml, Xerces, Jackson
XML, lxml), and DTD-related errors ("DOCTYPE is disallowed" is a
control working — record it and move on).

Prioritise parsers whose output you can observe (response, stored
field, generated document) and unauthenticated/low-privilege
channels; blind async parsers need the OOB rung to prove anything.

## 4. Detection workflow (ordered experiments, controls)

1. **Well-formed baseline.** Submit a valid document with a unique
   marker in a normal element. Confirm processing and where the
   marker surfaces (response, stored record, export). No baseline,
   no attribution later.
2. **Content-negotiation check.** Where the API documents JSON,
   offer XML and observe whether a parser answers. Record which
   stack responded; it may differ from the documented path.
3. **Internal-entity canary (R2).** Define an internal entity with
   a unique marker value and reference it in the body. Marker
   expanded in output = DTD processing proven, with zero external
   interaction. This is the safest strong signal; run it first.
4. **Negative control.** Same document without the DTD, entity
   reference replaced by literal text; and a document with an
   undefined entity. Controls distinguish expansion from echo.
5. **External-entity canary (R3).** Only if R2 or parser context
   justifies it and the program allows OOB: external entity
   pointing at your listener with a unique token. A hit with the
   token, timed to the request, proves resolution. No hit is weak
   negative evidence (egress filtering, async delay) — record
   wait time before concluding.
6. **Parameter-entity check.** Where internal entities expand but
   external general entities do not, parameter entities are the
   remaining DTD surface; a tokenised listener probe through that
   path is a separate experiment with its own control. Blind
   exfiltration constructions are out of scope for this pack —
   listener contact is the proof, not data extraction.
7. **Error-differential check.** Malformed DTD vs malformed body:
   error classes fingerprint parser and configuration. Few probes,
   logged; verbose errors are their own low finding, not XXE proof.
8. **Embedded-format pass.** For upload surfaces, repeat R2 inside
   the container format (SVG text element, office document part)
   and observe the processing output (preview, conversion, text
   extraction) for marker expansion.
9. **Cleanup.** Delete uploaded artifacts and imported records;
   confirm listener tokens received and stop listening.

Decision points: R2 proven but R3 blocked by egress — report R2
with parser context; do not escalate to internal targets to force
R4. R3 hit from a *different* system than expected (your own
preview fetch, a security scanner) — token uniqueness and timing
correlation decide attribution; ambiguous hits are signals.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are canary documents; concrete syntax lives in `hunt-xxe`.

- **Marker baseline documents:** valid XML, unique marker element.
- **Internal-entity canaries:** DTD defining one entity with a
  unique value, referenced once in the body.
- **External-entity listener canaries:** entity resolving to your
  controlled listener URL with a per-probe token.
- **Parameter-entity listener canaries:** same listener discipline
  through the parameter-entity path, where justified.
- **XInclude canaries:** include directive pointing at your
  listener or at a canary document you uploaded — separate switch,
  separate result.
- **Embedded-format canaries:** internal-entity marker inside SVG/
  office/feed containers, observed via processing output.
- **Error differentials:** undefined entity, malformed DTD,
  disallowed DOCTYPE — fingerprinting only.
- **Expansion sanity canary:** one small defined entity referenced
  a few times, confirming expansion counting behaviour without
  load. No nested-expansion constructions.

Excluded: file-path entities aimed at system/credential files,
internal-network or metadata-endpoint targets, blind exfiltration
channels, expansion denial-of-service shapes, and entity probes
in documents other users will open.

## 6. Proof packet (exact artifacts required to claim)

- Surface record: channel, authentication/role, sync/async,
  output visibility, parser identification evidence.
- Baseline document and where its marker surfaced.
- Rung claimed (R2/R3/R4) with matching canary evidence:
  expanded marker in output for R2; listener log with token,
  timestamp, source, and the triggering request for R3;
  program-approved canary content for R4.
- Negative controls: no-DTD document and undefined-entity result.
- Request/response captures for the canary document, secrets
  redacted, document bytes preserved exactly.
- Egress/context note: whether the resolving system is the app
  server, a worker, or a converter — attribution reasoning.
- Cleanup record: artifacts deleted, imports removed.
- Impact statement bounded to the rung: what an attacker gains
  at R2 vs R3 in this deployment, inference labelled as inference.

Accepted XML with no expansion and no listener hit is coverage,
not a finding. Expansion without external resolution is R2 —
report it as such and let severity follow context.

## 7. False-positive guards

- **Client-side parsing.** Browser XML/SVG parsing of your own
  file is not server XXE. Prove server-side processing: stored
  output, conversion artifact, listener hit from server egress.
- **DOCTYPE accepted, entities inert.** Some parsers accept and
  ignore DTDs. Only expansion or resolution counts.
- **Internal entities by design.** Formats that legitimately use
  entities (some publishing/office workflows) with external
  resolution disabled: R2 may be intended; severity needs the
  external or expansion-abuse angle, argued explicitly.
- **Listener hit misattribution.** Link scanners, preview bots,
  and your own browser can fetch canary URLs. Unique tokens,
  timing, and source-network reasoning decide; unresolved
  attribution = signal.
- **Egress-blocked R3.** No listener hit may mean filtering, not
  safe configuration. Report R2 accurately; do not claim the
  parser is safe, and do not claim R3 either.
- **SAML signature validation first.** If assertions are signature-
  checked before parsing for entities, attacker-submitted XXE may
  be unreachable; establish reachability order before claiming.
- **Error-message theatre.** Parser errors naming files or paths
  are information disclosure at most, not entity resolution.
- **Hardened-library defaults.** Modern library versions disable
  external entities by default; version fingerprinting that shows
  a hardened stack plus negative canaries closes the surface.

## 8. Severity & impact calibration

Severity = rung × parser context × reachability × data adjacency:

- **R2 only, authenticated, isolated converter:** low. The parser
  processes DTDs; external resolution unproven or blocked.
- **R2 unauthenticated or in a privileged pipeline** (billing
  import, SSO): medium — configuration is wrong where it matters.
- **R3 proven (server fetches attacker URL):** medium-high,
  SSRF-shaped; rises if the resolving host sits inside a trusted
  network segment, argued from deployment evidence, not assumed.
- **R4 proven with approved canary:** high; file disclosure or
  internal-service reach demonstrated.
- **Blind R3** (listener only, no output channel): still R3;
  blindness limits data return, not the fetch primitive.
- **Embedded-format R2/R3 via upload:** add the upload delivery
  analysis — who must upload, who views; staff-processed documents
  raise audience severity.

Discounts: strong authentication, signature-before-parse, egress
filtering evidenced, hardened library with DTD only partially
enabled. Never price credential-file disclosure from an R2/R3
canary; state it as the risk the configuration creates, bounded
by what was shown.

## 9. Chaining

- XXE → SSRF: R3 fetch primitive judged for internal reach by
  SSRF rules; this pack proves parser resolution, not target
  reachability. Internal targeting only as the program allows.
- Upload → XXE: delivery via SVG/office; `pack-upload` proves
  reach to the parser, this pack proves parser behaviour.
- XXE + stored output: expanded content persisted into records
  others view adds stored-content impact; prove audience.
- SAML XXE + auth: only with reachability-before-signature proven;
  otherwise the chain is speculation and caps at R2.
- XXE error channel: verbose parser errors as an oracle are a
  separate low finding; do not use them to inflate the rung.
- Chain rule: rung discipline survives chaining — a chain is
  only as strong as its lowest proven rung.

## 10. Remediation & retest verification

Fixes that close XXE, per parser configuration:

1. Disable DTDs entirely for untrusted XML where the format
   allows; otherwise disable external general and parameter
   entities and XInclude, and bound entity expansion.
2. Use hardened parser factories/settings for the specific stack
   (the setting names differ; the requirement does not), applied
   at every parser instance — API, worker, converter, import.
3. Prefer data-only formats (JSON) for new APIs; schema-validate
   XML that must remain, after safe parsing.
4. Egress filtering from parser hosts as defence-in-depth, never
   as the sole control.
5. For embedded formats, parse in a sandboxed converter with the
   same DTD policy; strip DTDs from stored SVG before serving.

Non-fixes: blocklisting the string `DOCTYPE` at a WAF while the
parser stays permissive, disabling external entities but leaving
parameter entities, fixing the API parser and forgetting the
import worker.

Retest: rerun baseline, internal-entity canary, listener canary,
and embedded-format canary on *each* parser instance. Pass =
marker not expanded, no listener hit within the recorded wait,
legitimate documents still process. A neighbouring parser left
permissive is a new ledger row, not a retest pass.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Parser/channel/output recorded | Baseline run |
| `baseline-clean` | Marker document processed normally | R2 canary run |
| `dtd-inert` | No expansion, DOCTYPE rejected/ignored | Closed |
| `r2-signal` | Internal entity expanded | R3 attempted or context judged |
| `r3-confirmed` | Tokenised listener hit correlated | Proof packet complete |
| `confirmed` | Full proof packet (§6) at stated rung | Report filed |
| `blocked-scope` | Channel/format excluded by program | Scope changes |
| `blocked-fixture` | No account/listener/artifact access | Fixture obtained |
| `not-applicable` | No XML parsing of user input | — |

Rules: one row per parser instance, not per product; `dtd-inert`
requires the canary to have actually reached the parser (baseline
marker seen); egress-blocked ambiguity is recorded in the row,
not resolved by assertion.
