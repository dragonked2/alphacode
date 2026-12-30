---
name: pack-command-injection
description: Command injection decision pack — prove user input reached a shell with an inert canary, or close exec surfaces with argument-boundary controls.
---

# Pack: Command Injection (decision layer)

Companion to `hunt-command-injection`, which catalogs separators and
bypass spellings. This pack decides whether input crossed from data
into command interpretation, which execution context it landed in,
and how to prove that with a canary that does nothing else. It
contains no post-exploitation guidance: proof stops at execution of
an inert marker.

## 1. Scope & safety gate

- Authorized scope, your own accounts/tenants, minimal requests.
  Command execution proof is the highest-blast-radius probe in this
  pack set; treat every probe as if it will succeed.
- The only permitted proof command is an inert canary: echoing a
  unique marker, or arithmetic whose result you predict. No file
  reads, no environment dumps, no network callbacks to infrastructure
  you do not control, no persistence, no privilege exploration.
- Out-of-band confirmation, when output is blind, goes only to a
  listener you own and is named in the report; a DNS/HTTP canary
  proves execution timing, nothing more is requested from the host.
- Never probe parameters that plausibly feed destructive operations
  (backup deletion, cleanup jobs, deployment hooks) with separator
  spellings; if the surface is inherently destructive, argue from a
  sibling surface sharing the execution helper, or use a lab replica.
- Stop at first confirmed execution. Enumerating what else the host
  can do is not part of a bug-bounty proof and is out of scope here.
- If a probe appears to hang a worker or queue, stop, note the time
  and request, and disclose; do not retry to "confirm" a hang.

## 2. Threat model & invariant

User input is incorporated into a command executed by the server:
through a shell string, an argument that a downstream tool re-parses,
or a filename/option a CLI interprets. The failure is a boundary
crossing — data became syntax.

Invariant to test, per execution surface:

> User input can only ever occupy data positions (a single argv
> element, a validated enum, a quoted literal), never command,
> separator, substitution, redirection, or option positions.

Failure shapes, in descending directness:

| Shape | Meaning |
|---|---|
| Shell string interpolation | Input concatenated into a `sh -c`-style string |
| Argument injection | Input is an argv element but parsed as flags/options by the tool |
| Filename-as-syntax | Leading-dash or separator-bearing names reinterpreted downstream |
| Second-order execution | Stored input executed later by a job, export, or admin action |
| Template-to-shell | Rendering pipeline passes input into a shell helper |

Distinguish execution contexts: web-request process, background
worker, scheduled job, admin-triggered action. Context determines
who can trigger, whose privileges apply, and severity — record it
for every surface.

## 3. Surface inventory

Hunt features that plausibly shell out:

- Diagnostics: ping/traceroute/DNS lookup/hostname tools, "test
  connection" buttons.
- Media/document processing: image conversion, PDF generation,
  archive creation/extraction, video probing — filenames and format
  options are classic carriers.
- Import/export: CSV/report generation, backup/restore, git/sync
  integrations, webhook testers.
- Search/indexing helpers, spell-check, OCR, antivirus scanning of
  uploads.
- Admin/ops panels: log tailing, cache flush, service restart,
  certificate generation with a supplied name.
- Fields that look like hostnames, filenames, branches, tags, or
  format strings — all frequently reach a CLI.

For each surface record: parameter, expected data type, execution
context and trigger (immediate, queued, admin), output visibility
(full, partial, blind), and the legitimate value grammar (what a
valid hostname/filename/branch looks like). The grammar is your
control: probes are judged by whether input outside the grammar is
rejected, treated as data, or interpreted.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** Legitimate value; capture output shape,
   timing, and error behavior.
2. **Grammar violation, inert.** A value outside the grammar but
   syntactically harmless (spaces, quotes, a leading dash). Rejection
   with a validation error is a control working; acceptance tells you
   validation is absent or downstream.
3. **Separator canary.** One probe appending an inert echo of a unique
   marker after a separator appropriate to the suspected shell.
   Marker in output, absent from baseline, is execution proof.
4. **Substitution canary.** If separators fail, command-substitution
   spelling carrying the same inert marker — a different syntax
   position, a separate hypothesis.
5. **Argument-injection probe.** Leading-dash value naming a harmless
   option of the suspected tool (e.g. a version/help flag whose
   output is recognizable), or `--` boundary behavior. Recognizable
   tool output proves option position, a distinct finding class.
6. **Blind differential.** No output: use predicted arithmetic in a
   canary that changes observable behavior, or timing with an inert
   short delay, interleaved with baseline controls. One slow response
   is noise; a repeatable, controlled delta is a lead needing a
   second signal (owned-listener canary) before confirmation.
7. **Second-order check.** If input is stored, identify the later
   trigger you control (your own export, your own job) and observe
   there. If the trigger belongs to an admin or another user, that is
   a stored-injection claim requiring the trigger path documented,
   not executed against them.
8. **Encoding variants last.** Only after plain spellings fail, and
   one family at a time per `hunt-command-injection`; each variant
   reuses the same inert marker so attribution stays clean.

Decision rule: confirmed when the inert marker (or controlled blind
differential plus owned-listener hit) appears through a syntax
position, with baseline and grammar-violation controls on record.
Error messages mentioning a shell are a lead, not proof.

### Edge cases that change the verdict

- **Environment-variable injection:** input reaching environment
  assignments for a spawned process (options variables for common
  CLIs) can alter tool behavior without shell syntax; classify with
  argument injection, prove with harmless observable change.
- **Config-file generation:** input written into a generated config
  later parsed by a tool with command hooks is second-order
  execution; the trigger and parser are the evidence.
- **Archive member names:** extraction tools and post-extraction
  hooks may interpret member names; your own archive, your own
  tenant, canary names only.
- **Locale/encoding differentials:** separators that appear only
  after charset conversion between app and shell; one encoding
  family at a time, same inert marker.
- **Windows vs POSIX syntax:** the same surface may run on either;
  separator families differ, and a negative on one syntax set does
  not close the other if deployment is mixed.
- **Job-queue argument arrays:** queued jobs often rebuild command
  strings from stored fields; stored-input probes belong here, with
  your own job as trigger.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Every family carries the same inert marker; only the syntax position
changes.

- **Separator + echo canary:** command separator followed by echo of
  the unique marker.
- **Substitution canary:** substitution syntax wrapping the echo.
- **Redirection awareness:** do not probe redirection to files on
  shared systems; if redirection is the only hypothesis, argue it
  from separator proof on a sibling or test in a lab.
- **Option-position canary:** leading-dash harmless flag, and
  end-of-options marker behavior, to classify argument injection.
- **Filename-syntax canary:** stored filename beginning with a dash or
  containing separator characters, processed by your own subsequent
  action.
- **Blind timing canary:** inert short delay with interleaved
  controls; owned-listener canary as the second signal.

Explicitly out of bounds: reverse shells, file/environment reads,
credential access, persistence, lateral movement, and any command
whose effect you cannot fully predict. If a canary cannot be made
inert for a surface, the surface is argued or lab-tested, not probed.

## 6. Proof packet

- Surface inventory entry: parameter, grammar, execution context,
  trigger, output visibility.
- Baseline and grammar-violation controls.
- Winning probe and marker evidence (output excerpt or listener log
  with timestamps), plus failed families.
- Execution-context statement: which process/job ran it, under what
  trigger, authenticated as whom — observed, not assumed.
- Impact argued from context (privileges of the executing process as
  evidenced by architecture), with an explicit line: proof stopped
  at inert marker execution; no further commands were run.
- Cleanup: stored canary values removed, jobs/files created by probes
  listed.

## 7. False-positive guards

- **Echoed input:** your marker reflected in an error or page is not
  execution. The marker must be produced by the command (e.g. echo
  output distinct from the submitted string, arithmetic result).
- **Validation error mentioning the shell** proves a filter exists,
  not that it can be bypassed.
- **Timing noise:** shared workers and queues produce slow responses;
  require interleaved controls and a second signal.
- **Argument injection vs intended options:** some tools legitimately
  accept user-chosen options from an allowlist; the finding is
  options outside the intended set, proven with a harmless flag
  outside it.
- **Client-side execution:** a command constructed in the browser and
  run by the user's own tooling is not server command injection.
- **Sandboxed converters:** execution inside a disposable, isolated
  converter with no data access may still be a bug, but severity
  follows the isolation actually evidenced, not the word "RCE".

## 8. Severity & impact calibration

- **Critical:** unauthenticated or low-privilege input reaching shell
  syntax in the web/worker process with access to application data.
- **High:** authenticated execution, second-order execution triggered
  by routine jobs, argument injection yielding file read/write via
  tool options (argued, not demonstrated beyond harmless flags).
- **Medium:** execution confined to an isolated converter/sandbox,
  admin-only surfaces where the admin is not already code-privileged,
  blind execution with strong differential proof.
- **Low:** option injection with only cosmetic tool options reachable,
  grammar violations accepted but treated as data (hardening).
- Do not claim host compromise, data access, or privilege level you
  did not observe; calibrate on execution context and say what proof
  deliberately stopped short of.

## 9. Chaining

- **Stored input → job execution:** the chain is trigger ownership;
  document who/what runs the job and how often.
- **Argument injection → file operations:** tool options that write
  output files or read configs; argue from tool documentation and
  harmless-flag proof, do not exercise the dangerous option.
- **Injection + traversal:** filename surfaces where both boundaries
  fail; report as one surface with two boundary failures.
- **SSRF-adjacent diagnostics:** ping/lookup tools may also be SSRF;
  keep claims separated by boundary crossed.
- No chaining into post-exploitation in this pack: the chain ends at
  the execution context and its evidenced privileges.

## 10. Remediation & retest verification

Expected fixes: argv-array execution without a shell; allowlist
validation against the value grammar; end-of-options markers and
option allowlists for CLI tools; generated filenames instead of
user-supplied ones; least-privilege, isolated workers for converters.

Retest protocol:

1. Baseline legitimate function still works.
2. Winning probe and all failed families now rejected or treated as
   data; marker absent.
3. Argument-injection probe re-run specifically — shell fixes often
   leave option position open.
4. Stored canary values from before the fix processed safely (queue
   drained or values neutralized).
5. Sibling surfaces sharing the execution helper spot-checked.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-shell-syntax` | Inert marker executed via separator/substitution | Proof packet |
| `confirmed-argument-injection` | Harmless out-of-set option honored | Tool output + intended set |
| `confirmed-blind` | Controlled differential + owned-listener hit | Interleaved controls, listener log |
| `grammar-enforced` | Out-of-grammar input rejected pre-execution | Violation probes + errors |
| `data-position-only` | Input accepted but always argv/data | Separator/substitution negatives |
| `second-order-argued` | Stored input, trigger not yours to run | Trigger path documentation |
| `blocked-stop-condition` | Surface too destructive to probe | Reason + sibling/lab plan |
| `untested` | Execution surface inventoried, no probes | — |

Close the class when every execution surface has a state and every
`confirmed-*` entry names its execution context.
