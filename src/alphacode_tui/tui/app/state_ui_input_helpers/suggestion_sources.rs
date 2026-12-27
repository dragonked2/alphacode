//! Suggestion sources.
use super::*;

impl App {
    /// Typo-resistant fuzzy score. Higher is better; `None` means no match.
    /// Delegates to the shared [`crate::alphacode_tui::tui::fuzzy`] matcher so slash-command
    /// ranking and highlight positions stay in sync.
    pub(in crate::alphacode_tui::tui::app) fn fuzzy_score(
        needle: &str,
        haystack: &str,
    ) -> Option<i32> {
        crate::alphacode_tui::tui::fuzzy::fuzzy_score(needle, haystack)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn rank_suggestions(
        &self,
        needle: &str,
        candidates: Vec<(String, &'static str)>,
    ) -> Vec<(String, &'static str)> {
        let needle = needle.to_lowercase();
        // Bucket 1 = literal prefix matches (exact typing always wins).
        // Bucket 0 = typo-tolerant fuzzy matches by descending score.
        // This runs per keystroke (and per frame while the palette is
        // open), so avoid a lowercased allocation for the overwhelmingly
        // common already-lowercase candidate and precompute the usage
        // rank once per candidate instead of two hash lookups per
        // sort comparison.
        // One ranked candidate: (bucket, score, usage_rank, command, help).
        type ScoredSuggestion = (u8, i32, Option<(u64, u32)>, String, &'static str);
        let mut scored: Vec<ScoredSuggestion> = Vec::new();
        for (cmd, help) in candidates {
            let lower: std::borrow::Cow<'_, str> =
                if cmd.bytes().any(|byte| byte.is_ascii_uppercase()) || !cmd.is_ascii() {
                    std::borrow::Cow::Owned(cmd.to_lowercase())
                } else {
                    std::borrow::Cow::Borrowed(&cmd)
                };
            let bucket_score = if lower.starts_with(&needle) {
                Some((1, i32::MAX))
            } else {
                Self::fuzzy_score(&needle, &lower).map(|score| (0, score))
            };
            if let Some((bucket, score)) = bucket_score {
                let usage_rank = self.command_usage.rank(&cmd);
                scored.push((bucket, score, usage_rank, cmd, help));
            }
        }
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                // Learned recency/frequency: within the same match quality,
                // commands the user actually runs bubble above length/alpha
                // order, so muscle memory is stable from session to session.
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.3.len().cmp(&b.3.len()))
                .then_with(|| a.3.cmp(&b.3))
        });
        scored
            .into_iter()
            .map(|(_, _, _, cmd, help)| (cmd, help))
            .collect()
    }
}

impl App {
    /// Remember an executed input line so the palette ranks its command above
    /// same-match peers next time (recency wins, frequency breaks ties).
    pub(in crate::alphacode_tui::tui::app) fn record_command_usage(&mut self, trimmed: &str) {
        self.command_usage.record_line(trimmed);
    }
}

impl App {
    pub(super) fn command_candidates(&self) -> Vec<(String, &'static str)> {
        if let Some(cache) = self.command_candidates_cache.borrow().as_ref() {
            return cache.candidates.clone();
        }

        fn push_skill_commands(
            commands: &mut Vec<(String, &'static str)>,
            seen: &mut std::collections::HashSet<String>,
            skills: &crate::skill::SkillRegistry,
        ) {
            for skill in skills.list() {
                let command = format!("/{}", skill.name);
                if seen.insert(command.clone()) {
                    commands.push((command, "Activate skill"));
                }
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut commands: Vec<(String, &'static str)> = REGISTERED_COMMANDS
            .iter()
            .filter(|command| !command.hidden)
            .filter_map(|command| {
                let name = command.name.to_string();
                seen.insert(name.clone()).then_some((name, command.help))
            })
            .collect();

        let skills = self.current_skills_snapshot();
        push_skill_commands(&mut commands, &mut seen, &skills);

        // Custom slash commands (.alphacode/commands, ~/.alphacode/commands).
        for (name, _description) in
            super::super::commands_extensibility::custom_command_entries(self)
        {
            if seen.insert(name.clone()) {
                commands.push((name, "Custom command"));
            }
        }

        if self.is_remote && !self.remote_skills.is_empty() {
            for skill in &self.remote_skills {
                let command = format!("/{skill}");
                if seen.insert(command.clone()) {
                    commands.push((command, "Activate skill"));
                }
            }
        }

        *self.command_candidates_cache.borrow_mut() = Some(CommandCandidatesCache {
            candidates: commands.clone(),
        });
        commands
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn is_registered_slash_command(input: &str) -> bool {
        let input = input.trim();
        REGISTERED_COMMANDS.iter().any(|command| {
            input == command.name
                || input
                    .strip_prefix(command.name)
                    .is_some_and(|tail| tail.starts_with(char::is_whitespace))
        })
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn invalidate_command_candidates_cache(&self) {
        *self.command_candidates_cache.borrow_mut() = None;
    }
}

impl App {
    pub(super) fn model_suggestion_candidates(&self) -> Vec<(String, &'static str)> {
        fn push_unique(
            seen: &mut std::collections::HashSet<String>,
            entries: &mut Vec<String>,
            model: String,
        ) {
            if !model.is_empty() && seen.insert(model.clone()) {
                entries.push(model);
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut models = Vec::new();

        if self.is_remote {
            if let Some(current) = self.remote_provider_model.clone() {
                push_unique(&mut seen, &mut models, current);
            }

            // In-memory catalog only. The names-only fallback builder
            // reads a disk cache per model, and this runs on the input
            // thread per keystroke; its model names are exactly the
            // available entries already added below.
            for route in &self.remote_model_options {
                push_unique(&mut seen, &mut models, route.model.clone());
            }

            for model in &self.remote_available_entries {
                push_unique(&mut seen, &mut models, model.clone());
            }
        } else {
            push_unique(&mut seen, &mut models, self.provider.model());
            // Never call `available_models_display()` here: on a catalog
            // memo miss it rebuilds (or waits on the build lock for) the
            // full provider catalog synchronously on the input thread.
            // The picker cache holds the same names once `/model` has
            // opened; before that the preview picker itself is the
            // completion surface and fills from the background loader.
            if let Some(cache) = self.model_picker_cache.as_ref() {
                for entry in &cache.entries {
                    let name = if entry.effort.is_some() {
                        entry
                            .name
                            .rsplit_once(" (")
                            .map(|(base, _)| base.to_string())
                            .unwrap_or_else(|| entry.name.clone())
                    } else {
                        entry.name.clone()
                    };
                    push_unique(&mut seen, &mut models, name);
                }
            }
        }

        models
            .into_iter()
            .map(|model| (format!("/model {}", model), "Switch to model"))
            .collect()
    }
}

impl App {
    pub(super) fn model_provider_suggestion_candidates(
        &self,
        model: &str,
    ) -> Vec<(String, &'static str)> {
        fn push_unique(
            seen: &mut std::collections::HashSet<String>,
            entries: &mut Vec<(String, &'static str)>,
            command: String,
            help: &'static str,
        ) {
            if !command.is_empty() && seen.insert(command.clone()) {
                entries.push((command, help));
            }
        }

        let model = model.trim();
        if model.is_empty() {
            return Vec::new();
        }
        let Some(openrouter_model) = crate::provider::openrouter_catalog_model_id(model) else {
            return Vec::new();
        };

        let mut seen = std::collections::HashSet::new();
        let mut suggestions = Vec::new();
        push_unique(
            &mut seen,
            &mut suggestions,
            format!("/model {}@auto", openrouter_model),
            "Use automatic OpenRouter provider routing",
        );

        // Provider pins come from catalog data already in memory (remote
        // routes or the picker cache). Building fallback routes or asking
        // the provider here read per-model disk caches on the input
        // thread per keystroke; the `@auto` row above always remains.
        if self.is_remote {
            let mut had_route_hint = false;
            for route in &self.remote_model_options {
                if route.model == model && route.api_method == "openrouter" {
                    had_route_hint = true;
                    let help = if route.provider == "auto" {
                        "Use automatic OpenRouter provider routing"
                    } else {
                        "Pin OpenRouter provider"
                    };
                    push_unique(
                        &mut seen,
                        &mut suggestions,
                        format!("/model {}@{}", openrouter_model, route.provider),
                        help,
                    );
                }
            }
            if !had_route_hint {
                for provider in crate::provider::remote_provider_hints_for_model(model) {
                    push_unique(
                        &mut seen,
                        &mut suggestions,
                        format!("/model {}@{}", openrouter_model, provider),
                        "Pin OpenRouter provider",
                    );
                }
            }
        } else {
            if let Some(cache) = self.model_picker_cache.as_ref() {
                for entry in &cache.entries {
                    let base = if entry.effort.is_some() {
                        entry.name.rsplit_once(" (").map(|(base, _)| base)
                    } else {
                        Some(entry.name.as_str())
                    };
                    if base != Some(model) {
                        continue;
                    }
                    for route in &entry.options {
                        if route.api_method == "openrouter" && route.provider != "auto" {
                            push_unique(
                                &mut seen,
                                &mut suggestions,
                                format!("/model {}@{}", openrouter_model, route.provider),
                                "Pin OpenRouter provider",
                            );
                        }
                    }
                }
            }
            for provider in self.provider.available_providers_for_model_in_memory(model) {
                push_unique(
                    &mut seen,
                    &mut suggestions,
                    format!("/model {}@{}", openrouter_model, provider),
                    "Pin OpenRouter provider",
                );
            }
        }

        suggestions
    }
}

impl App {
    /// Get slash-command suggestions for the current input or tab cycle base.
    pub(in crate::alphacode_tui::tui::app) fn get_suggestions_for(
        &self,
        input: &str,
    ) -> Vec<(String, &'static str)> {
        let input = input.trim_start();

        // Only show suggestions when input starts with /
        if !input.starts_with('/') {
            return vec![];
        }

        // A slash token with a second `/` inside it is a filesystem path, not a
        // command. Completing it against the command catalogue produces
        // nonsense suggestions and (before the palette learned to dismiss on
        // `Esc`) trapped the user in an undismissable popup that ate their
        // keystrokes.
        if crate::alphacode_tui::tui::composer_token::is_typing_path(input) {
            return vec![];
        }

        let prefix = input.to_lowercase();
        let prefix_trimmed = prefix.trim_end();

        if prefix.starts_with("/model ") || prefix.starts_with("/models ") {
            if let Some(model_spec) = input
                .strip_prefix("/model ")
                .or_else(|| input.strip_prefix("/models "))
                && let Some((model, _provider_prefix)) = model_spec.rsplit_once('@')
            {
                let suggestions = self.model_provider_suggestion_candidates(model);
                if !suggestions.is_empty() {
                    return self.rank_suggestions(input, suggestions);
                }
            }

            let suggestions = self.model_suggestion_candidates();
            if suggestions.is_empty() {
                return vec![("/model".into(), "Open model picker")];
            }
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/agents ") {
            return self.rank_suggestions(
                input,
                vec![
                    ("/agents swarm".into(), "Configure swarm/subagent model"),
                    ("/agents review".into(), "Configure code review model"),
                    ("/agents judge".into(), "Configure judge model"),
                    ("/agents memory".into(), "Configure memory sidecar model"),
                    ("/agents ambient".into(), "Configure ambient model"),
                ],
            );
        }

        if prefix.starts_with("/subagent-model ") {
            let mut suggestions = vec![
                (
                    "/subagent-model inherit".into(),
                    "Use the current active model",
                ),
                (
                    "/subagent-model show".into(),
                    "Show the current subagent model policy",
                ),
            ];
            suggestions.extend(
                self.model_suggestion_candidates()
                    .into_iter()
                    .map(|(cmd, _)| {
                        (
                            cmd.replacen("/model ", "/subagent-model ", 1),
                            "Pin this subagent model",
                        )
                    }),
            );
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/autoreview ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/autoreview status".into(),
                        "Show current autoreview status",
                    ),
                    ("/autoreview on".into(), "Enable end-of-turn autoreview"),
                    ("/autoreview off".into(), "Disable end-of-turn autoreview"),
                    ("/autoreview now".into(), "Launch a reviewer immediately"),
                ],
            );
        }

        if prefix_trimmed == "/autoreview" {
            return vec![
                (
                    "/autoreview status".into(),
                    "Show current autoreview status",
                ),
                ("/autoreview on".into(), "Enable end-of-turn autoreview"),
                ("/autoreview off".into(), "Disable end-of-turn autoreview"),
                ("/autoreview now".into(), "Launch a reviewer immediately"),
            ];
        }

        if prefix.starts_with("/autojudge ") {
            return self.rank_suggestions(
                input,
                vec![
                    ("/autojudge status".into(), "Show current autojudge status"),
                    ("/autojudge on".into(), "Enable end-of-turn autojudge"),
                    ("/autojudge off".into(), "Disable end-of-turn autojudge"),
                    ("/autojudge now".into(), "Launch a judge immediately"),
                ],
            );
        }

        if prefix_trimmed == "/autojudge" {
            return vec![
                ("/autojudge status".into(), "Show current autojudge status"),
                ("/autojudge on".into(), "Enable end-of-turn autojudge"),
                ("/autojudge off".into(), "Disable end-of-turn autojudge"),
                ("/autojudge now".into(), "Launch a judge immediately"),
            ];
        }

        if prefix.starts_with("/review ") {
            return self.rank_suggestions(
                input,
                vec![("/review".into(), "Launch a one-shot review immediately")],
            );
        }

        if prefix_trimmed == "/review" {
            return vec![("/review".into(), "Launch a one-shot review immediately")];
        }

        if prefix.starts_with("/judge ") {
            return self.rank_suggestions(
                input,
                vec![("/judge".into(), "Launch a one-shot judge immediately")],
            );
        }

        if prefix_trimmed == "/judge" {
            return vec![("/judge".into(), "Launch a one-shot judge immediately")];
        }

        if prefix_trimmed == "/subagent-model" {
            return vec![
                (
                    "/subagent-model show".into(),
                    "Show the current subagent model policy",
                ),
                (
                    "/subagent-model inherit".into(),
                    "Use the current active model",
                ),
            ];
        }

        if prefix.starts_with("/subagent ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/subagent --type general ".into(),
                        "Launch a general-purpose subagent",
                    ),
                    (
                        "/subagent --model ".into(),
                        "Launch a subagent with an explicit model",
                    ),
                    (
                        "/subagent --continue ".into(),
                        "Resume an existing subagent session",
                    ),
                ],
            );
        }

        if prefix_trimmed == "/subagent" {
            return vec![("/subagent ".into(), "Launch a subagent with a prompt")];
        }

        // /model opens the interactive picker, and `/model <name>` supports direct completion.
        if prefix_trimmed == "/model" || prefix_trimmed == "/models" {
            return vec![("/model".into(), "Open model picker or type `/model <name>`")];
        }

        if prefix_trimmed == "/agents" {
            return vec![("/agents".into(), "Open agent model config picker")];
        }

        if prefix.starts_with("/help ") || prefix.starts_with("/? ") {
            let base = if prefix.starts_with("/? ") {
                "/?"
            } else {
                "/help"
            };
            let topics = self
                .command_candidates()
                .into_iter()
                .map(|(cmd, help)| (format!("{} {}", base, cmd.trim_start_matches('/')), help))
                .collect();
            return self.rank_suggestions(input, topics);
        }

        if prefix.starts_with("/colors ") || prefix.starts_with("/color ") {
            let base = if prefix.starts_with("/color ") {
                "/color"
            } else {
                "/colors"
            };
            let mut suggestions: Vec<(String, &'static str)> = vec![
                (
                    format!("{base} harmony"),
                    "Score the palette and list fixes",
                ),
                (
                    format!("{base} generate #8ab4f8"),
                    "Build a harmonious palette from one seed color",
                ),
                (format!("{base} reset"), "Reset every color to its default"),
                (format!("{base} export"), "Print the palette as config TOML"),
            ];
            suggestions.extend(
                crate::alphacode_tui_style::ALL_ROLES
                    .iter()
                    .map(|role| (format!("{base} {} #", role.key()), "Set this color role")),
            );
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/theme ") {
            // Descriptions come straight from the preset catalog so the picker
            // cannot drift from the themes that actually exist.
            let mut suggestions: Vec<(String, &'static str)> =
                vec![("/theme off".into(), "Restore Royal Gold")];
            suggestions.extend(
                crate::alphacode_tui_style::PRESETS
                    .iter()
                    .map(|preset| (format!("/theme {}", preset.id), preset.description)),
            );
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/git ") {
            return self.rank_suggestions(
                input,
                vec![("/git status".into(), "Show branch and working tree status")],
            );
        }

        if prefix_trimmed == "/git" {
            return vec![("/git status".into(), "Show branch and working tree status")];
        }

        if prefix.starts_with("/transcript ") {
            return self.rank_suggestions(
                input,
                vec![(
                    "/transcript path".into(),
                    "Print transcript path without opening",
                )],
            );
        }

        if prefix_trimmed == "/transcript" {
            return vec![(
                "/transcript path".into(),
                "Print transcript path without opening",
            )];
        }

        if prefix.starts_with("/effort ") {
            let (mut efforts, provider) = if self.is_remote {
                let (provider, model) = self.remote_effort_identity();
                (
                    inferred_reasoning_efforts(provider.as_deref(), model.as_deref()),
                    provider.unwrap_or_default(),
                )
            } else {
                (
                    self.provider.available_efforts(),
                    self.provider.name().to_string(),
                )
            };
            if !efforts.is_empty() && !provider.to_ascii_lowercase().contains("copilot") {
                efforts.push("default");
            }
            return self.rank_suggestions(
                input,
                efforts
                    .iter()
                    .map(|e| (format!("/effort {}", e), effort_display_label(e)))
                    .collect(),
            );
        }

        if prefix.starts_with("/fast ") {
            let modes = [
                "on",
                "off",
                "status",
                "default on",
                "default off",
                "default status",
            ];
            return self.rank_suggestions(
                input,
                modes.iter().map(|m| (format!("/fast {}", m), *m)).collect(),
            );
        }

        if prefix.starts_with("/transport ") {
            let transports = ["auto", "https", "websocket"];
            return self.rank_suggestions(
                input,
                transports
                    .iter()
                    .map(|t| (format!("/transport {}", t), *t))
                    .collect(),
            );
        }

        if prefix.starts_with("/compact ") {
            let suggestions = vec![
                ("/compact mode".into(), "Show/change compaction mode"),
                (
                    "/compact mode status".into(),
                    "Show the current compaction mode",
                ),
                ("/compact mode reactive".into(), "Use reactive compaction"),
                ("/compact mode proactive".into(), "Use proactive compaction"),
                ("/compact mode semantic".into(), "Use semantic compaction"),
            ];
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/compact mode ") {
            let modes = ["reactive", "proactive", "semantic"];
            let mut suggestions: Vec<(String, &'static str)> = vec![(
                "/compact mode status".into(),
                "Show the current compaction mode",
            )];
            suggestions.extend(
                modes
                    .iter()
                    .map(|mode| (format!("/compact mode {}", mode), *mode)),
            );
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/cache ") {
            let suggestions = vec![
                ("/cache stats".into(), "Show KV cache stats"),
                ("/cache status".into(), "Alias for /cache stats"),
                ("/cache 1h".into(), "Use 1 hour cache TTL"),
                ("/cache 5m".into(), "Use 5 minute cache TTL"),
            ];
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/login ") || prefix.starts_with("/auth ") {
            let base = if prefix.starts_with("/auth ") {
                "/auth"
            } else {
                "/login"
            };
            let mut suggestions: Vec<(String, &'static str)> = Vec::new();
            if base == "/auth" {
                suggestions.push(("/auth doctor".into(), "Diagnose provider auth issues"));
            }
            suggestions.extend(
                crate::provider_catalog::tui_login_providers()
                    .iter()
                    .map(|provider| (format!("{} {}", base, provider.id), provider.menu_detail)),
            );
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/account ") || prefix.starts_with("/accounts ") {
            let mut suggestions = vec![
                ("/account list".into(), "Open all provider/account actions"),
                ("/account switch".into(), "Switch active account by label"),
                (
                    "/account default-provider".into(),
                    "Set preferred default provider",
                ),
                (
                    "/account default-model".into(),
                    "Set preferred default model",
                ),
                (
                    "/account openai-compatible settings".into(),
                    "Inspect custom OpenAI-compatible settings",
                ),
                (
                    "/account openai-compatible api-base".into(),
                    "Set custom OpenAI-compatible API base",
                ),
            ];
            for provider in crate::provider_catalog::login_providers() {
                suggestions.push((
                    format!("/account {}", provider.id),
                    "Open this provider's account/settings actions",
                ));
                suggestions.push((
                    format!("/account {} settings", provider.id),
                    "Show provider-specific settings",
                ));
                suggestions.push((
                    format!("/account {} login", provider.id),
                    "Start or refresh login for this provider",
                ));
            }
            suggestions.push(("/account claude add".into(), "Add a new Claude account"));
            suggestions.push(("/account openai add".into(), "Add a new OpenAI account"));
            suggestions.push((
                "/account openai transport".into(),
                "Set OpenAI transport preference",
            ));
            suggestions.push((
                "/account openai effort".into(),
                "Set OpenAI reasoning effort preference",
            ));
            if let Ok(accounts) = crate::alphacode_base::auth::claude::list_accounts() {
                for account in accounts {
                    suggestions.push((
                        format!("/account claude switch {}", account.label),
                        "Switch to this Claude account",
                    ));
                }
            }
            if let Ok(accounts) = crate::alphacode_base::auth::codex::list_accounts() {
                for account in accounts {
                    suggestions.push((
                        format!("/account openai switch {}", account.label),
                        "Switch to this OpenAI account",
                    ));
                }
            }
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/memory ") {
            return self.rank_suggestions(
                input,
                vec![
                    ("/memory on".into(), "Enable memory for this session"),
                    ("/memory off".into(), "Disable memory for this session"),
                    ("/memory status".into(), "Show memory feature status"),
                ],
            );
        }

        if prefix.starts_with("/improve ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/improve plan".into(),
                        "Generate a ranked improve todo list without editing",
                    ),
                    (
                        "/improve resume".into(),
                        "Resume the last saved improve mode for this session",
                    ),
                    (
                        "/improve status".into(),
                        "Show current improve batch and inferred status",
                    ),
                    (
                        "/improve stop".into(),
                        "Stop improvement mode after the next safe point",
                    ),
                ],
            );
        }

        if prefix.starts_with("/refactor ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/refactor plan".into(),
                        "Generate a ranked refactor todo list without editing",
                    ),
                    (
                        "/refactor resume".into(),
                        "Resume the last saved refactor mode for this session",
                    ),
                    (
                        "/refactor status".into(),
                        "Show current refactor batch and inferred status",
                    ),
                    (
                        "/refactor stop".into(),
                        "Stop refactor mode after the next safe point",
                    ),
                ],
            );
        }

        if prefix.starts_with("/swarm ") {
            return self.rank_suggestions(
                input,
                vec![
                    ("/swarm on".into(), "Enable swarm for this session"),
                    ("/swarm off".into(), "Disable swarm for this session"),
                    ("/swarm status".into(), "Show swarm feature status"),
                ],
            );
        }

        if prefix.starts_with("/overnight ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/overnight 7".into(),
                        "Start a 7-hour supervised overnight run",
                    ),
                    (
                        "/overnight status".into(),
                        "Show latest overnight run status",
                    ),
                    ("/overnight log".into(), "Show recent overnight events"),
                    ("/overnight review".into(), "Open the generated review page"),
                    ("/overnight cancel".into(), "Request overnight cancellation"),
                ],
            );
        }

        if prefix.starts_with("/subscription ") {
            return self.rank_suggestions(
                input,
                vec![("/subscription status".into(), "Show subscription status")],
            );
        }

        if prefix.starts_with("/alignment ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/alignment status".into(),
                        "Show current and saved alignment",
                    ),
                    (
                        "/alignment centered".into(),
                        "Save centered alignment and apply it now",
                    ),
                    (
                        "/alignment left".into(),
                        "Save left-aligned layout and apply it now",
                    ),
                ],
            );
        }

        if prefix.starts_with("/compact-notifications ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/compact-notifications status".into(),
                        "Show whether notifications are compact",
                    ),
                    (
                        "/compact-notifications on".into(),
                        "Collapse swarm/file-activity notifications to one line",
                    ),
                    (
                        "/compact-notifications off".into(),
                        "Show full multi-line notification cards",
                    ),
                ],
            );
        }

        if prefix.starts_with("/tool-call-details ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/tool-call-details status".into(),
                        "Show whether technical details render on intent rows",
                    ),
                    (
                        "/tool-call-details on".into(),
                        "Show the dimmed technical detail next to tool intents",
                    ),
                    (
                        "/tool-call-details off".into(),
                        "Show only the intent on tool rows that have one",
                    ),
                ],
            );
        }

        if prefix.starts_with("/show-alphagrep-output ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/show-alphagrep-output status".into(),
                        "Show whether alphagrep output is shown inline",
                    ),
                    (
                        "/show-alphagrep-output on".into(),
                        "Render full alphagrep search results inline in chat",
                    ),
                    (
                        "/show-alphagrep-output off".into(),
                        "Show only the one-line alphagrep summary",
                    ),
                ],
            );
        }

        if prefix.starts_with("/config ") {
            return self.rank_suggestions(
                input,
                vec![
                    ("/config ui".into(), "Open the interactive settings overlay"),
                    ("/config init".into(), "Create a default config file"),
                    ("/config create".into(), "Alias for /config init"),
                    ("/config edit".into(), "Open the config file in $EDITOR"),
                ],
            );
        }

        if prefix.starts_with("/mcp ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/mcp status".into(),
                        "Show configured MCP servers and status",
                    ),
                    ("/mcp edit".into(), "Open MCP server config in $EDITOR"),
                    ("/mcp add burp".into(), "Add Burp Suite MCP server"),
                ],
            );
        }

        if prefix.starts_with("/goals show ") {
            let relevant_goals = crate::goal::list_relevant_goals(
                self.session
                    .working_dir
                    .as_deref()
                    .map(std::path::Path::new),
            )
            .unwrap_or_default();
            let suggestions = relevant_goals
                .into_iter()
                .map(|goal| (format!("/goals show {}", goal.id), "Open this goal"))
                .collect();
            return self.rank_suggestions(input, suggestions);
        }

        if prefix.starts_with("/goals ") {
            return self.rank_suggestions(
                input,
                vec![
                    ("/goals resume".into(), "Resume the current goal"),
                    ("/goals show".into(), "Open a specific goal by id"),
                ],
            );
        }

        if prefix.starts_with("/selfdev ") {
            return self.rank_suggestions(
                input,
                vec![
                    (
                        "/selfdev status".into(),
                        "Show current self-dev/build status",
                    ),
                    ("/selfdev enter".into(), "Open a blank self-dev session"),
                    (
                        "/selfdev enter ".into(),
                        "Open a self-dev session with a prompt",
                    ),
                ],
            );
        }

        if prefix.starts_with("/rewind ") {
            let arg = prefix.strip_prefix("/rewind ").unwrap_or_default().trim();
            let visible_count = self.session.rewind_target_count();

            // Rewind targets are 1-based visible conversation message numbers.
            // Do not fuzzy-rank numeric arguments: `/rewind 10` should never be
            // completed or preview-accepted as `/rewind 1` just because `1` is a
            // fuzzy prefix match. If a complete numeric target is present, only
            // surface the exact valid command.
            if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = arg.parse::<usize>()
                    && (1..=visible_count).contains(&n)
                {
                    return vec![(format!("/rewind {}", n), "Rewind to this message")];
                }
                return Vec::new();
            }

            let suggestions = (1..=visible_count)
                .map(|n| (format!("/rewind {}", n), "Rewind to this message"))
                .collect();
            return self.rank_suggestions(input, suggestions);
        }

        self.rank_suggestions(&prefix, self.command_candidates())
    }
}
