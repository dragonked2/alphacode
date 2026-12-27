---
name: coding-php
description: "PHP decision playbook: loose-typing comparison traps, strict_types and type discipline, framework lifecycle (Laravel/Symfony/WordPress), request-per-process model, composer/PHPUnit/PHPStan gates. Load via coding-playbooks when editing .php files."
---

# PHP Playbook

Modern PHP (8.x) is a typed language with a loosely-typed past living
inside it. The playbook's core rule: opt into strictness everywhere the
codebase allows, and treat every loose comparison, implicit conversion,
and unvalidated superglobal as a defect waiting for its input. Generic
method: `coding-debugging`, `coding-testing`, `coding-api-contracts`.

## Mental model & invariants

- Request-per-process (classic SAPI model): each request starts fresh,
  globals die with it, there is no cross-request in-memory state.
  Code that assumes persistence (static caches, singletons holding
  request data) breaks under FPM pool reuse or long-running servers
  (Swoole/RoadRunner/Octane) where the model inverts — know which
  runtime you are on before relying on either.
- Types coerce unless `declare(strict_types=1)` is in the *calling*
  file. Scalar type declarations without strict mode silently convert
  `"42abc"`-adjacent values in ways that differ by PHP version. Strict
  mode per file, added as files are touched.
- `==` compares after type juggling; `===` compares type and value.
  `0 == "foo"` history, `"0e123" == "0"` magic-hash comparisons, and
  `in_array` without the strict flag are security-relevant defect
  classes, not style issues.
- Arrays are ordered maps: list, dict, and set in one type, passed by
  value (copy-on-write). Reference elements (`&$v` in foreach) persist
  after the loop and corrupt later iterations — unset the reference.
- Errors split three ways: exceptions (throw/catch), warnings/notices
  (converted to exceptions by frameworks, logged-and-continued in raw
  PHP), and fatal errors (uncatchable). Error handling must know which
  channel a failure uses in this codebase.
- Composer autoloading (PSR-4) is the module system; class name, file
  path, and namespace must agree, case-sensitively on Linux even if
  developed on a case-insensitive filesystem.
- Output is a side effect: `echo`, whitespace before `<?php`, and
  closing `?>` in pure-PHP files corrupt headers and JSON. Pure PHP
  files omit the closing tag.

## Codebase recon checklist

- [ ] PHP version: `composer.json` `require.php`, CI matrix, production
      SAPI (FPM/Apache/mod_php/CLI/Octane/Swoole). Syntax and stdlib
      must fit the floor version.
- [ ] Framework: Laravel / Symfony / WordPress / Slim / raw. Each owns
      routing, DI, config, and lifecycle differently; find where
      requests enter (`public/index.php`, `wp-load.php`) and how
      services are constructed.
- [ ] `strict_types` coverage: `grep -rl "strict_types" src/ | wc -l`
      vs total files. Mixed strictness means call-site behavior varies.
- [ ] Static analysis: PHPStan/Psalm level in config; baseline file
      size (a huge baseline means known debt, do not add to it silently).
- [ ] Tests: PHPUnit/Pest config, suites (unit/feature), DB strategy
      (sqlite in-memory vs MySQL/Postgres), factories/fixtures.
- [ ] Composer: lockfile committed, `composer.json` scripts for
      test/lint/analyse, autoload-dev for tests, platform requirements.
- [ ] Config/secrets: `.env` handling, config caching (Laravel
      `config:cache` makes `.env` edits inert — a classic "my change
      did nothing"), opcache settings in prod.
- [ ] Extensions assumed: ext-json, ext-mbstring, ext-intl, PDO drivers;
      `composer check-platform-reqs` tells the truth.

## Common defect classes (symptom → likely cause → check)

| Symptom | Likely cause | Check |
|---|---|---|
| Auth/token comparison bypassable | `==` juggling, `in_array` non-strict, magic hash `0e…` | `===`, `hash_equals` for secrets, strict `in_array(..., true)` |
| Value silently becomes 0 / empty | Loose cast of non-numeric string, `intval` on garbage, missing array key → null coalesced away | Validate input shape; `??` hides missing-key bugs — log or throw |
| Works locally, class not found in prod | Case mismatch in class/file name, autoload dump stale, opcache | PSR-4 case audit; `composer dump-autoload -o` in deploy |
| Change has no effect in production | Opcache not invalidated, Laravel config/route cache, compiled Blade/Twig templates | Clear caches in deploy; check `opcache.validate_timestamps` |
| Headers already sent / broken JSON | Echo/var_dump left in code, whitespace before `<?php`, BOM in file | Search debug output; output buffering masking the real emitter |
| N+1 query storm | ORM lazy loading in loops (Eloquent/Doctrine relations) | Query log / debugbar; eager load (`with()`, fetch joins) |
| Mass-assignment vulnerability | `$fillable`/`$guarded` misconfiguration, request data passed to `create()` | Explicit DTO/validated arrays; audit guarded models |
| Session/auth state bleeding (Octane/Swoole) | Static properties, singletons holding request state in long-running server | Reset per request; framework Octane compatibility rules |
| Date/time off by timezone | `date()` vs `DateTimeImmutable` with zones; server TZ assumptions | Store UTC, convert at display, immutable date objects |
| Float money drift | Float arithmetic for currency | Integer minor units or BCMath with explicit scale |
| `foreach` corrupts last element | Lingering reference `&$item` reused later | `unset($item)` after reference loops; prefer value transforms |
| SQL injection via string interpolation | Query builder bypassed, `whereRaw` with variables | Parameter binding everywhere; audit `*Raw` calls |
| File upload RCE / path traversal | Unvalidated extension/MIME, user-controlled path segments | Allowlist types, random names, store outside webroot, `basename`/realpath checks |
| Memory exhaustion on large result | `fetchAll`/Eloquent `get()` on unbounded query | Chunk/cursor/paginate; stream exports |

## Debugging workflow (PHP-specific)

1. Reproduce as a test: `vendor/bin/phpunit --filter testName`.
   Feature tests through the framework test case reproduce routing,
   middleware, and auth together; unit tests isolate logic.
2. Xdebug step debugging over var_dump archaeology for stateful bugs;
   `xdebug` var display limits hide deep structures — raise them or
   dump selectively. Remove all debug output before commit; grep for
   `dd(`, `dump(`, `var_dump`, `print_r` in the diff.
3. Read the full exception chain: framework error pages truncate;
   check `storage/logs` (Laravel), `var/log` (Symfony), PHP error log.
   The first frame in *your* code is the lead.
4. Minimize: extract failing logic into a unit test with literal input.
   If it passes isolated, suspect framework state — config cache,
   middleware mutation, model events/observers, global scope.
5. Bisect: `git bisect run vendor/bin/phpunit --filter testName`.
   Composer lockfile changes are suspect commits; `composer install`
   state must match the commit being tested.
6. Query bugs: enable query log (`DB::enableQueryLog`, Doctrine
   profiler) and count queries per request; N+1 shows as repetition,
   not slowness of any single query.
7. "Works on CLI, fails via web" (or reverse): different php.ini per
   SAPI, different extensions, opcache, working directory, and user
   permissions. Compare `php -i` vs web `phpinfo()` deliberately.
8. Type juggling suspicion: `var_dump` the actual types at the
   comparison site; add `strict_types` to the file and see what breaks
   — breakage points are latent bugs.

## Refactor strategies & safety nets

- Rename/move classes with IDE refactoring (PhpStorm) or
  compiler-guided edits + `composer dump-autoload`; then grep the old
  FQCN as a string — config files, container bindings, route
  definitions, serialized data, and queue job payloads reference
  classes by string and break silently.
- Add types incrementally: parameter/return/property types +
  `strict_types` file by file, PHPStan level raised only when the
  baseline shrinks. Typing is the refactor that finds other bugs.
- Replace array-soup with DTOs/value objects at boundaries: validated
  request DTO in, typed result out. Associative arrays with magic keys
  are untyped structs; every `$data['x'] ?? null` is a missing type.
- Extract service from controller when logic exceeds request/response
  mapping; controllers parse input, call domain, format output.
  Fat models with business logic + persistence + presentation split by
  responsibility, not by line count.
- Kill static/global state: pass dependencies via constructor (DI
  container), especially before any move to long-running servers.
  Facades (Laravel) are acceptable at edges, painful in domain logic
  under test — inject the underlying service there.
- Database refactor: migrations are append-only once deployed; schema
  change + code change sequenced for rolling deploys (expand →
  migrate → contract). Never edit a merged migration.
- Safety nets: green PHPUnit → one mechanical step → PHPUnit + PHPStan
  + code style. Characterization tests first for legacy paths without
  coverage; record current behavior including quirks.
- WordPress specifics: hooks/filters are the extension API; refactor
  behind hook names carefully, prefix everything, escape on output
  (`esc_html`, `esc_attr`), nonce + capability checks on every action.

## Test strategy

- Unit: pure domain logic, value objects, calculators — no framework
  boot, fast. Feature/integration: HTTP through the framework test
  case, asserting status, JSON shape, DB state, dispatched jobs/events.
- DB: refresh/migrate per test or transactions; factories for data,
  never shared mutable fixtures. Test against the production engine
  where dialect matters (JSON columns, locking, full-text).
- Mock boundaries: HTTP clients (`Http::fake`, Guzzle mock handler),
  mail, queues (assert dispatched, don't execute), clock
  (`Carbon::setTestNow`). Do not mock the ORM; use a real test DB.
- Property tests where logic is mathematical (money, dates, parsers)
  via data providers with boundary tables at minimum.
- Contract: API response shape assertions (JSON structure/schema)
  so additive vs breaking changes are caught; see `coding-api-contracts`.
- Coverage: branch coverage on domain code; a global percentage
  incentivizes testing getters. Mutation testing (Infection) on core
  logic occasionally to audit assertion quality.
- Flakiness: real time, random, order-dependent tests, shared DB state.
  Seed randomness, freeze time, isolate state per test.

## Performance pitfalls & measurement

- Profile first: Xdebug profiler / Blackfire / framework debugbar for
  query counts; `microtime` loops prove little. State workload and
  baseline (p95 latency, queries/request, memory peak).
- Query count is PHP's #1 performance metric: N+1 eager-loading fixes,
  indexes for filtered/joined columns, `select` only needed columns,
  chunking large sets. Count queries before optimizing PHP code.
- Opcache on and tuned in prod; preloading for framework cores;
  autoloader optimized (`composer dump-autoload -o`, authoritative
  classmap in prod). Dev settings in prod are a common 2x.
- Caching: HTTP cache headers, application cache with explicit
  invalidation, memoized config. Every cache needs an owner and an
  invalidation story; stale-forever is a bug class.
- Payload/memory: streaming responses for exports, generators over
  arrays for large iterations, image/file processing offloaded to queues.
- Long-running servers (Octane/Swoole/RoadRunner) remove framework
  boot cost but import the state-bleed defect class; adopt only with
  the audit above and load-test evidence.
- Report: PHP version, SAPI, opcache state, workload, p50/p95,
  queries/request. Dev-machine timings without opcache are anecdotes.

## Concurrency & error-handling idioms

- Classic PHP concurrency is process-level: FPM workers, queue workers
  (Horizon/Supervisor), cron. Shared state lives in DB/Redis, not
  memory. Design for multiple workers from the start: idempotent jobs,
  unique constraints, atomic increments.
- Race conditions hide in check-then-act on DB rows: use transactions
  with row locks (`lockForUpdate`), optimistic locking (version
  column), or atomic conditional updates. Unique index + handle
  violation beats select-then-insert.
- Queue jobs: idempotent, retryable with backoff, dead-letter handling,
  payload versioning (old jobs run new code after deploy — serialized
  class changes break in-flight jobs).
- Locks: cache locks / Redis locks with TTL and owner token; never
  lock without expiry. File locks (`flock`) only single-host.
- Exceptions: domain exception types, caught narrowly; framework
  handler converts to responses. Never `@` error suppression except
  documented, unavoidable cases. Convert warnings to exceptions in
  dev/test so they cannot hide.
- Input validation at the boundary (FormRequest/Validator/DTO):
  types, ranges, allowlists. Output escaping by context (HTML, attr,
  JS, URL) — framework templating auto-escape on, raw output audited.
- Timeouts on every external call (HTTP client, DB, Redis); retries
  only idempotent, with jitter and caps. Circuit-break flaky downstreams
  rather than queueing unboundedly behind them.

## Design decisions that recur

| Decision | Default | Deviate when |
|---|---|---|
| `declare(strict_types=1)` | Every file, added as touched | Legacy file where enabling breaks callers — fix callers, then enable |
| DTO/value object vs associative array | DTO at boundaries | Framework-mandated array shapes at the edge only |
| Constructor injection vs facade/static | Constructor injection in domain code | Framework edge code where facades are idiomatic |
| Eloquent/Doctrine vs query builder vs raw SQL | ORM for CRUD, explicit queries for reporting/hot paths | Proven performance need with query-count tests |
| Sync request vs queued job | Queue anything slow, retryable, or external | User needs the result synchronously and it is fast |
| Cache vs query optimization | Optimize query/index first | Measured hot read with invalidation story |
| FormRequest/validator vs manual checks | Framework validation at boundary | Cross-field domain rules belong in domain layer too |
| Enum (8.1+) vs class constants | Backed enums for closed sets | Values must be open/extensible by plugins |
| readonly properties vs getters | readonly for immutable DTOs | Computed/lazy values need methods |
| Composer package vs in-repo code | In-repo until a second consumer exists | Security-critical primitives: vetted packages only |

- PSR standards (PSR-4 autoload, PSR-12 style, PSR-7/15 HTTP where
  applicable) are the interoperability contract; follow the
  framework's conventions where they override.
- `composer.json` scripts document the gates; if it is not in
  scripts/CI, it is not a gate.

## Worked scenario: "page got slow after adding a feature"

1. Reproduce with query logging/debugbar on production-shaped data;
   count queries and total DB time before reading PHP code.
2. Usual cause: relation accessed in a loop (N+1) or missing index
   for the new filter. Confirm with the query log repetition pattern.
3. Fix eager loading / index / projection; re-count queries and
   measure p95 with opcache on, as production runs.
4. Guard: query-count assertion in a feature test for the page, or
   N+1 detection tooling in dev (lazy-loading prevention in Laravel).
5. Check the same pattern in sibling endpoints added by the feature.

## Version and ecosystem notes

- PHP minor upgrades change deprecations into warnings into errors;
  run the suite on the next version in CI before production moves.
- Extension availability differs per SAPI/host; `composer
  check-platform-reqs` and explicit `ext-*` requirements prevent
  deploy-time surprises.
- Long-running servers (Octane/Swoole/RoadRunner) invert the
  request-per-process model; adopting one requires the static-state
  audit, not just a config change.

## Review checklist

- [ ] `==`/`in_array` non-strict, secret comparisons without `hash_equals`?
- [ ] Superglobals/request data validated, or trusted into queries/models?
- [ ] Mass assignment, raw SQL, unescaped output, upload handling?
- [ ] N+1 queries, unbounded result sets, missing indexes for new filters?
- [ ] Static/singleton request state (long-running server safety)?
- [ ] Types added, `strict_types` present, PHPStan baseline not grown?
- [ ] Migrations append-only, deploy-sequenced, reversible where claimed?
- [ ] Jobs idempotent and payload-compatible with in-flight old jobs?
- [ ] Tests: regression + boundaries, time/random controlled, DB isolated?
- [ ] Debug output (`dd`, `var_dump`) absent from the diff?

## Verification gates (exact commands)

```bash
vendor/bin/phpunit                       # full suite as configured
vendor/bin/phpunit --filter testName     # targeted during iteration
vendor/bin/phpstan analyse               # or: vendor/bin/psalm
vendor/bin/pint --test                   # or php-cs-fixer --dry-run (repo tool)
composer validate && composer check-platform-reqs
php -l path/to/changed.php               # syntax on the target version
# when migrations changed: migrate fresh on a scratch DB, then rollback
```

Report PHP version/SAPI, gates run, PHPStan level, and skipped suites
(DB-dependent, browser) as unverified with reasons.
