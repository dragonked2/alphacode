//! First-run guidance printed after configuring a local OpenAI-compatible
//! endpoint.
//!
//! Extracted from `login.rs` so the copy is testable and the already-oversized
//! parent file keeps shrinking rather than growing.

/// The "what do I run now" line for a provider that needs no API key.
///
/// Ollama and LM Studio both require a separate model-loading step, so a generic
/// hint sends people to a run command that fails with an unknown model.
pub(super) fn local_endpoint_hint(provider_id: &str) -> String {
    match provider_id {
        "ollama" => "Next step: install a model with `ollama pull llama3.2`, then run \
             `alphacode --provider ollama --model llama3.2 run 'hello'`."
            .to_string(),
        "lmstudio" => {
            "Next step: load a chat model in LM Studio's Local Server, then run alphacode \
             with that exact model id, for example \
             `alphacode --provider lmstudio --model <model-id> run 'hello'`."
                .to_string()
        }
        "dragonmeta" => {
            "Next step: start the Alpha server with `alpha serve` in your ember project, \
             then run `alphacode --provider dragonmeta --model alpha run 'hello'`."
                .to_string()
        }
        other => format!(
            "Next step: run alphacode with a model available on this endpoint, for example \
             `alphacode --provider {} --model <model-id> run 'hello'`.",
            other
        ),
    }
}

/// Guidance when the user backs out of the provider picker. Skipping is a
/// legitimate choice, but it must not be a dead end: name the re-entry
/// commands instead of leaving a bare "Login skipped."
pub(super) fn login_skipped_hint() -> &'static str {
    "Login skipped. Next step: run `alphacode quickstart` for the 60-second      setup guide, `alphacode login` when you're ready to connect a provider,      or `alphacode doctor` to check what's already configured."
}

/// Guidance after credentials were saved but not yet verified (for example
/// `--no-validate`, or a key flow that defers checking). Names a verify-now
/// command so failure surfaces here, not mid-first-prompt.
pub(super) fn saved_key_verify_hint(provider_id: &str) -> String {
    format!(
        "Next step: verify this credential now with `alphacode auth doctor {provider_id} --validate`, \
         or just start with `alphacode` and send a first prompt."
    )
}

/// Guidance for a completed login. `validated` distinguishes "we already
/// proved this credential works" from "saved, not checked yet".
pub(super) fn login_completed_hint(provider_id: &str, validated: bool) -> String {
    if validated {
        format!(
            "Next step: run `alphacode` to start chatting, or \
             `alphacode run 'hello'` for a one-shot check. \
             If anything looks off, `alphacode doctor` diagnoses setup problems."
        )
    } else {
        saved_key_verify_hint(provider_id)
    }
}

/// Guidance after importing existing logins from other tools.
pub(super) fn imported_logins_hint(count: usize) -> String {
    format!(
        "Imported {count} existing auth source(s). Next step: run `alphacode` \
         to start chatting, or `alphacode auth doctor --validate` to verify \
         the imported credentials first."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_and_lmstudio_get_their_own_model_loading_step() {
        let ollama = local_endpoint_hint("ollama");
        assert!(ollama.contains("ollama pull"), "{ollama}");
        let lmstudio = local_endpoint_hint("lmstudio");
        assert!(lmstudio.contains("Local Server"), "{lmstudio}");
    }

    // Verify the extracted next-step hints are byte-identical to what login.rs
    // printed before extraction. A `\` line continuation swallows the newline *and*
    // the following indentation, so a mis-indented continuation silently changes
    // user-facing text while still compiling.
    #[test]
    fn extracted_hints_match_the_strings_login_printed_before_extraction() {
        assert_eq!(
            local_endpoint_hint("ollama"),
            "Next step: install a model with `ollama pull llama3.2`, then run `alphacode --provider ollama --model llama3.2 run 'hello'`."
        );
        assert_eq!(
            local_endpoint_hint("lmstudio"),
            "Next step: load a chat model in LM Studio's Local Server, then run alphacode with that exact model id, for example `alphacode --provider lmstudio --model <model-id> run 'hello'`."
        );
        assert_eq!(
            local_endpoint_hint("ollama-turbo"),
            "Next step: run alphacode with a model available on this endpoint, for example `alphacode --provider ollama-turbo --model <model-id> run 'hello'`."
        );
    }

    #[test]
    fn skipped_login_names_reentry_commands() {
        let hint = login_skipped_hint();
        assert!(hint.contains("alphacode quickstart"), "{hint}");
        assert!(hint.contains("alphacode login"), "{hint}");
        assert!(hint.contains("alphacode doctor"), "{hint}");
    }

    #[test]
    fn saved_key_hint_offers_verify_now_for_that_provider() {
        let hint = saved_key_verify_hint("orcarouter");
        assert!(
            hint.contains("alphacode auth doctor orcarouter --validate"),
            "{hint}"
        );
    }

    #[test]
    fn completed_login_hint_distinguishes_validated_from_unchecked() {
        let validated = login_completed_hint("openai", true);
        assert!(validated.contains("run `alphacode`"), "{validated}");
        assert!(validated.contains("alphacode doctor"), "{validated}");
        let unchecked = login_completed_hint("openai", false);
        assert!(
            unchecked.contains("auth doctor openai --validate"),
            "{unchecked}"
        );
    }

    #[test]
    fn imported_logins_hint_counts_and_points_at_verification() {
        let hint = imported_logins_hint(2);
        assert!(hint.contains("Imported 2"), "{hint}");
        assert!(hint.contains("auth doctor --validate"), "{hint}");
    }

    #[test]
    fn unknown_providers_get_a_generic_hint_naming_themselves() {
        let hint = local_endpoint_hint("my-endpoint");
        assert!(hint.contains("--provider my-endpoint"), "{hint}");
        // A generic hint must not send people to another vendor's CLI.
        assert!(!hint.contains("ollama pull"), "{hint}");
    }
}
