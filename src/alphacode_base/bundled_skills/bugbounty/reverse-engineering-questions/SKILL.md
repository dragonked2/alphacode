---
name: reverse-engineering-questions
description: Reverse-engineering question library — narrow-question feature tracing, protocol recovery, patch diffing.
---

# REVERSE-ENGINEERING QUESTION LIBRARY

**Core:** Reverse engineering goes wrong as open-ended reading. It goes
right as a queue of narrow questions, each answered by the cheapest
evidence that settles it.

## QUESTION SHAPES
- **Feature trace:** where is this decision made, and what inputs reach
  it? Follow one value from entry to check.
- **Trust boundary:** which parts of this binary/protocol assume the
  peer is honest? List every unchecked length, type, and identity.
- **Protocol recovery:** message grammar, state machine, and which
  states a peer can reach out of order.
- **Serialization review:** what formats are parsed, with what
  dangerous types enabled, from which sources?
- **Patch diff:** what did the fix change, and what sibling path kept
  the old behavior? (See patch-diff-variants.)
- **Hardening audit:** mitigations present/absent, dangerous functions
  reachable from input, IPC surface and its privilege.
- **Version truth:** embedded component versions vs known issues —
  feed cve-fingerprint-workflow, never report banner arithmetic.

## DISCIPLINE
One question at a time; record the evidence that answered it; park
rabbit holes in the ledger with the question they would answer.
Dynamic instrumentation only on binaries and devices the operator
owns or the grant names. Anti-cheat/DRM circumvention and license
bypass are out of scope.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
