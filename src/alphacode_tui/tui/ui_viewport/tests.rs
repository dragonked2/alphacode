#[test]
fn handterm_native_latex_cell_symbol_moves_invokes_and_restores_cursor() {
    assert_eq!(
        super::handterm_native_latex_cell_symbol(r"\frac{a}{b}", 3, 2).as_deref(),
        Some("\x1b[s\x1b[2A\x1b[1D\x1b_L;\\frac{a}{b}\x1b\\\x1b[u\x1b[1C")
    );
    assert_eq!(
        super::handterm_native_latex_cell_symbol("x", 1, 1).as_deref(),
        Some("\x1b[s\x1b_L;x\x1b\\\x1b[u\x1b[1C")
    );
    assert!(super::handterm_native_latex_cell_symbol("x\x1by", 1, 1).is_none());
}

#[test]
fn tail_follow_small_appends_snap_to_bottom() {
    // Streaming- and common-tool-result-sized appends snap directly so the
    // scrollbar always reads as glued to the newest output; no animation.
    crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(100);
    let scroll = super::resolve_tail_follow_scroll(103, 30);
    assert_eq!(scroll, 103);
    assert!(!crate::alphacode_tui::tui::ui::tail_catchup_active());

    // A tool-result batch that lands ten rows at once is still below the
    // half-viewport threshold (15 rows for a 30-row viewport) and snaps.
    crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(100);
    let scroll = super::resolve_tail_follow_scroll(110, 30);
    assert_eq!(scroll, 110);
    assert!(!crate::alphacode_tui::tui::ui::tail_catchup_active());
}

#[test]
fn tail_follow_large_append_slides_in_bounded_steps() {
    // A near-full-screen insertion (jump above half the viewport) advances
    // by at most TAIL_CATCHUP_MAX_STEP per frame and reports an active
    // catch-up until it reaches the bottom.
    crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(100);
    let first = super::resolve_tail_follow_scroll(120, 30);
    assert!(first < 120, "must not snap: {first}");
    assert!(
        first - 100 <= super::TAIL_CATCHUP_MAX_STEP,
        "step bounded: {first}"
    );
    assert!(crate::alphacode_tui::tui::ui::tail_catchup_active());

    // Subsequent frames converge to the bottom and clear the flag.
    let mut scroll = first;
    let mut guard = 0;
    while scroll < 120 {
        crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(scroll);
        scroll = super::resolve_tail_follow_scroll(120, 30);
        guard += 1;
        assert!(guard < 50, "catch-up must converge");
    }
    assert_eq!(scroll, 120);
    assert!(!crate::alphacode_tui::tui::ui::tail_catchup_active());
}

#[test]
fn explicit_tail_follow_request_skips_content_catch_up_animation() {
    crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(40);
    crate::alphacode_tui::tui::ui::request_tail_follow_snap();

    let scroll = super::resolve_tail_follow_scroll(80, 30);

    assert_eq!(scroll, 80);
    assert!(!crate::alphacode_tui::tui::ui::tail_catchup_active());
}

#[test]
fn tail_follow_caps_lag_to_one_viewport() {
    // A huge append (way beyond a screen) starts at most one viewport
    // behind the bottom so the catch-up never replays pages of content.
    crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(100);
    let scroll = super::resolve_tail_follow_scroll(400, 30);
    assert!(scroll >= 400 - 30, "lag capped to viewport: {scroll}");
    assert!(crate::alphacode_tui::tui::ui::tail_catchup_active());
}

#[test]
fn tail_follow_backward_motion_snaps() {
    // Content shrank (commit collapsed reasoning): snap, don't animate.
    crate::alphacode_tui::tui::ui::set_last_resolved_chat_scroll(100);
    let scroll = super::resolve_tail_follow_scroll(80, 30);
    assert_eq!(scroll, 80);
    assert!(!crate::alphacode_tui::tui::ui::tail_catchup_active());
}

#[test]
fn default_copy_badge_alt_label_matches_platform() {
    #[cfg(target_os = "macos")]
    assert_eq!(super::copy_badge_alt_label_from_config(""), "⌥");

    #[cfg(not(target_os = "macos"))]
    assert_eq!(super::copy_badge_alt_label_from_config(""), "Alt");
}

#[test]
fn copy_badge_alt_label_uses_trimmed_config_override() {
    assert_eq!(
        super::copy_badge_alt_label_from_config(" Option "),
        "Option"
    );
    assert_eq!(super::copy_badge_alt_label_from_config("⌥"), "⌥");
}
