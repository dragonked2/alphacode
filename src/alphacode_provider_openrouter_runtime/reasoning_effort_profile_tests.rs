use super::OpenRouterProvider;

#[test]
fn default_effort_clears_every_supported_wire_vocabulary() {
    for value in ["default", " AUTO "] {
        assert_eq!(OpenRouterProvider::normalize_reasoning_effort(value), None);
        assert_eq!(
            OpenRouterProvider::normalize_openai_reasoning_effort(value),
            None
        );
        assert_eq!(
            OpenRouterProvider::normalize_unified_reasoning_effort(value),
            None
        );
    }
}

#[test]
fn dragonmeta_and_deepseek_profiles_support_reasoning_effort() {
    // The Alpha local endpoint accepts the standard `reasoning_effort`
    // request field, so the DeepSeek-style ladder must be offered there.
    assert!(OpenRouterProvider::profile_supports_reasoning_effort(Some(
        "deepseek"
    )));
    assert!(OpenRouterProvider::profile_supports_reasoning_effort(Some(
        "dragonmeta"
    )));
    assert!(OpenRouterProvider::profile_supports_reasoning_effort(Some(
        "DRAGONMETA"
    )));
    assert!(!OpenRouterProvider::profile_supports_reasoning_effort(
        Some("comtegra")
    ));
    assert!(!OpenRouterProvider::profile_supports_reasoning_effort(None));
}
