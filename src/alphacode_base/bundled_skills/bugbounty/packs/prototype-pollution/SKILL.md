---
name: pack-prototype-pollution
description: Prototype pollution decision pack — prove attacker keys reached Object.prototype and matter, or close merge surfaces with canary controls.
---

# Pack: Prototype Pollution (decision layer)

Companion to `hunt-prototype-pollution`, which catalogs sinks and key
spellings. This pack decides whether pollution actually occurred, where
it lives (client, server, one request, whole process), and whether any
code path reads the polluted property in a way that changes behavior.
A reflected `__proto__` key is not pollution; a polluted property
nobody reads is not yet impact.

## 1. Scope & safety gate

- Authorized targets only, your own accounts and tenants. Pollution is
  process-global on the server: a successful probe can alter behavior
  for other users of a shared process. That fact shapes every choice
  below.
- Use a unique, inert canary property name (e.g.
  `ppCanary<random>`) with a harmless string value. Never pollute with
  property names real code plausibly reads (`isAdmin`, `role`,
  `authenticated`) on a shared system — if the probe works, you have
  just changed authorization defaults for strangers.
- Prefer client-side and per-request confirmation first. Server-side
  confirmation uses the canary key and a read-back that only your
  account can see, then you verify whether the canary persists across
  requests/accounts — persistence itself is the escalation signal, and
  you stop probing once it is established.
- Do not attempt to "clean up" a polluted shared process by polluting
  again with deletes or overwrites; note the canary, its value, and the
  time, and disclose promptly so the operator can restart/recycle.
- Stop conditions: canary visible to a second account you control
  (process-wide confirmed — further gadget hunting on production is
  the operator's call), or any sign the canary affected real behavior.

## 2. Threat model & invariant

JavaScript objects inherit from `Object.prototype`. If attacker-
controlled keys are recursively merged, assigned, or set by path into
an existing object without filtering dangerous keys, the attacker can
add properties to `Object.prototype` itself, after which every object
that does not shadow the property appears to have it.

Invariant to test, per merge/assign/set-path surface:

> Attacker-supplied keys can never modify `Object.prototype` (or any
> prototype in a chain), and defaults are never read from properties
> an attacker could have planted.

Three distinct outcomes, kept separate in reporting:

| Outcome | Meaning |
|---|---|
| Key accepted, stored as data | `__proto__` round-trips as an own property or in a Map/null-prototype object — not pollution |
| Prototype polluted, no reader | Canary appears on fresh objects; no code path shown to consume a pollutable property |
| Prototype polluted with gadget | A reader exists: auth flag, template option, config default, HTML sink, child-process option |

Also distinguish realm: browser-only pollution (your own tab) harms
only users who load attacker input into that page; server pollution
harms the process and everyone it serves until restart.

## 3. Surface inventory

Inventory data flows that merge attacker JSON/query/form data into
existing objects:

- Settings/profile/preferences update endpoints (deep-merge of partial
  updates is the classic sink).
- Query-string parsers that build nested objects from bracket notation.
- Config/theme/feature-flag import, JSON import/export round-trips.
- Search/filter/sort objects merged into query builders.
- Webhook receivers and third-party payload handlers that merge into
  defaults.
- Client-side: URL fragment/query parsed into state, `postMessage`
  handlers merging into app state, localStorage rehydration merges.
- Library fingerprint: which merge/clone/path-set utilities and
  versions are in play, from bundle analysis or error behavior —
  version determines whether known filtering exists.

For each surface record: input format, nesting depth accepted, whether
the merge target is a fresh object or shared/defaults object, and
whether the result is persisted (DB pollution replays on every load).

Persisted pollution deserves its own inventory line: a polluted object
saved to a database and merged again on read can re-pollute after every
restart, which changes both severity and remediation.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline merge (control).** Send a benign nested update with a
   canary leaf key; read it back. Proves the merge path works and shows
   how keys round-trip.
2. **Own-property check.** Send the dangerous key shape carrying the
   canary property. Read back the same object. If the canary appears
   only as stored data on that object, you have not shown pollution —
   many parsers store `__proto__` as an own property safely.
3. **Fresh-object read-back.** In a separate request (server) or fresh
   evaluation context (client), read a property from an object that
   never received your input — e.g. an unrelated endpoint response, a
   newly created resource's defaults, `{}` in the page console for
   client-side. Canary present here is pollution; absent is a
   negative for that spelling.
4. **Spelling variants.** Only after a negative: alternate key paths
   (constructor/prototype chain, array-index forms, dotted path-set
   forms) per `hunt-prototype-pollution`. One variant at a time, each
   with its own fresh-object read-back; batching variants destroys
   attribution.
5. **Scope of persistence.** If polluted: same session new request,
   new session, second account you control. This classifies per-
   request vs per-process vs persisted. Stop at the first level that
   implicates others (§1).
6. **Reader/gadget search.** With canary-level proof only, look for
   code paths that read defaults an attacker could plant: options
   objects merged from user input, auth/role defaults, template or
   rendering options, URL/redirect defaults. Prefer reading client
   bundles and observing behavior with a second inert canary over
   planting a semantically loaded property.
7. **Client-side delivery check.** For browser pollution, establish
   how attacker input reaches the sink in a victim's browser (link,
   stored content, message) — self-pollution in your own console is
   not a finding.

Decision rule: confirmed pollution requires step 3. Confirmed impact
requires step 6 naming a reader, or step 5 showing cross-account
persistence (impact by blast radius even before a gadget is named).

### Edge cases that change the verdict

- **Array prototype:** pollution reaching Array.prototype via index
  keys affects iteration defaults differently; fresh-array read-back
  is its own experiment.
- **JSON parse reviver merges:** reviver functions that merge into
  existing objects during parsing hide the sink from endpoint-level
  review; canary through the import path decides.
- **Query parser depth limits:** parsers truncating nesting may
  silently drop the dangerous level in one surface and accept it in
  another; per-surface depth is inventory data.
- **Class instance targets:** merging into class instances can
  pollute via constructor paths that plain-object targets reject;
  settings objects backed by classes are priority surfaces.
- **Frozen defaults, unfrozen copies:** defaults frozen at startup
  but cloned per request without freezing re-open the sink; test
  per-request read-back, not just process persistence.
- **Client state rehydration:** stored state merged on load can
  self-pollute every session; victim delivery via shared/stored
  content is what elevates it.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

All probes carry the inert canary property; families differ by key
path, not by effect.

- **Direct proto key:** nested object under the proto key holding the
  canary property.
- **Constructor chain:** constructor → prototype → canary, for merges
  that filter the direct key only.
- **Path-set forms:** dotted/bracketed key paths in query or form
  encoding that a path-setting utility resolves into the prototype.
- **Array-wrapped forms:** canary nested inside arrays, for merges
  that recurse into arrays differently than objects.
- **JSON duplicate-key / parser-differential forms:** where two
  parsers see different key sets; only with a control showing which
  parser the merge used.
- **Persisted-object probe:** canary stored via a save endpoint, then
  read-back after a fresh load, to test re-pollution on rehydration.

Explicitly out of bounds in this pack: planting auth flags, template
options that execute code, or process-spawning options on any system
you do not wholly own. Gadget existence is argued from code reading
and inert-canary behavior; demonstrating a gadget end-to-end belongs
in a lab replica or with explicit operator approval.

## 6. Proof packet

- Baseline merge request/response (control) and canary definition.
- The polluting request exactly as sent, with account and timestamp.
- Fresh-object read-back showing the canary where it was never set,
  with the request that produced it.
- Persistence classification: per-request / per-process / persisted,
  and how each level was tested.
- Reader analysis: named code path or behavior that consumes a
  pollutable default, or an explicit "no reader found yet" with the
  search described.
- Disclosure note: canary name/value/time given to the operator, and
  whether a restart was needed to clear it.
- Negative variants tried, so the fix can be checked against all of
  them, not just the winning spelling.

## 7. False-positive guards

- **Reflected key ≠ pollution.** `__proto__` in a JSON response is
  usually own-property storage. No fresh-object read-back, no claim.
- **Null-prototype or Map-backed stores** are immune by construction;
  a canary that round-trips there is data, not a bug.
- **Client self-pollution:** polluting your own tab via console or a
  URL only you opened needs a victim delivery path to count.
- **Frozen prototype / hardened runtime:** some environments freeze
  `Object.prototype`; a failed canary with a working baseline merge
  may mean exactly that — record it as a control, not a near-miss.
- **Sanitizer that strips one spelling** is not a false positive for
  the class; it is a prompt to test the other spellings before
  closing the surface.
- **Canary inherited from your own earlier probe:** use a fresh canary
  name per surface, or persistence from probe N masquerades as success
  for probe N+1.

## 8. Severity & impact calibration

- **Critical:** server-side, cross-account persistence plus a named
  reader affecting auth, code execution options, or security config;
  or persisted pollution that re-arms on load.
- **High:** server-side process-wide pollution with a plausible but
  unproven reader; client-side pollution with victim delivery into a
  sink that reaches HTML or auth state.
- **Medium:** server pollution confined to the attacker's own
  requests/session; client pollution requiring stored content plus a
  reader.
- **Low/Informational:** pollution with no reader after a genuine
  search, self-only client pollution, key acceptance without
  prototype modification.
- Discount for required authentication and for merge surfaces only
  reachable by privileged roles; do not discount merely because a
  gadget was not demonstrated on production — §1 forbids the
  demonstration, so the report argues from reader analysis.

## 9. Chaining

- **Pollution → auth bypass:** a default role/flag read from a plain
  object; prove the reader exists, do not plant the flag on shared
  systems.
- **Pollution → XSS:** polluted property flowing into HTML rendering
  in victim browsers; the delivery and sink each need proof.
- **Pollution → config/SSRF-ish behavior:** polluted URL/host defaults
  consumed by server-side fetchers; hand the fetch specifics to the
  SSRF pack, keep this claim to the planted default.
- **Stored pollution → persistence:** DB-stored merged object
  re-pollutes on every read; remediation must clean stored data, not
  just code.
- **Pollution → denial of service** is out of scope for this pack:
  note the possibility in one line if obvious, do not test it.

## 10. Remediation & retest verification

Expected fixes: reject or strip dangerous keys at every merge depth;
merge into null-prototype objects; use Map for attacker-keyed data;
schema-validate input so unknown keys never reach a merge; update or
replace vulnerable merge utilities; freeze prototypes as
defense-in-depth where compatible.

Retest protocol:

1. Baseline merge still works (legitimate nested update round-trips).
2. Every spelling variant from the proof packet now fails the
   fresh-object read-back, with a fresh canary name.
3. Persistence check: new session and second account show no canary.
4. If pollution was persisted, verify stored objects were cleaned —
   retest after a fresh load, not just a fresh request.
5. Sibling merge surfaces from the inventory spot-checked; a filter
   added to one endpoint while the import path still merges raw is a
   partial fix.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-with-reader` | Pollution + named consuming code path | Proof packet incl. reader analysis |
| `confirmed-no-reader-yet` | Fresh-object canary, reader search done | Read-back + search description |
| `key-accepted-not-polluted` | Dangerous key stored as data only | Own-property vs fresh-object comparison |
| `filtered-all-spellings` | Baseline merges, every variant fails read-back | Variant list + negatives |
| `immune-by-construction` | Null-prototype/Map/schema-validated | Behavior or code evidence |
| `client-self-only` | Browser pollution, no victim delivery | Delivery analysis |
| `blocked-stop-condition` | Cross-account canary seen; probing halted | Persistence note + disclosure |
| `untested` | Merge surface inventoried, no probes | — |

Close the class when every merge surface is out of `untested` and
every `confirmed-*` entry has a persistence classification.
