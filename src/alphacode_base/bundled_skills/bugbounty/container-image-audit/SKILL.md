---
name: container-image-audit
description: Container image audit — digest-pinned vuln/SBOM/secret/misconfig scans with running-image reachability.
---

# CONTAINER IMAGE AUDIT

**Core:** Scan the exact digest that runs, then prove reachability in
the running image. A CVE in a layer that never executes is inventory,
not a finding.

## WORKFLOW
1. **Pin the digest.** Tags move; findings attach to digests. Record
   registry, repository, digest, and where it was observed running.
2. **Static scans by category:** known vulnerabilities in OS and app
   packages, SBOM generation for the dependency truth, secret patterns
   in layers and history, misconfiguration (root user, writable paths,
   exposed ports, healthcheck absence).
3. **Reachability confirmation.** Is the vulnerable package invoked by
   the entrypoint or reachable from the exposed surface? Check the
   running image, not just the layer list.
4. **Escape surface (lab only).** Privileged mode, host mounts, docker
   socket exposure, capability grants — assess configuration; escape
   proof belongs in a lab the operator owns, never a shared host.
5. **Supply chain:** unsigned/unverified images accepted by the deploy
   path, mutable tags in production manifests, registry write access.

## PROOF STANDARD
Digest + category + reachability evidence per claim. Scanner output
alone is a lead; the differential is what the running workload exposes.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
