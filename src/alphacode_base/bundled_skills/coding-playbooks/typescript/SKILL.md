---
name: coding-typescript
description: "TypeScript/JavaScript decision playbook: type-system escape hatches, async and event-loop traps, module resolution, runtime validation boundaries, and tsc/lint/test gates. Load via coding-playbooks when editing .ts/.tsx files."
---

# TypeScript Playbook

TypeScript's value is the compile-time contract; every `any`, `as`, and
`@ts-ignore` spends it. This playbook is about keeping the contract
honest, surviving the async/event-loop model, and knowing where types
stop and runtime validation must start. Generic method:
`coding-debugging`, `coding-testing`, `coding-api-contracts`.

## Mental model & invariants

- Types are erased. At runtime there is only JavaScript: no interfaces,
  no enums-as-types, no private fields (except `#`). Anything crossing a
  process boundary (HTTP, JSON, env, storage, IPC) is `unknown` until
  validated, whatever the type annotation claims.
- Structural typing: compatibility is shape, not declaration. Two
  unrelated types with the same shape are interchangeable — great for
  flexibility, dangerous for IDs and units. Brand types
  (`type UserId = string & { __brand: "UserId" }`) where swapping hurts.
- `null` and `undefined` are different values with different idioms;
  `strictNullChecks` is non-negotiable. Code that "works" without it is
  untyped code with extra syntax.
- The event loop is single-threaded and cooperative: one synchronous
  long task blocks timers, I/O callbacks, and rendering. CPU work must
  be chunked, workered, or moved server-side; `await` does not parallelize.
- Promises are eager and un-cancellable by default. Creating a promise
  starts the work; ignoring it does not stop it, and an unhandled
  rejection is a crash-in-waiting (Node) or silent loss (browser).
- Module resolution is configuration, not language: `module`,
  `moduleResolution`, `paths`, package `exports`, ESM vs CJS interop.
  "Cannot find module" is usually a config disagreement between tsc,
  the bundler, and the runtime — all three must agree.
- `this` is dynamic. Methods passed as callbacks lose their receiver;
  arrow-function properties and explicit binding are the fixes, and the
  bug presents as `undefined` property access far from the cause.

## Codebase recon checklist

- [ ] `tsconfig.json`: `strict` (and which sub-flags are off), `target`,
      `module`/`moduleResolution`, `paths`, `skipLibCheck`, project
      references. A non-strict config changes every judgment below.
- [ ] Runtime: Node (version? `.nvmrc`/`engines`), Deno, Bun, browser,
      edge worker. APIs and globals differ; `process.env` in browser
      code is a build-time substitution, not a lookup.
- [ ] Package manager and lockfile (npm/pnpm/yarn/bun) — use the one
      with the lockfile; mixing managers corrupts the tree.
- [ ] Test runner: vitest/jest/node:test/playwright; how tests are
      invoked in CI vs `package.json` scripts (they often differ).
- [ ] Lint/format: eslint config (flat vs legacy), prettier/biome;
      are `no-explicit-any`, `no-floating-promises`,
      `no-unsafe-*` enabled? They mark where the team draws lines.
- [ ] Validation library at boundaries: zod/valibot/arktype/io-ts, or
      hand-rolled guards, or (red flag) bare `as` casts on parsed JSON.
- [ ] Build: tsc emit, bundler (vite/webpack/esbuild/rollup), `tsc
      --noEmit` as a separate gate? Type errors that bundlers ignore
      (esbuild/swc strip types without checking) ship silently.
- [ ] `any` census: `grep -rn ": any\|as any\|<any>" src/ | wc -l`.
      Where it concentrates is where the type contract already failed.

## Common defect classes (symptom → likely cause → check)

| Symptom | Likely cause | Check |
|---|---|---|
| `undefined is not a function` at runtime, tsc clean | `as` cast lied, or JSON shape drifted from the interface | Find casts on the data path; validate at the boundary |
| Unhandled promise rejection crash | Floating promise: async call without `await`/`.catch` | `no-floating-promises` lint; grep async calls in event handlers |
| UI freezes / server latency spikes | Synchronous CPU work or huge JSON parse on the main thread | Profile; move to worker, chunk, or stream |
| `Cannot find module` only in production build | `paths` aliases known to tsc/bundler but not Node; ESM extension rules | Compare tsconfig paths, bundler alias, runtime resolution |
| Works in dev, `X is not defined` in prod | Env var substitution, `process`/`Buffer` polyfill differences | Check build defines; guard runtime-specific globals |
| Stale closure reads old state (React/hooks, callbacks) | Closure captured a render-scope value; missing dep | Dependency arrays; refs for latest-value; functional setState |
| Race: slower earlier request overwrites newer result | No cancellation/sequencing on async UI updates | `AbortController`, request sequence numbers, ignore-stale pattern |
| `NaN` propagating silently | `parseInt`/`Number` on unvalidated input; `undefined` arithmetic | Validate numeric inputs; `Number.isNaN` checks at boundaries |
| Date off by hours/days | Timezone-naive parsing (`new Date("2024-01-01")` is UTC), DST | Parse with explicit zone; store instants, format at display |
| Memory growth in long-lived Node process | Unbounded cache/Map, listeners never removed, closures retaining scope | Heap snapshot diff; cap caches (LRU), `once`/remove listeners |
| `Maximum call stack` in async code | Synchronous recursion disguised with `await` on resolved promises | Convert to loop; check recursive descent on nested data |
| Equality surprises (`==`, object identity) | `===` on objects compares identity; `==` coerces | Compare by value/id; ban `==` except `== null` idiom if team allows |
| Float money errors | Binary floating point for currency | Integer minor units or decimal library; never `0.1 + 0.2` money |

## Debugging workflow (TypeScript-specific)

1. Reproduce in the test runner, not the browser console:
   `npx vitest run <file> -t "<name>"` (or jest equivalent). A failing
   test is the reproduction; console poking is exploration.
2. Source maps or it didn't happen: confirm stack traces map to `.ts`
   lines in the environment where the bug occurs. Minified prod traces
   without maps waste hours; upload maps to the error tracker.
3. `console.log` debugging is legitimate but structured: log the value
   *and* its type/shape at boundaries (`typeof`, `Object.keys`), because
   the usual bug is shape drift, not wrong arithmetic.
4. Breakpoints with conditional pauses beat log spam in loops; in Node,
   `node --inspect` + Chrome DevTools, or the test runner's debug mode.
5. Async stack loss: enable async stack traces (Node default in modern
   versions for `await`); for callback-heavy code, wrap entry points to
   capture origin stacks.
6. Bisect config vs code: `git stash` + run on clean tree separates
   "my change" from "environment drift" (dependency update, Node bump).
   Check lockfile diffs when behavior changed without source changes.
7. Type error you cannot read: simplify the type in a scratch file,
   hover/expand aliases, check for accidental `any` poisoning inference
   upstream. `tsc --noEmit --pretty false` for greppable output.
8. Flaky async test: fake timers (`vi.useFakeTimers`) or real timers
   with arbitrary sleeps are the usual pair. Await the actual signal
   (promise, event, `waitFor`) instead of sleeping.

## Refactor strategies & safety nets

- Rename/move with the language server (tsserver via editor or
  `ts-morph`), never sed: re-exports, barrel files, and string-based
  imports (dynamic `import()`, route tables) break silently under text
  replacement. Grep for the old path as a string afterward.
- Kill `any` incrementally: replace with `unknown` + narrowing at the
  boundary, or a precise type. `unknown` forces the check `any` skipped;
  expect it to surface real bugs — that is the point.
- Discriminated unions over flag clusters: `{ status: "loading" } |
  { status: "error", error: Error } | { status: "ok", data: T }` makes
  impossible states unrepresentable and `switch` exhaustive. Add a
  `never` default case so new variants fail compilation everywhere.
- Extract validation to the boundary: parse once with zod/valibot into
  a typed value; interior code trusts the type. Refactor scattered
  optional-chaining (`data?.user?.name ?? ""`) into one parse + clean
  interior — defensive coding everywhere means validation nowhere.
- Barrel file (`index.ts` re-exporting everything) removal when it
  causes circular imports or bundle bloat: import from source modules
  directly; check for cycles with `madge --circular` or eslint import rules.
- Callback → async/await conversion: mechanical, but watch error
  semantics (callback errors vs rejections) and `this` binding.
  Convert leaf-first, keep the public signature stable until callers move.
- Safety nets: `tsc --noEmit` green before and after each step; tests
  after each mechanical step; one refactor kind per commit. A refactor
  that also changes behavior is two changes wearing one diff.

## Test strategy

- Unit (vitest/jest): pure logic, reducers, parsers, formatters.
  Component tests (Testing Library): user-visible behavior, queries by
  role/label, never by class name or internal state.
- Integration: API handlers against a test DB / MSW-mocked network.
  Mock at the network boundary (MSW), not by stubbing your own modules —
  module mocks test the mock's agreement with itself.
- Contract: schema tests that parse real API fixtures with the same
  zod schema production uses; a fixture that stops parsing is a
  breaking change caught early.
- Property tests (`fast-check`) for parsers, serializers, money/date
  math, and any encode/decode pair.
- E2E (Playwright): few, critical paths only, resilient selectors
  (`getByRole`), no fixed sleeps — auto-waiting assertions.
- Type-level tests (`expectTypeOf`, `tsd`) for library APIs whose value
  is inference quality; a type regression is a breaking change.
- Coverage: chase uncovered *branches in critical logic*, not a global
  percentage. Snapshot tests only for stable structured output; review
  diffs, delete snapshots nobody reads.

## Performance pitfalls & measurement

- Measure first: Node `--cpu-prof`, Chrome Performance panel, bundle
  analyzer (`rollup-plugin-visualizer`, `source-map-explorer`).
  Bundle size is a performance feature on the web; a new dependency
  needs a size justification.
- Rendering: unnecessary re-renders (unstable props/objects), missing
  virtualization on long lists, layout thrash (read/write DOM in loops).
  Memoization is a targeted fix after profiling, not a default.
- Server: N+1 queries behind `await` in a loop (batch with
  `Promise.all` + dataloader pattern), unbounded `Promise.all` over
  huge arrays (concurrency limit), JSON serialization of giant objects
  per request.
- Event-loop blocking: sync fs/crypto/compression in request handlers;
  use async APIs or worker threads. Monitor event-loop lag in prod.
- Memory: closures capturing large scopes, caches without eviction,
  event listeners per request. Heap snapshots before/after load test.
- Startup: top-level await chains, importing the world in a CLI/serverless
  entry. Lazy `import()` for rarely used heavy modules; measure cold start.
- Report numbers with runtime version, build mode (dev numbers are
  meaningless), and workload; p95/p99 for latency, not averages.

## Concurrency & error-handling idioms

- `Promise.all` for independent work (fail-fast), `Promise.allSettled`
  when partial success is acceptable, sequential `await` only when
  order/dependency demands it. Unbounded parallelism against a DB/API
  is a self-inflicted DoS — cap concurrency (`p-limit` or a pool).
- Cancellation: `AbortController`/`AbortSignal` threaded through fetch
  and long operations; check `signal.aborted` in loops. A timeout is
  `AbortSignal.timeout(ms)` composed with the caller's signal.
- Errors: throw `Error` subclasses with `cause` chains; never throw
  strings/objects. Distinguish expected failures (Result-style return
  or typed error) from programmer errors (throw). Catch narrowly;
  a bare `catch {}` that swallows is a bug with good manners.
- Retry with backoff + jitter only for idempotent operations; classify
  retryable (network, 429, 503) vs terminal (4xx validation) explicitly.
- Shared state in Node is single-threaded but interleaved at every
  `await`: check-then-act across an await is a race. Use atomic DB
  operations, locks (`async-mutex`), or single-writer queues.
- Worker threads / cluster for CPU parallelism; message passing copies
  data — account for structured-clone cost on large payloads.

## Design decisions that recur

| Decision | Default | Deviate when |
|---|---|---|
| `interface` vs `type` | `type` for unions/computed, `interface` for object contracts | Declaration merging needed (library augmentation) |
| `unknown` vs `any` at boundaries | `unknown` + narrowing/validation | Never `any`; `unknown` is the honest type |
| Enum vs union of literals | Literal union + const object | Reverse mapping or runtime iteration genuinely needed |
| Class vs plain functions + closures | Functions; classes for stateful entities with invariants | Framework demands class (custom elements, some ORMs) |
| Zod/valibot schema vs hand guards | Schema library at external boundaries | Bundle budget forbids it; then exhaustive hand guards + tests |
| `null` vs `undefined` for absence | One per codebase, documented | Interfacing APIs that distinguish them |
| Barrel exports vs direct imports | Direct imports in app code | Published library entry point (curated surface) |
| Default vs named exports | Named | Framework convention requires default (route pages) |
| Generics vs overloads | Generics for type relations | Genuinely different signatures per input kind |
| Date vs string vs number for time | ISO string at boundaries, `Date`/Temporal inside | Sorting/comparison hot paths: epoch millis with named type |

- `satisfies` over `as` for config objects: checks shape without
  widening literal types. `as const` for literal tables.
- Exhaustiveness: `never` check in switch defaults; adding a union
  member then fails compilation at every unhandled site.
- Declaration files (`.d.ts`) for untyped dependencies: minimal,
  accurate, owned — a wrong declaration is worse than `unknown`.

- `exactOptionalPropertyTypes` and `noUncheckedIndexedAccess`
  change what the types promise; enabling them is a codebase-wide
  audit, done deliberately, not drive-by.
- Prefer `readonly` arrays/objects at API boundaries to signal
  no-mutation contracts the compiler can enforce.
- Template literal types for string-shaped contracts (routes,
  event names) where they replace runtime validation honestly.

- Runtime validation schemas double as documentation only if kept
  beside the types they validate; drift between schema and type is
  a defect class — derive one from the other where tooling allows.

## Worked scenario: "works in dev, breaks in production build"

1. Reproduce with the production build locally (`npm run build` +
   serve), not the dev server; dev/prod divergence is the bug class.
2. Diff the axes: env substitution, minification (name mangling
   breaking reflection/DI), tree-shaking removing side-effect imports,
   source-map absence, stricter CSP, base-path differences.
3. Check bundle output for the missing/renamed symbol; check build
   defines for the env var that became `undefined`.
4. Fix at the config/contract level (explicit import, define, or
   runtime config fetch), add a smoke test against the prod build
   in CI so the class cannot recur silently.

## Version and ecosystem notes

- Node LTS pinning (`engines`, `.nvmrc`, CI) — ESM/CJS behavior,
  `fetch`, and test-runner features shift between majors.
- `moduleResolution: bundler` vs `node16/nodenext` must match how
  the code actually runs; mismatches pass tsc and fail at runtime.
- Lockfile updates are code changes: review major bumps' changelogs,
  run full suite + prod build, watch bundle size delta.

## Review checklist

- [ ] New `any`/`as`/`@ts-ignore`/`eslint-disable`: justified, narrow, commented?
- [ ] External data validated at the boundary, or cast and trusted?
- [ ] Floating promises; missing `await`; `forEach` with async callback?
- [ ] Errors swallowed, thrown as strings, or losing `cause`?
- [ ] Race: check-then-act across await, stale async response handling?
- [ ] Secrets/env assumptions; `process.env` read at module top level?
- [ ] Bundle impact of new imports/dependencies; tree-shaking broken by barrel?
- [ ] Tests assert behavior, not implementation; no arbitrary sleeps?
- [ ] Public types changed: breaking for consumers? Declaration output sane?

## Verification gates (exact commands)

```bash
npx tsc --noEmit                 # type gate (bundlers do not check types)
npx eslint .                     # or: npx biome check .
npx prettier --check .           # if the repo formats with prettier
npm test                         # repo's script; confirm it runs the full suite
npx vitest run <path>            # targeted, during iteration
npm run build                    # production build must succeed, not just dev
# when dependencies changed:
npm audit                        # note findings; do not auto-fix blindly
```

Use the repo's package manager (`pnpm`/`yarn`/`bun`) equivalents when
the lockfile says so. Report gates run vs skipped, with reasons.
