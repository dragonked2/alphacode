---
name: cloud-k8s-surface
description: Cloud, Kubernetes and serverless surface — IAM misconfiguration, exposed control planes, metadata and storage.
---

# CLOUD / KUBERNETES / SERVERLESS SURFACE

**Core:** Cloud findings are authorization findings with bigger blast
radius. Prove the boundary crossed, with the smallest read that proves
it, and stop.

## CHECKS
- **Identity scope:** what can the application's own identity do beyond
  its job? Over-broad roles turn any SSRF or upload into account risk.
- **Metadata reachability:** cloud metadata from app context (see
  hunt-ssrf) — IMDSv1 vs token-required posture is the difference
  between a lead and a chain.
- **Storage exposure:** public listing/read/write on buckets and blobs,
  presigned-URL scope and lifetime abuse, takeover of dangling storage
  names.
- **Kubernetes exposure:** dashboards, kubelet, API server, etcd, and
  RBAC grants reachable without the rights they assume. Enumeration of
  what is exposed is the finding; do not operate the cluster.
- **Serverless:** function URLs without auth, event-source injection
  (attacker-controlled events reaching privileged handlers), secrets in
  environment/configuration readable beyond need.
- **IaC/state artifacts:** terraform state, helm values, and CI config
  exposed as files — they map the estate and often carry secrets.
- **Container registries:** public image pull/push, unsigned images
  accepted by deploy paths.

## PROOF STANDARD
One bounded read or one refused-vs-allowed differential per claim.
Never enumerate other tenants, never use discovered credentials beyond
proving they work, and hand credential material to the operator through
the redacted channel.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
