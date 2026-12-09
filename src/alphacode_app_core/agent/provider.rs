use super::*;

impl Agent {
    fn sync_compaction_budget_to_provider(&self) {
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.sync_budget_for_provider(&*self.provider);
        }
    }

    pub fn set_premium_mode(&self, mode: crate::provider::copilot::PremiumMode) {
        self.provider.set_premium_mode(mode);
    }

    pub fn premium_mode(&self) -> crate::provider::copilot::PremiumMode {
        self.provider.premium_mode()
    }

    pub fn provider_fork(&self) -> Arc<dyn Provider> {
        self.provider.fork()
    }

    pub fn provider_handle(&self) -> Arc<dyn Provider> {
        Arc::clone(&self.provider)
    }

    pub fn available_models(&self) -> Vec<&'static str> {
        self.provider.available_models()
    }

    pub fn available_models_for_switching(&self) -> Vec<String> {
        self.provider.available_models_for_switching()
    }

    pub fn available_models_display(&self) -> Vec<String> {
        self.provider.available_models_display()
    }

    pub fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        self.provider.model_routes()
    }

    pub fn model_catalog_snapshot(&self) -> crate::alphacode_provider_core::ModelCatalogSnapshot {
        crate::alphacode_provider_core::ModelCatalogSnapshot::new(
            Some(self.provider_name()),
            Some(self.provider_model()),
            self.available_models_display(),
            self.model_routes(),
        )
    }

    pub fn registry(&self) -> Registry {
        self.registry.clone()
    }

    pub async fn compaction_mode(&self) -> crate::config::CompactionMode {
        self.registry.compaction().read().await.mode()
    }

    pub async fn set_compaction_mode(&self, mode: crate::config::CompactionMode) -> Result<()> {
        let compaction = self.registry.compaction();
        let mut manager = compaction.write().await;
        manager.set_mode(mode);
        Ok(())
    }

    pub fn provider_messages(&mut self) -> Vec<Message> {
        self.session.messages_for_provider()
    }

    pub fn set_model(&mut self, model: &str) -> Result<()> {
        self.set_model_from_provider_state_event(
            model,
            crate::provider::ProviderModelSelectionSource::User,
        )
    }

    pub fn set_route_selection(
        &mut self,
        selection: &crate::provider::RouteSelection,
    ) -> Result<()> {
        self.set_route_selection_from_provider_state_event(
            selection,
            crate::provider::ProviderModelSelectionSource::User,
        )
    }

    pub(crate) fn set_route_selection_from_auth(
        &mut self,
        selection: &crate::provider::RouteSelection,
    ) -> Result<()> {
        self.set_route_selection_from_provider_state_event(
            selection,
            crate::provider::ProviderModelSelectionSource::Auth,
        )
    }

    fn set_route_selection_from_provider_state_event(
        &mut self,
        selection: &crate::provider::RouteSelection,
        source: crate::provider::ProviderModelSelectionSource,
    ) -> Result<()> {
        self.provider.set_route_selection(selection)?;
        let resolved_model = self.provider.model();
        self.session.provider_key = Some(selection.runtime_key.stable_id());
        self.session.route_api_method = Some(selection.api_method.clone());
        self.session.model = Some(resolved_model.clone());
        self.sync_compaction_budget_to_provider();
        let event = crate::provider::ProviderStateEvent::selected_model(source, resolved_model);
        self.provider_runtime_state.apply(event);
        self.persist_session_best_effort("route selection");
        self.log_env_snapshot("set_route_selection");
        Ok(())
    }

    pub(crate) fn set_model_from_auth(&mut self, model: &str) -> Result<()> {
        self.set_model_from_provider_state_event(
            model,
            crate::provider::ProviderModelSelectionSource::Auth,
        )
    }

    fn set_model_from_provider_state_event(
        &mut self,
        model: &str,
        source: crate::provider::ProviderModelSelectionSource,
    ) -> Result<()> {
        crate::provider::set_model_with_auth_refresh(self.provider.as_ref(), model)?;
        let resolved_model = self.provider.model();
        self.session.provider_key =
            crate::provider::MultiProvider::session_provider_key_after_model_switch(
                model,
                self.provider.name(),
                self.session.provider_key.as_deref(),
            );
        self.session.model = Some(resolved_model.clone());
        self.sync_compaction_budget_to_provider();
        let event = crate::provider::ProviderStateEvent::selected_model(source, resolved_model);
        self.provider_runtime_state.apply(event);
        self.persist_session_best_effort("model selection");
        self.log_env_snapshot("set_model");
        Ok(())
    }

    pub(crate) fn provider_model_selection_generation(&self) -> u64 {
        self.provider_runtime_state.selection_generation()
    }

    pub(crate) fn user_selected_provider_model_after(&self, generation: u64) -> bool {
        self.provider_runtime_state.user_selected_after(generation)
    }

    pub fn restore_reasoning_effort_from_session(&mut self) {
        if let Some(effort) = self.session.reasoning_effort.clone() {
            if let Err(e) = self.provider.set_reasoning_effort(&effort) {
                // Unsupported effort on this model/profile is not fatal: clear
                // it so chat can proceed (local llama.cpp models accept no
                // effort field). Log at info level to avoid scary errors.
                let msg = format!("{e:#}").to_ascii_lowercase();
                if msg.contains("not supported") || msg.contains("unsupported") {
                    crate::logging::info(&format!(
                        "Session reasoning effort '{}' not supported by this model/profile; continuing without it.",
                        effort
                    ));
                    self.session.reasoning_effort = self.provider.reasoning_effort();
                } else {
                    crate::logging::error(&format!(
                        "Failed to restore session reasoning effort '{}': {}",
                        effort, e
                    ));
                }
            } else {
                self.session.reasoning_effort = self.provider.reasoning_effort();
            }
        } else {
            self.session.reasoning_effort = self.provider.reasoning_effort();
        }
        // Mirror the effort into the deadlock-free side-table so server handlers
        // (e.g. the swarm seed handler) can learn this session's effort without
        // taking the agent lock.
        let effective = self.provider.reasoning_effort();
        crate::session_effort::record_session_effort(&self.session.id, effective.as_deref());
    }

    pub fn set_reasoning_effort(&mut self, effort: &str) -> Result<Option<String>> {
        self.provider.set_reasoning_effort(effort)?;
        let current = self.provider.reasoning_effort();
        self.session.reasoning_effort = current.clone();
        // Keep the side-table in sync (see `restore_reasoning_effort_from_session`).
        crate::session_effort::record_session_effort(&self.session.id, current.as_deref());
        self.log_env_snapshot("set_reasoning_effort");
        self.session.save()?;
        Ok(current)
    }

    pub fn current_reasoning_effort(&self) -> Option<String> {
        self.provider.reasoning_effort()
    }

    /// The reasoning efforts the current model accepts; empty when it has no such setting.
    pub fn available_reasoning_efforts(&self) -> Vec<&'static str> {
        self.provider.available_efforts()
    }

    pub fn subagent_model(&self) -> Option<String> {
        self.session.subagent_model.clone()
    }

    pub fn set_subagent_model(&mut self, model: Option<String>) -> Result<()> {
        self.session.subagent_model = model;
        self.log_env_snapshot("set_subagent_model");
        self.session.save()?;
        Ok(())
    }

    pub fn session_provider_key(&self) -> Option<String> {
        self.session.provider_key.clone()
    }

    /// API method/runtime route used to select the active model (e.g.
    /// "openai-api", "claude-oauth", "openai-compatible:nvidia-nim"). Spawned
    /// swarm agents inherit this so they reconstruct the coordinator's exact
    /// auth route instead of falling back to the config default.
    pub fn session_route_api_method(&self) -> Option<String> {
        self.session.route_api_method.clone()
    }

    /// The credential the active provider will use for the next request, when
    /// the provider distinguishes OAuth (subscription) from API key (cost).
    /// Resolved authoritatively here so remote clients can render billing/usage
    /// without re-deriving it from the provider name.
    pub fn active_resolved_credential(
        &self,
    ) -> Option<crate::alphacode_provider_core::ResolvedCredential> {
        self.provider.active_resolved_credential()
    }

    pub fn set_session_provider_key(&mut self, provider_key: Option<String>) {
        self.session.provider_key = provider_key;
    }

    pub fn rename_session_title(&mut self, title: Option<String>) -> Result<String> {
        self.session.rename_title(title);
        self.log_env_snapshot("rename_session");
        self.session.save()?;
        Ok(self.session.display_title_or_name().to_string())
    }

    pub fn should_auto_generate_title(&self) -> bool {
        !self.session.is_canary
            && self.session.parent_id.is_none()
            && self.session.display_title().is_none()
    }

    pub fn set_generated_session_title(&mut self, title: Option<String>) -> Result<String> {
        self.session.set_generated_title(title);
        self.log_env_snapshot("auto_title_session");
        self.session.save()?;
        Ok(self.session.display_title_or_name().to_string())
    }

    /// Update the saved-chat marker in the authoritative session.
    pub fn set_session_bookmark(&mut self, saved: bool, label: Option<String>) -> Result<()> {
        if saved {
            self.session.mark_saved(label);
        } else {
            self.session.unmark_saved();
        }
        self.session.save()?;
        Ok(())
    }

    pub fn refresh_provider_auth(&self) {
        self.provider.on_auth_changed_preserve_current_provider();
    }

    pub fn session_bookmark(&self) -> (bool, Option<String>) {
        (self.session.saved, self.session.save_label.clone())
    }

    fn first_user_title_fallback(&self) -> Option<String> {
        for message in &self.session.messages {
            if message.role != crate::message::Role::User {
                continue;
            }
            for block in &message.content {
                let crate::message::ContentBlock::Text { text, .. } = block else {
                    continue;
                };
                let trimmed = text.trim();
                if trimmed.is_empty()
                    || trimmed.starts_with("<system-reminder>")
                    || trimmed.starts_with("<session-context>")
                {
                    continue;
                }
                let first_line = trimmed
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("");
                if first_line.is_empty() {
                    continue;
                }
                let compact = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut truncated = crate::util::truncate_str(&compact, 48).to_string();
                if compact.chars().count() > 48 {
                    truncated.push_str("...");
                }
                if !truncated.is_empty() {
                    return Some(truncated);
                }
            }
        }
        None
    }

    pub fn session_display_title(&self) -> String {
        if let Some(title) = self.session.display_title() {
            return title.to_string();
        }
        let name = self.session.display_name();
        if name != self.session.id && !looks_like_session_uuid(name) {
            return name.to_string();
        }
        self.first_user_title_fallback()
            .unwrap_or_else(|| name.to_string())
    }

    pub fn autoreview_enabled(&self) -> Option<bool> {
        self.session.autoreview_enabled
    }

    pub fn set_autoreview_enabled(&mut self, enabled: bool) -> Result<()> {
        self.session.autoreview_enabled = Some(enabled);
        self.log_env_snapshot("set_autoreview_enabled");
        self.session.save()?;
        Ok(())
    }

    pub fn autojudge_enabled(&self) -> Option<bool> {
        self.session.autojudge_enabled
    }

    pub fn set_autojudge_enabled(&mut self, enabled: bool) -> Result<()> {
        self.session.autojudge_enabled = Some(enabled);
        self.log_env_snapshot("set_autojudge_enabled");
        self.session.save()?;
        Ok(())
    }

    /// Set the working directory for this session
    pub fn set_working_dir(&mut self, dir: &str) {
        if self.session.working_dir.as_deref() == Some(dir) {
            return;
        }
        self.session.working_dir = Some(dir.to_string());
        self.session.refresh_initial_session_context_message();
        self.log_env_snapshot("working_dir");
    }

    /// Get the working directory for this session
    pub fn working_dir(&self) -> Option<&str> {
        self.session.working_dir.as_deref()
    }

    /// Get the stored messages (for transcript export)
    pub fn messages(&self) -> &[StoredMessage] {
        &self.session.messages
    }
}

fn looks_like_session_uuid(value: &str) -> bool {
    let raw = value.trim();
    let candidate = raw.strip_prefix("session_").unwrap_or(raw);
    let mut parts = candidate.split('-');
    let expected = [8usize, 4, 4, 4, 12];
    expected.into_iter().all(|len| {
        parts
            .next()
            .is_some_and(|part| part.len() == len && part.chars().all(|c| c.is_ascii_hexdigit()))
    }) && parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::looks_like_session_uuid;

    #[test]
    fn looks_like_session_uuid_matches_bare_and_prefixed_uuids() {
        assert!(looks_like_session_uuid(
            "66022031-1234-5678-9abc-def012345678"
        ));
        assert!(looks_like_session_uuid(
            "session_66022031-1234-5678-9abc-def012345678"
        ));
        assert!(!looks_like_session_uuid("fix auth refresh"));
        assert!(!looks_like_session_uuid("session_short"));
        assert!(!looks_like_session_uuid(""));
    }
}
