/// Every completed frame must get the composed theme-and-palette pass.
///
/// This is a source-level guard because the bug it prevents is invisible to
/// ordinary tests: a render loop that omits the composed adaptation compiles,
/// type-checks, renders perfectly with the default palette, and passes every
/// assertion. It only misbehaves
/// once a user sets `[display.colors]` in their config — and then only on that
/// one surface. The shared function composes both transforms, so omissions in
/// standalone loops (the session picker and the swarm replay)
/// which made configured colors apply everywhere *except* the two places a
/// user is most likely to be looking at them.
///
/// The composed function applies the light-theme flip before palette
/// substitution, so configured colors remain unchanged by the theme transform.
///
/// Each known completed-frame render loop is listed below so a missing
/// adaptation call names the affected file.
#[test]
fn every_completed_render_loop_adapts_theme_and_palette() {
    // Every source file that adapts a completed frame. If a new
    // standalone render loop is added, add it here as part of that change.
    let sources: &[(&str, &str)] = &[
        ("tui/ui.rs", include_str!("../ui.rs")),
        (
            "tui/session_picker.rs",
            include_str!("../session_picker.rs"),
        ),
        ("tui/app/replay.rs", include_str!("../app/replay.rs")),
        (
            "permissions/mod.rs",
            include_str!("../../../alphacode_tui_permissions/mod.rs"),
        ),
    ];

    for (name, source) in sources {
        assert!(
            source.contains("adapt_buffer_for_display("),
            "expected {name} to compose theme and palette adaptation for each completed frame"
        );
    }
}
