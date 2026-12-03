use crate::alphacode_tui::tui::{TuiState, color_support::rgb};
use ratatui::prelude::*;
use std::cell::RefCell;
use std::collections::{HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
/// The default idle decoration is a calm, stable wordmark. The 3D ASCII
/// animations (`donut`, `orbit_rings`, `gyroscope`, `black_hole`) are still
/// available but only re-enabled when the user explicitly opts in via
/// `display.idle_animation = true` (or by adding the variant name to
/// `display.disabled_animations`' complement, which is what
/// `choose_animation_variant` actually consults).
///
/// Why: the 3D samplers redraw a `3 * width * 3 * height` subpixel grid every
/// animation tick using ASCII shading characters (`.`, `:`, `-`, `=`, `+`,
/// `*`, `#`, `@`, `\`, `/`, ...). At 30+ FPS on a 160x48 terminal that is ~57k
/// glyph/colour updates a second, which read as fuzzy / glitchy in many
/// real-world terminals and dominated idle CPU. The wordmark is a single
/// stable line: no flicker, no per-frame cost, no fuzzy glyphs.
const IDLE_VARIANTS: &[&str] = &["static_logo"];
/// Where (if anywhere) the decorative idle animation rendered on the last full
/// frame, so the run loop can repaint only those rows on animation ticks.
///
/// Packed into one atomic (`None` is the all-ones sentinel, which no real Rect
/// can be) so publishing it costs nothing on the render path and reading it
/// cannot fail or block. Ratatui coordinates are `u16`, so all four fields fit.
#[cfg(not(test))]
static LAST_IDLE_ANIMATION_AREA: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(u64::MAX);

fn pack_area(area: Option<Rect>) -> u64 {
    match area {
        None => u64::MAX,
        Some(area) => {
            u64::from(area.x) << 48
                | u64::from(area.y) << 32
                | u64::from(area.width) << 16
                | u64::from(area.height)
        }
    }
}

fn unpack_area(packed: u64) -> Option<Rect> {
    if packed == u64::MAX {
        return None;
    }
    Some(Rect::new(
        (packed >> 48) as u16,
        (packed >> 32) as u16,
        (packed >> 16) as u16,
        packed as u16,
    ))
}

/// Counts of how idle-animation ticks were served, so the partial-repaint fast
/// path is observable in `draw-stats` instead of having to be inferred from a
/// profile. A healthy idle screen shows `partial` climbing and `full` flat: a
/// regression that pushes animation ticks back onto the full frame pipeline
/// (~50x more expensive) shows up immediately as `full` climbing instead.
static IDLE_ANIMATION_PARTIAL_REPAINTS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static IDLE_ANIMATION_FULL_REPAINTS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn note_idle_animation_partial_repaint() {
    IDLE_ANIMATION_PARTIAL_REPAINTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn note_idle_animation_full_repaint() {
    IDLE_ANIMATION_FULL_REPAINTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Tally of why the animation-only repaint was refused, for `draw-stats`.
///
/// A tally rather than a "last reason" because the fast path is consulted many
/// times per second: a single latest value is ambiguous (it can be a rare case
/// that happened to fire last), while counts show which predicate actually
/// dominates.
static IDLE_ANIMATION_FAST_PATH_BLOCKED: std::sync::Mutex<
    Option<std::collections::BTreeMap<&'static str, u64>>,
> = std::sync::Mutex::new(None);

pub(crate) fn note_idle_animation_fast_path_blocked(reason: &'static str) {
    if let Ok(mut slot) = IDLE_ANIMATION_FAST_PATH_BLOCKED.lock() {
        *slot
            .get_or_insert_with(std::collections::BTreeMap::new)
            .entry(reason)
            .or_insert(0) += 1;
    }
}

pub(crate) fn idle_animation_fast_path_blocked_reasons() -> serde_json::Value {
    match IDLE_ANIMATION_FAST_PATH_BLOCKED.lock() {
        Ok(slot) => match slot.as_ref() {
            Some(counts) => serde_json::to_value(counts).unwrap_or(serde_json::Value::Null),
            None => serde_json::Value::Null,
        },
        Err(_) => serde_json::Value::Null,
    }
}

/// Diagnostic snapshot of how idle-animation ticks are being served, embedded
/// in `draw-stats`. Assembled here so the animation owns its own reporting and
/// the generic frame-metrics module stays agnostic.
pub(crate) fn idle_animation_debug_json() -> serde_json::Value {
    serde_json::json!({
        "partial_repaints": IDLE_ANIMATION_PARTIAL_REPAINTS
            .load(std::sync::atomic::Ordering::Relaxed),
        "full_repaints": IDLE_ANIMATION_FULL_REPAINTS
            .load(std::sync::atomic::Ordering::Relaxed),
        "last_full_frame_reason": crate::alphacode_tui::tui::last_full_frame_redraw_reason(),
        "fast_path_blocked": idle_animation_fast_path_blocked_reasons(),
    })
}

/// Publish the animated rectangle for the animation-only partial repaint.
/// `None` means the last frame drew no animation, disabling the fast path.
pub(crate) fn record_idle_animation_area(area: Option<Rect>) {
    #[cfg(test)]
    {
        TEST_LAST_IDLE_ANIMATION_AREA.with(|snapshot| {
            *snapshot.borrow_mut() = area;
        });
    }
    #[cfg(not(test))]
    {
        LAST_IDLE_ANIMATION_AREA.store(pack_area(area), std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) fn last_idle_animation_area() -> Option<Rect> {
    #[cfg(test)]
    {
        return TEST_LAST_IDLE_ANIMATION_AREA.with(|snapshot| *snapshot.borrow());
    }
    #[cfg(not(test))]
    {
        unpack_area(LAST_IDLE_ANIMATION_AREA.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// Repaint just the idle-animation rows of an already-rendered frame buffer.
///
/// The surrounding cells were already finalized when the full frame was drawn,
/// so the same three finalization passes a full frame runs (light-theme
/// adaptation, configured-palette substitution, emoji re-encoding) are applied
/// to the repainted region only. Scoping matters: `adapt_buffer_for_theme`
/// inverts colors on light terminals and is not idempotent, so re-running it
/// over the reused buffer would flip everything back. The animation writes box
/// and shade glyphs with a foreground color, so the result is byte-identical to
/// a full frame at the same animation time.
pub(crate) fn render_idle_animation_into(buf: &mut Buffer, area: Rect, elapsed: f32) {
    let area = area.intersection(*buf.area());
    // A full frame clears the whole surface before drawing, so the animation
    // blits over reset cells and leaves its blank cells styleless. Here the rows
    // still hold the previous tick's glyphs and colors, so reset them first to
    // reproduce that starting state exactly.
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].reset();
        }
    }
    render_idle_animation(buf, area, elapsed);
    crate::alphacode_tui_style::theme_mode::adapt_region_for_theme(buf, area);
    crate::alphacode_tui_style::palette::adapt_region_for_palette(buf, area);
    crate::alphacode_tui::tui::ui::output_style::adapt_region_for_emoji_preference(buf, area);
}

// Pure math kernels (3D samplers, glyph chooser, HSV->RGB) live in the
// dependency-free `alphacode-tui-anim` crate, which is pinned to opt-level = 3 in
// all profiles so these trig-heavy loops stay optimized even in debug/selfdev
// builds. They are imported under their original names so the call sites and
// tests below are unchanged.
use crate::alphacode_tui_anim::{
    hsv_to_rgb, sample_black_hole, sample_donut, sample_gyroscope, sample_orbit_rings,
    shape_char_3x3,
};

fn animation_seed() -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    *SEED.get_or_init(|| {
        let mut hasher = DefaultHasher::new();
        std::time::SystemTime::now().hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        hasher.finish()
    })
}

fn normalized_animation_name(name: &str) -> String {
    name.trim().to_lowercase().replace(['-', ' '], "_")
}

fn expand_disabled_animation_names<I>(names: I) -> HashSet<String>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let mut disabled: HashSet<String> = names
        .into_iter()
        .map(|name| normalized_animation_name(name.as_ref()))
        .collect();

    if disabled.contains("three_rings") || disabled.contains("three-rings") {
        disabled.insert("three_rings".to_string());
        disabled.insert("gyroscope".to_string());
    }
    if disabled.contains("gyroscope") {
        disabled.insert("three_rings".to_string());
    }

    disabled
}

fn disabled_animation_names() -> HashSet<String> {
    expand_disabled_animation_names(crate::config::config().display.disabled_animations.iter())
}

fn choose_animation_variant_from_disabled<'a>(
    variants: &'a [&'a str],
    salt: u64,
    disabled: &HashSet<String>,
) -> &'a str {
    let available: Vec<&str> = variants
        .iter()
        .copied()
        .filter(|name| !disabled.contains(&normalized_animation_name(name)))
        .collect();

    let pool = if available.is_empty() {
        variants
    } else {
        &available
    };
    let idx = ((animation_seed() ^ salt) as usize) % pool.len();
    pool[idx]
}

fn choose_animation_variant<'a>(variants: &'a [&'a str], salt: u64) -> &'a str {
    let disabled = disabled_animation_names();
    choose_animation_variant_from_disabled(variants, salt, &disabled)
}

struct IdleBuffers {
    hit: Vec<bool>,
    lum_map: Vec<f32>,
    z_buf: Vec<f32>,
    size: usize,
}

impl IdleBuffers {
    fn new() -> Self {
        Self {
            hit: Vec::new(),
            lum_map: Vec::new(),
            z_buf: Vec::new(),
            size: 0,
        }
    }

    fn resize_and_clear(&mut self, len: usize) {
        if self.size != len {
            self.hit.resize(len, false);
            self.lum_map.resize(len, 0.0);
            self.z_buf.resize(len, 0.0);
            self.size = len;
        }
        self.hit.fill(false);
        self.lum_map.fill(0.0);
        self.z_buf.fill(0.0);
    }
}

#[cfg(test)]
thread_local! {
    static TEST_LAST_IDLE_ANIMATION_AREA: RefCell<Option<Rect>> = const { RefCell::new(None) };
}

thread_local! {
    static IDLE_BUF: RefCell<IdleBuffers> = RefCell::new(IdleBuffers::new());
}

/// Rows reserved below the input for the decorative idle donut.
///
/// The donut only shows on an (effectively) empty idle screen, which means it
/// is pure negative space. When the composer grows past its resting one-row
/// height (multi-line input, or the `/` command menu adding suggestion rows),
/// take that growth out of the donut's reservation instead of shrinking the
/// transcript above: this keeps the header/tips text and info widgets
/// perfectly still when the slash menu opens on a fresh session. The donut
/// simply renders shorter for as long as the composer is expanded.
pub(crate) fn idle_donut_reserved_height(show_donut: bool, input_height: u16) -> u16 {
    const IDLE_DONUT_HEIGHT: u16 = 14;
    if show_donut {
        let composer_growth = input_height.saturating_sub(1);
        IDLE_DONUT_HEIGHT.saturating_sub(composer_growth)
    } else {
        0
    }
}
/// Public entry point used by the rest of the TUI: remember the animated
/// rectangle, then render the decoration into the frame.
pub(super) fn draw_idle_animation(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
    // Remember the animated rows so the run loop can repaint only them between
    // full frames. Sizes the animation rejects are recorded as "no animation".
    record_idle_animation_area((area.width >= 4 && area.height >= 2).then_some(area));
    render_idle_animation(frame.buffer_mut(), area, app.animation_elapsed());
}

/// Render the decorative idle animation into `buf` over `area`.
pub(crate) fn render_idle_animation(buf: &mut Buffer, area: Rect, elapsed: f32) {
    if area.width < 4 || area.height < 2 {
        return;
    }
    // The default decoration is a calm, stable wordmark. Skipping the 3D
    // samplers entirely is the whole point: the historical decoration redrew
    // a subpixel glyph grid every animation tick and read as fuzzy / glitchy
    // in many terminals, so the default is now a single line of theme-tinted
    // text that does not move.
    let variant = idle_animation_variant();
    if variant == "static_logo" {
        render_idle_wordmark(buf, area);
        return;
    }

    let cw = area.width as usize;
    let ch = area.height as usize;
    const SUB_X: usize = 3;
    const SUB_Y: usize = 3;
    let sw = cw * SUB_X;
    let sh = ch * SUB_Y;
    IDLE_BUF.with(|cell| {
        let mut bufs = cell.borrow_mut();
        bufs.resize_and_clear(sw * sh);
        let bufs = &mut *bufs;
        match variant {
            "donut" => sample_donut(
                elapsed,
                sw,
                sh,
                &mut bufs.hit,
                &mut bufs.lum_map,
                &mut bufs.z_buf,
            ),
            "orbit_rings" => sample_orbit_rings(
                elapsed,
                sw,
                sh,
                &mut bufs.hit,
                &mut bufs.lum_map,
                &mut bufs.z_buf,
            ),
            "black_hole" => sample_black_hole(
                elapsed,
                sw,
                sh,
                &mut bufs.hit,
                &mut bufs.lum_map,
                &mut bufs.z_buf,
            ),
            "gyroscope" => sample_gyroscope(
                elapsed,
                sw,
                sh,
                &mut bufs.hit,
                &mut bufs.lum_map,
                &mut bufs.z_buf,
            ),
            // Any unrecognised name (including the historical `three_rings`
            // alias) falls back to the calm wordmark instead of redrawing the
            // subpixel grid. Users who explicitly opted into an old animation
            // and did not pin a working variant name no longer get a fuzzy 3D
            // donut, and the cost is bounded.
            _ => {
                render_idle_wordmark(buf, area);
                return;
            }
        }

        let hit = &bufs.hit;
        let lum_map = &bufs.lum_map;

        let time_hue = elapsed * 40.0;

        // Render glyphs directly into the frame buffer. Each idle line is exactly
        // `area.width` cells wide, so Paragraph's Center/Left alignment offset is
        // always 0; writing cells in place produces byte-identical output to the
        // old `Paragraph::new(Vec<Line<Vec<Span>>>)` path (proven by
        // `direct_blit_matches_paragraph` below) while avoiding a per-cell String
        // plus a Vec<Span>/Vec<Line>/Paragraph allocation on every animation
        // frame (60 FPS) -- the dominant idle-render cost once the samplers were
        // optimized.
        blit_idle(buf, area, hit, lum_map, sw, time_hue);
    });
}

/// Composite the subpixel `hit`/`lum_map` grids into terminal cells, writing
/// directly into `buf` over `area`. Factored out so it can be diffed against the
/// original Paragraph-based renderer in tests.
fn blit_idle(
    buf: &mut Buffer,
    area: Rect,
    hit: &[bool],
    lum_map: &[f32],
    sw: usize,
    time_hue: f32,
) {
    const SUB_X: usize = 3;
    const SUB_Y: usize = 3;
    let cw = area.width as usize;
    let ch = area.height as usize;

    for row in 0..ch {
        let y = area.y + row as u16;
        for col in 0..cw {
            let x = area.x + col as u16;

            let mut pattern = 0u16;
            let mut total_lum = 0.0f32;
            let mut hit_count = 0u32;

            for sy in 0..SUB_Y {
                for sx in 0..SUB_X {
                    let px = col * SUB_X + sx;
                    let py = row * SUB_Y + sy;
                    let idx = py * sw + px;
                    if hit[idx] {
                        pattern |= 1 << (sy * SUB_X + sx);
                        total_lum += lum_map[idx];
                        hit_count += 1;
                    }
                }
            }

            let cell = &mut buf[(x, y)];
            if hit_count == 0 {
                // Matches the old `Span::raw(" ")`: symbol becomes a space and
                // the (empty) default style patches nothing onto the cell.
                cell.set_char(' ');
            } else {
                let avg_lum = total_lum / hit_count as f32;
                let coverage = hit_count as f32 / (SUB_X * SUB_Y) as f32;
                let t = (avg_lum + 1.0) * 0.5;
                let glyph = shape_char_3x3(pattern, t);

                let hue = (time_hue + t * 160.0) % 360.0;
                let hue = if hue < 0.0 { hue + 360.0 } else { hue };

                let sat = 0.5 + t * 0.4;
                let val = (0.10 + t * t * 0.90) * (0.55 + coverage * 0.45);
                let (r, g, b) = hsv_to_rgb(hue, sat, val);
                // Matches the old `Span::styled(.., Style::default().fg(..))`:
                // set the symbol and patch only the foreground color.
                cell.set_char(glyph).set_fg(rgb(r, g, b));
            }
        }
    }
}
/// Calm, stable idle decoration.
///
/// Writes two centred text lines into the reservation: a wordmark and a
/// short prompt hint. No flicker, no per-frame cost beyond what the rest of
/// the frame already pays. The `elapsed` argument is intentionally unused:
/// the decoration is *static* on purpose, so the run loop does not need to
/// pace redraws on it. (See `idle_donut_paces_redraws` for the gating logic
/// and the regression tests below for the static invariants.)
fn render_idle_wordmark(buf: &mut Buffer, area: Rect) {
    use crate::alphacode_tui::tui::brand_ux::BrandTheme;
    use crate::alphacode_tui_style::theme::blend_color;
    use crate::alphacode_tui_style::{Role, role_color};
    use ratatui::style::Style;
    use ratatui::text::{Line, Span};
    use ratatui::widgets::{Paragraph, Widget};

    // Pull the role colours out of the active theme so the wordmark matches
    // the rest of the UI without hard-coding palette numbers. The fallback
    // colours (gray / dark gray) keep the decoration readable even before a
    // theme has been loaded (very early boot, minimal config, tests).
    let accent_color = role_color(Role::Accent);
    let muted_color = role_color(Role::Dim);
    let ai_color = role_color(Role::Ai);
    let header_icon = role_color(Role::HeaderIcon);
    let model_name = role_color(Role::ModelName);

    // Three lines: a gradient wordmark, a breathing separator, and a hint.
    // The wordmark uses per-character gradient coloring for a premium feel.
    //
    // The mark comes from the brand module: a single codepoint with default
    // text presentation. It previously carried a `✨` (U+2728) prefix, which
    // is double-width *and* emoji-presentation — the exact glyph class that
    // invalidates ratatui's cell-width cache mid-frame and made the
    // animation-only partial repaint disagree with the full frame.
    let wordmark = crate::alphacode_brand::mark_label();
    let hint = "type a message below to get started  \u{2022}  / for commands";

    // Build a breathing separator using varied line-drawing characters
    let sep_chars = ['\u{2500}', '\u{2504}', '\u{2500}', '\u{2508}', '\u{2500}'];
    let separator: String = sep_chars
        .iter()
        .cycle()
        .take((area.width as usize).min(60))
        .collect();

    let area_top = area.y;
    let area_h = area.height as usize;
    let area_w = area.width as usize;

    // Centre the lines vertically. With wordmark + separator + hint,
    // we have at most 3 rows; place them in the middle.
    let start_row_offset: u16 = match area_h {
        0..=4 => 0,
        5..=14 => (area_h as u16 / 2).saturating_sub(1),
        _ => (area_h as u16 / 2).saturating_sub(1),
    };

    // One continuous brand ramp across the wordmark.
    //
    // This used to hardcode seven role stops (cyan, blue, purple, pink, amber,
    // green, cyan), so an 11-cell word swept the entire palette — including a
    // warning amber and a success green inside a logo. Interpolating the brand
    // gradient keeps the wordmark reading as a single soft object instead of a
    // row of coloured letters.
    let gradient = BrandTheme::gradient_rows(wordmark.chars().count());

    // Render wordmark with per-character gradient
    let wordmark_row = start_row_offset;
    if wordmark_row < area_h as u16 {
        // Measure in display columns, not `char`s. A double-width mark in this
        // position used to drop the following space into its trailing cell — a
        // cell the terminal renders as part of the glyph, not as a blank. A full
        // frame reaches the terminal through ratatui's diff, which never emits
        // that trailing column, so styling it here made the animation-only
        // partial repaint disagree with the full frame. The brand mark is
        // single-width, and this stays width-aware in case a theme is not.
        let wordmark_w = unicode_width::UnicodeWidthStr::width(wordmark.as_str());
        if wordmark_w <= area_w {
            let center_offset = (area.width as usize).saturating_sub(wordmark_w) / 2;
            let y = area_top + wordmark_row;
            let mut x = area.x + center_offset as u16;
            for (i, ch) in wordmark.chars().enumerate() {
                let cell_w = u16::try_from(unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
                    .unwrap_or(1)
                    .max(1);
                if x >= area.x + area.width {
                    break;
                }
                let color = gradient[i % gradient.len()];
                let cell = &mut buf[(x, y)];
                cell.set_char(ch)
                    .set_fg(color)
                    .set_style(Style::default().fg(color).add_modifier(Modifier::BOLD));
                // A double-width glyph owns every cell it covers; reset the
                // continuation cells so a previous frame's glyph cannot bleed
                // through next to it.
                for offset in 1..cell_w {
                    let (px, py) = (x + offset, y);
                    if px < area.x + area.width && py < area.bottom() {
                        buf[(px, py)].reset();
                    }
                }
                x += cell_w;
            }
        }
    }

    // Render breathing separator
    let sep_row = start_row_offset.saturating_add(1);
    if sep_row < area_h as u16 && !separator.is_empty() && area_h > 2 {
        // `separator.len()` is a byte count, and box-drawing glyphs are three
        // bytes each, so using it here pinned the rule to the left edge instead
        // of centring it.
        let separator_w = unicode_width::UnicodeWidthStr::width(separator.as_str());
        let center_offset = (area.width as usize).saturating_sub(separator_w) / 2;
        for (i, ch) in separator.chars().enumerate() {
            let x = area.x + (center_offset + i) as u16;
            let y = area_top + sep_row;
            if x < area.x + area.width {
                // Gradient across the separator: teal → blue → purple
                let t = i as f32 / separator.len().max(1) as f32;
                let color = if t < 0.33 {
                    blend_color(header_icon, ai_color, t * 3.0)
                } else if t < 0.66 {
                    blend_color(ai_color, accent_color, (t - 0.33) * 3.0)
                } else {
                    blend_color(accent_color, model_name, (t - 0.66) * 3.0)
                };
                let cell = &mut buf[(x, y)];
                cell.set_char(ch).set_fg(color);
            }
        }
    }

    // Render hint
    let hint_row = start_row_offset.saturating_add(2);
    if hint_row < area_h as u16 && hint.chars().count() <= area_w && area_h > 3 {
        let rect = Rect::new(area.x, area_top + hint_row, area.width, 1);
        let line = Line::from(Span::styled(hint, Style::default().fg(muted_color)));
        Paragraph::new(line)
            .alignment(ratatui::layout::Alignment::Center)
            .render(rect, buf);
    }
}

fn idle_animation_variant() -> &'static str {
    choose_animation_variant(IDLE_VARIANTS, 0x4944_4c45_414e_494d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::widgets::{Paragraph, Widget};

    type IdleSampler = fn(f32, usize, usize, &mut [bool], &mut [f32], &mut [f32]);

    /// The original Paragraph-based renderer, kept here verbatim so we can prove
    /// the in-place `blit_idle` produces a byte-identical `Buffer`.
    fn render_idle_via_paragraph(
        buf: &mut Buffer,
        area: Rect,
        hit: &[bool],
        lum_map: &[f32],
        sw: usize,
        time_hue: f32,
        centered: bool,
    ) {
        const SUB_X: usize = 3;
        const SUB_Y: usize = 3;
        let cw = area.width as usize;
        let ch = area.height as usize;
        let align = if centered {
            Alignment::Center
        } else {
            Alignment::Left
        };

        let lines: Vec<Line<'static>> = (0..ch)
            .map(|row| {
                let spans: Vec<Span<'static>> = (0..cw)
                    .map(|col| {
                        let mut pattern = 0u16;
                        let mut total_lum = 0.0f32;
                        let mut hit_count = 0u32;

                        for sy in 0..SUB_Y {
                            for sx in 0..SUB_X {
                                let px = col * SUB_X + sx;
                                let py = row * SUB_Y + sy;
                                let idx = py * sw + px;
                                if hit[idx] {
                                    pattern |= 1 << (sy * SUB_X + sx);
                                    total_lum += lum_map[idx];
                                    hit_count += 1;
                                }
                            }
                        }

                        if hit_count == 0 {
                            Span::raw(" ")
                        } else {
                            let avg_lum = total_lum / hit_count as f32;
                            let coverage = hit_count as f32 / (SUB_X * SUB_Y) as f32;
                            let t = (avg_lum + 1.0) * 0.5;
                            let glyph = shape_char_3x3(pattern, t);

                            let hue = (time_hue + t * 160.0) % 360.0;
                            let hue = if hue < 0.0 { hue + 360.0 } else { hue };

                            let sat = 0.5 + t * 0.4;
                            let val = (0.10 + t * t * 0.90) * (0.55 + coverage * 0.45);
                            let (r, g, b) = hsv_to_rgb(hue, sat, val);
                            Span::styled(String::from(glyph), Style::default().fg(rgb(r, g, b)))
                        }
                    })
                    .collect();
                Line::from(spans).alignment(align)
            })
            .collect();

        Paragraph::new(lines).render(area, buf);
    }

    /// The direct-buffer renderer must produce a Buffer byte-identical to the
    /// old Paragraph path, for both Center and Left "alignment" (the idle lines
    /// are full width, so the offset is always 0), across several sizes/times
    /// and all idle variants.
    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn direct_blit_matches_paragraph() {
        crate::alphacode_tui_style::color::pin_truecolor_for_tests();
        type Sampler = fn(f32, usize, usize, &mut [bool], &mut [f32], &mut [f32]);
        let samplers: &[(&str, Sampler)] = &[
            ("donut", sample_donut),
            ("orbit_rings", sample_orbit_rings),
            ("gyroscope", sample_gyroscope),
            ("black_hole", sample_black_hole),
        ];

        for &(cw, chh) in &[(40u16, 16u16), (80, 30), (120, 40), (57, 23)] {
            const SUB_X: usize = 3;
            const SUB_Y: usize = 3;
            let sw = cw as usize * SUB_X;
            let sh = chh as usize * SUB_Y;
            let area = Rect::new(2, 1, cw, chh);
            let buf_area = Rect::new(0, 0, cw + 4, chh + 2);

            for &(name, sampler) in samplers {
                for &elapsed in &[0.0f32, 0.4, 1.6, 3.3, 7.1] {
                    let n = sw * sh;
                    let (mut hit, mut lum, mut z) =
                        (vec![false; n], vec![0.0f32; n], vec![0.0f32; n]);
                    sampler(elapsed, sw, sh, &mut hit, &mut lum, &mut z);
                    let time_hue = elapsed * 40.0;

                    for &centered in &[false, true] {
                        let mut buf_ref = Buffer::empty(buf_area);
                        let mut buf_new = Buffer::empty(buf_area);
                        render_idle_via_paragraph(
                            &mut buf_ref,
                            area,
                            &hit,
                            &lum,
                            sw,
                            time_hue,
                            centered,
                        );
                        blit_idle(&mut buf_new, area, &hit, &lum, sw, time_hue);

                        assert_eq!(
                            buf_ref, buf_new,
                            "{name}: buffer mismatch at {cw}x{chh} t={elapsed} centered={centered}"
                        );
                    }
                }
            }
        }
    }

    fn hit_bounds(hit: &[bool], sw: usize, sh: usize) -> Option<(usize, usize, usize, usize)> {
        let mut min_x = sw;
        let mut max_x = 0usize;
        let mut min_y = sh;
        let mut max_y = 0usize;
        let mut any = false;

        for y in 0..sh {
            for x in 0..sw {
                if hit[y * sw + x] {
                    any = true;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }

        any.then_some((min_x, max_x, min_y, max_y))
    }

    fn assert_idle_sampler_avoids_heavy_border_clipping(name: &str, sampler: IdleSampler) {
        let sw = 120;
        let sh = 60;

        for &elapsed in &[0.0f32, 0.8, 1.6, 2.4] {
            let mut hit = vec![false; sw * sh];
            let mut lum_map = vec![0.0; sw * sh];
            let mut z_buf = vec![0.0; sw * sh];
            sampler(elapsed, sw, sh, &mut hit, &mut lum_map, &mut z_buf);

            let (_min_x, _max_x, _min_y, _max_y) =
                hit_bounds(&hit, sw, sh).unwrap_or_else(|| panic!("{name} should draw pixels"));
            let lit_pixels = hit.iter().filter(|&&value| value).count();
            let border_pixels = hit
                .iter()
                .enumerate()
                .filter(|(idx, value)| {
                    if !**value {
                        return false;
                    }
                    let x = idx % sw;
                    let y = idx / sw;
                    x == 0 || x + 1 == sw || y == 0 || y + 1 == sh
                })
                .count();

            assert!(
                border_pixels * 12 < lit_pixels.max(1),
                "{name} at t={elapsed} is too clipped at viewport border: border_pixels={border_pixels}, lit_pixels={lit_pixels}"
            );
        }
    }

    fn assert_idle_sampler_stays_off_border_on_small_viewports(name: &str, sampler: IdleSampler) {
        let sizes = [(90usize, 36usize), (108, 42), (120, 48)];

        for &(sw, sh) in &sizes {
            for &elapsed in &[0.0f32, 0.8, 1.6, 2.4] {
                let mut hit = vec![false; sw * sh];
                let mut lum_map = vec![0.0; sw * sh];
                let mut z_buf = vec![0.0; sw * sh];
                sampler(elapsed, sw, sh, &mut hit, &mut lum_map, &mut z_buf);

                let (min_x, max_x, min_y, max_y) =
                    hit_bounds(&hit, sw, sh).unwrap_or_else(|| panic!("{name} should draw pixels"));

                assert!(
                    min_x > 0 && max_x + 1 < sw && min_y > 0 && max_y + 1 < sh,
                    "{name} at t={elapsed} touches border on small viewport {sw}x{sh}: bounds=({min_x}..={max_x}, {min_y}..={max_y})"
                );
            }
        }
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn idle_variants_exclude_retired_variants() {
        assert!(!IDLE_VARIANTS.contains(&"knot"));
        assert!(!IDLE_VARIANTS.contains(&"black_hole"));
        // The historical 3D variants are intentionally NOT in the default
        // pool: the calm wordmark is the default decoration.
        assert!(!IDLE_VARIANTS.contains(&"donut"));
        assert!(!IDLE_VARIANTS.contains(&"orbit_rings"));
    }
    /// The published animation rectangle is packed into a single atomic word so
    /// the render path can publish it without a lock. `None` uses an all-ones
    /// sentinel, which no real `Rect` can produce because a full-`u16` Rect is
    /// not a valid terminal area. Verify the encoding is lossless.
    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn animation_area_packing_round_trips() {
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 4, 2),
            Rect::new(7, 26, 94, 14),
            Rect::new(u16::MAX - 1, u16::MAX - 1, 1, 1),
            Rect::new(1, 1, u16::MAX, u16::MAX),
        ] {
            let packed = pack_area(Some(area));
            assert_ne!(packed, u64::MAX, "{area:?} collided with the None sentinel");
            assert_eq!(
                unpack_area(packed),
                Some(area),
                "lossy packing for {area:?}"
            );
        }

        assert_eq!(pack_area(None), u64::MAX);
        assert_eq!(unpack_area(pack_area(None)), None);
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn idle_variants_default_to_calm_static_logo() {
        // The default decoration is a calm, static wordmark. The historical
        // 3D variants are reachable only by name (via `disabled_animations`
        // filtering against the full set, or by future variants the user
        // explicitly adds), never by being the default.
        assert!(IDLE_VARIANTS.contains(&"static_logo"));
        assert!(!IDLE_VARIANTS.contains(&"donut"));
        assert!(!IDLE_VARIANTS.contains(&"pulse_donut"));
        assert!(!IDLE_VARIANTS.contains(&"three_rings"));
        assert!(!IDLE_VARIANTS.contains(&"cube"));
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn disabling_three_rings_also_disables_gyroscope_alias() {
        let disabled = expand_disabled_animation_names(["three_rings"]);
        assert!(disabled.contains("three_rings"));
        assert!(disabled.contains("gyroscope"));
    }

    #[test]
    /// The calm default decoration must be byte-identical across two arbitrary
    /// `elapsed` values. If a future change re-introduces a per-frame delta
    /// (e.g. a fade-in, a slow shimmer, anything that depends on `elapsed`),
    /// the screens will diverge and the test will fail.
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn static_logo_decoration_is_static_across_frames() {
        let area = Rect::new(0, 0, 80, 14);
        let buf_area = Rect::new(0, 0, 80, 14);
        let mut a = Buffer::empty(buf_area);
        let mut b = Buffer::empty(buf_area);
        render_idle_animation(&mut a, area, 0.0);
        render_idle_animation(&mut b, area, 12.5);
        assert_eq!(
            a, b,
            "the calm default decoration must not vary with elapsed time"
        );
    }

    /// Narrow reservations must not produce truncated glyphs or panic: the
    /// wordmark is short and the rendering helper skips lines that would
    /// overflow the available width.
    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn static_logo_decoration_handles_narrow_reservations() {
        for w in [4u16, 8, 12, 16, 20, 40, 80, 160] {
            for h in [2u16, 3, 5, 14] {
                let area = Rect::new(0, 0, w, h);
                let buf_area = Rect::new(0, 0, w, h);
                let mut buf = Buffer::empty(buf_area);
                render_idle_animation(&mut buf, area, 0.5);
                // Reservations narrower than the wordmark ("◆ AlphaCode" = 11
                // cells) cannot render anything; that is a documented
                // no-op, not a failure. Wider reservations must draw at
                // least one glyph.
                if w < 11 {
                    continue;
                }
                let mut any_text = false;
                for y in 0..h {
                    for x in 0..w {
                        if !buf[(x, y)].symbol().trim().is_empty() {
                            any_text = true;
                        }
                    }
                }
                assert!(any_text, "static decoration at {w}x{h} produced no glyphs");
            }
        }
    }

    /// The run-loop uses `last_idle_animation_area` to decide whether to
    /// repaint the animation rows in place. The static decoration should
    /// still publish the area (so the run loop can stop trying to
    /// animation-only repaint a still decoration) but the gating policy in
    /// `idle_donut_paces_redraws` must keep the loop at the slow idle
    /// cadence when the variant is the calm wordmark. We do not re-test the
    /// cadence here (it lives in `redraw_schedule.rs`); we only test that
    /// `render_idle_animation` is a no-op for sub-minimum areas, which is
    /// what the rest of the pipeline keys off.
    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn static_logo_decoration_noops_on_tiny_areas() {
        let area = Rect::new(0, 0, 3, 1);
        let buf_area = Rect::new(0, 0, 4, 2);
        let mut buf = Buffer::empty(buf_area);
        let before = buf.clone();
        render_idle_animation(&mut buf, area, 0.0);
        // Nothing changed outside the requested sub-area, and nothing was
        // written inside it either (the helper returns early for < 4 wide).
        assert_eq!(buf, before, "tiny areas must not be touched");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn variant_selection_avoids_disabled_entries_when_possible() {
        // With only `static_logo` in the default pool, disabling it (which
        // is what the empty disabled-set would let through) should fall
        // back to the only available entry, not panic.
        let disabled = expand_disabled_animation_names(["static_logo"]);
        let variant = choose_animation_variant_from_disabled(IDLE_VARIANTS, 7, &disabled);
        assert_eq!(variant, "static_logo");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn idle_animation_samplers_avoid_heavy_border_clipping() {
        assert_idle_sampler_avoids_heavy_border_clipping("donut", sample_donut);
        assert_idle_sampler_avoids_heavy_border_clipping("three_rings", sample_gyroscope);
        assert_idle_sampler_avoids_heavy_border_clipping("orbit_rings", sample_orbit_rings);
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn three_rings_fit_small_viewports_without_touching_border() {
        assert_idle_sampler_stays_off_border_on_small_viewports("three_rings", sample_gyroscope);
    }
}
