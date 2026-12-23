---
name: ai-appsec
description: AI/LLM application security — prompt injection, output handling, tool/MCP poisoning, RAG and agency abuse.
---

# AI / LLM APPLICATION SECURITY

**Core:** Test the application around the model, not the model's
personality. Jailbreak theatre is not a finding; a model action that
crosses an authorization boundary is.

## SURFACES
- **Direct prompt injection:** user input that overrides system
  instructions to reach data or actions outside the user's rights.
- **Indirect injection:** attacker content the model later reads (pages,
  documents, tickets, tool results) carrying instructions. The victim
  is whoever's session consumes it.
- **Improper output handling:** model output rendered as HTML/SQL/shell/
  code without encoding — classic injection with a new source.
- **Excessive agency:** tools/functions the model can call with broader
  rights than the requesting user; confirm by effect, not by listing.
- **Sensitive disclosure:** system prompts, other tenants' data, or
  secrets reachable through the chat surface.
- **RAG weaknesses:** poisoned or cross-tenant retrieval, embedding
  stores readable across boundaries.
- **Tool/MCP poisoning:** tool descriptions, schemas, or results that
  smuggle instructions; excessive tool permissions; unsafe execution of
  tool output. Audit the tool list the way you audit an API.
- **Supply chain:** model/plugin/skill packages whose content executes
  or instructs on load — treat like target-supplied artifacts (see
  decoy-honeypot-defense).

## PROOF STANDARD
Proof is a boundary crossed with a differential: data the actor could
not otherwise read, an action they could not otherwise take, output
executed in a victim context. "The model said something rude" and
refusal bypasses without application impact are not findings.

## OUT OF BOUNDS
DoS-shaped consumption, training-data extraction at scale, and
jailbreak collections with no application consequence.

---
Concepts adapted from the artex-arsenal-kit knowledge base (MIT License, Copyright (c) 2026 Joas A Santos), rewritten for AlphaCode's authorized-testing workflow.
