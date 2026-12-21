---
name: oracle-fuzzing
description: Oracle-first fuzzing — known-bad baseline and failure-string oracle, single-variable mutation, response-diff anomaly classification (status size words regex timing callback), filter calibration, wordlist to job mapping, deterministic token spaces (PIN OTP encoded IDs), first-hit semantics, fuzzing stop rules. Candidate generation discipline for all hunt classes.
---

# ORACLE-FIRST FUZZING — LEARN FAILURE BEFORE SEARCHING FOR SUCCESS

Every fuzzing technique reduces to one loop: capture one real
request, learn what failure looks like, change exactly one thing,
classify the difference. Fuzzing is a candidate generator, not a
bug oracle — the interesting response is the product, and every
hit is a lead to confirm by hand.

## THE LOOP

1. **Baseline.** Send the known-good request; record status, size,
   word/line count, key strings, timing. Then send a deliberately
   invalid variant and record the *failure signature*: error string,
   status, size. The failure string is the oracle — without it you
   cannot tell success from noise.
2. **Mutate one variable.** One axis at a time: path segment,
   parameter name, parameter value, header, cookie, verb, encoding,
   ID, extension. Record which values are blocked and how — the
   blocklist map *is* the bypass roadmap. Changing two things makes
   the diff uninterpretable.
3. **Classify anomalies** against baseline+failure:
   ```
   status change        403→200, 404→302, 500 appears
   size/words delta     same status, different body mass
   string delta         failure string absent / new marker present
   timing delta         delay pairs (true/false, sleep) — medians,
                        repeated; one sample is noise
   callback             out-of-band DNS/HTTP hit (blind classes:
                        SSRF, XXE, blind XSS/SQLi/command)
   state delta          end-state changed (race/limit/logic proof)
   ```
   Pick the discriminator that is *stable* for this target; verify
   it on known-good and known-bad controls before the run.
   Auto-calibration exists in most fuzzers; manual baseline is more
   reliable because you know why it discriminates.
4. **Confirm by hand.** Replay the hit minimally, diff against
   control, escalate per class skill. A 200 can be a soft-404 or
   SPA catch-all — compare bodies, not statuses. Check
   Content-Length before downloading anything interesting.

## FILTER CALIBRATION

Calibrate on the flood: if every miss returns the same size/status,
filter exactly that (size, code, word count, failure regex) and
keep everything else. Re-calibrate when the target changes shape
(auth state, WAF challenge, rate limit) — a stale filter silently
eats real hits. Keep raw output as evidence; record the
discriminator used in the hunt log so coverage is reproducible.

## WORDLIST → JOB (match list to question, smallest first)

```
directories/files fast    common-paths list
directories/files deep    medium directory list + extension append
extensions                web-extensions list on a known stem first,
                          then stems with the winning extension
parameter names           parameter-names list (hidden params are
                          frequent IDOR/SSRF/injection sources)
subdomains/vhosts         DNS name lists, fast→deep; vhost fuzzing
                          (Host header) is distinct from DNS enum
API endpoints             API-endpoint list; spec first when present
numeric spaces            generated sequences (IDs, ports, PINs)
PINs/OTPs                 full zero-padded space (4-digit = 10,000)
```

Two-list cartesian (stem × extension) explodes — use only when the
stem is unknown, depth-bounded recursion only, and respect program
rate rules: throttle, back off on 429, stop on block. Automation
finds surface; reasoning finds bugs — reserve attention for logic
and chains.

## DETERMINISTIC TOKENS ARE FUZZABLE

Any token that is a deterministic function of a guessable value can
be generated offline and fuzzed with the failure filter: PINs,
short OTPs/reset codes, md5/sha1/base64 of usernames or sequential
IDs (base64 "MQ==" = 1 → generate the series), timestamp-derived
IDs, hashed IDs with known plaintext pattern. First establish the
space size and whether attempts are limited — unbounded attempts
over a small space is itself the finding, proven on your own test
account. **First-hit semantics**: when the correct value changes
session state (OTP accepted, reset consumed), later responses also
stop matching the failure string — the *first* hit is the real one;
verify it in isolation.

## MUTATION AXES WORTH A ROW EACH

Verbs (GET/POST/PUT/DELETE/OPTIONS/HEAD/PATCH — filters and auth
often apply per-verb; a WAF rule on GET parameters may not exist on
POST), content-types (JSON↔XML↔form parser differentials), encodings
(URL, double-URL, unicode — know the server's decode count),
parameter pollution (duplicate keys, first/last/concat), operators
one at a time for injection contexts (separator semantics differ:
both-run vs pipe-only vs conditional vs substitution), header
injection points (Host, X-Forwarded-*, Referer, User-Agent —
second-order sinks included).

## STOP RULES

Stop a fuzz run when: the anomaly set stops changing with new
wordlist tiers; the discriminator destabilizes (WAF/rate-limit —
slow down or stop, note it); hits are all one explained class
(catch-all, soft-404); or the per-class budget is spent. Record
list, discriminator, request count, and verdict — "fuzzed, nothing"
without those is not coverage. Never report a fuzzer hit without
an independent confirmation request diffed against baseline.

## DECLARE THE ORACLE IN THE TOOL CALL

httpflow race/request calls accept `oracle_baseline` (the known-bad
signature: status, size, error string) and `oracle_discriminator`
(status, size, words, regex:<pattern>, timing). Declare both before
mutating, not after seeing results: the output echoes them back, so
the anomaly call is auditable against the baseline you committed to
up front. An oracle reconstructed after the fact can be fitted to
whatever the run produced, which is how noise gets filed as signal.
