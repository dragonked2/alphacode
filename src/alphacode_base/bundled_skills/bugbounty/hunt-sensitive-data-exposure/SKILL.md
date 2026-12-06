---
name: hunt-sensitive-data-exposure
description: Sensitive data exposure — PII, tokens, and secrets returned in API responses, over-exposed fields, data in logs and caches, credentials in transit or in client storage. Must show the sensitive values (type + whose) reaching an actor who should not have them.
---

# SENSITIVE DATA EXPOSURE HUNTING

**Core:** Data whose sensitivity comes from *whose it is* and *who
received it*: another user's PII, session tokens, password hashes,
reset tokens, internal secrets — delivered in responses, rendered in
pages, written to logs, or cached for the wrong audience. Distinct
from `hunt-information-disclosure` (application internals): here the
disclosed thing is *user or credential data*.

## DETECT — where data over-flows

**Response over-exposure.** For every object endpoint, diff the
response against what the UI shows:
```
Fields the UI never displays: password hashes, reset/verify tokens,
  internal flags, other users' emails/phones, full payment data,
  MFA secrets, backup codes, API keys, session identifiers
List/search/export variants returning MORE fields than the detail
  view (the serializer differs per path — test each)
GraphQL: introspection off but field-level authz missing → query
  the sensitive fields directly (pairs with hunt-graphql)
Error responses embedding the object that failed (the record in the
  500), webhook payloads, email/push bodies quoting record fields
```
**Wrong-audience delivery.**
```
Another actor's data in your response (→ also IDOR: file under the
  access class with this skill's data inventory as impact)
Public/unauthenticated endpoints returning member data
Shared caches storing authenticated responses (pairs with
  hunt-cache-poisoning / web cache deception)
Logs and analytics: URLs with tokens in query strings logged to
  third parties, Referer leakage to external resources, session ids
  in URLs, client-side storage (localStorage tokens — note only,
  severity from reachability)
```
**In transit / at rest (observable parts only).**
```
Credentials or reset links over plain HTTP anywhere in the flow,
  mixed-content on authenticated pages, sensitive data in GET
  parameters (lands in logs, history, Referer)
Autocomplete/password fields on shared forms, tokens that survive
  logout or password change (pairs with hunt-account-recovery)
```

## INTERPRET

```
Your OWN data in your response → exposure only if the field itself
  is one the app should never return at all (hash, MFA secret)
Public-by-design data (display names, public profiles) → not a
  finding; the boundary is the program's own privacy model — read it
Masked values (last-4, partial email) → usually by design; test the
  unmasking paths (export, print, PDF, API v1) before claiming
Test/synthetic data in a production response → still exposure of
  the mechanism; severity from what real data the same path returns
```

## ESCALATE

1. From one over-exposed field, enumerate the serializer's other
   paths (list, export, v1, webhook, email) — the worst path sets
   the impact.
2. From a token in a response, test its *use*: does the reset token
   work, does the exposed session id authenticate? A usable token
   escalates the finding's class to the takeover it enables — file
   the chain, keep this skill's record as the source step.
3. From log/Referer leakage, name the third party who receives it;
   unreachable-log claims without a receiver are observations.

## PROVE

The record shows the **sensitive values' types and owners** (values
redacted in the report; type, field, and whose data it is are the
evidence), the requesting actor, and why that actor must not have
them (the app's own privacy boundary: the UI never shows it, another
actor owns it, the token is a credential). Negative control: the
same request as the data's owner, and one field/path that correctly
withholds — so the over-exposure is located, not asserted globally.
Bulk extraction is never the proof: the smallest sample that
establishes the class (two records, two owners) is.

## BUDGET

Per object type: the detail view, list view, and export view, each
as ≤ 3 actors (owner, other actor, anonymous) — ≤ ~9 requests, plus
one re-read per escalation path. Field-diffing is done on responses
already captured wherever possible; do not re-fetch to diff. Stop
when the over-exposure is proven on the worst path found.
