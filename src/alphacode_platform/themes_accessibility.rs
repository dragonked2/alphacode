//! Accessibility theme packs, contrast math, font scaling, keybinding
//! customization validation, and the vim-mode editing state machine.
//!
//! The preset library already covers taste; this module covers *need*:
//! high-contrast packs for low vision, colorblind-safe packs built on the
//! Okabe–Ito palette (distinguishable under deuteranopia, protanopia, and
//! tritanopia), WCAG contrast verification so a pack cannot silently rot
//! below readable ratios, CSS-variable export so the GUI renders the same
//! tokens as the TUI, and font scaling that both surfaces honor.

use crate::alphacode_tui_style::presets::{Rgb, ThemeSeed};
use std::collections::BTreeMap;

// ── Contrast math (WCAG 2.x) ────────────────────────────────────────────────

fn linear_channel(value: u8) -> f64 {
    let v = value as f64 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn relative_luminance((r, g, b): Rgb) -> f64 {
    0.2126 * linear_channel(r) + 0.7152 * linear_channel(g) + 0.0722 * linear_channel(b)
}

/// WCAG contrast ratio, 1.0 (identical) to 21.0 (black on white).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContrastFinding {
    pub pair: &'static str,
    pub ratio: f64,
    pub required: f64,
}

/// Check the pairs a user actually reads. Body text must clear WCAG AA
/// (4.5:1); secondary text and status colors 3:1 (large/UI text floor).
pub fn audit_theme_contrast(seed: &ThemeSeed) -> Vec<ContrastFinding> {
    let pairs: [(&'static str, Rgb, Rgb, f64); 8] = [
        ("body text on surface", seed.fg, seed.surface, 4.5),
        ("muted text on surface", seed.fg_muted, seed.surface, 3.0),
        ("subtle text on surface", seed.fg_subtle, seed.surface, 2.5),
        (
            "body text on raised surface",
            seed.fg,
            seed.surface_alt,
            4.5,
        ),
        ("error on surface", seed.red, seed.surface, 3.0),
        ("success on surface", seed.green, seed.surface, 3.0),
        ("warning on surface", seed.orange, seed.surface, 3.0),
        ("accent on surface", seed.accent, seed.surface, 3.0),
    ];
    pairs
        .into_iter()
        .filter_map(|(pair, fg, bg, required)| {
            let ratio = contrast_ratio(fg, bg);
            (ratio < required).then_some(ContrastFinding {
                pair,
                ratio,
                required,
            })
        })
        .collect()
}

// ── Accessibility packs ─────────────────────────────────────────────────────

/// Maximum contrast dark: pure black surface, white body, saturated
/// status colors that clear 7:1 (WCAG AAA) against black.
pub const HIGH_CONTRAST_DARK: ThemeSeed = ThemeSeed {
    id: "high-contrast-dark",
    display_name: "High Contrast Dark",
    description: "Accessibility: white on pure black, AAA body contrast",
    is_dark: true,
    fg: (255, 255, 255),
    fg_muted: (220, 220, 220),
    fg_subtle: (190, 190, 190),
    surface: (0, 0, 0),
    surface_alt: (32, 32, 32),
    border: (200, 200, 200),
    red: (255, 120, 120),
    orange: (255, 180, 84),
    yellow: (255, 235, 120),
    green: (120, 255, 150),
    cyan: (120, 235, 255),
    blue: (140, 190, 255),
    magenta: (255, 150, 255),
    accent: (255, 235, 120),
};

/// Maximum contrast light: black on pure white.
pub const HIGH_CONTRAST_LIGHT: ThemeSeed = ThemeSeed {
    id: "high-contrast-light",
    display_name: "High Contrast Light",
    description: "Accessibility: black on pure white, AAA body contrast",
    is_dark: false,
    fg: (0, 0, 0),
    fg_muted: (40, 40, 40),
    fg_subtle: (70, 70, 70),
    surface: (255, 255, 255),
    surface_alt: (232, 232, 232),
    border: (40, 40, 40),
    red: (180, 0, 0),
    orange: (170, 80, 0),
    yellow: (130, 95, 0),
    green: (0, 120, 40),
    cyan: (0, 110, 130),
    blue: (0, 60, 200),
    magenta: (160, 0, 160),
    accent: (0, 60, 200),
};

/// Okabe–Ito colorblind-safe palette on dark. Status meaning never rides
/// on red-vs-green alone: error is vermillion, success is bluish green,
/// warning is orange, info is sky blue — separable under all three
/// common color-vision deficiencies.
pub const COLORBLIND_DARK: ThemeSeed = ThemeSeed {
    id: "colorblind-dark",
    display_name: "Colorblind Safe Dark",
    description: "Accessibility: Okabe-Ito palette, safe for deuteranopia/protanopia/tritanopia",
    is_dark: true,
    fg: (240, 240, 240),
    fg_muted: (200, 200, 200),
    fg_subtle: (160, 160, 160),
    surface: (18, 18, 20),
    surface_alt: (36, 36, 40),
    border: (110, 110, 116),
    red: (213, 94, 0),        // vermillion
    orange: (230, 159, 0),    // orange
    yellow: (240, 228, 66),   // yellow
    green: (0, 158, 115),     // bluish green
    cyan: (86, 180, 233),     // sky blue
    blue: (0, 114, 178),      // blue
    magenta: (204, 121, 167), // reddish purple
    accent: (86, 180, 233),
};

/// Okabe–Ito on light, darkened where the published tones fail 3:1 on white.
pub const COLORBLIND_LIGHT: ThemeSeed = ThemeSeed {
    id: "colorblind-light",
    display_name: "Colorblind Safe Light",
    description: "Accessibility: Okabe-Ito palette on white",
    is_dark: false,
    fg: (20, 20, 20),
    fg_muted: (60, 60, 60),
    fg_subtle: (95, 95, 95),
    surface: (255, 255, 255),
    surface_alt: (238, 238, 238),
    border: (140, 140, 140),
    red: (190, 80, 0),
    orange: (180, 120, 0),
    yellow: (140, 125, 0),
    green: (0, 130, 95),
    cyan: (30, 130, 190),
    blue: (0, 95, 160),
    magenta: (175, 95, 140),
    accent: (0, 95, 160),
};

/// Monochrome: meaning carried by weight/position, not hue. For
/// achromatopsia, e-ink terminals, and printouts.
pub const MONOCHROME_DARK: ThemeSeed = ThemeSeed {
    id: "monochrome-dark",
    display_name: "Monochrome Dark",
    description: "Accessibility: grayscale only, no hue dependence",
    is_dark: true,
    fg: (245, 245, 245),
    fg_muted: (205, 205, 205),
    fg_subtle: (165, 165, 165),
    surface: (12, 12, 12),
    surface_alt: (34, 34, 34),
    border: (120, 120, 120),
    red: (255, 255, 255),
    orange: (225, 225, 225),
    yellow: (235, 235, 235),
    green: (215, 215, 215),
    cyan: (230, 230, 230),
    blue: (240, 240, 240),
    magenta: (220, 220, 220),
    accent: (255, 255, 255),
};

pub const ACCESSIBILITY_PACKS: &[ThemeSeed] = &[
    HIGH_CONTRAST_DARK,
    HIGH_CONTRAST_LIGHT,
    COLORBLIND_DARK,
    COLORBLIND_LIGHT,
    MONOCHROME_DARK,
];

pub fn accessibility_pack(id: &str) -> Option<&'static ThemeSeed> {
    let normalized = id.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    ACCESSIBILITY_PACKS
        .iter()
        .find(|pack| pack.id == normalized)
}

// ── GUI token export ────────────────────────────────────────────────────────

fn hex((r, g, b): Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// CSS custom properties for the GUI, from the same seed the TUI uses, so
/// picking a theme restyles both surfaces identically.
pub fn theme_css_variables(seed: &ThemeSeed, font_scale: f64) -> String {
    let scale = clamp_font_scale(font_scale);
    format!(
        ":root {{\n  --ac-fg: {};\n  --ac-fg-muted: {};\n  --ac-fg-subtle: {};\n  \
         --ac-surface: {};\n  --ac-surface-alt: {};\n  --ac-border: {};\n  \
         --ac-red: {};\n  --ac-orange: {};\n  --ac-yellow: {};\n  --ac-green: {};\n  \
         --ac-cyan: {};\n  --ac-blue: {};\n  --ac-magenta: {};\n  --ac-accent: {};\n  \
         --ac-font-scale: {scale:.3};\n  font-size: calc(14px * {scale:.3});\n}}\n",
        hex(seed.fg),
        hex(seed.fg_muted),
        hex(seed.fg_subtle),
        hex(seed.surface),
        hex(seed.surface_alt),
        hex(seed.border),
        hex(seed.red),
        hex(seed.orange),
        hex(seed.yellow),
        hex(seed.green),
        hex(seed.cyan),
        hex(seed.blue),
        hex(seed.magenta),
        hex(seed.accent),
    )
}

/// Font scale bounds shared by TUI/GUI config: below 0.8 text stops being
/// legible at terminal sizes; above 2.0 layouts break before text helps.
pub fn clamp_font_scale(scale: f64) -> f64 {
    if !scale.is_finite() || scale <= 0.0 {
        1.0
    } else {
        scale.clamp(0.8, 2.0)
    }
}

/// Named font-size steps for settings UI (`small`..`huge`).
pub fn font_scale_for_name(name: &str) -> Option<f64> {
    match name.trim().to_ascii_lowercase().as_str() {
        "small" => Some(0.9),
        "default" | "medium" | "normal" => Some(1.0),
        "large" => Some(1.15),
        "x-large" | "xlarge" => Some(1.3),
        "huge" => Some(1.5),
        _ => name.trim().parse::<f64>().ok().map(clamp_font_scale),
    }
}

// ── Keybinding customization ────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
    pub key: String,
}

impl KeyChord {
    /// Canonical spelling: modifiers sorted, key lowercased, so
    /// `Shift+Ctrl+K` and `ctrl+shift+k` are the same chord.
    pub fn canonical(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.cmd {
            parts.push("cmd");
        }
        if self.shift {
            parts.push("shift");
        }
        let mut out = parts.join("+");
        if !out.is_empty() {
            out.push('+');
        }
        out.push_str(&self.key);
        out
    }
}

const NAMED_KEYS: &[&str] = &[
    "enter",
    "esc",
    "escape",
    "tab",
    "space",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// Parse a user chord (`ctrl+shift+k`, `alt+enter`, `;`). Rejects empty
/// chords, unknown modifiers, and modifier-only chords with a fix hint.
pub fn parse_key_chord(input: &str) -> Result<KeyChord, String> {
    let input = input.trim().to_ascii_lowercase();
    if input.is_empty() || matches!(input.as_str(), "none" | "off" | "disabled") {
        return Err("empty keybinding (use \"none\" to unbind explicitly)".to_string());
    }
    let mut chord = KeyChord {
        ctrl: false,
        alt: false,
        shift: false,
        cmd: false,
        key: String::new(),
    };
    let parts: Vec<&str> = input.split('+').map(str::trim).collect();
    for (index, part) in parts.iter().enumerate() {
        let is_last = index + 1 == parts.len();
        match *part {
            "ctrl" | "control" => chord.ctrl = true,
            "alt" | "option" | "opt" => chord.alt = true,
            "shift" => chord.shift = true,
            "cmd" | "command" | "super" | "win" | "meta" => chord.cmd = true,
            "" => return Err(format!("malformed keybinding {input:?}: empty segment")),
            key if is_last => chord.key = key.to_string(),
            other => {
                return Err(format!(
                    "unknown modifier {other:?} in {input:?} (modifiers: ctrl, alt, shift, cmd)"
                ));
            }
        }
    }
    if chord.key.is_empty() {
        return Err(format!(
            "keybinding {input:?} has modifiers but no key (e.g. \"ctrl+k\")"
        ));
    }
    if chord.key.chars().count() > 1 && !NAMED_KEYS.contains(&chord.key.as_str()) {
        return Err(format!(
            "unknown key {:?} in {input:?} (named keys: {})",
            chord.key,
            NAMED_KEYS.join(", ")
        ));
    }
    Ok(chord)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingConflict {
    pub chord: String,
    pub actions: Vec<String>,
}

/// Validate a user's action->chord map: parse errors and chords claimed
/// by more than one action. Returns human-readable problems; empty = clean.
pub fn validate_custom_keybindings(bindings: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    let mut by_chord: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (action, raw) in bindings {
        if matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "" | "none" | "off"
        ) {
            continue; // explicit unbind
        }
        match parse_key_chord(raw) {
            Ok(chord) => by_chord
                .entry(chord.canonical())
                .or_default()
                .push(action.clone()),
            Err(error) => problems.push(format!("keybindings.{action}: {error}")),
        }
    }
    for (chord, actions) in by_chord {
        if actions.len() > 1 {
            problems.push(format!(
                "keybinding conflict: {chord} is bound to {} — the later action wins at runtime; unbind one with \"none\"",
                actions.join(", ")
            ));
        }
    }
    problems
}

// ── Vim mode ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VimMode {
    Normal,
    Insert,
    Visual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VimAction {
    None,
    EnterInsert,
    EnterNormal,
    EnterVisual,
    MoveLeft,
    MoveRight,
    MoveWordForward,
    MoveWordBack,
    MoveLineStart,
    MoveLineEnd,
    DeleteChar,
    DeleteWord,
    DeleteLine,
    YankLine,
    Paste,
    Undo,
    OpenLineBelow,
    AppendAfterCursor,
    Submit,
}

/// Minimal modal-editing state machine for the composer: normal/insert/
/// visual with the motions and operators people actually use in a prompt
/// box (`h l w b 0 $ x dw dd yy p u i a o v`, Esc, Enter submits from
/// normal mode). Count prefixes (`3w`) are supported. The host applies
/// the returned action to its text buffer; this type owns no text.
#[derive(Debug, Clone)]
pub struct VimState {
    pub mode: VimMode,
    pending_operator: Option<char>,
    count: Option<usize>,
}

impl Default for VimState {
    fn default() -> Self {
        Self {
            mode: VimMode::Normal,
            pending_operator: None,
            count: None,
        }
    }
}

impl VimState {
    pub fn new(start_insert: bool) -> Self {
        Self {
            mode: if start_insert {
                VimMode::Insert
            } else {
                VimMode::Normal
            },
            ..Self::default()
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self.mode {
            VimMode::Normal => "NORMAL",
            VimMode::Insert => "INSERT",
            VimMode::Visual => "VISUAL",
        }
    }

    /// Feed one key. Returns the action and repeat count.
    pub fn feed(&mut self, key: char) -> (VimAction, usize) {
        let had_count = self.count.is_some();
        let count = self.count.take().unwrap_or(1);
        match self.mode {
            VimMode::Insert => match key {
                '\u{1b}' => {
                    self.mode = VimMode::Normal;
                    (VimAction::EnterNormal, 1)
                }
                _ => (VimAction::None, 1),
            },
            VimMode::Normal | VimMode::Visual => {
                if key.is_ascii_digit() && !(key == '0' && !had_count) {
                    let digit = key as usize - '0' as usize;
                    // `count` holds any previously accumulated prefix (1 when
                    // none); a fresh prefix starts at the digit itself.
                    let accumulated = if had_count {
                        count.saturating_mul(10).saturating_add(digit)
                    } else {
                        digit
                    };
                    self.count = Some(accumulated.min(999));
                    return (VimAction::None, 1);
                }
                if let Some(operator) = self.pending_operator.take() {
                    return (operator_action(operator, key), count);
                }
                match key {
                    '\u{1b}' => {
                        self.mode = VimMode::Normal;
                        (VimAction::EnterNormal, 1)
                    }
                    'i' => {
                        self.mode = VimMode::Insert;
                        (VimAction::EnterInsert, 1)
                    }
                    'a' => {
                        self.mode = VimMode::Insert;
                        (VimAction::AppendAfterCursor, 1)
                    }
                    'o' => {
                        self.mode = VimMode::Insert;
                        (VimAction::OpenLineBelow, 1)
                    }
                    'v' => {
                        self.mode = if self.mode == VimMode::Visual {
                            VimMode::Normal
                        } else {
                            VimMode::Visual
                        };
                        (VimAction::EnterVisual, 1)
                    }
                    'h' => (VimAction::MoveLeft, count),
                    'l' => (VimAction::MoveRight, count),
                    'w' => (VimAction::MoveWordForward, count),
                    'b' => (VimAction::MoveWordBack, count),
                    '0' => (VimAction::MoveLineStart, 1),
                    '$' => (VimAction::MoveLineEnd, 1),
                    'x' => (VimAction::DeleteChar, count),
                    'p' => (VimAction::Paste, count),
                    'u' => (VimAction::Undo, count),
                    'd' | 'y' => {
                        self.pending_operator = Some(key);
                        self.count = Some(count);
                        (VimAction::None, 1)
                    }
                    '\n' | '\r' => (VimAction::Submit, 1),
                    _ => (VimAction::None, 1),
                }
            }
        }
    }
}

fn operator_action(operator: char, key: char) -> VimAction {
    match (operator, key) {
        ('d', 'd') => VimAction::DeleteLine,
        ('d', 'w') => VimAction::DeleteWord,
        ('y', 'y') => VimAction::YankLine,
        _ => VimAction::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_math_matches_wcag_reference() {
        assert!((contrast_ratio((0, 0, 0), (255, 255, 255)) - 21.0).abs() < 0.01);
        assert!((contrast_ratio((255, 255, 255), (255, 255, 255)) - 1.0).abs() < 0.001);
    }

    #[test]
    fn accessibility_packs_pass_contrast_audit() {
        for pack in ACCESSIBILITY_PACKS {
            let findings = audit_theme_contrast(pack);
            assert!(findings.is_empty(), "{}: {findings:?}", pack.id);
        }
        assert!(accessibility_pack("High Contrast Dark").is_some());
        assert!(accessibility_pack("nope").is_none());
    }

    #[test]
    fn css_variables_carry_tokens_and_scale() {
        let css = theme_css_variables(&HIGH_CONTRAST_DARK, 1.3);
        assert!(css.contains("--ac-fg: #ffffff"));
        assert!(css.contains("--ac-surface: #000000"));
        assert!(css.contains("calc(14px * 1.300)"));
        assert_eq!(clamp_font_scale(99.0), 2.0);
        assert_eq!(clamp_font_scale(f64::NAN), 1.0);
        assert_eq!(font_scale_for_name("large"), Some(1.15));
        assert_eq!(font_scale_for_name("bogus"), None);
    }

    #[test]
    fn chord_parsing_canonicalizes_and_rejects() {
        assert_eq!(
            parse_key_chord("Shift+Ctrl+K").unwrap().canonical(),
            "ctrl+shift+k"
        );
        assert_eq!(
            parse_key_chord("alt+enter").unwrap().canonical(),
            "alt+enter"
        );
        assert!(parse_key_chord("ctrl+").is_err());
        assert!(parse_key_chord("hyper+k").is_err());
        assert!(parse_key_chord("ctrl+banana").is_err());
        assert!(parse_key_chord("").is_err());
    }

    #[test]
    fn custom_keybinding_validation_finds_conflicts() {
        let bindings = BTreeMap::from([
            ("scroll_up".to_string(), "ctrl+k".to_string()),
            ("scroll_down".to_string(), "Ctrl+K".to_string()),
            ("open_resume".to_string(), "none".to_string()),
            ("bad".to_string(), "ctrl+banana".to_string()),
        ]);
        let problems = validate_custom_keybindings(&bindings);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("conflict")));
    }

    #[test]
    fn vim_mode_transitions_and_operators() {
        let mut vim = VimState::default();
        assert_eq!(vim.feed('i').0, VimAction::EnterInsert);
        assert_eq!(vim.mode, VimMode::Insert);
        assert_eq!(vim.feed('x').0, VimAction::None); // typing in insert
        assert_eq!(vim.feed('\u{1b}').0, VimAction::EnterNormal);
        assert_eq!(vim.feed('d').0, VimAction::None);
        assert_eq!(vim.feed('d').0, VimAction::DeleteLine);
        assert_eq!(vim.feed('3').0, VimAction::None);
        assert_eq!(vim.feed('w'), (VimAction::MoveWordForward, 3));
        assert_eq!(vim.feed('\n').0, VimAction::Submit);
    }
}
