---
name: coding-python
description: "Python decision playbook: dynamic-typing failure modes, mutable-default and late-binding traps, GIL/async/threading choices, packaging and environment discipline, pytest/mypy gates. Load via coding-playbooks when editing .py files."
---

# Python Playbook

Python fails at runtime what other languages reject at compile time, so
the discipline is: validate at boundaries, type-annotate public surfaces,
and let tests + mypy carry the contract. Generic method:
`coding-debugging`, `coding-testing`, `coding-performance`.

## Mental model & invariants

- Everything is an object; names are bindings, not boxes. Assignment
  never copies. `b = a` then mutating `b` mutates what `a` sees —
  aliasing bugs are the default failure mode of Python data handling.
- Duck typing with runtime dispatch: the contract is what the code
  actually calls. Protocols (`typing.Protocol`) and ABCs document it;
  annotations alone enforce nothing without mypy/pyright in the gate.
- The GIL: threads do not parallelize CPU work in CPython; they do
  parallelize I/O waits. CPU-bound → multiprocessing or native code;
  I/O-bound → threads or asyncio; mixed → measure before choosing.
- Asyncio is cooperative single-threading: one blocking call
  (`time.sleep`, sync requests, heavy CPU) stalls every task on the
  loop. `async def` does not make blocking code non-blocking.
- Exceptions are the error channel; `None` returns and sentinel values
  are the silent-failure channel. Pick one per API and be consistent —
  mixed conventions guarantee unhandled cases.
- Import time is execution time: module top-level code runs on import,
  in import order, once. Heavy work, env reads, and client construction
  at top level make imports slow, order-dependent, and untestable.
- Environments are part of the program: interpreter version, venv,
  pinned dependencies. "Works on my machine" in Python almost always
  means a different environment, not different code.

## Codebase recon checklist

- [ ] Python version: `requires-python` in `pyproject.toml`,
      `.python-version`, CI matrix. Syntax/features must fit the floor.
- [ ] Packaging: `pyproject.toml` (poetry/uv/hatch/setuptools), lockfile
      present? Install command that reproduces the env (`uv sync`,
      `pip install -e .[dev]`, `poetry install`).
- [ ] Type checking: mypy/pyright config and strictness; are annotations
      real or decorative? `mypy --version`, config in pyproject/setup.cfg.
- [ ] Lint/format: ruff (which rule sets), black/isort, flake8 legacy.
      Run the repo's config, not your defaults.
- [ ] Test runner: pytest config (`addopts`, markers), fixtures layout,
      coverage gate. `pytest --collect-only -q` to see the real suite.
- [ ] Framework: Django/Flask/FastAPI/Celery/plain scripts — each has a
      lifecycle (settings, app factory, task broker) that decides where
      code may run and what state exists.
- [ ] Sync/async posture: asyncio throughout, sync throughout, or mixed
      (the dangerous one). Find the event loop owner.
- [ ] Entry points: console scripts, `__main__`, WSGI/ASGI app object,
      worker commands. Know how production actually starts this code.

## Common defect classes (symptom → likely cause → check)

| Symptom | Likely cause | Check |
|---|---|---|
| State leaks between calls/tests | Mutable default argument (`def f(x=[])`) or mutable class attribute | Grep `=[]`, `={}` in signatures; defaults are evaluated once |
| All closures/lambdas return the last value | Late binding in a loop | Bind via default arg `lambda i=i: ...` or `functools.partial` |
| Mutating a "copy" changes the original | Shallow copy of nested structure; aliasing | `copy.deepcopy` where nesting exists; audit `.copy()` sites |
| `None` where a value was expected, no error | Function returns `None` implicitly on some path; `list.sort()`/`append` return `None` | Trace all return paths; annotate return types, run mypy |
| Works in tests, `ModuleNotFoundError` in prod | Env drift, undeclared dependency, package data missing | Clean-venv install from lockfile; check `pyproject` deps vs imports |
| Circular import error | Modules importing each other at top level | Move shared types down, import inside function as last resort, restructure |
| Async endpoint slow under concurrency | Blocking call inside `async def` stalling the loop | `py-spy dump` / loop lag; move blocking to `run_in_executor`/threadpool |
| Threads don't speed up CPU work | GIL | Profile; multiprocessing, vectorize (numpy), or native extension |
| Timezone bugs, naive/aware comparison crash | Naive datetimes mixed with aware; local time assumptions | Store UTC aware datetimes; convert at display; ban `datetime.now()` naive |
| Float money/rounding drift | Binary float for decimal quantities | `Decimal` with explicit rounding, or integer minor units |
| Encoding mojibake / `UnicodeDecodeError` | Implicit locale encoding on file open | Always `open(..., encoding="utf-8")`; bytes vs str at boundaries |
| Resource warnings, unclosed files/sockets | Missing context managers | `with` everywhere; `ResourceWarning` as error in tests |
| Dictionary changed size during iteration | Mutating while iterating | Iterate over `list(d)` snapshot or collect changes first |
| `==` vs `is` surprises; `x == None` | Identity vs equality confusion; `is` with literals | `is None`/`is not None`; `==` for values; interned-string luck is not a contract |
| Pickle/multiprocessing failures | Lambdas/closures not picklable; start-method differences | Top-level functions for workers; test on the deploy platform |

## Debugging workflow (Python-specific)

1. Reproduce under pytest: `pytest path::test_name -x --tb=short`.
   Use `-k` for selection, `--lf` to rerun last failures. A script-only
   reproduction becomes a test before the fix, not after.
2. Read the traceback bottom-up for the exception, top-down for the
   call path. The deepest frame in *your* code is usually the culprit;
   library frames are context.
3. Interactive inspection: `pytest --pdb` on failure, or `breakpoint()`
   in code (remove before commit). `ipdb`/`pdb` commands: `p`, `pp`,
   `w`, `u`/`d`, `ll`. For production-shaped data, reproduce locally
   with a fixture, never debug against prod data.
4. Print debugging done right: `repr()` not `str()` (shows types and
   whitespace), log at boundaries with shapes (`type(x)`, `len(x)`,
   keys), use `logging` not `print` in library code.
5. Minimize: extract the failing logic into a test with literal inputs.
   If it passes in isolation, the bug is in the data shape arriving —
   validate/print the actual input at the boundary.
6. Bisect: `git bisect run pytest <test> -x -q`. Watch for environment
   changes (dependency bumps) as culprit commits, not just source.
7. Hang/deadlock: `py-spy dump --pid <pid>` for thread stacks without
   attaching a debugger; `faulthandler` with `PYTHONFAULTHANDLER=1`
   and signal dump for stuck processes.
8. Heisenbug under `-O`/different version: suspect `assert` used for
   control flow (stripped under `-O`), dict ordering assumptions on
   old versions, or hash randomization (`PYTHONHASHSEED`) affecting
   set/dict iteration order in output.

## Refactor strategies & safety nets

- Rename/move: IDE/rope/pylsp rename, then grep the old name as a
  string — dynamic dispatch (`getattr`, registry dicts, Django URL
  names, Celery task names, pickle paths) breaks silently. Pickled
  class paths are a compatibility contract; moving a class breaks
  stored pickles.
- Add annotations before refactoring untyped code: annotate the
  function, run mypy, let it find callers that pass the wrong shape.
  Typing is a refactoring tool, not paperwork.
- Replace dict-soup with dataclasses/`TypedDict`/pydantic models at
  boundaries: one parse/validate step, then attribute access with
  types. Scattered `d.get("x", default)` is unvalidated data wearing
  a trench coat.
- Extract function/class when a block needs a comment to explain it;
  the name replaces the comment. Long functions with flag parameters
  (`process(x, fast=True, retry=False)`) want splitting or a config object.
- Kill mutable-default and shared-state patterns during refactors;
  replace module-level mutable registries with explicit objects passed
  in, or at minimum a reset function tests can call.
- Sync↔async conversion is architectural, not mechanical: it changes
  every caller. Convert leaf libraries to offer both, or isolate async
  at the edge. Never sprinkle `asyncio.run()` inside library code.
- Safety nets: green pytest → one mechanical step → pytest + mypy +
  ruff. Characterization tests first for untested legacy paths
  (record current outputs, including bugs, then refactor).
- Dependency upgrades are refactors: one at a time, changelog read,
  full suite. `pip`/`uv` lockfile diff reviewed like code.

## Test strategy

- pytest fixtures for shared setup; factory functions over giant
  fixture graphs. Fixture scope (`function` default) widened only for
  expensive immutable resources — wide-scoped mutable fixtures leak state.
- Parametrize boundary cases (`@pytest.mark.parametrize`): empty,
  single, max, negative, unicode, malformed. Boundary tables beat
  prose test names.
- Property tests (hypothesis) for parsers, serializers, math, and
  state machines; `@given` strategies document the input domain.
  Shrink failures into explicit regression tests.
- Mock at boundaries you own: patch where looked up, not where defined
  (`patch("mymodule.requests.get")`). Prefer fakes (in-memory repo)
  over mock chains asserting call sequences.
- Async tests: `pytest-asyncio` with explicit loop scope; no real
  sleeps — await events/queues. Time-dependent code takes an injected
  clock; freeze with `freezegun` only at the edges.
- DB tests: transactions rolled back per test, or testcontainers for
  real-engine behavior. SQLite-in-tests vs Postgres-in-prod hides
  dialect bugs (types, locking, JSON ops) — know which you have.
- Coverage: branch coverage on critical modules; a line-coverage
  percentage across the repo is a vanity metric. Mutation testing
  (`mutmut`) occasionally on core logic to audit assertion quality.

## Performance pitfalls & measurement

- Profile before optimizing: `py-spy record` (sampling, prod-safe),
  `cProfile` + `snakeviz` locally, `pytest-benchmark`/`timeit` for
  micro. State workload and baseline numbers.
- Algorithmic first: `in list` inside a loop (O(n²)) → set/dict;
  repeated string concatenation → `join`; sorting inside loops;
  per-row DB queries (N+1) → `select_related`/batch fetch.
- Interpreter overhead: attribute lookups and function calls in hot
  loops; local variable binding, comprehensions over explicit loops,
  builtins (`sum`, `any`, `sorted` with key) over hand-rolled loops.
- Data structures: `deque` for queues, `Counter`/`defaultdict` for
  aggregation, `__slots__` for millions of small objects, arrays/numpy
  for numeric bulk.
- I/O: batch requests, connection pooling, streaming large files
  instead of `read()` whole, async or threads for fan-out I/O.
- Caching: `functools.lru_cache` on pure functions with bounded size;
  cache invalidation and unbounded growth are the failure modes —
  every cache needs a size cap and an owner.
- Startup/import time for CLIs: lazy imports of heavy modules,
  `python -X importtime` to find offenders.
- Report: Python version, workload, median+p95, memory (RSS/tracemalloc)
  where relevant. A speedup without a baseline is a claim, not a result.

## Concurrency & error-handling idioms

- Choose by bottleneck: I/O-bound → asyncio or ThreadPoolExecutor;
  CPU-bound → ProcessPoolExecutor/multiprocessing; both → separate
  stages. State the choice and why in the code/PR.
- Asyncio discipline: no blocking calls on the loop; `asyncio.gather`
  with `return_exceptions` decided deliberately; tasks tracked in a
  set with done-callbacks (fire-and-forget tasks get GC'd and their
  exceptions vanish); cancellation handled (`CancelledError` re-raised,
  cleanup in `finally`).
- Timeouts everywhere external: `asyncio.timeout`/`wait_for`, HTTP
  client timeouts, DB statement timeouts. No timeout = unbounded wait.
- Locks: `threading.Lock` around shared mutable state, held briefly,
  never across I/O. Prefer queues (`queue.Queue`, `asyncio.Queue`)
  with a single consumer over lock-protected shared structures.
- Exceptions: specific types, chained with `raise ... from e`, context
  in the message (ids, sizes — never secrets). Bare `except:` and
  `except Exception: pass` are forbidden outside a top-level handler
  that logs and re-raises or converts deliberately.
- Retry only idempotent operations, exponential backoff + jitter, cap
  attempts and total time; classify retryable vs terminal at the
  boundary where the error type is known.
- Resource cleanup: context managers for files, locks, connections,
  transactions; `contextlib.ExitStack` for dynamic sets. `__del__` is
  not a cleanup strategy.

## Design decisions that recur

| Decision | Default | Deviate when |
|---|---|---|
| dataclass vs TypedDict vs pydantic | dataclass internal, pydantic at boundaries, TypedDict for JSON-shaped dicts | Performance-critical construction: `slots=True` dataclass |
| Exceptions vs Result/None returns | Exceptions for failures, values for success | Expected, frequent, local outcomes (parse-or-none helpers) |
| Sync vs async | Match the framework/stack already present | Measured I/O concurrency need justifies async adoption |
| Threads vs processes vs asyncio | By bottleneck: I/O threads/async, CPU processes | GIL-free builds change CPU math — verify, don't assume |
| ABC vs Protocol | Protocol for structural contracts | Shared implementation genuinely inherited |
| `pathlib` vs `os.path` strings | `pathlib.Path` | Interfacing APIs demanding strings at the edge |
| f-strings vs `%`/`format` | f-strings; logging uses `%`-args (lazy) | Log calls: always lazy args, never f-string |
| Global config vs injected settings object | Injected, typed settings | Tiny scripts with one entry point |
| ORM vs query builder vs raw SQL | ORM for CRUD, explicit SQL for complex/reporting | Performance-proven hot paths with tests pinning behavior |
| Virtualenv tool (uv/poetry/pip) | Whatever the lockfile says | Migrating is a project, not a drive-by |

- `__all__` in public modules defines the API; imports of private
  names across modules are refactor hazards — grep before moving.
- Type-checking strictness ratchet: annotate new code fully, tighten
  mypy per-module as coverage allows, never loosen globally to pass.

- `__slots__` and frozen dataclasses for value objects that are
  created in bulk or used as dict keys/set members.
- Prefer explicit dependency passing over import-time singletons;
  testability and long-running-server safety both follow.
- Logging configuration belongs to the application entry point;
  libraries get a logger and stay silent by default.

## Worked scenario: "endpoint times out only under concurrent load"

1. Reproduce with concurrent clients against a local instance;
   single-request tests will not show loop/threadpool saturation.
2. Identify the model: async app with a blocking call, sync app with
   too few workers, or DB pool exhaustion. `py-spy dump` during load
   shows where threads/tasks actually wait.
3. Check pool sizes against downstream capacity and per-request
   query counts; N+1 under concurrency multiplies pool pressure.
4. Fix the blocking call (executor/async client), pool sizing, or
   query count — one lever, re-measure p95 under the same load.
5. Regression guard: load-shaped test or pool/queue metrics alert;
   a unit test cannot pin this class.

## Version and ecosystem notes

- `requires-python` floor governs syntax (`match`, `X | Y` types,
  exception groups); CI tests the floor and the ceiling.
- Free-threaded CPython builds change GIL assumptions; code relying
  on GIL atomicity (check-then-act on dicts) needs real locks there.
- Dependency updates via lockfile with changelog review for majors;
  `pip-audit`/equivalent in CI for known vulnerabilities.

## Review checklist

- [ ] Mutable defaults, shared class/module state, aliasing of inputs?
- [ ] Bare `except`, swallowed errors, `None`-return ambiguity?
- [ ] Blocking calls in async code; untracked tasks; missing timeouts?
- [ ] External data validated (pydantic/schema) or trusted via annotation?
- [ ] Naive datetimes, float money, implicit encodings?
- [ ] N+1 queries, O(n²) membership tests, unbounded caches/queues?
- [ ] Public API annotated; mypy clean on changed files?
- [ ] Tests: regression + boundaries, no real sleeps, no order dependence?
- [ ] New dependency: justified, pinned in lockfile, license/size sane?

## Verification gates (exact commands)

```bash
python -m pytest -q                      # full suite (repo addopts apply)
python -m pytest path/to/test.py -x -q   # targeted during iteration
python -m mypy src/                      # or: pyright (repo's checker)
ruff check .                             # lint with repo config
ruff format --check .                    # or: black --check .
python -m compileall -q src/             # syntax sanity on the target version
# when packaging/deps changed: clean-env install from the lockfile, then pytest
```

Report interpreter version, gates run, and anything skipped (missing
services, platform-specific tests) as unverified, with the reason.
