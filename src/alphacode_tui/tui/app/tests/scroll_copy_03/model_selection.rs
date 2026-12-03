//! Model selection regression scenarios.
use super::*;

/// Routing for `draw_full` (issue #404): scrolling requests the soft
/// buffer-invalidation repaint, screen-corruption recovery requests the hard
/// `terminal.clear()` path, and a pending hard clear supersedes a soft one.
#[test]
fn full_frame_invalidation_routes_hard_clear_over_soft_repaint() {
    use crate::alphacode_tui::tui::app::run_shell::{
        FullFrameInvalidation, full_frame_invalidation,
    };

    assert_eq!(
        full_frame_invalidation(false, false),
        FullFrameInvalidation::None
    );
    assert_eq!(
        full_frame_invalidation(false, true),
        FullFrameInvalidation::SoftRepaint
    );
    assert_eq!(
        full_frame_invalidation(true, false),
        FullFrameInvalidation::HardClear
    );
    assert_eq!(
        full_frame_invalidation(true, true),
        FullFrameInvalidation::HardClear,
        "native-scroll/corruption recovery must not be downgraded by a \
         concurrently armed scroll repaint"
    );
}
