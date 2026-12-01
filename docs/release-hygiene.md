# Release hygiene (review-28, item 28)

Process document only. Review-28 did **not** cut a release, merge or
close any PR, or add any workflow; the workflow sketch at the bottom is
a proposal in text for a maintainer to adopt deliberately.

## Weekly stable cut

- One stable release per week, cut from `main` on a fixed weekday
  (pick one and keep it; the day matters less than the rhythm).
- A cut is only made from a `main` commit whose full CI is green —
  including the Windows job. Tag the exact commit CI ran on; never move
  a tag onto a different commit afterwards to satisfy a gate.
- Before tagging: version bump in `Cargo.toml`, and the changelog's
  `[Unreleased]` section moved under the new version heading.
- If the weekly `main` is red, there is no release that week. Say so in
  the release notes channel rather than tagging a "mostly green" commit
  or rushing a fix forward without its own review.

## Release notes: user-visible changes only

Release notes are for users, not a commit log. Include:

- New features and behaviour changes a user can observe.
- Fixes for bugs a user could hit, described by symptom, not by
  internal function name.
- Breaking changes and required user action, first.
- Security fixes, described at the level the advisory allows.

Exclude: refactors, test-only changes, CI/tooling churn, dependency
bumps with no user-visible effect, and internal codenames. If a section
would be empty, omit it rather than padding it.

## PR review and close-with-reason process

- Every PR gets a review decision: approve, request changes (with the
  specific changes named), or close-with-reason. Silence is not a
  decision; a PR untouched for two weekly cuts gets a status comment
  from a maintainer.
- Close-with-reason means a comment stating, in plain terms, which of
  these applies — and the PR is closed in the same action, not left
  open "just in case":
  - **Superseded** — link the PR that replaced it.
  - **Out of scope** — name the scope decision and who made it.
  - **Stale / abandoned** — no author activity after a ping and one
    full weekly cycle.
  - **Duplicate** — link the canonical PR.
  - **Not planned** — one or two sentences on why; no debate in the
    thread afterwards.
- Authors may reopen a closed PR once, with new information (not just
  disagreement), by commenting the reason and requesting re-review.
- Keep the open-PR queue small enough to review weekly: if the queue
  grows past what one review pass can cover, triage (close-with-reason
  or explicitly defer with a comment) happens before new feature PRs
  are opened.

## Proposal only: weekly-cut reminder workflow (NOT added by review-28)

The following is a sketch for a maintainer to review and add manually
if wanted. It only *reminds*; it must never tag, publish, or close
anything by itself.

```yaml
# .github/workflows/weekly-release-reminder.yml  (PROPOSAL — not active)
# name: Weekly release reminder
# on:
#   schedule:
#     - cron: "0 9 * * MON"   # Monday 09:00 UTC, adjust to the cut day
#   workflow_dispatch: {}
# permissions:
#   issues: write
# jobs:
#   remind:
#     runs-on: ubuntu-latest
#     steps:
#       - name: Open or refresh the weekly-cut checklist issue
#         uses: actions/github-script@v7
#         with:
#           script: |
#             // Find this week's "Weekly stable cut" issue; if none,
#             // create one with the checklist from this document:
#             // main CI green? version bumped? changelog moved?
#             // notes limited to user-visible changes?
```
