# Provider message snapshot benchmark — 2026-12-17

This release benchmark compares the previous cached transcript clone path with
the untracked request snapshot path. It makes no provider requests. Each path
uses eight warmup and forty measured iterations for each synthetic transcript
size. The first run below was captured on Windows MSVC; the 2026-12-17 rerun is
a single sample, not a multi-run median.

Command:

```text
cargo run --release --example provider_message_snapshot
```

Measured on the Windows MSVC release profile:

| Stored messages | Cached clone, first run | Untracked snapshot, first run | Speedup |
| ---: | ---: | ---: | ---: |
| 100 | 61.9 µs/request | 10.4 µs/request | 5.94× |
| 1,000 | 473.1 µs/request | 96.7 µs/request | 4.89× |
| 5,000 | 2,759.5 µs/request | 961.3 µs/request | 2.87× |

### Rerun on 2026-12-17

Same host, release profile and iteration counts. This later run measured:

| Stored messages | Cached clone | Untracked snapshot | Speedup |
| ---: | ---: | ---: | ---: |
| 100 | 62.9 µs/request | 11.2 µs/request | 5.64× |
| 1,000 | 434.4 µs/request | 185.9 µs/request | 2.34× |
| 5,000 | 3,079.3 µs/request | 1,215.6 µs/request | 2.53× |

The same run measured local compaction at 2.50 ms for 2,000 messages
(306,000 → 168,024 estimated tokens) and 10.65 ms for 5,000 messages
(738,000 → 168,025 estimated tokens). These are harness-only means from ten
iterations, not end-to-end turn latency.

These figures cover only local transcript preparation and local compaction.
They do not measure provider latency, tool execution, UI responsiveness, or
whole-application speed. Results vary between runs and do not establish a 10×
end-to-end gain.
