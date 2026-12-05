//! Canonical user-facing messages for provider error states (v1.1.36 N-9).
//!
//! Every failure state a user can hit gets exactly one message: what
//! happened, whether it is temporary or final, and what to do next. No
//! state may reuse another state's message — a rate limit that reads like
//! a quota exhaustion (or vice versa) sends the user to the wrong fix.
//!
//! Some states are produced by dedicated paths whose texts are pinned by
//! their own tests (the guardrail / empty-response notices in the agent's
//! recovery module, the partial-resume status line, the account-switch
//! offer). Those canonical texts are recorded here as the state's message
//! so the full set can be audited — and snapshot-tested for distinctness —
//! in one place. The remaining states' guidance is emitted from this
//! module directly by the terminal-error funnel.

/// The failure states with a canonical user-facing message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorState {
    /// Provider rate-control limit (HTTP 429 with rate-limit semantics).
    RateControlLimit,
    /// The conversation no longer fits the model's context window.
    ContextLimit,
    /// The provider returned an empty response.
    EmptyResponse,
    /// A provider guardrail / refusal stopped the response.
    GuardrailStop,
    /// A partial response was preserved and the turn is resuming.
    PartialResponseResume,
    /// The turn is being resent on a different account/route.
    AccountSwitch,
    /// Out of quota or credit: waiting cannot help.
    HardQuota,
    /// A temporary provider-side limit that clears on its own.
    TemporaryLimit,
    /// The credential was rejected (expired, revoked, or wrong).
    CredentialProblem,
}

impl ErrorState {
    pub const ALL: [ErrorState; 9] = [
        ErrorState::RateControlLimit,
        ErrorState::ContextLimit,
        ErrorState::EmptyResponse,
        ErrorState::GuardrailStop,
        ErrorState::PartialResponseResume,
        ErrorState::AccountSwitch,
        ErrorState::HardQuota,
        ErrorState::TemporaryLimit,
        ErrorState::CredentialProblem,
    ];

    /// The state's canonical message. `{}` placeholders, where present,
    /// are filled by the producing path (stop reason, wait seconds,
    /// account label); the wording around them is fixed.
    pub fn message(self) -> &'static str {
        match self {
            ErrorState::RateControlLimit => {
                "Rate limit reached: the provider is limiting how fast requests can be sent. This is temporary and clears on its own — wait a moment, then resume."
            }
            ErrorState::ContextLimit => {
                "Context limit reached. Use /compact to reduce context or /fix to recover into a new session."
            }
            ErrorState::EmptyResponse => {
                "The model ended its turn without any visible output. The provider returned an empty response; this is usually a transient upstream failure rather than a content filter. Retrying the request may help."
            }
            ErrorState::GuardrailStop => {
                "Provider guardrail stopped the response. The model declined to answer this request. Rephrasing, narrowing the request, or providing more context may help."
            }
            ErrorState::PartialResponseResume => {
                "The previous response was interrupted; the partial output is saved in the session and the turn is resuming from it — no completed work is repeated."
            }
            ErrorState::AccountSwitch => {
                "Switching accounts and resending the turn on the new account; the conversation is unchanged."
            }
            ErrorState::HardQuota => {
                "Out of quota or credit: this is final until credit is added or a different account is used. Retrying the same request will not help."
            }
            ErrorState::TemporaryLimit => {
                "The provider reported a temporary limit (busy or overloaded). This clears on its own — wait a moment, then resume."
            }
            ErrorState::CredentialProblem => {
                "The saved credential was rejected (expired, revoked, or incorrect). This is final until you log in again or fix the credential — run `alphacode auth doctor` to check it."
            }
        }
    }

    /// Short guidance appended to a terminal error report for the states
    /// the error funnel owns. States produced by dedicated paths return
    /// `None` here: their own message (see [`Self::message`]) is what the
    /// user sees, and appending a second text would double-report.
    pub fn funnel_guidance(self) -> Option<&'static str> {
        match self {
            ErrorState::RateControlLimit => {
                Some("This is a temporary rate limit; it clears on its own.")
            }
            ErrorState::HardQuota => Some(
                "This is final: the account is out of quota or credit — retrying will not help until credit is added or the account is switched.",
            ),
            ErrorState::TemporaryLimit => {
                Some("This is a temporary provider limit; it clears on its own.")
            }
            ErrorState::CredentialProblem => Some(
                "This is final: the credential was rejected — log in again or run `alphacode auth doctor` to check it.",
            ),
            _ => None,
        }
    }
}

/// Classify a terminal provider error into its canonical state, reusing
/// the existing predicates (hard-quota codes, credential markers) rather
/// than re-deriving them. Returns `None` for errors that match no state —
/// those keep the generic report.
pub fn classify_error(error: &str) -> Option<ErrorState> {
    let lower = error.to_ascii_lowercase();
    if super::retry::is_hard_quota_error(&lower) {
        return Some(ErrorState::HardQuota);
    }
    if super::fallback_pick::error_looks_like_credential_failure(error) {
        return Some(ErrorState::CredentialProblem);
    }
    if super::retry::embedded_http_status(error) == Some(429)
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
    {
        return Some(ErrorState::RateControlLimit);
    }
    if lower.contains("temporarily busy")
        || lower.contains("temporarily unavailable")
        || lower.contains("overloaded")
        || lower.contains("provider is busy")
        || lower.contains("service unavailable")
    {
        return Some(ErrorState::TemporaryLimit);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Snapshot: the nine canonical messages, verbatim. Any wording change
    /// must update this snapshot deliberately.
    #[test]
    fn canonical_messages_snapshot() {
        let rendered = ErrorState::ALL
            .iter()
            .map(|state| format!("{state:?}: {}", state.message()))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            rendered,
            "\
RateControlLimit: Rate limit reached: the provider is limiting how fast requests can be sent. This is temporary and clears on its own — wait a moment, then resume.
ContextLimit: Context limit reached. Use /compact to reduce context or /fix to recover into a new session.
EmptyResponse: The model ended its turn without any visible output. The provider returned an empty response; this is usually a transient upstream failure rather than a content filter. Retrying the request may help.
GuardrailStop: Provider guardrail stopped the response. The model declined to answer this request. Rephrasing, narrowing the request, or providing more context may help.
PartialResponseResume: The previous response was interrupted; the partial output is saved in the session and the turn is resuming from it — no completed work is repeated.
AccountSwitch: Switching accounts and resending the turn on the new account; the conversation is unchanged.
HardQuota: Out of quota or credit: this is final until credit is added or a different account is used. Retrying the same request will not help.
TemporaryLimit: The provider reported a temporary limit (busy or overloaded). This clears on its own — wait a moment, then resume.
CredentialProblem: The saved credential was rejected (expired, revoked, or incorrect). This is final until you log in again or fix the credential — run `alphacode auth doctor` to check it."
        );
    }

    #[test]
    fn no_state_reuses_another_states_message() {
        let messages: HashSet<&str> = ErrorState::ALL.iter().map(|s| s.message()).collect();
        assert_eq!(
            messages.len(),
            ErrorState::ALL.len(),
            "every state must have a distinct message"
        );
        let guidance: Vec<&str> = ErrorState::ALL
            .iter()
            .filter_map(|s| s.funnel_guidance())
            .collect();
        let unique: HashSet<&&str> = guidance.iter().collect();
        assert_eq!(unique.len(), guidance.len());
    }

    #[test]
    fn classify_fixtures_hit_their_own_state() {
        assert_eq!(
            classify_error("429 Too Many Requests: rate limit exceeded"),
            Some(ErrorState::RateControlLimit)
        );
        assert_eq!(
            classify_error("error code: insufficient_quota"),
            Some(ErrorState::HardQuota)
        );
        assert_eq!(
            classify_error("Provider is temporarily busy. Retry later."),
            Some(ErrorState::TemporaryLimit)
        );
        assert_eq!(
            classify_error("401 Unauthorized: invalid api key"),
            Some(ErrorState::CredentialProblem)
        );
        assert_eq!(classify_error("something entirely different broke"), None);
    }

    #[test]
    fn hard_quota_wins_over_rate_limit_wording() {
        // A quota error that also mentions limits must read as final, not
        // as a temporary rate limit.
        assert_eq!(
            classify_error("insufficient_quota: usage_limit_reached for this account"),
            Some(ErrorState::HardQuota)
        );
    }
}
