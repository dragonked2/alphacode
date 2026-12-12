# Windows busy-pipe startup regression — 2026-12-12

## Failure and fix

The Windows endpoint liveness check opened and immediately dropped a real
named-pipe client. This occupied the listening instance until the server's
accept loop advanced. If acceptance was delayed, the actual client exhausted
its three-second pipe-busy budget. The TUI then treated the initial failure as
fatal even though the busy endpoint showed that a server existed.

- Use `WaitNamedPipeW` with `NMPWAIT_NOWAIT` to check availability without
  consuming a connection. Availability and busy/timeout results count as a live
  endpoint; missing and other failure results do not.
- Keep the three-second transport deadline, but return `WouldBlock` for a busy
  endpoint so the caller can distinguish it from a missing/refused server.
- Let that typed error enter the TUI's existing bounded reconnect path on its
  first attempt. Missing-server and terminal protocol failures retain their
  existing behavior. Input handling and retry limits are unchanged.
- Explicitly enable the Windows Pipes API feature on the existing dependency.

## Reproduction

```powershell
pwsh -NoProfile -File scripts/tests/windows-pipe-startup.tests.ps1 `
  -Executable target/release/alphacode.exe
```

The fixture creates an isolated pipe and waits six seconds before accepting.
It responds only to the CLI's debug-help request with a fixed success marker.
It uses no model, credentials, existing sessions, or live Alphacode server.
Both child processes have bounded lifetimes and are cleaned up by the test.

The executable present before this fix failed this test with the reported
`stayed busy for 3 seconds; reconnect required` error. The test must pass against
the replacement executable before installing it.

## Source checks

- `cargo fmt --all -- --check`: passed.
- `cargo check --workspace --tests`: passed.
- `cargo clippy --lib -- -D warnings`: passed.
- `cargo test --lib busy_listener_first_attempt_uses_bounded_reconnects`: passed.

## Windows transport checks

All 11 transport tests passed against the actual `windows.rs` source in an
isolated Cargo harness, using the checkout's Tokio version. Coverage includes
non-consuming repeated probes, absent pipes, occupied pipes, the typed bounded
busy error, abandoned clients, owner access, stream round trips, and cleanup
with closed owner stderr. The new repeated-probe test failed before the fix
with Windows error 231, then passed afterward.

## Native executable check

Optimized build and replacement-executable smoke test are pending.

## Release readiness

A local fix is not a verified release revision. The checkout contains other
in-flight changes. Clean final release gates and CI on the exact committed
revision are required before publishing 1.1.42.
