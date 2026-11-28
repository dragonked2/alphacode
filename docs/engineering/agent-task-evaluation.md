# Windows coding evaluation baselines

The Python evaluation runner was removed for 1.1.13. The original runner,
fixtures, and evaluation instructions are available in the
[development revision](https://github.com/dragonked2/alphacode/blob/8775cbaa796057d216ad757c5b2e4becd392a067/docs/engineering/agent-task-evaluation.md).

## Reproduce the smoke suite on Windows

From the repository root, extract the pinned runner and fixtures into a new
temporary directory. This keeps the fixture workspaces and logs outside the
checkout. Supply the path to the exact AlphaCode binary being evaluated and
record its `--version` output with the report.

```powershell
$evalDir = Join-Path $env:TEMP ('alphacode-coding-eval-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $evalDir | Out-Null
$archive = Join-Path $evalDir 'evaluation.tar'
git archive --format=tar --output=$archive 8775cbaa796057d216ad757c5b2e4becd392a067 scripts/agent_eval.py scripts/provider_traffic.py scripts/tests/test_agent_eval.py tests/agent_eval
if ($LASTEXITCODE -ne 0) { throw 'Could not extract the pinned evaluation revision' }
tar -xf $archive -C $evalDir
if ($LASTEXITCODE -ne 0) { throw 'Could not unpack the evaluation archive' }
Set-Location $evalDir
python -m unittest discover -s scripts/tests -p test_agent_eval.py
```

The runner accepts an agent command as a JSON argument array. Build the array
with PowerShell and pass it through Python's subprocess API so that Windows
shell argument processing preserves its quotes. This example selects the
Alphax Free route for a connectivity and coding smoke run.

```powershell
$alphaBinary = (Get-Command alphacode -ErrorAction Stop).Source
& $alphaBinary --version
$env:ALPHACODE_EVAL_ARGV = ConvertTo-Json -Compress -InputObject @(
  $alphaBinary, 'run', '--provider', 'alphax-free', '--no-update', '--ndjson', '{prompt}'
)
python -c 'import os, subprocess, sys; raise SystemExit(subprocess.call([sys.executable, "scripts/agent_eval.py", "--manifest", "tests/agent_eval/tasks.json", "--agent-command", os.environ["ALPHACODE_EVAL_ARGV"], "--label", "AlphaCode Alphax Free smoke", "--output", "alphacode-smoke.json", "--timeout", "120", "--provider-audit"]))'
```

For comparison runs, use fresh workspaces, the same task fingerprints and
timeouts, and explicit model and agent versions. Record verifier outcomes,
agent exit codes, timeouts, elapsed time, and provider errors separately. If
the products use different models, report the results as comparisons of the
complete products. The three fixtures exercise validation, ordered
deduplication, and a multi-file change. They serve as a smoke suite.

## AlphaCode 1.1.22 smoke run, 2026-11-28

The installed Windows release `1.1.22` (`71f4d0e`) completed all three tasks
through Alphax Free, with one repetition and a 120-second agent timeout.
Every task exited successfully and passed its independent verifier with a
valid receipt. The historical runner's own suite passed all 16 tests.

| Task | Agent wall time |
| --- | ---: |
| Quantity validation | 42.78 s |
| Ordered deduplication | 23.69 s |
| Inventory SKU normalization | 13.23 s |

Manifest SHA-256 `17afb112c001ffbf439434308621ae42a98010f729167a3b576dfe9d26960558`.
The model behind the free route was not fixed. The timings cover the entire
agent invocation on this host, including provider round trips.

### Codex Windows smoke run

Codex CLI `0.171.0-alpha.13.2` used the same manifest and timeout with its
default model and the `workspace-write` sandbox. Its Windows workspace runtime
failed to start on this host. All three agent invocations exited with code zero,
and all three independent verifiers failed because the fixtures were unmodified.
This run exposes a local setup failure and provides no comparison of patch
quality. Claude Code has no result in this baseline.

## AlphaCode 1.1.13 historical results

Both runs used the bundled three-task manifest, a 75-second budget per task,
one repetition, and the Alphax Free route. Windows DNS resolution for that
route failed. A temporary process-local tunnel using a public DNS answer
restored connectivity without changing system DNS. The route can select
different upstream models, so these runs establish a smoke baseline and do
not isolate a release-to-release performance difference.

| Task | v1.1.12 | v1.1.13-dev `a127e1c3` | Candidate dispatches | Candidate reported input / cache read / output |
| --- | --- | --- | ---: | ---: |
| Quantity validation | Timed out at 75 s, edits verified | Passed in 36.26 s | 5 | 44,214 / 33,280 / 1,211 |
| Ordered deduplication | Timed out at 75 s, edits verified | Passed in 49.23 s | 6 | 129,496 / 105,472 / 2,185 |
| Inventory SKU normalization | Passed in 34.59 s | Passed in 61.05 s | 8 | 80,333 / 74,240 / 2,966 |

Manifest SHA-256 `17afb112c001ffbf439434308621ae42a98010f729167a3b576dfe9d26960558`.
Dispatches count client attempts. Cache reads are reported separately because
they may overlap the reported input total. Repeated trials on a fixed model
are needed to compare throughput or request efficiency.

### Release verification scope

- The clean `a127e1c3` Windows checkout passed formatting, workspace compilation
  including test targets, library Clippy with warnings denied, and the Rust
  library suite with 6,986 passed, zero failed, and 17 ignored.
- In three loopback streaming trials, `a127e1c3` sent one POST per trial and
  displayed first text in 254–289 ms from launch. The server supplied scripted
  chunks, so this measures local delivery rather than model generation speed.
  A separate scripted HTTP 429 with a ten-minute cooldown returned after one
  POST.
- The `a127e1c3` offscreen terminal benchmark measured a 2.71-second cold draw
  for 1,000 messages, including 2.62 seconds of body preparation. Local commit
  `3a86f246` passed the regression that checks reuse of the Markdown render.
  Its timing trial did not establish a cold-draw improvement. End-to-end
  Windows Terminal input latency remains unverified.
- The live coding results above use three smoke tasks and a single repetition.
  Matched comparisons with other agents, fixed-model throughput, and release
  workflow verification on the final revision remain open.
