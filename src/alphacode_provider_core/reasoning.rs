//! Shared reasoning-effort ladders.
//!
//! Keep these in provider-core so provider runtimes and UI clients expose the
//! same ordered values. `swarm` and `swarm-deep` are Alphacode UI sentinels rather
//! than wire-level provider values, but they belong in the selectable ladder.

/// OpenAI Responses API effort levels, followed by Alphacode's swarm modes.
pub const OPENAI_SELECTABLE_EFFORTS: &[&str] = &[
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "swarm",
    "swarm-deep",
];

/// OpenRouter's unified reasoning effort levels.
///
/// OpenRouter currently treats `max` as an alias for `xhigh`, so it is not a
/// separate rung in this ladder.
pub const OPENROUTER_SELECTABLE_EFFORTS: &[&str] = &[
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "swarm",
    "swarm-deep",
];

/// Direct DeepSeek effort levels, followed by Alphacode's swarm modes.
pub const DEEPSEEK_SELECTABLE_EFFORTS: &[&str] = &[
    "none",
    "low",
    "medium",
    "high",
    "max",
    "swarm",
    "swarm-deep",
];

/// Convert a provider-advertised OpenAI/OpenRouter effort into the canonical
/// static value used by the provider trait.
pub fn canonical_reasoning_effort(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Some("none"),
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

/// The strongest rung of `efforts` that is an ordinary reasoning level.
///
/// Alphacode's product stance is quality first: when the user has not chosen
/// an effort, the agent reasons as hard as the route allows and the user steps
/// *down* for speed, instead of starting cheap and silently degrading answer
/// quality. The `swarm`/`swarm-deep` sentinels are UI modes rather than wire
/// levels, so they are skipped here.
pub fn strongest_selectable_effort(efforts: &[&str]) -> Option<&'static str> {
    efforts
        .iter()
        .rev()
        .find(|effort| !matches!(**effort, "swarm" | "swarm-deep"))
        .and_then(|effort| canonical_reasoning_effort(effort))
}

/// Strongest ordinary effort at or below `ceiling`, per the given ladder.
///
/// Used where a route cannot honour the full ladder (`max` exists on OpenAI
/// Responses but not on OpenRouter): the default stays as high as that route
/// can actually accept instead of collapsing to a mid rung.
pub fn strongest_effort_within(efforts: &[&str], ceiling: &str) -> Option<&'static str> {
    let ceiling = canonical_reasoning_effort(ceiling)?;
    let limit = efforts
        .iter()
        .position(|effort| effort.eq_ignore_ascii_case(ceiling))?;
    let mut allowed: Vec<&str> = efforts[..=limit].to_vec();
    while let Some(last) = allowed.last().copied() {
        if matches!(last, "swarm" | "swarm-deep") {
            allowed.pop();
        } else {
            break;
        }
    }
    strongest_selectable_effort(&allowed)
}

/// Step a capability-provided ladder without wrapping or inventing a swarm
/// selection when the current provider default is unknown.
pub fn next_effort_index(efforts: &[&str], current: Option<&str>, direction: i8) -> Option<usize> {
    let known = current.and_then(|current| {
        efforts
            .iter()
            .position(|effort| effort.eq_ignore_ascii_case(current.trim()))
    });
    let ordinary = |effort: &&str| !matches!(*effort, "swarm" | "swarm-deep");
    let anchor = known
        // Quality first: an unknown current effort anchors at the strongest
        // rung the route offers, so the first step *down* is a deliberate user
        // choice rather than the machine's default.
        .or_else(|| efforts.iter().rposition(&ordinary))
        .or_else(|| efforts.iter().position(ordinary))?;
    let next = if direction > 0 {
        anchor.saturating_add(1).min(efforts.len() - 1)
    } else if direction < 0 {
        anchor.saturating_sub(1)
    } else {
        anchor
    };
    if known.is_none() && !ordinary(&efforts[next]) {
        Some(anchor)
    } else {
        Some(next)
    }
}

/// Infer the selectable effort ladder when only provider/model identity is
/// available, such as in a remote TUI session.
pub fn inferred_reasoning_efforts(
    provider_name: Option<&str>,
    model_name: Option<&str>,
) -> Vec<&'static str> {
    let provider = provider_name.unwrap_or_default().to_ascii_lowercase();
    let model = model_name.unwrap_or_default().to_ascii_lowercase();

    if provider.contains("openrouter") {
        return OPENROUTER_SELECTABLE_EFFORTS.to_vec();
    }

    let is_openai_model = model.starts_with("gpt-")
        || model.starts_with("o1")
        || model.starts_with("o3")
        || model.starts_with("o4")
        || model.starts_with("o5");

    // The model picker calls this with a route's *api_method* as the provider
    // name, so `openai-compatible:<profile>` means "named direct
    // OpenAI-compatible endpoint". Such an endpoint only honours
    // `reasoning_effort` for the runtimes that actually implement it: the
    // OpenAI vocabulary for OpenAI/Anthropic model ids, DeepSeek's for DeepSeek.
    // Fan-out used to be unconditional, which invented `<model> (none..max)` rows
    // for every Qwen/Llama/GLM route on a direct endpoint - and because a plain
    // row is only emitted for an effort-less route, the model id then vanished
    // from `/model` entirely.
    if provider.starts_with("openai-compatible:") {
        if provider.contains("deepseek")
            || model.contains("deepseek")
            || provider == "openai-compatible:dragonmeta"
        {
            return DEEPSEEK_SELECTABLE_EFFORTS.to_vec();
        }
        return if is_openai_model || model.starts_with("claude-") {
            OPENAI_SELECTABLE_EFFORTS.to_vec()
        } else {
            Vec::new()
        };
    }

    if provider.contains("deepseek") || model.contains("deepseek") {
        return DEEPSEEK_SELECTABLE_EFFORTS.to_vec();
    }

    // The Alpha local endpoint (DragonMeta) and GLM-family models accept the
    // standard `reasoning_effort` field, so expose the same selectable ladder
    // as DeepSeek for them (the Alpha server serves a GLM-5.2-based model).
    if provider.contains("dragonmeta") || model.contains("glm") || model == "alpha" {
        return DEEPSEEK_SELECTABLE_EFFORTS.to_vec();
    }

    if provider.contains("openai-compatible") {
        return OPENAI_SELECTABLE_EFFORTS.to_vec();
    }

    let is_anthropic = provider.contains("anthropic")
        || provider.contains("claude")
        || model.starts_with("claude-");
    if is_anthropic {
        let caps = crate::alphacode_provider_core::anthropic_reasoning_caps(&model);
        if !caps.supports_reasoning_effort() {
            return Vec::new();
        }
        let mut efforts = vec!["none", "low", "medium", "high"];
        if caps.xhigh_effort {
            efforts.push("xhigh");
        }
        if caps.max_effort {
            efforts.push("max");
        }
        efforts.extend(["swarm", "swarm-deep"]);
        return efforts;
    }

    let is_openai = provider.contains("openai") || provider.contains("codex") || is_openai_model;
    if is_openai {
        // Match the direct runtime: API-only Pro models do not accept every
        // effort in the generic ladder. Remote cycling must not offer rungs
        // that the server immediately rejects.
        let canonical = crate::alphacode_provider_core::model_id::canonical(&model);
        if crate::alphacode_provider_core::is_openai_api_only_pro_model(&canonical) {
            return if canonical.starts_with("gpt-5-pro") {
                vec!["high", "swarm", "swarm-deep"]
            } else {
                vec!["medium", "high", "xhigh", "swarm", "swarm-deep"]
            };
        }
        return OPENAI_SELECTABLE_EFFORTS.to_vec();
    }

    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_steps_are_bounded_and_unknown_defaults_do_not_enable_swarm() {
        // An unknown current effort anchors at the strongest ordinary rung
        // (`max`, index 6) rather than a mid-ladder rung.
        assert_eq!(
            next_effort_index(OPENAI_SELECTABLE_EFFORTS, None, 1),
            Some(6)
        );
        assert_eq!(
            next_effort_index(OPENAI_SELECTABLE_EFFORTS, Some("auto"), -1),
            Some(5)
        );
        assert_eq!(
            next_effort_index(OPENAI_SELECTABLE_EFFORTS, Some(" HIGH "), 1),
            Some(5)
        );
        assert_eq!(
            next_effort_index(&["high", "swarm", "swarm-deep"], None, 1),
            Some(0)
        );
        assert_eq!(
            next_effort_index(&["high", "swarm", "swarm-deep"], Some("high"), 1),
            Some(1)
        );
        assert_eq!(
            next_effort_index(OPENAI_SELECTABLE_EFFORTS, Some("none"), -1),
            Some(0)
        );
        assert_eq!(next_effort_index(&[], None, 1), None);
        assert_eq!(next_effort_index(&["swarm", "swarm-deep"], None, 1), None);
    }

    #[test]
    fn provider_ladders_preserve_distinct_max_semantics() {
        assert_eq!(
            inferred_reasoning_efforts(Some("openai"), Some("gpt-5.4")),
            OPENAI_SELECTABLE_EFFORTS
        );
        assert!(OPENAI_SELECTABLE_EFFORTS.contains(&"max"));
        assert!(OPENAI_SELECTABLE_EFFORTS.contains(&"minimal"));
        assert!(OPENROUTER_SELECTABLE_EFFORTS.contains(&"minimal"));
        assert!(!OPENROUTER_SELECTABLE_EFFORTS.contains(&"max"));
        assert!(DEEPSEEK_SELECTABLE_EFFORTS.contains(&"max"));
        assert_eq!(
            inferred_reasoning_efforts(Some("openai-compatible:custom"), Some("gpt-5.6")),
            OPENAI_SELECTABLE_EFFORTS,
            "direct OpenAI-compatible runtimes use the OpenAI reasoning_effort vocabulary"
        );
    }

    #[test]
    fn anthropic_ladder_comes_from_model_capabilities() {
        assert_eq!(
            inferred_reasoning_efforts(Some("anthropic"), Some("claude-sonnet-4-6")),
            vec![
                "none",
                "low",
                "medium",
                "high",
                "max",
                "swarm",
                "swarm-deep"
            ]
        );
        assert_eq!(
            inferred_reasoning_efforts(Some("anthropic"), Some("claude-opus-4-7")),
            vec![
                "none",
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "swarm",
                "swarm-deep"
            ]
        );
    }

    #[test]
    fn remote_pro_ladders_match_the_direct_runtime() {
        assert_eq!(
            inferred_reasoning_efforts(Some("openai"), Some("gpt-5-pro")),
            vec!["high", "swarm", "swarm-deep"]
        );
        assert_eq!(
            inferred_reasoning_efforts(Some("openai"), Some("gpt-5.4-pro")),
            vec!["medium", "high", "xhigh", "swarm", "swarm-deep"]
        );
    }

    #[test]
    fn named_dragonmeta_routes_keep_effort_without_inventing_other_glm_variants() {
        assert_eq!(
            inferred_reasoning_efforts(Some("openai-compatible:dragonmeta"), Some("z-ai/glm-5.2")),
            DEEPSEEK_SELECTABLE_EFFORTS
        );
        assert_eq!(
            inferred_reasoning_efforts(Some("openai-compatible:dragonmeta"), Some("alpha")),
            DEEPSEEK_SELECTABLE_EFFORTS
        );
        assert!(
            inferred_reasoning_efforts(Some("openai-compatible:comtegra"), Some("glm-51-nvfp4"))
                .is_empty()
        );
    }

    #[test]
    fn dragonmeta_and_glm_models_use_deepseek_style_ladder() {
        // The Alpha local endpoint exposes the same `reasoning_effort` field
        // vocabulary as DeepSeek, so the remote picker must offer that ladder.
        assert_eq!(
            inferred_reasoning_efforts(Some("dragonmeta"), Some("alpha")),
            DEEPSEEK_SELECTABLE_EFFORTS
        );
        assert_eq!(
            inferred_reasoning_efforts(Some("openai-compatible"), Some("z-ai/glm-5.2")),
            DEEPSEEK_SELECTABLE_EFFORTS
        );
        assert_eq!(
            inferred_reasoning_efforts(Some("deepseek"), Some("deepseek-chat")),
            DEEPSEEK_SELECTABLE_EFFORTS
        );
    }
}
