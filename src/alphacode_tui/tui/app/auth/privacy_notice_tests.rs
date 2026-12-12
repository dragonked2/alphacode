use super::GRAPHROUTER_PRIVACY_NOTICE;

#[test]
fn graphrouter_privacy_notice_covers_remote_data_use() {
    for phrase in [
        "remote model service",
        "prompt and relevant conversation context",
        "improve or train models",
        "passwords, API keys",
        "switch to a local model",
    ] {
        assert!(
            GRAPHROUTER_PRIVACY_NOTICE.contains(phrase),
            "missing {phrase}"
        );
    }
    assert!(!GRAPHROUTER_PRIVACY_NOTICE.contains("http://"));
    assert!(!GRAPHROUTER_PRIVACY_NOTICE.contains("https://"));
}
