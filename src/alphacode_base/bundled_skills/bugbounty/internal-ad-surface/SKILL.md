---
name: internal-ad-surface
description: Internal / Active Directory surface — authorized internal scope only: recon, Kerberos, ADCS, ACL/delegation paths.
---

# INTERNAL / ACTIVE DIRECTORY SURFACE

**Core:** Internal testing runs only under an explicit internal grant.
The engagement contract applies double here: lockout policy, risk tiers,
and cleanup are agreed before the first packet.

## RECON (read-only first)
Domain controllers, trusts, password/lockout policy, signing and
channel-binding posture, exposed services. Unauthenticated surface is
mapped before any credential is used.

## CREDENTIAL SURFACE
Kerberos roasting exposure (service accounts with weak encryption or
passwords), AS-REP exposure, share/SYSVOL secrets, credential reuse
across tiers. Spraying only under the lockout pre-flight, capped at
threshold-minus-two, and never against real users without the grant
naming it.

## PRIVILEGE PATHS (assess, prove minimally)
- ACL edges: who can write whose objects, reset whose password, or
  grant themselves rights — graph the path, prove one edge.
- Delegation: unconstrained/constrained/RBCD configurations that let a
  service impersonate beyond its job.
- ADCS: certificate templates and enrollment rights that let a low
  principal obtain a certificate as a higher one (ESC-family checks).
- Coercion/relay preconditions: signing/channel-binding gaps are the
  finding; relay execution is state-changing and grant-gated.

## BOUNDARIES
No persistence, no ticket forgery for keeps, no credential dumping from
production hosts, no lateral movement beyond the grant. Capability
proof is the smallest demonstration that the path works, followed by
cleanup-ledger reverts.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
