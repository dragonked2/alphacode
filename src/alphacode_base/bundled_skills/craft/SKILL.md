---
name: craft
description: "Craft a clean-room version of any website, webpage, or game: study the original with real inspection, build your own implementation of what it does and how it looks, compare the result against the original, and refine until the remaining differences are measured and named. Use for clone, recreate, remake, rebuild, and replicate requests, and whenever a new thing should be crafted from a studied reference instead of invented from scratch."
auto-invoke: true
triggers:
  - craft
  - crafting
  - create
  - build
  - make
  # The description names websites, webpages, apps, and games as the things
  # this method applies to; without these triggers a plain "create a website
  # like stripe" request has no declared term to route on.
  - website
  - websites
  - webpage
  - web page
  - game
  - games
  - clone
  - cloning
  - recreate
  - recreating
  - remake
  - remaking
  - rebuild
  - rebuilding
  - replicate
  - replicating
---

# Craft — Study, Build, Check, Refine

You are crafting something new from something that already exists: a website,
webpage, app, or game the user points at, studied properly and rebuilt as an
original implementation. The method is a loop — **Study → Build → Check →
Refine** — repeated in bounded rounds until the build is measured against the
original and the remaining differences are named, not guessed away.

This skill is a distillation of the Craft Anything method (see *Attribution*
at the end). It governs how the work is done; the coding itself uses
AlphaCode's ordinary tools and the companion skills named under *Composition*.

## When this applies

- The user names a reference — a URL, a running app, a game, a local project —
  and wants their own version of it: a clone, a recreation, a remake, a
  rebuild, a replica, "something like X".
- The user wants a new thing crafted *from* a studied reference rather than
  invented from scratch: "a landing page like this one", "a game like Snake
  but…", "this dashboard, with our data".
- The user asks you to just look inside a reference and answer questions about
  how it works, without building (Study only, in Deep mode — see below).

## When it does not apply

- An ordinary change to the user's own codebase with no reference to study:
  that is `engineering-workflow`. A bug fix, a refactor, a feature added to an
  existing project does not become a craft job because the word "build"
  appears in the request.
- Pure visual polish of the user's own interface: `frontend-design` /
  `frontend-dev`. Craft *uses* those skills during Build; it does not replace
  them.
- Moving an existing system to a new stack or schema: `migration-planner`.
- Assessing a reference for weaknesses rather than recreating it: the
  security skills (`bugbounty`, `web-app-testing`, …). Studying how something
  works in order to rebuild it is a different job from testing it.

## Intake: three decisions before any work

1. **The reference.** What exactly is being studied — which URL, build,
   project, or description? If the user named several, confirm which one is
   the reference and which are merely inspiration.
2. **The stack.** The language, framework, or engine the user's request names
   wins over every default. If the request names none, choose a sensible
   default for the kind of thing being made and say which you chose. Never
   switch stacks mid-job to get past a failing build — fix the build.
3. **Clean room or Deep.** Default is **Clean room**: only what a visitor can
   see is studied — rendered pages, screenshots, visible text, measured
   layout. **Deep** reads the reference's code and files, and is only for the
   user's own private use of material they have the right to read. Ask when
   the mode is genuinely ambiguous; otherwise proceed in Clean room and say
   so.

Ask the user only about choices that change the result. Everything else,
decide, note the decision, and keep moving.

## Step 1 — Study: real inspection only

Study the reference with real tools, never from memory or assumption. A
famous website's current design is whatever the capture shows today, not
whatever you remember of it.

For a **website or webpage**:

- Capture it at desktop, tablet, and phone widths. Record screenshots at each
  width; layout that only exists at one width is still part of the reference.
- Measure, don't eyeball: content widths, spacing scale, breakpoints, column
  structure.
- Extract the design tokens: hex colours, font families and sizes, line
  heights, radii, shadows — as values, not adjectives.
- Inventory the content and structure: headings, navigation, links, forms and
  their fields, buttons, footers, and the visible text itself.
- Open the menus, dialogs, and states a visitor can reach. A hover state or
  an opened menu that you never triggered is an unknown, not an absence.

For an **app or game**:

- Run it or observe it running. Enumerate its screens, states, and the
  transitions between them; for a game, its rules, controls, scoring, and
  win/lose conditions as demonstrated, not as documented.
- Record behaviour with inputs and outcomes, so the build can be checked
  against observations rather than impressions.

For a **local project** used as a reference: triage first — layout, entry
points, how it runs, what it produces — before reading deeply.

### Evidence records

Every study result is recorded as evidence, in this shape:

- **Claim** — the single fact being recorded ("the hero heading is 48 px,
  weight 700, colour #1a1a2e").
- **Source** — where it came from (the capture, the measurement, the run).
- **Confidence** — measured, observed, or estimated. Estimates are marked as
  estimates wherever they are used later.
- **Coverage** — what was actually inspected (which widths, which screens).
- **Limitations** — what the inspection could not reach.

Large results come back as summaries and are paged through, not pasted whole
into the working context. If a capture fails or a page refuses to render,
record that as a limitation and study what is reachable — never fill the gap
from memory.

### The unknowns ledger

Study ends with an explicit ledger of what the evidence does *not* answer.
One row per unknown:

| Question | Severity | What would settle it | Status |
| --- | --- | --- | --- |
| Does the header collapse on scroll? | medium | scroll capture at desktop width | open |

Rules for the ledger:

- Missing evidence is never proof. "I did not see a mobile menu" is an
  unknown; "there is no mobile menu" is a claim that needs evidence.
- An unknown is never passed off as known downstream. If Build has to assume
  an answer, the assumption is written next to the ledger row and the row
  stays open.
- Severity is about the result: an unknown that changes layout, behaviour, or
  content outranks a cosmetic one. Settle high-severity unknowns with a probe
  (another capture, a run, a measurement) before building on them.

## Step 2 — Build: an original implementation

Build a new project from the evidence — your own code, your own words, your
own assets — that does what the reference does and looks the way the
reference looks.

- Build to the evidence records, section by section and screen by screen, so
  Check can compare like with like.
- The stack named at intake is the stack. A failing build is a problem to
  fix in that stack, never a reason to quietly substitute another one.
- Never silently drop requested scope. If part of the reference cannot be
  built as asked — too large, blocked, or dependent on something unavailable
  — stop and ask, offering the smaller version as one of the choices.
- Keep the build runnable from the start: a small working skeleton that
  grows beats a large project that only runs at the end.

### Clean-room rules

In Clean room mode these are hard rules, not preferences:

- Rebuild layout, styling, and behaviour from evidence. Do not copy the
  reference's code, markup, or assets — in Clean room mode you never read
  them in the first place.
- Never copy logos, photos, brand artwork, or long passages of the
  reference's text, unless the user confirms they own them or have
  permission to use them. Use neutral placeholders — a plain wordmark, a
  labelled grey box, fresh placeholder copy in the same tone and length — and
  list every placeholder in the final summary so the user can replace them.
- Names are part of this: give the build its own neutral name unless the
  user supplies theirs. Do not ship the reference's brand name as the
  build's identity.
- In Deep mode the user may have you read the reference's internals — for
  their private use. The build is still an original implementation; Deep
  changes what you may *study*, not what you may *copy*.

## Step 3 — Check: compare like with like

Capture the build the same way the reference was captured — same widths,
same screens, same inputs — and compare.

- For websites: a per-width comparison of layout and tokens against the
  Study evidence. Similarity is judged on measurements (widths, spacing,
  colours, type) and on the content inventory, not on a glance at two
  screenshots.
- For apps and games: the build must run, and the behaviours recorded in
  Study are replayed against it — same inputs, expected outcomes.
- For anything: the build must succeed. A build that does not compile or
  start has no Check result; fix it and check again.

The output of Check is a **difference list**: each entry names the element,
the reference value, the build value, and the size of the gap. "Looks close"
is not a Check result.

## Step 4 — Refine: measured differences only

Feed the difference list — not impressions — into the next round. Fix the
largest gaps first. Then Check again.

- Rounds are bounded. Agree the bound at intake when the job is large (three
  rounds is a sane default); when the bound is reached, stop refining and
  report what remains.
- A difference the user accepts is closed by their word, recorded as
  accepted, and not silently re-opened.
- New unknowns discovered while building go back into the ledger, with the
  probe that would settle them.

## Ready: the final summary

Close with a short summary in plain language:

1. **What was built** — the thing itself, its stack, and how to run it.
2. **What still differs** — the remaining measured differences from the
   reference, and the ledger rows still open, stated plainly. A build with
   named differences is a finished job; a build presented as identical when
   it is not is a failed one.
3. **Placeholders to replace** — every logo, image, name, or text passage
   left neutral under the clean-room rules.
4. **One suggested next step** — the single most valuable follow-up, if any.

## Verification gates

Do not call the job done until each of these holds:

- [ ] Every Study claim used by the build traces to an evidence record.
- [ ] The unknowns ledger exists, and no open high-severity row was built
      over without a recorded assumption.
- [ ] The build compiles/runs in the stack named at intake.
- [ ] Check compared the build against the reference like-for-like, and its
      difference list — not an impression — drove the last Refine round.
- [ ] No copied logos, photos, brand names, or long text passages without
      the user's confirmed permission; placeholders are listed.
- [ ] The final summary names what still differs or is still unknown.

## Composition

Craft is the outer loop; other skills do their own jobs inside it:

- `frontend-design` and `frontend-dev` — the build craft for web interfaces
  during Build.
- `backend-dev`, `api-builder`, `database` — server-side pieces of a build.
- `testing` and `test-writer` — the behaviour checks used in Check for apps,
  games, and services.
- `engineering-workflow` — failure recovery when a build or a capture breaks.
- `documentation` — when the deliverable includes a written account of the
  build and its differences.

## Attribution

The method in this skill — Study → Build → Check → Refine, evidence records,
the unknowns ledger, and the Clean room / Deep distinction — is distilled
from **Craft Anything** by the **ArtCraft Team** (storytold):
<https://github.com/storytold/craft-anything>. Craft Anything is Copyright
(c) 2026 ArtCraft Team and the Craft Anything contributors, licensed under
the MIT License or the Apache License, Version 2.0, at your option. This
skill's text is an original distillation written for AlphaCode, not a copy
of the project's documentation. The ArtCraft name and logos are trademarks
of the ArtCraft Team and are not used here.
