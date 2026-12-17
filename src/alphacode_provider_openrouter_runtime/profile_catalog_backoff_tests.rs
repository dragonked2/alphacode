use super::MODEL_CATALOG_REFRESH_RETRY_SECS;
use super::catalog_refresh::{
    profile_catalog_retry_delay_secs, profile_catalog_retry_delay_secs_for_profile,
};

#[test]
fn healthy_profile_uses_base_retry_interval() {
    assert_eq!(
        profile_catalog_retry_delay_secs(0),
        MODEL_CATALOG_REFRESH_RETRY_SECS
    );
}

#[test]
fn repeated_failures_back_off_exponentially_and_cap() {
    assert_eq!(
        profile_catalog_retry_delay_secs(1),
        MODEL_CATALOG_REFRESH_RETRY_SECS * 2
    );
    assert_eq!(
        profile_catalog_retry_delay_secs(3),
        MODEL_CATALOG_REFRESH_RETRY_SECS * 8
    );
    // Capped at two hours no matter how many failures accumulate.
    assert_eq!(profile_catalog_retry_delay_secs(20), 2 * 60 * 60);
}

#[test]
fn local_profiles_retry_catalog_discovery_quickly() {
    assert_eq!(
        profile_catalog_retry_delay_secs_for_profile("lmstudio", 0),
        15
    );
    assert_eq!(
        profile_catalog_retry_delay_secs_for_profile("ollama", 1),
        15
    );
    assert_eq!(
        profile_catalog_retry_delay_secs_for_profile("dragonmeta", 0),
        15
    );
    assert_eq!(
        profile_catalog_retry_delay_secs_for_profile("ollama", 20),
        15
    );
    assert_eq!(
        profile_catalog_retry_delay_secs_for_profile("deepseek", 0),
        MODEL_CATALOG_REFRESH_RETRY_SECS
    );
}
