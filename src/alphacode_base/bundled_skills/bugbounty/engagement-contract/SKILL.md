---
name: engagement-contract
description: Engagement contract — risk tiers, lockout pre-flight, evidence contract, artifact tagging, cleanup ledger.
---

# ENGAGEMENT CONTRACT

**Core:** Classify every action before it fires. The contract is what
lets a hunt run autonomously inside scope without surprising the
operator or the target.

## RISK TIERS (classify before acting)
- **BENIGN** — read-only observation inside scope. Fire freely.
- **LOCKOUT-RISKY** — authentication attempts, OTP/MFA probing, anything
  that can lock accounts or trip anti-automation. Requires the lockout
  pre-flight below.
- **STATE-CHANGING** — writes, uploads, transfers, configuration or ACL
  changes. Allowed inside the grant; every change enters the cleanup
  ledger with its revert.
- **DESTRUCTIVE** — deletion, DoS-shaped load, anything whose damage
  cannot be undone. Out of bounds unless the grant names it explicitly.

## LOCKOUT PRE-FLIGHT
Before credential or OTP work: learn the lockout threshold and window
from program rules or a sacrificial test account, cap attempts at
threshold-minus-two per account per window, pace across accounts, and
stop on the first lockout signal. A locked real user is harm, not proof.

## EVIDENCE CONTRACT
Every claim carries: the exact request/action, the raw response excerpt,
the confirming differential (what the control did), timestamps, and the
identity/actor used. If one element is missing, it is a lead.

## ARTIFACT TAGGING
Tag everything the hunt produces or consumes — accounts, tokens, files,
objects, callbacks — with what it is and its reach (portable across
hosts, realm-wide, host-local). Chaining is artifact matching: a finding
whose output artifact feeds another class's input is a chain candidate,
and the strategy engine should see it that way.

## CLEANUP LEDGER
State-changing actions are recorded with their revert step at creation
time, not reconstructed at the end. Session close verifies each revert
or names what remains and why. Leaving test data, accounts, or config
behind is a defect in the hunt, however good the findings were.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
