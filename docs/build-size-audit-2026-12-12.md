# Build and size audit, 2026-12-12

## Windows baseline

The existing release executable measured 110,806,016 bytes (105.7 MiB).
MSVC dumpbin reported 78.8 MiB of executable code, 23.0 MiB of read-only
data and 3.6 MiB of unwind metadata. Section sizes include alignment.
The local build output contained 1.65 MiB of compressed skills and 0.76 MiB
of GUI assets. These files may differ across revisions. Removing the GUI or
documentation would give up functionality for a small fraction of the total.

The Windows normal dependency graph went from 427 to 425 distinct package
versions including the root. Standalone CLI parsers for Markdown and HTML
and the unused QR renderers are disabled. Email still enables HTML output.
Feature pruning reduces compilation work. The linker may already discard
unused functions, so these counts do not predict bytes saved.

## Measured Windows rebuild

The updated release executable measured 110,787,584 bytes, 18 KiB smaller
than the pre-existing file. This comparison spans different source states
and cannot isolate feature pruning. Cargo reported 18m 11s total with warm
dependencies, including 607.1s for the main library and 464.5s for the
binary. These are individual target times and can overlap. Other checks
ran concurrently, so use these figures to prioritize profiling, not as
isolated performance benchmarks. The next build experiment should measure
a separate library boundary for frequently edited modules and compare
link times with and without cross-crate LTO on identical inputs.

## Where build time goes

- The main library combines the former crate stack in one compilation unit
  at the Cargo level. Its source tree contains about 836k Rust lines including
  tests and platform-specific code. An edit can invalidate the entire library
  test executable. Filtering by test name saves execution time after linking.
- Workspace checks produce metadata. Tests also require machine code and
  separate links for the library harness and integration targets. The test
  profile disables incremental builds because of MSVC linker failures.
- Release builds run thin LTO across crates. CI also links release performance
  tests separately. Changing compiler flags, target or profile can require
  new dependency artifacts. Keep the strict and developer caches separate.
- The previous release cache key changed on every commit. Fallback restores
  could reuse older entries, but every new SHA could upload another copy of
  the target directory. The new key tracks toolchain, target and manifests.
  Cargo still checks source freshness on each build.

## Fast feedback

For a matcher-only edit, use the following in a configured developer shell.
On Windows load the MSVC environment described in AGENTS.md first.

~~~powershell
rustc --edition 2024 --test src/alphacode_fuzzy/mod.rs -o "$env:TEMP\alphacode-fuzzy-tests.exe"
& "$env:TEMP\alphacode-fuzzy-tests.exe"
~~~

~~~sh
rustc --edition 2024 --test src/alphacode_fuzzy/mod.rs -o "${TMPDIR:-/tmp}/alphacode-fuzzy-tests"
"${TMPDIR:-/tmp}/alphacode-fuzzy-tests"
~~~

This works because the matcher uses only the standard library. The Windows
run compiled and executed 12 tests in 1.18 seconds. Use the normal Cargo
gates for picker integration, feature selection and final verification.

## Compare release artifacts

Run both commands on the same revision with the same GUI build and flags.

~~~sh
cargo build --locked --release --bin alphacode --timings
cargo build --locked --profile compact --bin alphacode --timings
~~~

Compare the executables under release and compact in the Cargo target
directory. Compare cold runs separately from warm ones. The compact profile
optimizes for size and preserves panic recovery. It is opt-in until runtime
and size measurements support a change to distribution defaults.
CI records release bytes and uploads Cargo timing reports for each build OS.
