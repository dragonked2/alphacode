use super::box_utils::render_double_rounded_box;
use super::changelog::get_unseen_changelog_entries;
use super::{
    TuiState, border_color, dim_color, header_name_color, muted_text_color, shorten_model_name,
};
#[cfg(test)]
use super::{semver, warning_color};
#[cfg(test)]
use crate::alphacode_tui::auth::AuthState;
use crate::alphacode_tui::auth::AuthStatus;
use crate::alphacode_tui::tui::brand_ux::BrandTheme;
use crate::alphacode_tui_style::rgb;
use ratatui::prelude::*;
#[cfg(test)]
use std::sync::OnceLock;

// ---------------------------------------------------------------------------
// Changelog "unseen entries" access (test-overridable)
// ---------------------------------------------------------------------------

#[cfg(test)]
fn unseen_changelog_entries_override() -> &'static std::sync::Mutex<Option<Vec<String>>> {
    static OVERRIDE: OnceLock<std::sync::Mutex<Option<Vec<String>>>> = OnceLock::new();
    OVERRIDE.get_or_init(|| std::sync::Mutex::new(None))
}

fn unseen_changelog_entries() -> std::borrow::Cow<'static, [String]> {
    #[cfg(test)]
    {
        if let Ok(guard) = unseen_changelog_entries_override().lock()
            && let Some(entries) = guard.clone()
        {
            return std::borrow::Cow::Owned(entries);
        }
    }
    // The unseen-entry list is memoized and immutable for the process
    // lifetime (`OnceLock`), and the Updates box rebuilds on every draw,
    // so borrow it instead of cloning every subject string each frame.
    std::borrow::Cow::Borrowed(get_unseen_changelog_entries())
}

#[cfg(test)]
pub(crate) fn set_unseen_changelog_entries_override_for_tests(entries: Option<Vec<String>>) {
    let mut guard = unseen_changelog_entries_override()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = entries;
}

// ---------------------------------------------------------------------------
// Small string helpers
// ---------------------------------------------------------------------------

pub(crate) fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().chain(chars).collect(),
    }
}

/// Compact form of a full build version string: `v0.25.19-dev (abc1234, dirty)`
/// becomes `v0.25.19-dev`. Used for the per-line server/client version labels.
#[cfg(test)]
fn compact_version_label(version: &str) -> String {
    let trimmed = version.trim();
    match trimmed.split_once(" (") {
        Some((head, _)) => head.trim().to_string(),
        None => trimmed.to_string(),
    }
}

/// Title-case hyphen/underscore separated tokens for display.
/// e.g. `3.8-max-free` -> ` 3.8 Max Free`
fn title_case_tokens(s: &str) -> String {
    let mut result = String::new();
    for token in s.split(['-', '_']) {
        if token.is_empty() {
            continue;
        }
        result.push(' ');
        let mut chars = token.chars();
        if let Some(first) = chars.next() {
            result.extend(first.to_uppercase());
        }
        result.extend(chars);
    }
    result
}

// ---------------------------------------------------------------------------
// Model name prettification
// ---------------------------------------------------------------------------

/// Well-known model-family prefixes that get title-cased display treatment
/// when they appear as the stem of a slashed model id (`provider/stem`).
const PRETTY_FAMILY_PREFIXES: &[&str] = &["qwen", "deepseek", "llama", "gemini", "gpt"];

/// Claude model families, in the order they're checked. Shared between
/// `format_model_name` (legacy short-form matcher) and
/// `header_model_display_name` (raw-id matcher) so the family list only
/// lives in one place.
const CLAUDE_FAMILIES: &[&str] = &["opus", "sonnet", "haiku"];

/// Whether a model id is actually an Anthropic model.
///
/// `CLAUDE_FAMILIES` matching is a substring test, so ids like
/// `deepseek-r1-sonnet-tweaked`, `qwen/sonnet-4-finetune`, or any local
/// fine-tune that borrowed the family word were labelled "Claude Sonnet" in
/// the header — telling the user they are on a model they never selected.
/// Require the id to actually be an Anthropic model: either it carries the
/// `claude` vendor prefix, or it is namespaced under `anthropic/`.
fn is_anthropic_model_id(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    if lower.starts_with("anthropic/") {
        return true;
    }
    if lower.starts_with("claude") {
        return true;
    }
    // A bare family word is only meaningful when the provider namespace says
    // Anthropic, which the two checks above already cover. Anything else — a
    // namespaced id from another vendor, a local fine-tune — is not ours to
    // rename.
    false
}

/// True when `model` mentions a Claude family word (opus/sonnet/haiku).
///
/// Used to keep non-Anthropic ids from being pretty-printed into something
/// that reads like a Claude model name (`my-sonnet-4-copy` -> "My Sonnet 4
/// Copy"); those ids are displayed verbatim instead.
fn mentions_claude_family_word(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    CLAUDE_FAMILIES.iter().any(|family| lower.contains(family))
}

/// Well-known initialisms that contain vowels and would otherwise be
/// title-cased as words by `is_acronym_segment`.
const KNOWN_ACRONYMS: &[&str] = &["oss", "ai", "moe", "vl", "it", "fp8", "awq", "exp"];

/// Prettify slashed model ids (e.g. `qwen/qwen3.8-max-free` -> `Qwen 3.8 Max Free`).
/// Used in the header to make TokenRouter/OpenRouter-style models look polished.
fn prettify_slashed_model_name(model: &str) -> String {
    let Some((_provider, stem)) = model.split_once('/') else {
        return model.to_string();
    };
    let stem_lower = stem.to_ascii_lowercase();
    let matched_prefix = PRETTY_FAMILY_PREFIXES
        .iter()
        .find(|prefix| stem_lower.starts_with(*prefix));

    match matched_prefix {
        Some(prefix) => {
            let display_prefix = if *prefix == "gpt" {
                "GPT".to_string()
            } else {
                capitalize(prefix)
            };
            let inner = &stem[prefix.len()..];
            if inner.is_empty() {
                display_prefix
            } else {
                format!("{}{}", display_prefix, title_case_tokens(inner))
            }
        }
        None => title_case_tokens(stem).trim().to_string(),
    }
}

fn format_gpt_name(short: &str) -> String {
    let rest = short.trim_start_matches("gpt");
    if rest.is_empty() {
        return "GPT".to_string();
    }
    if let Some(idx) = rest.find("codex") {
        let version = &rest[..idx];
        return if version.is_empty() {
            "GPT Codex".to_string()
        } else {
            format!("GPT-{} Codex", version)
        };
    }
    format!("GPT-{}", rest)
}

/// Label a slashed model id (`provider/stem`) with the active provider's
/// display name instead of a hard-coded aggregator name, so the header
/// matches whichever OpenAI-compatible profile (OpenRouter, TokenRouter,
/// NVIDIA NIM, DeepSeek, ...) the user actually selected. Falls back to
/// the model label when no provider name is known.
fn label_slashed_model(short: &str, provider_name: &str) -> String {
    let provider = provider_name.trim();
    let model = prettify_slashed_model_name(short);
    if provider.is_empty() {
        model
    } else {
        format!("{provider}: {model}")
    }
}

fn format_model_name(short: &str, provider_name: &str) -> String {
    if short.contains('/') {
        return label_slashed_model(short, provider_name);
    }

    if is_anthropic_model_id(short) {
        for family in CLAUDE_FAMILIES {
            if !short.contains(family) {
                continue;
            }
            if *family == "sonnet" && short.contains("3.5") {
                return "Claude 3.5 Sonnet".to_string();
            }
            if *family == "opus" && short.contains("4.5") {
                return "Claude 4.5 Opus".to_string();
            }
            return format!("Claude {}", capitalize(family));
        }
    }

    if short.starts_with("gpt") {
        // Only the numeric GPT families (gpt-4o, gpt-5.2-codex, ...) have a
        // curated form. Other gpt-prefixed ids (gpt-oss-120b) fall through to
        // the generic prettifier instead of producing "GPT-oss120b".
        let rest = short.trim_start_matches("gpt");
        let is_numeric_family = rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit());
        if is_numeric_family {
            return format_gpt_name(short);
        }
    }

    short.to_string()
}

fn is_acronym_segment(part: &str) -> bool {
    if KNOWN_ACRONYMS.contains(&part.to_ascii_lowercase().as_str()) {
        return true;
    }
    // Short, all-alphabetic, and vowel-less segments read as initialisms:
    // glm, gpt, qwq, llm. Anything with a vowel (pro, max, mini, fable)
    // reads as a word and gets normal title-casing.
    part.len() <= 4
        && part.chars().all(|c| c.is_ascii_alphabetic())
        && !part
            .chars()
            .any(|c| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
}

fn is_param_size_segment(part: &str) -> bool {
    // 70b / 8x7b / 32k style size or context markers.
    let Some(last) = part.chars().last() else {
        return false;
    };
    part.len() >= 2
        && matches!(last.to_ascii_lowercase(), 'b' | 'm' | 'k')
        && part[..part.len() - 1]
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == 'x')
        && part.chars().any(|c| c.is_ascii_digit())
}

fn is_snapshot_date_segment(part: &str) -> bool {
    part.len() >= 6 && part.chars().all(|c| c.is_ascii_digit())
}

fn title_case_segment(part: &str) -> String {
    let mut chars = part.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => first.to_uppercase().chain(chars).collect(),
        Some(first) => first.to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// Generic fallback for model ids with no curated pretty name: title-case the
/// hyphen/underscore segments (`claude-fable-5` -> `Claude Fable 5`). Date or
/// snapshot suffixes (6+ digit runs) are dropped, vowel-less short segments are
/// treated as acronyms (`glm` -> `GLM`), and parameter sizes are uppercased
/// (`70b` -> `70B`). Placeholder labels with spaces/ellipses pass through.
fn prettify_model_id(model: &str) -> String {
    if model.contains(' ') || model.contains('…') || model.contains('/') {
        // Already-pretty placeholders and slashed ids (provider/model) pass
        // through untouched; the header labels slashed ids with the active
        // provider instead of mangling them into a single stem.
        return model.to_string();
    }
    // A `:free` tier tag is a gateway billing marker, not part of the model's
    // name. Left attached, the segment split below rendered
    // `Deepseek V4.1 Flash:free` — faithful to the wire id, but it reads like a
    // typo in the header. Drop the tag rather than hiding the whole id, so the
    // user still sees exactly which model serves the turn.
    let model = model.strip_suffix(":free").unwrap_or(model);
    let stripped = model
        .strip_suffix(".gguf")
        .or_else(|| model.strip_suffix(".bin"))
        .unwrap_or(model);

    let parts: Vec<String> = stripped
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .filter(|part| !is_snapshot_date_segment(part))
        .map(|part| {
            if is_acronym_segment(part) || is_param_size_segment(part) {
                part.to_uppercase()
            } else {
                title_case_segment(part)
            }
        })
        .collect();

    if parts.is_empty() {
        stripped.to_string()
    } else {
        parts.join(" ")
    }
}

/// Extract the version from a Claude model id, e.g. "claude-opus-4-6" -> "4.6",
/// "claude-3-5-sonnet-latest" -> "3.5", "claude-haiku-4.5" -> "4.5". Snapshot
/// dates (6+ digit runs) are ignored.
fn claude_version_segment(raw: &str, family: &str) -> Option<String> {
    let digits: Vec<&str> = raw
        .split(['-', '_'])
        .filter(|part| *part != family)
        .filter(|part| {
            !part.is_empty()
                && part.len() < 6
                && part.chars().all(|c| c.is_ascii_digit() || c == '.')
                && part.chars().any(|c| c.is_ascii_digit())
        })
        .collect();
    match digits.as_slice() {
        [] => None,
        [single] => Some(single.to_string()),
        [major, minor, ..] => Some(format!(
            "{}.{}",
            major.trim_matches('.'),
            minor.trim_matches('.')
        )),
    }
}

/// Render "gpt-5.1-codex-max" -> "GPT-5.1 Codex Max" from raw segments
/// rather than the legacy mashed short form (which produced
/// "GPT-5.1codexmax"-style names).
fn format_gpt_id_from_segments(rest: &str) -> String {
    let mut segments = rest.split('-');
    let version = segments.next().unwrap_or_default();
    let mut name = format!("GPT-{}", version);
    for segment in segments.filter(|s| !s.is_empty()) {
        name.push(' ');
        name.push_str(&prettify_model_id(segment));
    }
    name
}

/// Final display name for the header model line: curated pretty names first
/// (Claude 4.5 Opus, GPT-5.2 Codex), generic title-cased prettification otherwise.
fn header_model_display_name(model: &str, provider_name: &str) -> String {
    let raw = model.trim();
    if let Some(name) =
        crate::alphacode_app_core::agent::free_pool_rotation::canonical_model_display_name(raw)
    {
        return name.to_string();
    }

    // Claude family ids ("claude-opus-4-6", "claude-3-5-sonnet-latest",
    // "claude-haiku-4.5") render as "Claude <version> <Family>" for any
    // version, instead of only the hardcoded 3.5/4.5 cases.
    if raw.starts_with("claude") {
        for family in CLAUDE_FAMILIES {
            if !raw.contains(family) {
                continue;
            }
            let family_pretty = capitalize(family);
            return match claude_version_segment(raw, family) {
                Some(version) => format!("Claude {} {}", version, family_pretty),
                None => format!("Claude {}", family_pretty),
            };
        }
    }

    // Slashed ids (provider/model) keep the provider label form; the active
    // provider name labels the line when available.
    if raw.contains('/') {
        return label_slashed_model(raw, provider_name);
    }

    if let Some(rest) = raw.strip_prefix("gpt-")
        && rest.starts_with(|c: char| c.is_ascii_digit())
    {
        return format_gpt_id_from_segments(rest);
    }

    // A non-Anthropic id that merely mentions a Claude family word is a local
    // fine-tune or a foreign model wearing the name (`my-sonnet-4-copy`).
    // Pretty-printing it mints a capital "Sonnet" that the header then reads
    // as a Claude claim, so pass such ids through verbatim instead.
    if mentions_claude_family_word(raw) {
        return raw.to_string();
    }

    let short_model = shorten_model_name(raw);
    let curated = format_model_name(&short_model, provider_name);
    if curated == short_model {
        // No curated pretty name matched; title-case the raw model id
        // instead of showing the mangled short form (`claudefable5`).
        prettify_model_id(raw)
    } else {
        curated
    }
}

// ---------------------------------------------------------------------------
// Auth / credential display
// ---------------------------------------------------------------------------

#[cfg(test)]
fn auth_dot_color(state: AuthState) -> Color {
    use super::success_color;
    match state {
        AuthState::Available => success_color(),
        AuthState::Expired => warning_color(),
        AuthState::NotConfigured => dim_color(),
    }
}

#[cfg(test)]
fn auth_dot_char(state: AuthState) -> &'static str {
    match state {
        AuthState::Available => "●",
        AuthState::Expired => "◐",
        AuthState::NotConfigured => "○",
    }
}

/// Authoritative active credential per dual-auth provider, resolved by the app
/// from the live provider/remote server. `None` entries mean "unknown, fall
/// back to the cached `AuthStatus` + env heuristic".
#[derive(Clone, Copy, Default)]
pub(super) struct ActiveCredentialOverrides {
    anthropic: Option<crate::alphacode_base::auth::ActiveCredential>,
    openai: Option<crate::alphacode_base::auth::ActiveCredential>,
}

impl ActiveCredentialOverrides {
    fn from_app(app: &dyn TuiState) -> Self {
        Self {
            anthropic: app
                .active_dual_credential(crate::alphacode_provider_core::ActiveProvider::Claude),
            openai: app
                .active_dual_credential(crate::alphacode_provider_core::ActiveProvider::OpenAI),
        }
    }

    fn get(
        &self,
        provider: crate::alphacode_provider_core::ActiveProvider,
    ) -> Option<crate::alphacode_base::auth::ActiveCredential> {
        match provider {
            crate::alphacode_provider_core::ActiveProvider::Claude => self.anthropic,
            crate::alphacode_provider_core::ActiveProvider::OpenAI => self.openai,
            _ => None,
        }
    }
}

#[cfg(test)]
fn provider_label(name: &str, state: AuthState, method: Option<&str>) -> String {
    match (state, method) {
        (AuthState::NotConfigured, _) => name.to_string(),
        (_, Some(method)) if !method.is_empty() => format!("{}({})", name, method),
        _ => name.to_string(),
    }
}

/// The auth list is a credential *inventory* (what is configured), while the
/// provider tag above reports the *active* route. When both credentials are
/// configured, mark the active one with `*` so the two surfaces read as one
/// consistent story ("oauth*+key" = both configured, OAuth in use) instead of
/// an ambiguous "oauth+key" that looks like both are being used at once.
#[cfg(test)]
fn dual_method_label(
    provider: crate::alphacode_provider_core::ActiveProvider,
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
) -> Option<&'static str> {
    use crate::alphacode_tui::auth::{ActiveCredential, resolve_dual_credential_auth};
    let runtime_provider = std::env::var("ALPHACODE_RUNTIME_PROVIDER").ok();
    let resolved = resolve_dual_credential_auth(provider, auth, runtime_provider.as_deref())?;
    // Prefer the app's authoritative answer over the env heuristic.
    let active = active.get(provider).unwrap_or(resolved.active);
    Some(match (resolved.has_oauth, resolved.has_api_key) {
        (true, true) => match active {
            ActiveCredential::OAuth => "oauth*+key",
            ActiveCredential::ApiKey => "oauth+key*",
        },
        (true, false) => "oauth",
        (false, true) => "key",
        (false, false) => return None,
    })
}

/// Configured providers with their full labels, in display order.
#[cfg(test)]
fn auth_full_specs(
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
) -> Vec<(String, AuthState)> {
    use crate::alphacode_provider_core::ActiveProvider;

    let anthropic_label = provider_label(
        "anthropic",
        auth.anthropic.state,
        dual_method_label(ActiveProvider::Claude, auth, active),
    );
    let openai_label = provider_label(
        "openai",
        auth.openai,
        dual_method_label(ActiveProvider::OpenAI, auth, active),
    );
    let gemini_method = (auth.gemini != AuthState::NotConfigured).then_some("oauth");
    let gemini_label = provider_label("gemini", auth.gemini, gemini_method);

    vec![
        (anthropic_label, auth.anthropic.state),
        ("openrouter".to_string(), auth.openrouter),
        (openai_label, auth.openai),
        (provider_label("cursor", auth.cursor, None), auth.cursor),
        (provider_label("copilot", auth.copilot, None), auth.copilot),
        (gemini_label, auth.gemini),
        (
            provider_label("antigravity", auth.antigravity, None),
            auth.antigravity,
        ),
    ]
}

/// Vertical auth inventory: one line per provider. Configured providers get
/// green/yellow dots; unconfigured ones get a dim hollow dot so they read as
/// available-to-add without cluttering the `/login` heading. Retained for the
/// test suite; the live header no longer renders the per-provider list.
#[cfg(test)]
pub(super) fn build_auth_status_lines(
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
) -> Vec<Line<'static>> {
    let specs = auth_full_specs(auth, active);
    // Only list providers the user actually has credentials for. When nothing
    // is configured at all, fall back to the full list so the `/login` heading
    // still shows what can be added.
    let configured: Vec<_> = specs
        .iter()
        .filter(|(_, state)| *state != AuthState::NotConfigured)
        .cloned()
        .collect();
    let shown = if configured.is_empty() {
        specs
    } else {
        configured
    };

    shown
        .into_iter()
        .map(|(label, state)| {
            Line::from(vec![
                Span::styled(
                    auth_dot_char(state),
                    Style::default().fg(auth_dot_color(state)),
                ),
                Span::styled(format!(" {}", label), Style::default().fg(dim_color())),
            ])
        })
        .collect()
}

/// Resolve the short auth tag ("oauth" / "api-key" / "local" / "") shown next
/// to a provider name in the header's model line.
fn header_provider_auth_tag(
    name: &str,
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
) -> &'static str {
    // Anthropic and OpenAI share one credential-resolution source of truth so
    // the header tag never drifts from the info widget / model-switch line. We
    // route through the canonical ActiveProvider rather than matching display
    // strings, which is how this surface previously broke (name == "claude"
    // never matched a "anthropic"-only arm and the tag silently vanished).
    if let Some(provider) = crate::alphacode_provider_core::parse_provider_hint(name) {
        use crate::alphacode_provider_core::ActiveProvider;
        use crate::alphacode_tui::auth::{ActiveCredential, resolve_dual_credential_auth};

        let runtime_provider = std::env::var("ALPHACODE_RUNTIME_PROVIDER").ok();
        match resolve_dual_credential_auth(provider, auth, runtime_provider.as_deref()) {
            Some(resolved) => {
                // The app's live answer wins over the env heuristic; the env
                // var is frequently absent in the TUI client process.
                let credential = active.get(provider).unwrap_or(resolved.active);
                // Report exactly the credential the next request will use. The
                // "both configured" inventory now lives in the auth status line
                // (`oauth*+key`), so this tag never claims two credentials at
                // once -- that ambiguity is how "Claude OAuth" and "API key"
                // used to contradict each other across surfaces.
                return match credential {
                    ActiveCredential::OAuth => "oauth",
                    ActiveCredential::ApiKey => "api-key",
                };
            }
            // Provider recognized but no credentials configured: no tag.
            None if matches!(provider, ActiveProvider::Claude | ActiveProvider::OpenAI) => {
                return "";
            }
            None => {}
        }
    }

    match name {
        "copilot" => {
            if auth.copilot_has_api_token {
                "oauth"
            } else {
                ""
            }
        }
        "openrouter" => "api-key",
        "openai-compatible" => {
            let compat = crate::provider_catalog::resolve_openai_compatible_profile(
                crate::provider_catalog::OPENAI_COMPAT_PROFILE,
            );
            if compat.requires_api_key {
                "api-key"
            } else {
                "local"
            }
        }
        other
            if crate::provider_catalog::resolve_openai_compatible_profile_selection(other)
                .is_some()
                || crate::provider_catalog::openai_compatible_profile_id_for_display_name(
                    other,
                )
                .is_some() =>
        {
            "api-key"
        }
        _ => "",
    }
}

fn header_provider_label(
    provider_name: &str,
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
) -> String {
    let trimmed = provider_name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let name = trimmed.to_lowercase();
    let auth_tag = header_provider_auth_tag(&name, auth, active);
    if auth_tag.is_empty() {
        name
    } else {
        format!("{}:{}", auth_tag, name)
    }
}

#[cfg(test)]
fn configured_auth_count(auth: &AuthStatus) -> usize {
    [
        auth.alphacode,
        auth.anthropic.state,
        auth.openrouter,
        auth.azure,
        auth.openai,
        auth.cursor,
        auth.copilot,
        auth.gemini,
        auth.antigravity,
        auth.google,
    ]
    .into_iter()
    .filter(|state| *state != AuthState::NotConfigured)
    .count()
}

// ---------------------------------------------------------------------------
// Path / width helpers
// ---------------------------------------------------------------------------

fn abbreviate_home(path: &str) -> String {
    if let Some(home) = dirs::home_dir() {
        let home_str = home.display().to_string();
        if path == home_str {
            return "~".to_string();
        }
        if let Some(rest) = path.strip_prefix(&home_str) {
            if rest.starts_with('/') || rest.starts_with('\\') {
                return format!("~{}", rest);
            }
            if home_str.ends_with('/') || home_str.ends_with('\\') {
                return format!("~/{}", rest);
            }
        }
    }
    path.to_string()
}

/// Keep one-line header details inside their allotted terminal columns.
fn truncate_header_text(text: &str, max_width: usize) -> String {
    crate::alphacode_tui_render::single_line_label(text, max_width)
}

#[cfg(test)]
fn truncate_to_width(text: &str, width: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= width {
        return text.to_string();
    }
    match width {
        0 => String::new(),
        1 => "…".to_string(),
        _ => {
            let mut truncated: String = text.chars().take(width - 1).collect();
            truncated.push('…');
            truncated
        }
    }
}

#[cfg(test)]
fn choose_header_candidate(width: usize, candidates: Vec<String>) -> String {
    let mut last_non_empty = String::new();
    for candidate in candidates
        .into_iter()
        .filter(|candidate| !candidate.trim().is_empty())
    {
        if candidate.chars().count() <= width {
            return candidate;
        }
        last_non_empty = candidate;
    }
    truncate_to_width(&last_non_empty, width)
}

#[cfg(test)]
fn semver_core() -> String {
    semver()
        .split('-')
        .next()
        .unwrap_or_else(semver)
        .to_string()
}

#[cfg(test)]
fn semver_minor() -> String {
    let core = semver_core();
    match core.split('.').collect::<Vec<_>>().as_slice() {
        [major, minor, ..] => format!("{}.{}", major, minor),
        _ => core,
    }
}

#[cfg(test)]
fn version_display_candidates() -> Vec<String> {
    vec![
        format!("alphacode {}", semver()),
        format!("alphacode {}", semver_core()),
        format!("alphacode {}", semver_minor()),
        semver_minor(),
    ]
}

/// Push `text` onto `spans` (styled with `style`) only if doing so keeps the
/// running display width at or under `fit_width`. Returns whether it fit.
fn push_if_fits<'a>(
    spans: &mut Vec<Span<'a>>,
    running_len: &mut usize,
    fit_width: usize,
    text: String,
    style: Style,
) -> bool {
    let len = unicode_width::UnicodeWidthStr::width(text.as_str());
    if *running_len + len > fit_width {
        return false;
    }
    *running_len += len;
    spans.push(Span::styled(text, style));
    true
}

// ---------------------------------------------------------------------------
// Brand wordmark
// ---------------------------------------------------------------------------

/// Shared brand gradient from BrandTheme for consistent theming across all surfaces.
/// Returns the standard 16-stop gradient used by header, status bar, pickers, etc.
fn brand_gradient() -> [Color; 16] {
    BrandTheme::gradient()
}

/// Render `text` as bold spans whose foreground cycles through the brand's
/// vibrant gradient, one color per character. Falls back to a single
/// `header_name_color` span when the gradient is empty or the text is empty.
fn gradient_text_spans(text: &str) -> Vec<Span<'static>> {
    let gradient = brand_gradient();
    if text.is_empty() {
        return vec![Span::styled(
            text.to_string(),
            Style::default()
                .fg(header_name_color())
                .add_modifier(Modifier::BOLD),
        )];
    }
    // Group adjacent same-color chars into batched spans
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run_color = gradient[0];
    let mut run_text = String::new();
    for (i, ch) in text.chars().enumerate() {
        let color = gradient[i % gradient.len()];
        if color != run_color && !run_text.is_empty() {
            spans.push(Span::styled(
                std::mem::take(&mut run_text),
                Style::default().fg(run_color).add_modifier(Modifier::BOLD),
            ));
            run_color = color;
        }
        run_text.push(ch);
    }
    if !run_text.is_empty() {
        spans.push(Span::styled(
            run_text,
            Style::default().fg(run_color).add_modifier(Modifier::BOLD),
        ));
    }
    spans
}

/// Branded ASCII-art wordmark for the header, widest variant first.
///
/// The tier comes from the shared [`crate::alphacode_brand::wordmark_for`]
/// selector, so the header cannot disagree with the splash or the CLI banner
/// about which wordmark a given width receives. Each surface used to carry its
/// own copy of the tier list and they had already drifted (the header printed
/// `‹ alphacode ›` while the canonical wordmark is `‹ AlphaCode ›`).
///
/// This deliberately reads the **full** ladder, not a text-only subset. The
/// cyan block art *is* the logo, and the header has always drawn it on
/// terminals wide enough to hold it (73 cells). Routing the header through a
/// compact-only selector silently downgraded every wide terminal to the
/// one-row `A L P H A C O D E` mark, so the art stopped appearing anywhere it
/// was meant to be seen.
///
/// Returns an empty vec when even the narrowest tier cannot fit, so the caller
/// falls back to the text brand line instead of wrapping the art.
///
/// `width` is the full header width; the same 4-column headroom the model line
/// reserves is applied here so the banner never wraps once the render area
/// subtracts its side margins.
fn build_alpha_banner(width: usize) -> Vec<Line<'static>> {
    let fit_width = width.saturating_sub(4);
    let Some(art) = crate::alphacode_brand::wordmark_for(fit_width) else {
        return Vec::new();
    };

    let mut lines = BrandTheme::wordmark_lines(art);
    // Separate the wordmark from the status rows below it.
    lines.push(Line::from("").alignment(Alignment::Center));
    lines
}

// ---------------------------------------------------------------------------
// Persistent header
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(super) fn build_persistent_header(app: &dyn TuiState, width: u16) -> Vec<Line<'static>> {
    let auth = app.auth_status();
    let active = ActiveCredentialOverrides::from_app(app);
    build_persistent_header_with_auth(app, width, &auth, active)
}

/// Status badges shown after the brand word: replay/client mode, pending
/// update indicators, and the active performance-tier badge (if any).
fn collect_status_items(app: &dyn TuiState) -> Vec<&'static str> {
    let mut items = Vec::new();
    if app.is_replay() {
        items.push("replay");
    } else if app.is_remote_mode() {
        items.push("client");
    }
    if app.server_update_available() == Some(true) {
        items.push("srv↑");
    }
    if app.client_update_available() {
        items.push("cli↑");
    }
    if let Some(badge) = crate::perf::profile().tier.badge() {
        items.push(badge);
    }
    items
}

/// The brand line: gradient brand word, version stamp, optional
/// "self-dev" suffix for canary builds, and any status badges collected by
/// `collect_status_items`. Only rendered when the ASCII banner above it didn't
/// fit (`show_wordmark`), so the brand name isn't shown twice back to back.
fn build_brand_line(
    app: &dyn TuiState,
    align: Alignment,
    show_wordmark: bool,
    width: usize,
) -> Line<'static> {
    let budget = width.saturating_sub(1);
    let mut spans = Vec::new();
    let mut used = 0;
    if show_wordmark {
        let name = truncate_header_text(crate::alphacode_brand::DISPLAY_NAME, budget);
        used = unicode_width::UnicodeWidthStr::width(name.as_str());
        spans.extend(gradient_text_spans(&name));
    }
    // Operational state takes priority over decorative links and build labels.
    for item in collect_status_items(app) {
        let prefix = if spans.is_empty() { "" } else { " · " };
        let tone = if item.contains('↑') {
            BrandTheme::warning()
        } else {
            BrandTheme::dim_bright()
        };
        push_if_fits(
            &mut spans,
            &mut used,
            budget,
            format!("{prefix}{item}"),
            Style::default().fg(tone),
        );
    }
    if show_wordmark {
        push_if_fits(
            &mut spans,
            &mut used,
            budget,
            format!(" · v{}", crate::alphacode_build_meta::version()),
            Style::default().fg(dim_color()),
        );
    }
    if app.is_canary() {
        let prefix = if spans.is_empty() { "" } else { " · " };
        push_if_fits(
            &mut spans,
            &mut used,
            budget,
            format!("{prefix}self-dev"),
            Style::default().fg(dim_color()),
        );
    }
    if width >= 96 {
        let prefix = if spans.is_empty() { "" } else { " · " };
        push_if_fits(
            &mut spans,
            &mut used,
            budget,
            format!("{prefix}{}", crate::alphacode_brand::HOMEPAGE),
            Style::default()
                .fg(dim_color())
                .add_modifier(Modifier::UNDERLINED),
        );
    }
    Line::from(spans).alignment(align)
}

/// Gradient separator line that visually divides the header from content.
/// Uses smooth color blending across the brand gradient for a premium feel.
/// Static colors keep idle partial repainting stable.
///
/// Results are memoized per (width, brand gradient): the full-frame blend is
/// O(width) allocations plus a span per color run, and the separator is
/// rebuilt on every render pass even when the header has not changed.
fn build_gradient_separator(width: usize) -> Line<'static> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    type SeparatorCache = Mutex<HashMap<(usize, [Color; 16]), Line<'static>>>;
    static CACHE: OnceLock<SeparatorCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let gradient = brand_gradient();
    let key = (width, gradient);
    if let Ok(map) = cache.lock()
        && let Some(line) = map.get(&key)
    {
        return line.clone();
    }

    let total_chars = width;
    let mut colors: Vec<Color> = Vec::with_capacity(total_chars);
    for i in 0..total_chars {
        let hue_t = i as f32 / total_chars as f32;
        let seg = hue_t * (gradient.len() - 1) as f32;
        let idx = seg.floor() as usize;
        let frac = seg - seg.floor();
        let c0 = gradient[idx.min(gradient.len() - 1)];
        let c1 = gradient[(idx + 1).min(gradient.len() - 1)];
        colors.push(blend_colors(c0, c1, frac));
    }
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(total_chars / 6 + 1);
    let mut run_start = 0;
    for i in 1..=total_chars {
        if i == total_chars || colors[i] != colors[i - 1] {
            let n = i - run_start;
            let text: String = std::iter::repeat_n('─', n).collect();
            spans.push(Span::styled(
                text,
                Style::default()
                    .fg(colors[run_start])
                    .add_modifier(Modifier::DIM),
            ));
            run_start = i;
        }
    }
    let line = Line::from(spans).alignment(Alignment::Left);
    if let Ok(mut map) = cache.lock() {
        if map.len() >= 32 {
            map.clear();
        }
        map.insert(key, line.clone());
    }
    line
}

/// Linearly interpolate between two colors.
fn blend_colors(a: Color, b: Color, t: f32) -> Color {
    let (r1, g1, b1) = match a {
        Color::Rgb(r, g, b) => (r as f32, g as f32, b as f32),
        _ => return a,
    };
    let (r2, g2, b2) = match b {
        Color::Rgb(r, g, b) => (r as f32, g as f32, b as f32),
        _ => return b,
    };
    rgb(
        (r1 + (r2 - r1) * t) as u8,
        (g1 + (g2 - g1) * t) as u8,
        (b1 + (b2 - b1) * t) as u8,
    )
}

/// Single model line: dim active-route method on the left, styled model name
/// in the middle, dim upstream/hint detail after. Each optional segment is
/// only appended if it fits within the header width.
fn build_model_line(
    app: &dyn TuiState,
    model: &str,
    nice_model: &str,
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
    fit_width: usize,
) -> Option<Line<'static>> {
    if nice_model.is_empty() {
        return None;
    }

    let model_is_placeholder = {
        let trimmed = model.trim();
        trimmed.is_empty()
            || trimmed == "connected"
            || trimmed.ends_with('…')
            || trimmed.starts_with("connecting")
    };

    let provider_label = if model_is_placeholder {
        String::new()
    } else {
        header_provider_label(&app.provider_name(), auth, active)
    };
    let upstream = if model_is_placeholder {
        None
    } else {
        app.upstream_provider()
    };

    if fit_width == 0 {
        return None;
    }
    let model_display = truncate_header_text(nice_model, fit_width);
    let mut spans: Vec<Span> = Vec::new();
    let mut len = unicode_width::UnicodeWidthStr::width(model_display.as_str());

    if !provider_label.is_empty() {
        push_if_fits(
            &mut spans,
            &mut len,
            fit_width,
            format!("{} \u{00b7} ", provider_label),
            Style::default().fg(dim_color()),
        );
    }

    // Compact activity marker before the model name: warm amber while a turn is
    // active and green while idle.
    let status_dot_color = if app.is_processing() {
        BrandTheme::warning() // warm amber for active
    } else {
        BrandTheme::success() // emerald for ready
    };
    let status_dot_char = if app.is_processing() {
        "\u{25c9}" // ◉ — active/processing
    } else {
        "\u{25cf}" // ● — ready/idle
    };
    let status_style = Style::default().fg(status_dot_color);
    push_if_fits(
        &mut spans,
        &mut len,
        fit_width,
        format!("{} ", status_dot_char),
        status_style,
    );

    // Model name with brand theme color for consistency
    let model_color = if app.is_processing() {
        BrandTheme::warning() // warm amber when processing
    } else {
        BrandTheme::model() // theme-aware model color
    };
    spans.push(Span::styled(
        model_display,
        Style::default()
            .fg(model_color)
            .add_modifier(Modifier::BOLD),
    ));

    if let Some(upstream) = upstream.as_deref() {
        push_if_fits(
            &mut spans,
            &mut len,
            fit_width,
            format!(" \u{2192} {}", upstream),
            Style::default().fg(dim_color()),
        );
    }

    // Show connection type indicator (ws/http) when available
    if let Some(conn_type) = app.connection_type() {
        let display_conn = match conn_type.trim() {
            t if t.contains("websocket") => "ws",
            t if t.contains("http") => "http",
            other => other,
        };
        if !display_conn.is_empty() {
            push_if_fits(
                &mut spans,
                &mut len,
                fit_width,
                format!(" {}", display_conn),
                Style::default()
                    .fg(dim_color())
                    .add_modifier(Modifier::ITALIC),
            );
        }
    }

    // The session facts (context usage, token totals, queue depth and provider
    // billing) deliberately do NOT live on this row. They used to render here
    // as a consolidated strip, which duplicated the right-hand fact stack and
    // stole the rows that stack probes for free space: with the header strip
    // present the stack could not find a collision-free block and rendered
    // nothing at all. The facts now live in a reserved right-hand column, so the
    // header keeps model identity, connection and the `/model` hint only.

    if !model_is_placeholder {
        // The separator and the hint it introduces fit or fail together. They
        // used to be pushed independently, so whenever the hint did not fit the
        // line still ended in a dangling " · " -- visible on every terminal
        // narrower than the hint, which read as a cut-off string rather than a
        // deliberate omission.
        const HINT: &str = "/model to switch";
        const SEPARATOR: &str = " \u{00b7} ";
        let needed = unicode_width::UnicodeWidthStr::width(SEPARATOR)
            + unicode_width::UnicodeWidthStr::width(HINT);
        if len + needed <= fit_width {
            push_if_fits(
                &mut spans,
                &mut len,
                fit_width,
                SEPARATOR.to_string(),
                Style::default().fg(border_color()),
            );
            push_if_fits(
                &mut spans,
                &mut len,
                fit_width,
                HINT.to_string(),
                Style::default()
                    .fg(muted_text_color())
                    .add_modifier(Modifier::ITALIC),
            );
        }
    }

    Some(Line::from(spans).alignment(Alignment::Left))
}

fn build_persistent_header_with_auth(
    app: &dyn TuiState,
    width: u16,
    auth: &AuthStatus,
    active: ActiveCredentialOverrides,
) -> Vec<Line<'static>> {
    let model = app.provider_model();
    let nice_model = header_model_display_name(&model, &app.provider_name());
    let align = Alignment::Left;
    let w = width as usize;
    let fit_width = w.saturating_sub(4);

    // Keep the header compact and stable throughout the conversation, avoiding
    // a large reflow when the first message arrives.
    let banner = build_alpha_banner(w);
    let banner_rendered = !banner.is_empty();
    let mut lines: Vec<Line> = banner
        .into_iter()
        .map(|line| line.alignment(align))
        .collect();
    lines.push(build_brand_line(
        app,
        align,
        !banner_rendered,
        width as usize,
    ));
    // Visual separator between header brand and content area.
    // NOTE: intentionally static rather than breathing. A time-dependent
    // separator breaks the idle-animation partial repaint, which reproduces
    // every cell outside the animated rows from the previous frame; a
    // breathing separator would freeze mid-breath between full frames.
    // The header's own lines are *wrapped* at `width - 1` (see
    // `prepare_header_cached`), so a separator drawn at exactly `width` would
    // always wrap: ratatui's `Paragraph` does not wrap, it clips, and the
    // `wrap_line` pass before it emits the overflow as a second row. The frame
    // then showed a full-width rule followed by a lone one-cell dash -- a
    // glitch that appeared at every terminal size. Match the wrap width.
    lines.push(build_gradient_separator(w.saturating_sub(1)));

    if let Some(model_line) = build_model_line(app, &model, &nice_model, auth, active, fit_width) {
        lines.push(model_line);
    }

    lines
}

// ---------------------------------------------------------------------------
// Secondary header
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) fn build_header_lines(app: &dyn TuiState, width: u16) -> Vec<Line<'static>> {
    build_secondary_header_lines(app, width)
}

fn build_mcp_line(app: &dyn TuiState, w: usize, align: Alignment) -> Option<Line<'static>> {
    const MAX_MCPS: usize = 4;

    let mcps = app.mcp_servers();
    if mcps.is_empty() {
        return None;
    }

    let shown: Vec<String> = mcps
        .iter()
        .take(MAX_MCPS)
        .map(|(name, count)| {
            if *count > 0 {
                format!("{} ({} tools)", name, count)
            } else {
                format!("{} (…)", name)
            }
        })
        .collect();

    let mut text = format!("mcp: {}", shown.join(", "));
    if mcps.len() > MAX_MCPS {
        text.push_str(&format!(" +{} more", mcps.len() - MAX_MCPS));
    }
    if unicode_width::UnicodeWidthStr::width(text.as_str()) > w {
        text = format!("mcp: {} servers", mcps.len());
    }
    text = truncate_header_text(&text, w);

    // Use brand theme accent for MCP indicator
    Some(
        Line::from(Span::styled(
            text,
            Style::default().fg(BrandTheme::accent()),
        ))
        .alignment(align),
    )
}

/// Keep the project end of a long path visible instead of spending the row
/// on the home-directory prefix. Clip only at complete grapheme boundaries.
pub(super) fn compact_workspace_path(path: &str, width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let path = crate::alphacode_tui_render::single_line_text(path);
    let path = path.as_str();
    if path.width() <= width {
        return path.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut suffix = Vec::new();
    let mut used = 1;
    for part in path.graphemes(true).rev() {
        let cells = part.width();
        if used + cells > width {
            break;
        }
        suffix.push(part);
        used += cells;
    }
    format!("…{}", suffix.into_iter().rev().collect::<String>())
}

fn build_working_dir_line(app: &dyn TuiState, w: usize, align: Alignment) -> Option<Line<'static>> {
    if w == 0 {
        return None;
    }
    let dir = app.working_dir()?;
    let path = abbreviate_home(&dir);
    let label = if w >= 40 { "Workspace " } else { "in " };
    let label = truncate_header_text(label, w);
    let label_width = unicode_width::UnicodeWidthStr::width(label.as_str());
    let available = w.saturating_sub(label_width);
    let branch = app.git_branch().filter(|branch| !branch.trim().is_empty());
    let branch = branch
        .filter(|_| available >= 22)
        .map(|branch| {
            let branch = truncate_header_text(&branch, (available / 3).clamp(8, 28));
            format!(" · git {branch}")
        })
        .unwrap_or_default();
    let path_width =
        available.saturating_sub(unicode_width::UnicodeWidthStr::width(branch.as_str()));
    Some(
        Line::from(vec![
            Span::styled(label, Style::default().fg(dim_color())),
            Span::styled(
                compact_workspace_path(&path, path_width),
                Style::default().fg(BrandTheme::dim_bright()),
            ),
            Span::styled(branch, Style::default().fg(BrandTheme::accent())),
        ])
        .alignment(align),
    )
}

fn build_secondary_header_lines(app: &dyn TuiState, width: u16) -> Vec<Line<'static>> {
    let align = Alignment::Left;
    let w = width as usize;
    let mut lines: Vec<Line> = Vec::new();

    lines.extend(build_mcp_line(app, w, align));
    lines.extend(build_working_dir_line(app, w, align));
    lines.push(Line::from(""));

    lines
}

// ---------------------------------------------------------------------------
// "Updates" box
// ---------------------------------------------------------------------------

/// Build the "Updates" rounded box (unseen release notes) so it can be
/// rendered inside the top padding above the header. `max_lines` bounds the
/// total height including the box borders; entries beyond the budget are
/// collapsed into a "…N more" line. Returns an empty vec when there are no
/// unseen entries or the budget/width is too small for a box.
pub(super) fn build_updates_box_lines(width: u16, max_lines: usize) -> Vec<Line<'static>> {
    let w = width as usize;
    if w <= 20 || max_lines < 3 {
        return Vec::new();
    }
    let new_entries = unseen_changelog_entries();
    if new_entries.is_empty() {
        return Vec::new();
    }

    // Budget for content lines inside the box (borders take 2 lines).
    let content_budget = (max_lines - 2).min(8);
    let has_more = new_entries.len() > content_budget;
    let display_count = if has_more {
        content_budget.saturating_sub(1)
    } else {
        new_entries.len()
    };

    let mut content: Vec<Line> = new_entries
        .iter()
        .take(display_count)
        .map(|entry| {
            Line::from(Span::styled(
                format!("• {}", entry),
                Style::default().fg(BrandTheme::dim()),
            ))
        })
        .collect();
    if has_more {
        content.push(Line::from(Span::styled(
            format!(
                "  …{} more · /changelog to see all",
                new_entries.len() - display_count
            ),
            Style::default().fg(BrandTheme::dim()),
        )));
    }
    if content.is_empty() {
        return Vec::new();
    }

    render_double_rounded_box(
        "Updates",
        content,
        w.saturating_sub(2),
        Style::default().fg(border_color()),
        Style::default().fg(BrandTheme::accent()).bold(),
    )
    .into_iter()
    .map(|line| line.alignment(Alignment::Left))
    .collect()
}

// ---------------------------------------------------------------------------
// Combined entry point
// ---------------------------------------------------------------------------

/// Shortest terminal on which the pinned band spends rows on the wordmark.
///
/// The band is the first thing on screen and it is pinned, so on a short
/// terminal every logo row is a transcript row lost for the whole session.
/// Below this height the band collapses to the compact identity strip; at or
/// above it the logo is always present (see [`pinned_banner_lines`]).
const PINNED_BANNER_MIN_HEIGHT: u16 = 24;

/// Rows the pinned band reserves: the identity rows (model, workspace,
/// divider) plus, on tall enough terminals, the wordmark rows above them.
///
/// The wordmark is all-or-nothing: it is only budgeted when the identity
/// rows fit alongside it in full, so the band never shows a clipped logo.
/// Keep the same footprint when the first message arrives so the transcript
/// viewport stays anchored.
pub(super) fn workspace_header_height(width: u16, height: u16, available_rows: u16) -> u16 {
    if width < 12 || height < 6 || available_rows == 0 {
        return 0;
    }
    let identity_rows = if height >= 18 {
        3
    } else if height >= 12 {
        2
    } else {
        1
    };
    let banner_rows = if height >= PINNED_BANNER_MIN_HEIGHT {
        header_wordmark_rows(width) as u16
    } else {
        0
    };
    if banner_rows > 0 && available_rows >= identity_rows + banner_rows {
        return identity_rows + banner_rows;
    }
    available_rows.min(identity_rows)
}

/// The wordmark lines for the pinned band, or none when the band was not
/// budgeted the rows for them.
///
/// [`workspace_header_height`] only ever reserves the compact strip (at most
/// three rows) or the strip plus the full wordmark, so a band taller than
/// the strip means the wordmark was budgeted; the height check below is the
/// same arithmetic from the draw side, keeping the two in agreement without
/// threading the terminal height through. The art is the shared
/// [`build_alpha_banner`] output — the same rows the splash and the in-scroll
/// header build — centred like the splash centres it.
fn pinned_banner_lines(area: Rect) -> Vec<Line<'static>> {
    let banner = build_alpha_banner(usize::from(area.width));
    if banner.is_empty() || usize::from(area.height) < banner.len() + 3 {
        return Vec::new();
    }
    banner
        .into_iter()
        .map(|line| line.alignment(Alignment::Center))
        .collect()
}

fn model_identity(app: &dyn TuiState, width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    let provider = app.provider_name();
    let model = crate::alphacode_tui_render::single_line_text(&header_model_display_name(
        &app.provider_model(),
        &provider,
    ));
    let route_prefix = format!("{}: ", provider.trim());
    let model = model.strip_prefix(&route_prefix).unwrap_or(&model);
    let model = if model.is_empty() {
        "Select a model"
    } else {
        model
    };
    let provider = crate::alphacode_tui_render::single_line_text(provider.trim());
    let model_style = Style::default()
        .fg(BrandTheme::model())
        .add_modifier(Modifier::BOLD);
    let detail_style = Style::default().fg(BrandTheme::dim_bright());
    let separator = " · ";
    let brand = if width >= 24 {
        crate::alphacode_brand::DISPLAY_NAME
    } else {
        crate::alphacode_brand::MARK
    };
    let mut spans = Vec::with_capacity(7);
    if width >= 42 {
        spans.push(Span::styled(
            format!("{} ", crate::alphacode_brand::MARK),
            Style::default().fg(BrandTheme::accent()),
        ));
    }
    spans.push(Span::styled(
        brand,
        Style::default().fg(BrandTheme::accent()).bold(),
    ));
    spans.push(Span::styled(separator, Style::default().fg(dim_color())));
    let mut used = spans.iter().map(Span::width).sum::<usize>();
    let model_budget = width.saturating_sub(used);
    let provider_width = if provider.is_empty() || model.eq_ignore_ascii_case(&provider) {
        0
    } else {
        let min_provider = provider.width().min(8);
        let unclaimed = model_budget.saturating_sub(model.width() + separator.width());
        let available = if unclaimed >= min_provider {
            unclaimed
        } else {
            model_budget.saturating_sub(model.width().min(24) + separator.width())
        };
        let budget = provider.width().min(width / 3).min(available);
        if budget >= min_provider { budget } else { 0 }
    };
    let model_width = if provider_width > 0 {
        model_budget - provider_width - separator.width()
    } else {
        model_budget
    };
    let model_text = truncate_header_text(model, model_width);
    used += model_text.width();
    spans.push(Span::styled(model_text, model_style));
    if provider_width > 0 {
        push_if_fits(
            &mut spans,
            &mut used,
            width,
            format!(
                "{separator}{}",
                truncate_header_text(&provider, provider_width)
            ),
            detail_style,
        );
    }
    for label in collect_status_items(app) {
        push_if_fits(
            &mut spans,
            &mut used,
            width,
            format!("{separator}{label}"),
            Style::default().fg(if label.contains('↑') {
                BrandTheme::warning()
            } else {
                dim_color()
            }),
        );
    }
    Line::from(spans)
}

fn workspace_identity(app: &dyn TuiState, width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    let dir = app.working_dir().filter(|value| !value.trim().is_empty());
    let session = app.session_display_name().filter(|name| {
        let name = name.trim();
        !name.is_empty()
            && uuid::Uuid::parse_str(name).is_err()
            && app.current_session_id().as_deref() != Some(name)
    });
    let detail = Style::default().fg(BrandTheme::dim_bright());
    let muted = Style::default().fg(muted_text_color());
    let separator = " · ";
    let session = session.map(|name| {
        let name = crate::alphacode_tui_render::single_line_text(&name);
        truncate_header_text(name.trim(), width.min(32))
    });
    let session = session.filter(|text| {
        // Keep enough space for a recognizable workspace suffix as well as
        // the session label. At narrower widths, the project path is the
        // more useful piece of identity to preserve.
        dir.is_none() || width.saturating_sub(text.width() + separator.width()) >= 24
    });
    let mut spans = Vec::new();
    if let Some(dir) = dir {
        let reserved = session
            .as_deref()
            .map_or(0, |text| text.width() + separator.width());
        spans.push(Span::styled(
            compact_workspace_path(&abbreviate_home(&dir), width.saturating_sub(reserved)),
            detail,
        ));
    }
    if let Some(session) = session {
        if !spans.is_empty() {
            spans.push(Span::styled(separator, muted));
        }
        spans.push(Span::styled(session, detail));
    }
    Line::from(spans)
}

fn context_badge(app: &dyn TuiState) -> Option<Span<'static>> {
    let used = app.current_context_tokens()?;
    let limit = crate::alphacode_tui::tui::known_context_limit(app.context_limit())?;
    let percent = (u128::from(used) * 100 + limit as u128 / 2) / limit as u128;
    let label = if used as u128 > limit as u128 {
        "Context >100%".to_string()
    } else {
        format!("Context {percent}%")
    };
    let color = if percent >= 95 {
        crate::alphacode_tui_style::theme::error_color()
    } else if percent >= 80 {
        BrandTheme::warning()
    } else {
        muted_text_color()
    };
    Some(Span::styled(label, Style::default().fg(color)))
}

thread_local! {
    static LATEST_REPLY_CONTROL: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) };
}

pub(super) fn clear_workspace_controls() {
    LATEST_REPLY_CONTROL.set(None);
}

pub(crate) fn latest_reply_control_at(column: u16, row: u16) -> bool {
    LATEST_REPLY_CONTROL
        .get()
        .is_some_and(|area| (area.x..area.right()).contains(&column) && row == area.y)
}

pub(super) fn draw_workspace_header(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
    use ratatui::widgets::Paragraph;

    if area.is_empty() {
        return;
    }
    // The pinned wordmark occupies the top of the band when the layout
    // budgeted it rows; the identity strip renders below it. The band is a
    // fixed chunk above the transcript, so the logo stays on screen no
    // matter how far the transcript scrolls.
    let banner = pinned_banner_lines(area);
    let banner_rows = banner.len() as u16;
    if banner_rows > 0 {
        frame.render_widget(
            Paragraph::new(banner),
            Rect {
                height: banner_rows,
                ..area
            },
        );
    }
    let area = Rect {
        y: area.y.saturating_add(banner_rows),
        height: area.height.saturating_sub(banner_rows),
        ..area
    };
    if area.is_empty() {
        return;
    }
    let pad = u16::from(area.width >= 36);
    let width = usize::from(area.width - pad * 2);
    let paused = app.auto_scroll_paused() && !app.swarm_panel_full_page();
    let badge = if paused && width >= 25 {
        Some(Span::styled(
            if width >= 55 {
                " ↓ Latest · Ctrl+End "
            } else {
                " ↓ Latest "
            },
            Style::default().fg(BrandTheme::accent()).bold().reversed(),
        ))
    } else if width >= 66 {
        context_badge(app)
    } else {
        None
    };
    let badge_width = badge.as_ref().map_or(0, |span| span.width());
    let left_width = if badge_width > 0 {
        width - badge_width - 2
    } else {
        width
    };
    let mut identity = model_identity(app, left_width);
    if let Some(badge) = badge {
        identity.spans.push(Span::raw(
            " ".repeat(width - identity.width() - badge_width),
        ));
        identity.spans.push(badge);
        if paused {
            LATEST_REPLY_CONTROL.set(Some(Rect::new(
                area.right() - pad - badge_width as u16,
                area.y,
                badge_width as u16,
                1,
            )));
        }
    }
    let mut lines = vec![identity];
    if area.height >= 2 {
        lines.push(workspace_identity(app, width));
    }
    if pad > 0 {
        for line in &mut lines {
            line.spans.insert(0, Span::raw(" "));
        }
    }
    let identity_rows = lines.len() as u16;
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(super::user_bg())),
        Rect {
            height: identity_rows,
            ..area
        },
    );
    if area.height > identity_rows {
        let divider = Line::from(Span::styled(
            "─".repeat(usize::from(area.width)),
            Style::default().fg(border_color()),
        ));
        frame.render_widget(
            Paragraph::new(divider),
            Rect::new(area.x, area.y + identity_rows, area.width, 1),
        );
    }
}

/// Build both header sections from one authentication snapshot. Credential
/// discovery can touch several files on Windows, so the render path must not
/// repeat it for the persistent and secondary portions of the same frame.
pub(super) fn build_header_sections(
    app: &dyn TuiState,
    width: u16,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let auth = app.auth_status();
    let active = ActiveCredentialOverrides::from_app(app);
    (
        build_persistent_header_with_auth(app, width, &auth, active),
        build_secondary_header_lines(app, width),
    )
}

/// Number of wordmark rows at the start of the normal header, including its
/// separator row. The remaining status and session details are still useful
/// when the wordmark is pinned separately.
pub(super) fn header_wordmark_rows(width: u16) -> usize {
    build_alpha_banner(usize::from(width)).len()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "ui_header/tests.rs"]
mod tests;
