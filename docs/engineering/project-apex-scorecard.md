# Project APEX verification scorecard

Evidence below applies to the integrated branch. A source review establishes what
changed. Runtime claims require a rendered walkthrough or measurements from
the corresponding build.

| Area | Observed issue and improvement | Evidence and remaining gate |
| --- | --- | --- |
| Visual design and brand | Desktop dialogs and Git controls used fixed colors and could clip vertically. Updated controls use theme tokens and viewport limits. Alphacode identity remains visible across surfaces. | Frontend build and token test passed. Inspect both themes, short layouts and before/after captures. |
| Navigation, discoverability and ease of use | Command and file search now announce active results and scroll them into view. Terminal help distinguishes view clearing from conversation reset. | Frontend accessibility tests passed. Keyboard walkthrough and terminal render review pending. |
| TUI, responsiveness and input | Integrated the banner, composer and pinned pane changes. Permission lists render a bounded window. Diff preview reads have byte and line limits. | Buffer coverage restored. Input-to-flush latency and resize walkthrough pending. |
| GUI and conversation | Export now distinguishes unavailable data, engine failure and clipboard failure. Reasoning is collapsed initially and line counts are labeled accurately. | Export tests passed. Streaming, history and clipboard walkthrough pending. |
| Browser extension | Added keyboard focus styling and corrected the toolbar title in the checked-in XPI. | Archive entries and integrity checked. Firefox popup, settings, bridge, and recovery walkthrough pending. |
| Code and diff presentation | Terminal previews explain unavailable files. Desktop Git feedback wraps and commit submission respects text composition and staging state. | Frontend build passed. Large file and keyboard commit walkthrough pending. |
| Tool activity and mission management | Existing workflow uses backend state. The integrated event pump preserves delta order during backpressure. | Rust validation pending. Mission control and lifecycle walkthrough pending. |
| Multi-agent visualization | Agent errors are called failures. Agent filters support keyboard activation and disconnected launch keeps the draft. | Frontend build passed. Live multi-agent walkthrough pending. |
| Session management | Export failures are retryable. Existing draft persistence and transcript error handling are covered by frontend tests. | Session restore and history workflows need end-to-end review. |
| Provider configuration, settings and onboarding | Settings surfaces load, save, usage and diagnostic failures. Provider and model bridge tests cover rejection and stale updates. | First-run walkthrough and live provider verification pending. |
| Error handling and user trust | Permission persistence failures leave requests pending. Clipboard and Git failures are surfaced. | Frontend regression tests passed. Permission failure behavior needs runtime exercise. |
| Accessibility and interaction consistency | Search uses active descendant semantics, dialog Tab excludes non-tabbable results, and the extension exposes focus. | Accessibility-name tests passed. Screen reader, Arabic RTL, forced colors and reduced motion review pending. |
| Resource efficiency | Stream coalescing and diff preview buffers are bounded. | No performance numbers claimed. Compare startup, idle CPU, memory and input latency across representative workloads. |
| Cross-platform compatibility | Shared code and existing build targets retained. | Windows, Linux, macOS, Firefox and terminal capability matrix pending. |
| Design system and architecture | Existing tokens and clipboard handling reused. | Token test passed. Broader token and component inventory pending. |
| Regression coverage and overall experience | 46 frontend tests passed and two browser DOM cases were skipped locally. Frontend build passed with a bundle size warning. | Rust, browser DOM and remote gates pending. No overall rating or visual signoff assigned. |
