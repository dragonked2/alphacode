---
name: hunt-account-recovery
description: Account recovery lifecycle hunting — password reset tokens, email/phone change re-auth, backup codes, recovery-vs-MFA ordering, support/helpdesk identity proofing, account linking collisions. The recovery path is the real authentication system. Pairs with hunt-auth-bypass, hunt-otp, hunt-passkeys, hunt-mfa.
---

# ACCOUNT RECOVERY — Advanced Guide

**Core:** Attackers don't break login; they walk around it through recovery. Model recovery as a state machine — *request → proof of identity → credential rotation → session issuance* — and attack every transition: a recovery flow that ends with weaker proof than login, rotates only some credentials, or leaves old sessions/tokens alive is an account-takeover machine.

## 1. RESET TOKEN ATTACKS

- **Entropy & lifetime:** collect reset links for your own accounts. Token <128 bits, sequential, timestamp-derived, or valid >1h widens guessing/exposure. Tokens must die on: first use, password change, email change, a newer reset request, and login with the old password (know which of these the target actually does — test each).
- **Host-header / origin poisoning:** request a reset with `Host: attacker.com`, `X-Forwarded-Host`, absolute-URL forms. If the emailed link is built from the request host, anyone can harvest a live token by asking for a reset *of the victim's email* with a poisoned host. (Classic, still paid in 2025-26.) Also test the `Origin`/`Referer`-derived variants and tenant/subdomain reflections.
- **Token leakage:** reset token in URLs leaks via Referer to third-party resources on the reset page, analytics beacons, and browser history sync. Check the reset landing page for external subresources.
- **Parameter pollution / type confusion:** duplicate `token` params (first vs last wins, limiter vs verifier disagree), `token[]`, null/empty token matching an unset DB field (accounts that never requested a reset have `reset_token = NULL` — `token=` empty must never match).
- **No binding:** token issued for account A submitted against account B's reset endpoint/body `userId` — the token must be bound to the account server-side, not paired with a client-supplied identity.
- **Response oracle:** reset-request responses that differ for existing vs non-existing emails (and timing differences) = account enumeration; only reportable chained with the guessing/poisoning above or a program that pays for enumeration with PII.

## 2. EMAIL / PHONE CHANGE — THE QUIET TAKEOVER

- Changing the account email is a credential change: it must require the *current* password or MFA. If it needs only a live session, any session theft (or CSRF, or a borrowed device) becomes permanent ATO.
- **Verification asymmetry:** new email verified but old email never notified = silent takeover. Old email notified but change takes effect before the old owner can react (no revert link / revert window) is nearly as bad.
- **Collision & normalization:** change your email to `Victim@target.com` vs `victim@target.com`, plus-addressing, dot variants, Unicode/confusable forms, trailing spaces — if the system treats two spellings as the same mailbox for *recovery* but different accounts for *uniqueness*, register/recover across the seam.
- **Pending-change hijack:** start an email change on your account, then request password reset — does the reset go to the *pending* (unverified) address? If yes, whoever controls a pending change receives recovery.
- Phone change mirrors all of the above, plus SIM-swap assumptions: SMS proof to the *new* number proves nothing about the account owner.

## 3. BACKUP / RECOVERY CODES

- Codes must be single-use, hashed at rest, throttled like passwords, and regenerated codes must invalidate the old set. Test: reuse a spent code, use a code from account A on account B, brute-force a short code space against the verify endpoint's rate limit.
- Viewing/regenerating codes is a credential change — requires re-auth (see §2 rule). Codes displayed after a *recovery* login without MFA defeat the MFA they back up.
- "Downloaded once" code files and screenshot flows often re-display on refresh — a stored-XSS or session-theft chain multiplier, note it in the chain section of the report.

## 4. RECOVERY-vs-MFA ORDERING

- The fatal pattern: recovery proof (email link) is *weaker* than MFA, but completing recovery clears the MFA requirement. Map the matrix explicitly:
  - password reset → session with MFA still required? (must be yes)
  - password reset → can immediately disable MFA / register passkey / change email? (must be no without step-up)
  - MFA reset flow → requires password + email proof, or email alone? (email alone = MFA is decorative)
  - support-initiated MFA reset → what proof? (see §5)
- Session issuance on recovery: recovery should mint a *restricted* session (change password, confirm contact points) not a full session. Test API calls with the recovery session before completing the password change.

## 5. SUPPORT / HELPDESK IDENTITY PROOFING

- Social-engineering the desk is in scope only where the program allows it; the *technical* seam is testable without impersonation: what does the desk ask for (email, last-4, a transaction id, a code sent to the account email)? If the "proof" is information visible inside the account or in public breaches, the desk is a recovery oracle.
- In-product "contact support" forms authenticated weakly (name+email only) that can request MFA reset/email change are a finding: demonstrate with your own two accounts, requesting a change on B while proving only public facts about B.
- Ticket-system account linking: support portals that auto-link tickets to accounts by sender email inherit every email-spoofing/normalization bug in §2.

## 6. ACCOUNT LINKING & SSO RECOVERY SEAMS

- Linking a social/SSO identity to an existing password account by *matching email alone* (pre-hijacking): register the victim's email at the IdP first, wait for the victim to sign up with a password, then SSO-login into their account. Test both orders.
- Linking must require an authenticated session + re-auth, never just an email confirmation link — a link forwarded/clicked in the wrong browser must not bind attacker's IdP to victim's account.
- Unlinking the *last* login method, or unlinking the original email identity after SSO link, must not strand or transfer the account.
- Merged/duplicate accounts (same email at two tenants/brands): recovery on brand A rotating credentials on brand B is cross-tenant ATO — test when the program spans properties.

## 7. POST-RECOVERY HYGIENE (what must die)

After any successful recovery, verify each of these is revoked; survivors are findings:
existing web sessions · mobile refresh tokens · API keys / personal access tokens · passkeys (per program model — at minimum, their survival must be a *decision*, not an accident) · remembered-device cookies · active SSO sessions at the IdP-linked app · pending email-change requests · webhook secrets (no — these surviving is normal; sessions and login credentials are the test).

## 8. SECURITY QUESTIONS / KNOWLEDGE-BASED RECOVERY

Some flows still gate recovery on "something you know": a security
question, a memorable word, the last transaction, a code from a
letter. Treat the answer as a password with a tiny keyspace and test
it like one:

- **Entropy of the answer space:** most questions have a handful of
  plausible answers (mother's maiden name, first pet, city of
  birth). The finding is not "the question is guessable in theory" —
  it is the *combination* of a small answer space with any of the
  failures below.
- **Attempt budget:** is the answer verify endpoint throttled like a
  password (lockout, backoff, CAPTCHA after N failures)? An
  unthrottled answer check against a ~100-answer space is a
  brute-forceable credential. Measure the budget with your own
  account: N wrong answers, record what changes.
- **Oracle behaviour:** does the flow reveal *which* factor failed
  (question right, answer wrong vs no such account), or grade
  answers partially ("close")? Each distinction shrinks the search.
- **Answer provenance:** answers harvested from the account itself —
  the profile shows the pet's name, the public post names the
  school — make the question a lookup, not a secret. Demonstrate
  with your own two accounts: recover B using only facts visible
  from A's view of B (or B's public surface).
- **Case/format sensitivity as a tell:** an answer check that is
  case-insensitive, whitespace-trimmed and punctuation-tolerant has
  a smaller effective space than the same check done strictly; note
  which one the target implements, from behaviour on your own
  account.
- **What a correct answer buys:** if the answer alone rotates the
  password or clears MFA, the question *is* the authentication —
  frame it at that severity. If it only opens a support ticket,
  say so and downgrade.
- **Recovery-question reset:** can the question/answer itself be
  changed with only a live session (no password/MFA)? Then session
  theft converts to permanent takeover via §2's rule — test it as
  an email-change equivalent.

Proof discipline: brute-force claims are demonstrated against your
own account's answer with a bounded attempt count and the measured
budget, never by actually recovering a stranger's account. The
report states the answer space estimate, the measured attempt
budget, and what a correct answer buys — those three numbers are
the finding.

## 9. THE SECURITY-QUESTION RESET — RUN IT AS A WORKFLOW

§8 is the analysis; this is the procedure. Run it end to end
against accounts you own (your second test account is the target)
or a lab target whose scope says so — on a third-party program the
deliverable is §8's three numbers measured on your *own* account,
not a stranger's completed reset.

1. **Identify the exact gate.** Start the reset for the target
   account and record the precise question asked, the answer format
   the form implies (free text, date picker, dropdown), and whether
   the question itself is revealed before any proof — a flow that
   shows the question to anyone who types an email has already
   given away half the credential.
2. **Enumerate the public data surfaces.** Before guessing
   anything, list where this person's facts legitimately live:
   the app's own public profile and public API views of the user
   (reviews, posts, leaderboards under the account), social
   profiles under the same handle, photo captions and comments,
   public records for the question types that have them. Each
   surface is either mined or recorded as checked-and-empty.
3. **Build the candidate list, sourced.** Per question type,
   candidates come from step 2's surfaces first (the pet named in
   a post, the hometown in a profile, the favourite visible in a
   review) — every candidate carries its source. Only when the
   public surfaces are empty do generic high-frequency answers
   (top pet names, top cities) enter the list, and they enter
   labelled as generic, because their success proves a different
   (weaker) claim than a sourced answer does.
4. **Order and spend the budget.** §8 measured the attempt budget;
   spend it strongest-provenance first, one candidate per attempt,
   and stop at budget − 1 — the last attempt is never spent, so a
   wrong measurement of the budget cannot lock the account as your
   final act. Record every attempt and its response; a response
   that changes shape mid-list (oracle behaviour from §8) reorders
   the remaining candidates.
5. **Proof is the completed reset.** A correct answer is proven
   only by finishing the flow: password rotated, login with the
   new password succeeds, and the post-recovery survivors from §7
   are checked. "The form accepted an answer" without the login
   is a candidate, not a recovery.
6. **Record the dead ends.** Budget exhausted with sourced
   candidates unspent, question not enumerable, or no public
   surface yielding candidates — each closes the class with its
   reason named, so the report distinguishes "the gate held
   against a sourced attack" from "nobody tried the gate".

## REPORTING CHECKLIST
- Draw the state machine in the report: which transition you attacked, what proof you supplied, what a legitimate owner would have supplied.
- Two owned accounts for every cross-account claim; redact tokens after demonstrating validity (show prefix + server acceptance, rotate immediately).
- Distinguish "recovery is weaker than login" (design flaw, needs impact) from "recovery step skipped entirely" (ATO, Critical).
- State what did *not* get revoked — post-recovery survivors are often the highest-impact part of the report.
