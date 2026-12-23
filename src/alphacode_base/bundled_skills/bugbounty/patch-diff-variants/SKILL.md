---
name: patch-diff-variants
description: Patch-diff and variant hunting — incomplete fixes, sibling code paths, source-to-sink taint.
---

# PATCH-DIFF AND VARIANT HUNTING

**Core:** A fix commit is a map to the bug class and, often, to the
sibling path the fix missed.

## WORKFLOW
1. **Find the fix.** Security advisories, changelog entries, and commits
   touching validation/authorization/encoding code.
2. **Characterize the root cause**, not the diff: what invariant was
   violated, where is it enforced now, and what inputs reach it?
3. **Incomplete-fix check.** Does the patch cover every entry point,
   encoding, and actor the original bug had? Bypass pairs (blocked
   shape vs accepted equivalent) are the proof artifact.
4. **Variant hunt.** Search the codebase for the same pattern the fix
   removed: same sink, same helper misuse, same missing check in
   sibling features. Each variant is its own lead with its own proof.
5. **Source-to-sink taint.** For code audit: trace attacker-controlled
   sources to dangerous sinks (eval, exec, query, template, path,
   deserialization) and record where sanitization actually happens —
   a sanitizer on a different path is not a control.
6. **Reachability and dedup.** Confirm the variant is reachable in the
   deployed configuration and is not the already-reported issue wearing
   a new path.

## PROOF STANDARD
Variant claims need the same differential as the original class.
"Same pattern exists" without reachability is a lead.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
