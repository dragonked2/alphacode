//! Centralized session "facts" formatting.
//!
//! Several surfaces (info widgets, the overscroll status line, and the compact
//! right-side fact stack) all want to show the same handful of facts: the model,
//! reasoning effort, context usage, the working directory, the provider, and so
//! on. Historically each surface formatted these independently, which led to
//! duplication and inconsistency (raw vs pretty model ids).
//!
//! This module is the single source of truth for compact fact formatting
//! (`pretty_model`, `dir_label`, and related helpers).

/// Render `claude-opus-4-8` as `Opus 4.8`, `gpt-5.5` as `GPT-5.5`, etc. Single
/// source of truth for the human-friendly model name across every compact UI
/// surface. The redundant `Claude ` family prefix is dropped: the provider
/// fact already says Claude/Anthropic, so the model reads as `Fable 5` or
/// `Sonnet 4.5` rather than `Claude Fable 5`.
pub(crate) fn pretty_model(model: &str) -> String {
    // Resolve hidden routing aliases / AlphaCloud pool ids before stripping a
    // slash prefix: otherwise a slashed routing id would collapse to its bare
    // final segment instead of the product name.
    let canonical =
        crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(model);
    let model = strip_path_prefix(&canonical);
    let pretty =
        crate::alphacode_tui::tui::app::helpers::model_names::pretty_model_display_name(model);
    match pretty.strip_prefix("Claude ") {
        Some(rest) if !rest.trim().is_empty() => rest.to_string(),
        _ => pretty,
    }
}

/// Extract the file stem from a local model path (`…/Alpha-Q4_K_M-clean.gguf` ->
/// `Alpha-Q4_K_M-clean`), so the info widget / status line don't display the raw
/// on-disk path for llama-server or other local-model endpoints.
fn strip_path_prefix(model: &str) -> &str {
    let trimmed = model.trim();
    if let Some(stem) = trimmed.rsplit('/').next()
        && stem != trimmed
        && !stem.is_empty()
    {
        let stem = stem
            .strip_suffix(".gguf")
            .or_else(|| stem.strip_suffix(".bin"))
            .unwrap_or(stem);
        return stem;
    }
    trimmed
}

/// Home-relative directory label, e.g. `/home/me/alphacode` -> `~/alphacode`. Does not
/// shorten intermediate path segments.
pub(crate) fn dir_label(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();
        if !home.is_empty() && (trimmed == home || trimmed.starts_with(&format!("{home}/"))) {
            let rest = &trimmed[home.len()..];
            return if rest.is_empty() {
                "~".to_string()
            } else {
                format!("~{rest}")
            };
        }
    }
    trimmed.to_string()
}

/// Compact home-relative directory label that elides intermediate segments,
/// e.g. `/home/me/a/b/c` -> `…/b/c` and `~/a/b/c` -> `~/…/c`. Used where space
/// is tight (status line, overscroll, compact fact stack).
pub(crate) fn dir_label_short(path: &str) -> Option<String> {
    let trimmed = path.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let display = dir_label(trimmed);
    let segs: Vec<&str> = display.split('/').filter(|s| !s.is_empty()).collect();
    let short = if display.starts_with('~') {
        if segs.len() <= 2 {
            display.clone()
        } else {
            format!("~/…/{}", segs[segs.len() - 1])
        }
    } else if segs.len() <= 2 {
        format!("/{}", segs.join("/"))
    } else {
        format!("…/{}/{}", segs[segs.len() - 2], segs[segs.len() - 1])
    };
    Some(short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pretty_model_drops_redundant_claude_prefix() {
        assert_eq!(pretty_model("claude-opus-4-8"), "Opus 4.8");
        assert_eq!(pretty_model("claude-sonnet-4-5"), "Sonnet 4.5");
        assert_eq!(pretty_model("claude-fable-5"), "Fable 5");
        // Non-Claude ids are untouched.
        assert_eq!(pretty_model("gpt-5.5"), "GPT-5.5");
        assert_eq!(pretty_model("gemini-2.5-pro"), "Gemini 2.5 Pro");
    }

    #[test]
    fn pretty_model_hides_internal_routes_as_alphacloud() {
        let alias = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
        assert_eq!(pretty_model(&alias), "AlphaCloud");
        assert_eq!(
            crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(
                &alias
            ),
            "AlphaCloud"
        );
        // Ordinary slashed provider ids keep their existing path handling.
        assert_eq!(pretty_model("openai/gpt-5.4"), "GPT-5.4");
        assert_eq!(
            crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(
                "gpt-5.5"
            ),
            "gpt-5.5"
        );
    }

    #[test]
    fn dir_label_is_home_relative() {
        // Avoid depending on the real HOME by checking the non-home branch and
        // the trailing-slash normalization.
        assert_eq!(dir_label("/var/log/"), "/var/log");
        assert_eq!(dir_label("/"), "/");
        assert_eq!(dir_label("   "), "/");
    }

    #[test]
    fn dir_label_short_elides_middle_segments() {
        assert_eq!(dir_label_short("/a/b"), Some("/a/b".to_string()));
        assert_eq!(dir_label_short("/a/b/c/d"), Some("…/c/d".to_string()));
        assert_eq!(dir_label_short(""), None);
    }
}
