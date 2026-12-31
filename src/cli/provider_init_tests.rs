//! Coverage for the CLI `ProviderChoice` <-> login-provider catalog wiring.
//!
//! `ProviderChoice` is a hand-maintained clap enum that must stay in lockstep
//! with `PROVIDER_CHOICE_LOGIN_PROVIDERS`; a variant added without its mapping
//! entry silently resolves to `None` at runtime (no compile error), so the
//! round-trip is asserted here instead.

// `ClaudeSubprocess` is deprecated but still enumerated by `value_variants()`,
// so exhaustiveness checks below must be able to name it.
#![allow(deprecated)]

use super::{
    ProviderChoice, choice_for_login_provider, login_provider_choice_mappings,
    login_provider_for_choice, profile_for_choice,
};
use crate::provider_catalog::LoginProviderTarget;
use clap::ValueEnum;

/// Every `ProviderChoice` except the deprecated `ClaudeSubprocess` shim and the
/// synthetic `Auto` selector must map to a catalog login provider.
#[test]
fn every_choice_maps_to_a_login_provider() {
    for choice in ProviderChoice::value_variants() {
        if matches!(
            choice,
            ProviderChoice::Auto | ProviderChoice::ClaudeSubprocess
        ) {
            continue;
        }
        assert!(
            login_provider_for_choice(choice).is_some(),
            "ProviderChoice::{:?} has no PROVIDER_CHOICE_LOGIN_PROVIDERS entry",
            choice
        );
    }
}

#[test]
fn choice_mappings_have_no_duplicate_providers() {
    let mut seen = std::collections::HashSet::new();
    for (choice, provider) in login_provider_choice_mappings() {
        if matches!(choice, ProviderChoice::ClaudeSubprocess) {
            continue;
        }
        assert!(
            seen.insert(provider.id),
            "duplicate login provider id in choice mappings: {}",
            provider.id
        );
    }
}

#[test]
fn dragonmeta_choice_round_trips_through_the_catalog() {
    let provider = login_provider_for_choice(&ProviderChoice::Dragonmeta)
        .expect("dragonmeta choice must map to a login provider");
    assert_eq!(provider.id, "dragonmeta");
    assert_eq!(
        choice_for_login_provider(provider),
        Some(ProviderChoice::Dragonmeta)
    );
    assert_eq!(ProviderChoice::Dragonmeta.as_arg_value(), "dragonmeta");
    let profile = profile_for_choice(&ProviderChoice::Dragonmeta)
        .expect("dragonmeta must map to an OpenAI-compatible profile");
    assert_eq!(profile.id, "dragonmeta");
    // Aliases resolve too.
    for alias in ["dragon", "dragon-meta", "dmeta"] {
        assert_eq!(
            ProviderChoice::from_str(alias, true).ok(),
            Some(ProviderChoice::Dragonmeta),
            "alias {alias} should parse to ProviderChoice::Dragonmeta"
        );
    }
}

#[test]
fn agentrouter_choice_round_trips_through_the_catalog() {
    let provider = login_provider_for_choice(&ProviderChoice::Agentrouter)
        .expect("agentrouter choice must map to a login provider");
    assert_eq!(provider.id, "agentrouter");
    assert_eq!(
        choice_for_login_provider(provider),
        Some(ProviderChoice::Agentrouter)
    );
    assert_eq!(ProviderChoice::Agentrouter.as_arg_value(), "agentrouter");
}

/// AgentRouter is an OpenAI-compatible gateway, so `--provider agentrouter`
/// must resolve to a profile carrying the documented base URL and key slot.
#[test]
fn agentrouter_choice_resolves_to_its_openai_compatible_profile() {
    let profile = profile_for_choice(&ProviderChoice::Agentrouter)
        .expect("agentrouter must resolve to an OpenAI-compatible profile");
    assert_eq!(profile.id, "agentrouter");
    assert_eq!(profile.api_base, "https://agentrouter.org/v1");
    assert_eq!(profile.api_key_env, "AGENTROUTER_API_KEY");
    assert_eq!(profile.env_file, "agentrouter.env");
    assert!(
        profile.requires_api_key,
        "agentrouter gates /v1 on a bearer key"
    );
}

/// The documented CLI aliases must all parse to the same variant.
#[test]
fn agentrouter_cli_aliases_parse() {
    for alias in [
        "agentrouter",
        "agent-router",
        "agentrouter-org",
        "agentrouter-api",
    ] {
        assert_eq!(
            ProviderChoice::from_str(alias, true).ok(),
            Some(ProviderChoice::Agentrouter),
            "alias {} should parse to ProviderChoice::Agentrouter",
            alias
        );
    }
}

#[test]
fn agentrouter_anthropic_choice_round_trips_through_the_catalog() {
    let provider = login_provider_for_choice(&ProviderChoice::AgentrouterAnthropic)
        .expect("agentrouter-anthropic choice must map to a login provider");
    assert_eq!(provider.id, "agentrouter-anthropic");
    assert_eq!(
        choice_for_login_provider(provider),
        Some(ProviderChoice::AgentrouterAnthropic)
    );
    assert_eq!(
        ProviderChoice::AgentrouterAnthropic.as_arg_value(),
        "agentrouter-anthropic"
    );
}

#[test]
fn agentrouter_anthropic_choice_resolves_to_agentrouter_anthropic_target() {
    let provider = login_provider_for_choice(&ProviderChoice::AgentrouterAnthropic)
        .expect("agentrouter-anthropic must resolve to a login provider");
    assert!(matches!(
        provider.target,
        LoginProviderTarget::AgentRouterAnthropic
    ));
}

#[test]
fn agentrouter_anthropic_cli_aliases_parse() {
    for alias in [
        "agentrouter-anthropic",
        "agentrouter-claude",
        "agentrouter-anthropic-api",
        "agent-router-anthropic",
    ] {
        assert_eq!(
            ProviderChoice::from_str(alias, true).ok(),
            Some(ProviderChoice::AgentrouterAnthropic),
            "alias {} should parse to ProviderChoice::AgentrouterAnthropic",
            alias
        );
    }
}

#[test]
fn codecraft_choice_round_trips_through_the_catalog() {
    let provider = login_provider_for_choice(&ProviderChoice::Codecraft)
        .expect("codecraft choice must map to a login provider");
    assert_eq!(provider.id, "codecraft");
    assert_eq!(
        choice_for_login_provider(provider),
        Some(ProviderChoice::Codecraft)
    );
    assert_eq!(ProviderChoice::Codecraft.as_arg_value(), "codecraft");
}

/// CodeCraft is an OpenAI-compatible gateway, so `--provider codecraft`
/// must resolve to a profile carrying the documented base URL and key slot.
#[test]
fn codecraft_choice_resolves_to_its_openai_compatible_profile() {
    let profile = profile_for_choice(&ProviderChoice::Codecraft)
        .expect("codecraft must resolve to an OpenAI-compatible profile");
    assert_eq!(profile.id, "codecraft");
    assert_eq!(profile.api_base, "https://codecraftapi.com/v1");
    assert_eq!(profile.api_key_env, "CODECRAFT_API_KEY");
    assert_eq!(profile.env_file, "codecraft.env");
    assert!(
        profile.requires_api_key,
        "codecraft gates /v1 on a bearer key"
    );
}

#[test]
fn codecraft_cli_aliases_parse() {
    for alias in ["codecraft", "codecraft-api", "codecraft-api-key"] {
        assert_eq!(
            ProviderChoice::from_str(alias, true).ok(),
            Some(ProviderChoice::Codecraft),
            "alias {} should parse to ProviderChoice::Codecraft",
            alias
        );
    }
}

#[test]
fn unikey_choice_round_trips_through_the_catalog() {
    let provider = login_provider_for_choice(&ProviderChoice::Unikey)
        .expect("unikey choice must map to a login provider");
    assert_eq!(provider.id, "unikey");
    assert_eq!(
        choice_for_login_provider(provider),
        Some(ProviderChoice::Unikey)
    );
    assert_eq!(ProviderChoice::Unikey.as_arg_value(), "unikey");
}

/// UniKey is an OpenAI-compatible gateway, so `--provider unikey`
/// must resolve to a profile carrying the documented base URL and key slot.
#[test]
fn unikey_choice_resolves_to_its_openai_compatible_profile() {
    let profile = profile_for_choice(&ProviderChoice::Unikey)
        .expect("unikey must resolve to an OpenAI-compatible profile");
    assert_eq!(profile.id, "unikey");
    assert_eq!(profile.api_base, "https://www.getunikey.ai/v1");
    assert_eq!(profile.api_key_env, "UNIKEY_API_KEY");
    assert_eq!(profile.env_file, "unikey.env");
    assert_eq!(profile.default_model, Some("gpt-5.2"));
    assert!(profile.requires_api_key, "unikey gates /v1 on a bearer key");
}

#[test]
fn unikey_cli_aliases_parse() {
    for alias in ["unikey", "getunikey", "unikey-ai"] {
        assert_eq!(
            ProviderChoice::from_str(alias, true).ok(),
            Some(ProviderChoice::Unikey),
            "alias {} should parse to ProviderChoice::Unikey",
            alias
        );
    }
}

#[test]
fn aiapi_network_choice_round_trips_and_boots_its_profile() {
    let provider = login_provider_for_choice(&ProviderChoice::AiapiNetwork)
        .expect("aiapi-network choice must map to a login provider");
    assert_eq!(
        choice_for_login_provider(provider),
        Some(ProviderChoice::AiapiNetwork)
    );
    let profile = profile_for_choice(&ProviderChoice::AiapiNetwork)
        .expect("aiapi-network must resolve to an OpenAI-compatible profile");
    assert_eq!(profile.id, ProviderChoice::AiapiNetwork.as_arg_value());
    for name in ["aiapi-network", "aiapi.network"] {
        assert_eq!(
            ProviderChoice::from_str(name, true).ok(),
            Some(ProviderChoice::AiapiNetwork)
        );
    }
}

#[test]
fn orcarouter_choices_cover_both_login_paths() {
    let api = login_provider_for_choice(&ProviderChoice::Orcarouter)
        .expect("orcarouter choice must map to a login provider");
    assert_eq!(api.id, "orcarouter");
    assert!(matches!(
        api.target,
        LoginProviderTarget::OpenAiCompatible(profile) if profile.id == "orcarouter"
    ));
    assert_eq!(ProviderChoice::Orcarouter.as_arg_value(), "orcarouter");

    let oauth = login_provider_for_choice(&ProviderChoice::OrcarouterOauth)
        .expect("orcarouter-oauth choice must map to a login provider");
    assert_eq!(oauth.id, "orcarouter-oauth");
    assert!(matches!(oauth.target, LoginProviderTarget::OrcaRouterOAuth));
    assert_eq!(
        ProviderChoice::OrcarouterOauth.as_arg_value(),
        "orcarouter-oauth"
    );

    // Both choices boot the same inference profile; only the login differs.
    for choice in [ProviderChoice::Orcarouter, ProviderChoice::OrcarouterOauth] {
        assert_eq!(
            profile_for_choice(&choice)
                .expect("orcarouter choices expose the shared inference profile")
                .id,
            "orcarouter"
        );
        assert_eq!(
            choice_for_login_provider(login_provider_for_choice(&choice).expect("mapped provider")),
            Some(choice)
        );
    }
    assert_ne!(api.id, oauth.id);

    for (alias, expected) in [
        ("orca-router", ProviderChoice::Orcarouter),
        ("orca-router-auth", ProviderChoice::OrcarouterOauth),
    ] {
        assert_eq!(
            ProviderChoice::from_str(alias, true).ok(),
            Some(expected),
            "alias {} should parse to {:?}",
            alias,
            expected
        );
    }
}
