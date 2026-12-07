---
name: hunt-crypto
description: Cryptographic weaknesses provable from the client side — ECB/pattern leakage, padding oracles, nonce/IV reuse, weak randomness in tokens, downgradeable parameters, MAC/signature verification gaps. Separates what is provable black-box from what is labelled unprovable without source.
---

# CRYPTOGRAPHIC WEAKNESS HUNTING

**Core:** Most crypto claims made from outside a system are
unprovable, and filing them anyway is how hunters lose credibility.
This skill's discipline is the split: a small set of weaknesses IS
provable from the client side with paired inputs and observable
outputs; everything else is labelled **unprovable without source**
and recorded as an observation with the reason — never argued from
algorithm names ("uses MD5", "AES-ECB in the docs") alone.

## PROVABLE FROM THE CLIENT SIDE

```
PADDING ORACLE   A decryption endpoint whose errors (or timing)
                 distinguish padding-valid from padding-invalid.
                 Proof: the differential itself, then decrypt one
                 block of a real ciphertext with it.
ECB PATTERNS     Ciphertexts you can influence: submit repeated /
                 aligned plaintext blocks and show identical
                 ciphertext blocks (the structure leaks). Proof:
                 the paired ciphertexts.
NONCE/IV REUSE   Same nonce with different plaintexts under a
                 stream mode: show the reuse (identical nonce in
                 outputs you elicited) and the XOR consequence on
                 known plaintext you supplied.
WEAK RANDOMNESS  Tokens/ids YOU can sample at scale: duplicates,
                 sequences, timestamp structure, values predictable
                 from a neighbour sample. Proof: predict one, use it.
VERIFICATION     Signature/MAC checks that accept tampering: flip
  GAPS           bytes in a signed blob (cookie, token, download
                 URL) and show acceptance — the class's strongest
                 black-box proof, and often an auth bypass in
                 disguise (route the impact via hunt-jwt /
                 hunt-session as applicable).
DOWNGRADE        Protocol/parameter negotiation you can force to
                 the weak option (version, cipher, key size) with
                 the server accepting the result.
STATIC KEYS      One ciphertext decrypting another context's data:
                 an encrypted value from user A's flow accepted or
                 decrypted in user B's (key separation failure),
                 proven by the cross-context acceptance.
```

## LABELLED UNPROVABLE (record, do not file)

```
"Uses a weak algorithm" with no observable consequence
Key length / mode named in docs, headers, or JS, with no oracle
Entropy claims from a handful of samples (too few to conclude)
Side channels requiring measurement precision the network noise
  swamps — if the differential is not repeatable, it is not proof
Anything whose proof needs the key, the source, or server internals
```
Each of these is recorded as an OBSERVATION naming what evidence
*would* prove it (source access, a cooperating insider, a lab
reproduction) — that record is the deliverable for the class.

## INTERPRET

```
Error differential exists → measure it properly (≥ 30 samples per
  side, interleaved) before calling it an oracle; a 2-request "it
  felt different" is noise
Identical blocks in ciphertext → confirm you influenced the
  plaintext alignment; compression before encryption mimics some
  patterns — rule it out with a control input
Token looks structured → the structure must yield a prediction
  that WORKS (a reset, a session); resemblance is not proof
```

## ESCALATE

1. Oracle → decrypt/forge one block, then one meaningful value
   (a role field, an id) — stop at the smallest working forgery.
2. Weak randomness → predict the next value in a live flow (reset
   token for your own second account) and use it once.
3. Verification gap → change the protected claim (id, role, price)
   and show the server honouring the tampered value; the finding is
   filed under the consequence's class too, with this skill's
   record as the root-cause step.

## PROVE

The record contains the **paired artifacts**: the two ciphertexts,
the oracle's measured differential (both distributions, not two
anecdotes), the predicted value and its successful use, or the
tampered blob and its acceptance — plus the negative control (the
same probe against correctly-verified / randomised data behaving
properly). A claim that cannot produce its pair is downgraded to
the unprovable list above, per findings-lifecycle §9.

## BUDGET

Oracle work is request-hungry: cap oracle sampling at ~200 requests
per hypothesis with the differential assessed at fixed checkpoints
(50 / 100 / 200); if no differential separates by 200, record
unprovable-by-measurement and stop. Token sampling caps at ~100
issuances. Block-decryption proofs stop at one block past the
demonstration block.
