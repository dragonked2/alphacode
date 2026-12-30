---
name: coding-java
description: "Java/JVM decision playbook: equals/hashCode and generics traps, memory/GC symptom reading, Spring lifecycle, checked vs unchecked errors, Maven/Gradle verification gates. Load via coding-playbooks when editing .java files."
---

# Java Playbook

Java defects are usually contract violations the compiler cannot see:
`equals`/`hashCode`, thread-safety, resource closing, framework
lifecycle. The playbook centers those contracts plus JVM operational
reading. Generic method: `coding-debugging`, `coding-concurrency`,
`coding-testing`.

## Mental model & invariants

- Everything object-shaped is a reference; assignment copies the
  reference, never the object. Aliasing and shared mutable state are
  the default; immutability (records, final fields, defensive copies)
  is how you opt out.
- `equals`/`hashCode`/`compareTo` are one contract: equal objects,
  equal hash codes; `compareTo` consistent with `equals` or sorted
  collections misbehave. Records generate correct implementations;
  hand-written ones are audit targets.
- Generics are compile-time only (erasure): no `new T()`, no
  `instanceof List<String>`, heap pollution via raw types and unchecked
  casts surfaces as `ClassCastException` far from the cause.
- Checked exceptions are part of the signature contract; unchecked
  (`RuntimeException`) are for programmer errors and unrecoverable
  states. Swallowing either without handling or rethrowing with context
  destroys diagnosability.
- The JVM is a runtime with its own failure modes: GC pauses, heap vs
  metaspace vs direct memory, JIT warmup, classloading. "Slow" and
  "OOM" each have distinct species; name the species before fixing.
- Framework lifecycle is real code: Spring beans are singletons by
  default, proxies intercept only external calls (self-invocation
  bypasses `@Transactional`/`@Cacheable`), and initialization order
  decides what is available when.
- Threads are OS threads (virtual threads change the cost model, not
  the correctness rules): shared mutable state needs synchronization,
  `volatile` gives visibility not atomicity, and `ThreadLocal` in
  pooled threads leaks across requests if not cleared.
- Resources (`AutoCloseable`) close deterministically via
  try-with-resources; finalizers/`Cleaner` are last resorts. Unclosed
  streams/connections exhaust pools under load, not in tests.

## Codebase recon checklist

- [ ] Java version: `pom.xml`/`build.gradle` source/target/release,
      toolchain config, CI JDK, production JDK. Language features
      (records, sealed, pattern matching, virtual threads) gated by it.
- [ ] Build tool and wrapper: `./mvnw` vs `./gradlew`, multi-module
      layout, dependency management (BOMs, version catalogs), plugins
      that gate the build (checkstyle, spotbugs, error-prone, jacoco).
- [ ] Framework: Spring Boot version, Quarkus, Micronaut, Jakarta EE,
      plain. DI style (constructor injection vs field `@Autowired`),
      profile/config mechanism.
- [ ] Persistence: JPA/Hibernate, jOOQ, MyBatis, raw JDBC; transaction
      boundaries, entity lifecycle, migration tool (Flyway/Liquibase).
- [ ] Tests: JUnit 5, Mockito, Testcontainers, Spring test slices
      (`@WebMvcTest`, `@DataJpaTest`) vs full `@SpringBootTest` cost.
- [ ] Concurrency posture: executor configuration, `@Async`, reactive
      stack (WebFlux/Reactor) vs servlet, virtual threads enabled?
- [ ] Logging/metrics: SLF4J implementation, structured logging,
      actuator/micrometer endpoints for heap/GC/thread diagnosis.
- [ ] Null discipline: `Optional` usage, `@Nullable` annotations
      (JSpecify/Checker), NullAway/Error Prone in the build or not.

## Common defect classes (symptom → likely cause → check)

| Symptom | Likely cause | Check |
|---|---|---|
| Object "lost" in HashSet/HashMap | Mutable field in `hashCode`, or equals/hashCode mismatch | Audit contract; prefer records/immutable keys |
| `NullPointerException` far from cause | Null returned/stored instead of Optional/empty collection; unboxing null `Integer` | Trace null origin; annotations + NullAway; never return null collections |
| Transaction not rolling back | Self-invocation bypassing proxy; checked exception not triggering rollback; wrong propagation | Call through proxy; `rollbackFor`; check transaction manager |
| LazyInitializationException | JPA entity accessed outside session/transaction | Fetch plan (join fetch/entity graph), DTO projection, open-in-view off |
| N+1 queries | Lazy associations iterated in loop | SQL log count; batch fetch, join fetch, projections |
| OOM: Java heap space | Leak (static collections, listeners, ThreadLocal) or undersized heap | Heap dump + MAT dominators; GC logs for live-set growth |
| OOM: Metaspace / direct buffer | Classloader leak (redeploys), Netty/direct buffers unreleased | Metaspace sizing, buffer leak detection |
| Long GC pauses, latency spikes | Allocation rate, huge live set, wrong collector/heap sizing | GC logs (`-Xlog:gc*`), JFR; G1/ZGC choice by pause target |
| Deadlock / thread pool exhaustion | Lock ordering, blocking calls on bounded pool, pool sized for CPU but doing I/O | Thread dump (`jstack`, actuator), pool metrics, queue depth |
| `ConcurrentModificationException` | Mutating collection during iteration, unsynchronized shared collection | Iterator remove, copy-on-write, concurrent collections with intent |
| Equals behaves, TreeSet drops elements | `compareTo` inconsistent with `equals` | Comparator audit; test sorted-set behavior explicitly |
| Money/rounding errors | `double` for currency, `BigDecimal` scale/equals pitfalls (`1.0` vs `1.00`) | Minor units or BigDecimal with explicit scale, `compareTo` for equality |
| Date/time bugs | Legacy `Date`/`Calendar`, zone-naive `LocalDateTime` for instants | `java.time`: `Instant` for instants, zones at display |
| Serialization breakage after deploy | `serialVersionUID`, Jackson unknown properties, enum additions | Explicit UIDs, tolerant readers, contract tests |
| Works in IDE, fails in CI/prod | JDK version drift, file encoding, timezone/locale defaults, test order | Pin toolchain, explicit charset/zone/locale everywhere |

## Debugging workflow (Java-specific)

1. Reproduce as a test: `./mvnw -Dtest=ClassName#method test` or
   `./gradlew test --tests "com.example.ClassName.method"`. A failing
   test is the reproduction; a main-method hack is exploration.
2. Read the stack trace for the first frame in your code and the
   `Caused by` chain root. Framework frames are context; the root
   cause line usually names the actual failure.
3. Debugger breakpoints with conditions for loops/collections;
   evaluate expressions against live state. For production-shaped
   issues, reproduce with Testcontainers matching prod versions.
4. Thread dump for hangs: `jstack <pid>`, `kill -3`, actuator
   `threaddump`. Look for BLOCKED cycles and pool threads all waiting
   on the same downstream.
5. Heap/GC: `jmap -dump`, JFR recording (`-XX:StartFlightRecording`),
   GC logs. Distinguish leak (live set grows across GCs) from sizing
   (live set stable, heap too small) before changing code or flags.
6. Minimize: extract logic into a unit test with literal inputs,
   no Spring context. If it passes isolated, suspect wiring —
   profiles, bean ambiguity, proxy behavior, config values.
7. Bisect: `git bisect run ./mvnw -Dtest=ClassName test -q`.
   Dependency version bumps are suspect commits; check the effective
   dependency tree (`dependency:tree`, `dependencies`) for conflicts
   resolved silently to the wrong version.
8. Flaky test: run repeatedly (`-Dsurefire.rerunFailingTestsCount` is
   a mask, not a fix), check shared static state, test order
   dependence, real time/network, and Spring context cache pollution.

## Refactor strategies & safety nets

- Rename/move with IDE refactoring; then grep the old FQCN as a string
  — Spring config, `META-INF/services`, Jackson type names, serialized
  forms, reflection, and JPMS `exports` reference classes by name.
- Records for data carriers; sealed interfaces for closed hierarchies
  with exhaustive pattern-matching switches. Replacing flag clusters
  and instanceof chains with sealed types lets the compiler find
  every site needing a new case.
- Constructor injection over field injection: dependencies explicit,
  objects testable without the container, `final` fields possible.
  Refactor opportunistically as classes are touched.
- Extract domain logic out of controllers/entities into services with
  plain unit tests; entities carry state and invariants, not
  application workflow. Anemic vs rich model chosen deliberately.
- Replace null returns with `Optional` (return position only, never
  fields/parameters), empty collections, or exceptions for programmer
  errors. Annotate nullability as you go.
- Stream vs loop: streams for transforms with clear pipelines; loops
  where early exit, checked exceptions, or debugging clarity matter.
  Parallel streams only with measured benefit and no shared state —
  they use the common pool and surprise everyone.
- Checked-exception refactor: wrap at boundaries into domain unchecked
  exceptions with cause preserved; do not leak `SQLException`/
  `IOException` through layers that cannot act on them.
- Safety nets: green tests → one mechanical step → compile + tests +
  static analysis. Characterization tests before touching untested
  legacy; approval tests for large outputs.

## Test strategy

- Unit (JUnit 5): plain objects, no Spring context, milliseconds each.
  Parameterized tests for boundary tables; `@Nested` for grouping.
- Slice tests: `@WebMvcTest` for controllers/validation,
  `@DataJpaTest` for repositories/queries — fast, focused wiring.
  Full `@SpringBootTest` reserved for genuine end-to-end paths;
  context startup cost dominates suites that overuse it.
- Testcontainers for DB/broker behavior that dialect matters for;
  H2-in-tests vs Postgres-in-prod hides SQL and locking differences.
- Mockito for boundary collaborators; prefer fakes/stubs with behavior
  over deep mock verification. Mocking value objects or your own
  domain logic tests the mock.
- Property tests (jqwik) for parsers, codecs, money/date math,
  state machines. Contract tests for API/serialization compatibility.
- Concurrency tests: `ExecutorService` + latches/barriers to force
  interleavings deterministically; jcstress for lock-free claims.
  No `Thread.sleep` as synchronization.
- Coverage (JaCoCo) branch-focused on domain code; mutation testing
  (PIT) occasionally on core logic. Coverage gates that reward
  trivial tests produce trivial tests.

## Performance pitfalls & measurement

- Profile with JFR/async-profiler on a warmed-up JVM; cold-JIT numbers
  mislead. State heap size, collector, JDK version, workload, p95/p99.
- Allocation hot spots: string concatenation in loops (StringBuilder),
  boxing in collections/streams, regex compilation per call
  (precompile `Pattern`), date formatter creation (thread-safe
  `DateTimeFormatter` constants).
- DB is usually the bottleneck: N+1, missing indexes, fetching whole
  entities for projections, connection pool sizing vs DB capacity,
  transaction scope held across remote calls.
- Thread pools: size by work type (CPU: cores; I/O: latency-bound,
  or virtual threads), bounded queues with rejection policy decided,
  named threads for dump readability. Unbounded queues hide overload
  until memory dies.
- Caching: Spring Cache/Caffeine with size+TTL and invalidation owner;
  cache stampede protection on hot keys. Every cache is a consistency
  decision.
- Serialization: Jackson reflection cost, huge payloads, chatty APIs;
  DTO projections over entity graphs (also fixes lazy-loading traps).
- GC tuning last, after allocation and live-set fixes; collector
  choice (G1 default, ZGC for pause targets) with GC-log evidence,
  not folklore flags copied between JDK versions.

## Concurrency & error-handling idioms

- Prefer immutability and confinement; then concurrent collections
  (`ConcurrentHashMap` with atomic `compute*` methods — check-then-act
  on it is still a race); then explicit locks with ordering discipline.
- `volatile` for visibility of single-writer flags; `Atomic*` for
  counters/CAS state; `synchronized`/locks for multi-field invariants.
  Document the guarding discipline (`@GuardedBy`) on shared state.
- Executors always bounded and owned: create, name, shut down
  (`close()`/try-with-resources on modern JDKs). `CompletableFuture`
  chains need explicit executor choice — the common pool is shared
  with parallel streams and everything else.
- Virtual threads for I/O-bound fan-out where the JDK/framework
  supports them; watch pinning (synchronized blocks, native calls)
  and downstream capacity — cheap threads make overload easier.
- Timeouts on every remote call (connect + read), retries only
  idempotent with backoff/jitter/caps, bulkheads so one downstream
  cannot exhaust all threads.
- Exceptions: specific types, cause chained, context in message
  (ids/sizes, never secrets), caught narrowly. Log or throw, not
  both. `InterruptedException`: restore interrupt flag or propagate —
  swallowing it breaks cancellation.
- Resource discipline: try-with-resources for streams/connections/
  statements; pool exhaustion diagnosed via leak detection
  (Hikari `leakDetectionThreshold`) before raising pool size.

## Design decisions that recur

| Decision | Default | Deviate when |
|---|---|---|
| Record vs class for data | Record | Mutable state or identity semantics required |
| Sealed hierarchy vs open interface | Sealed for closed domain variants | Plugin/extensibility is a real requirement |
| Checked vs unchecked exceptions | Unchecked domain exceptions, cause preserved | Caller genuinely must handle at compile time (rare) |
| Optional vs null vs exception | Optional for return-position absence | Absence is an error: throw with context |
| Stream vs loop | Loop for clarity/early-exit, stream for pipelines | Measured hot path: profile both |
| Virtual vs platform threads | Virtual for I/O-bound fan-out on modern JDK | CPU-bound work or pinning-heavy native calls |
| JPA entity vs DTO projection | DTO at API boundaries, entity inside transaction | Simple CRUD where entity exposure is controlled |
| Constructor vs field injection | Constructor, final fields | Framework-mandated field injection in legacy code |
| Builder vs constructor/record | Record/constructor up to ~5 params | Many optional params with validation |
| Synchronized vs Lock vs atomics | Simplest that expresses the invariant | Fairness, tryLock, or condition queues needed |

- Package structure by feature over by layer for large codebases;
  JPMS modules only where strong encapsulation pays its friction.
- Public API of a library: binary compatibility matters (method
  signatures, serialized forms); `japicmp`/revapi in CI for libraries.

## Worked scenario: "p99 latency spikes every few minutes"

1. Correlate spike timestamps with GC logs, cron/batch schedules,
   cache expiries, and downstream latency before changing code.
2. JFR recording during a spike window: allocation hot spots, lock
   contention, safepoints, I/O waits each leave distinct evidence.
3. Classify: GC pause (allocation/live-set), contention (lock
   profile), downstream (trace spans), or scheduling (CPU throttling
   in containers — check cgroup limits vs JVM ergonomics).
4. Fix the class: allocation reduction, lock scope, timeout/bulkhead,
   or container/JVM sizing alignment. One lever, re-measure p99.
5. Guard: GC/latency alerts on the percentile that spiked, JFR
   continuous recording retained for the next incident.

## Version and ecosystem notes

- LTS JDK pinning with toolchain enforcement in build; preview
  features never in production code without an exit plan.
- Dependency convergence: BOMs/version catalogs, `dependency:tree`
  review on upgrades, Dependabot/Renovate with test gates.
- Container memory: JVM heap + metaspace + direct + thread stacks
  must fit the cgroup limit; `MaxRAMPercentage` over fixed `-Xmx`
  where instance sizes vary.

## Review checklist

- [ ] equals/hashCode/compareTo contract; mutable keys in hash collections?
- [ ] Null returns, unboxing, Optional misuse, defensive copies missing?
- [ ] Transaction boundaries, self-invocation, lazy loading, N+1?
- [ ] Shared mutable state: synchronization documented and sufficient?
- [ ] Resources closed (try-with-resources); pools/executors bounded+owned?
- [ ] Exceptions swallowed, cause lost, interrupt flag dropped?
- [ ] Money as double, zone-naive instants, default charset/locale/zone?
- [ ] New dependency: version conflict, transitive weight, license?
- [ ] Tests: unit vs slice vs full context chosen deliberately, no sleeps?

## Verification gates (exact commands)

```bash
./mvnw -q verify                 # or: ./gradlew check (repo's full gate)
./mvnw -Dtest=ClassName#method test    # targeted during iteration
./gradlew test --tests "com.example.ClassName"
./mvnw dependency:tree           # when dependencies changed
# static analysis as configured, e.g.:
./mvnw spotbugs:check checkstyle:check
./gradlew checkstyleMain spotbugsMain
```

Report JDK version, gates run, test counts, and skipped
integration/profile-dependent tests as unverified with reasons.
