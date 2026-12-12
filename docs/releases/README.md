# Release notes

Per-release notes in this directory cover the earliest 1.1.x releases:

- [1.1.0 (draft)](1.1.0-draft.md)
- [1.1.4](1.1.4.md)
- [1.1.5](1.1.5.md)

From **1.1.6 onward**, release notes live in the root
[CHANGELOG.md](../../CHANGELOG.md). No per-release files are kept here
for those versions; consult the changelog entry for the version you need.

Version **1.1.41** consolidates the streaming, tool, UI, connection, harness,
automation and skill improvements as a source-only release. Its original
source tag was replaced at the user's explicit request. No checks, compilation,
tests, benchmarks or binary packaging were run. The 1.1.40 binaries remain the
installer default.

Version **1.1.42** combines PRs #180, #181, and #182: run-mode recovery and scope,
security hunt activation and evidence, browser and streaming stability, GUI/TUI
improvements, and bounded shell-output capture. See the root changelog for notes.
Publication requires green CI on the exact tagged revision, verified signed
Windows artifacts, archive checksums, and clean-install checks.

Version **1.1.43** is in preparation. See the [changelog](../../CHANGELOG.md#1143)
for model picker, command palette and chat layout changes.
