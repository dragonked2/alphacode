//! Picker input.
use super::*;

impl App {
    /// When a runtime model-picker preview is visible, route its favorite/default
    /// hotkeys to the focused picker handler. Returns true if the key was consumed.
    pub(in crate::alphacode_tui::tui::app) fn model_picker_preview_hotkey(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> Result<bool> {
        let active = self
            .inline_interactive_state
            .as_ref()
            .map(|picker| picker.preview && picker_is_runtime_model_picker(picker))
            .unwrap_or(false);
        if !active {
            return Ok(false);
        }
        // Use Ctrl+O (set default) and Ctrl+N (toggle favorite) so the picker
        // preview no longer steals Ctrl+B / Ctrl+F / Alt+F, which are the tmux
        // prefix and readline word-navigation keys users rely on while editing
        // the `/model` command line. Cycling favorites stays on Shift+Tab.
        let is_default =
            modifiers.contains(KeyModifiers::CONTROL) && key_char_eq_ignore_ascii_case(code, 'o');
        let is_favorite =
            modifiers.contains(KeyModifiers::CONTROL) && key_char_eq_ignore_ascii_case(code, 'n');
        if is_default || is_favorite {
            self.handle_inline_interactive_key(code, modifiers)?;
            return Ok(true);
        }
        Ok(false)
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_inline_interactive_preview_key(
        &mut self,
        code: &KeyCode,
        modifiers: KeyModifiers,
    ) -> Result<bool> {
        let is_preview = self
            .inline_interactive_state
            .as_ref()
            .is_some_and(|p| p.preview);
        if !is_preview {
            return Ok(false);
        }
        match code {
            KeyCode::Down => {
                if let Some(picker) = self.inline_interactive_state.as_mut() {
                    let max = picker.filtered.len().saturating_sub(1);
                    picker.selected = picker.selected.saturating_add(1).min(max);
                }
                Ok(true)
            }
            KeyCode::Up => {
                if let Some(picker) = self.inline_interactive_state.as_mut() {
                    picker.selected = picker.selected.saturating_sub(1);
                }
                Ok(true)
            }
            KeyCode::Char('j') if modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(picker) = self.inline_interactive_state.as_mut() {
                    let max = picker.filtered.len().saturating_sub(1);
                    picker.selected = picker.selected.saturating_add(1).min(max);
                }
                Ok(true)
            }
            KeyCode::Char('k') if modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(picker) = self.inline_interactive_state.as_mut() {
                    picker.selected = picker.selected.saturating_sub(1);
                }
                Ok(true)
            }
            KeyCode::PageDown => {
                if let Some(picker) = self.inline_interactive_state.as_mut() {
                    let max = picker.filtered.len().saturating_sub(1);
                    picker.selected = picker.selected.saturating_add(5).min(max);
                }
                Ok(true)
            }
            KeyCode::PageUp => {
                if let Some(picker) = self.inline_interactive_state.as_mut() {
                    picker.selected = picker.selected.saturating_sub(5);
                }
                Ok(true)
            }
            KeyCode::Enter => {
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.filtered.is_empty() {
                        self.inline_interactive_state = None;
                        self.input.clear();
                        self.cursor_pos = 0;
                        return Ok(true);
                    }
                    // `/login` + immediate Enter should not silently launch the
                    // first provider's login flow. Without a filter or an
                    // explicit selection there is no clear user choice yet, so
                    // activate the picker and let them pick deliberately.
                    if picker.kind == PickerKind::Login
                        && picker.filter.is_empty()
                        && picker.selected == 0
                    {
                        picker.preview = false;
                        picker.column = 0;
                        self.input.clear();
                        self.cursor_pos = 0;
                        return Ok(true);
                    }
                    picker.preview = false;
                    if picker.kind == PickerKind::Usage {
                        picker.column = 0;
                        self.input.clear();
                        self.cursor_pos = 0;
                        self.request_usage_report();
                        return Ok(true);
                    }
                    picker.column = picker.preview_activation_column();
                }
                self.input.clear();
                self.cursor_pos = 0;
                self.handle_inline_interactive_key(KeyCode::Enter, modifiers)?;
                Ok(true)
            }
            KeyCode::Esc => {
                // Keep any background picker load running: its result is
                // cached on completion (without reopening the picker), so
                // the next `/model` paints instantly instead of rebuilding.
                self.inline_interactive_state = None;
                self.input.clear();
                self.cursor_pos = 0;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

impl App {
    pub(super) fn handle_account_picker_selection(&mut self, action: AccountPickerAction) {
        match action {
            AccountPickerAction::Switch { provider_id, label } => {
                if self.is_remote {
                    self.pending_account_picker_action = Some(AccountPickerAction::Switch {
                        provider_id: provider_id.clone(),
                        label: label.clone(),
                    });
                    self.set_status_notice(format!("Account → {} ({})", label, provider_id));
                    return;
                }

                match provider_id.as_str() {
                    "claude" => self.switch_account(&label),
                    "openai" => self.switch_openai_account(&label),
                    _ => self.push_display_message(DisplayMessage::error(format!(
                        "Provider `{}` does not support account switching.",
                        provider_id
                    ))),
                }
            }
            AccountPickerAction::Add { provider_id } => match provider_id.as_str() {
                "claude" => match crate::alphacode_base::auth::claude::next_account_label() {
                    Ok(label) => self.start_claude_login_for_account(&label),
                    Err(e) => self.push_display_message(DisplayMessage::error(format!(
                        "Failed to prepare Claude account: {}",
                        e
                    ))),
                },
                "openai" => match crate::alphacode_base::auth::codex::next_account_label() {
                    Ok(label) => self.start_openai_login_for_account(&label),
                    Err(e) => self.push_display_message(DisplayMessage::error(format!(
                        "Failed to prepare OpenAI account: {}",
                        e
                    ))),
                },
                _ => self.push_display_message(DisplayMessage::error(format!(
                    "Provider `{}` does not support multiple accounts.",
                    provider_id
                ))),
            },
            AccountPickerAction::Replace { provider_id, label } => match provider_id.as_str() {
                "claude" => self.start_claude_login_for_account(&label),
                "openai" => self.start_openai_login_for_account(&label),
                _ => self.push_display_message(DisplayMessage::error(format!(
                    "Provider `{}` does not support account replacement.",
                    provider_id
                ))),
            },
            AccountPickerAction::OpenCenter { provider_filter } => {
                self.open_account_center(provider_filter.as_deref())
            }
        }
    }
}

impl App {
    pub(super) fn toggle_selected_model_favorite(&mut self) {
        let Some(toggled) = (|| {
            let picker = self.inline_interactive_state.as_mut()?;
            if !picker_is_runtime_model_picker(picker) || picker.filtered.is_empty() {
                return None;
            }
            let idx = picker.filtered[picker.selected];
            let entry = picker.entries.get_mut(idx)?;
            if !matches!(entry.action, PickerAction::Model) {
                return None;
            }
            let base_name = model_entry_base_name(entry);
            let effort = entry.effort.clone();
            let route = entry.options.get(entry.selected_option).cloned()?;
            let key = model_picker_usage_key(&base_name, &route, effort.as_deref());
            let mut store = load_model_picker_favorites_store();
            store.version = MODEL_PICKER_FAVORITES_VERSION;
            let is_favorite = if store.favorites.remove(&key) {
                false
            } else {
                store.favorites.insert(key);
                true
            };
            entry.is_favorite = is_favorite;
            Some((
                entry.name.clone(),
                effort,
                route.provider.clone(),
                route.api_method.clone(),
                is_favorite,
                store,
            ))
        })() else {
            return;
        };
        let (entry_name, effort, route_provider, route_api_method, is_favorite, store) = toggled;
        save_model_picker_favorites_store(&store);
        // Patch the cached flag instead of invalidating the whole picker
        // cache, which forced the next open through a full rebuild.
        self.patch_model_picker_cache_favorite(
            &entry_name,
            effort.as_deref(),
            &route_provider,
            &route_api_method,
            is_favorite,
        );
        let action = if is_favorite {
            "Favorited"
        } else {
            "Unfavorited"
        };
        self.set_status_notice(format!("{} {}", action, entry_name));
    }
}

impl App {
    pub(super) fn cycle_selected_model_favorite(&mut self) {
        let selected_name = (|| {
            let picker = self.inline_interactive_state.as_mut()?;
            if !picker_is_runtime_model_picker(picker) || picker.filtered.is_empty() {
                return None;
            }
            let total = picker.filtered.len();
            for offset in 1..=total {
                let next = (picker.selected + offset) % total;
                let entry_idx = picker.filtered[next];
                if picker
                    .entries
                    .get(entry_idx)
                    .map(|entry| entry.is_favorite)
                    .unwrap_or(false)
                {
                    picker.selected = next;
                    picker.column = 0;
                    return picker
                        .entries
                        .get(entry_idx)
                        .map(|entry| entry.name.clone());
                }
            }
            None
        })();
        if let Some(entry_name) = selected_name {
            self.set_status_notice(format!("Favorite → {}", entry_name));
        } else {
            self.set_status_notice("No favorited models yet. Use Ctrl+N to favorite one.");
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn cycle_model_favorite_hotkey(&mut self) {
        if self
            .inline_interactive_state
            .as_ref()
            .map(picker_is_runtime_model_picker)
            .unwrap_or(false)
        {
            self.cycle_selected_model_favorite();
            return;
        }

        self.open_model_picker_preserving_input();
        if !self
            .inline_interactive_state
            .as_ref()
            .map(picker_is_runtime_model_picker)
            .unwrap_or(false)
        {
            self.set_status_notice("Model favorites unavailable until model routes finish loading");
            return;
        }
        self.cycle_selected_model_favorite();
        let _ = self.handle_inline_interactive_key(KeyCode::Enter, KeyModifiers::NONE);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_inline_interactive_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> Result<()> {
        match code {
            KeyCode::Esc => {
                if let Some(ref mut picker) = self.inline_interactive_state
                    && !picker.filter.is_empty()
                {
                    picker.filter.clear();
                    Self::apply_inline_interactive_filter(picker);
                    return Ok(());
                }
                // As above, let a background load finish into the cache.
                self.inline_interactive_state = None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let vim_nav = self
                    .inline_interactive_state
                    .as_ref()
                    .map(|picker| picker.uses_compact_navigation())
                    .unwrap_or(false);
                if matches!(code, KeyCode::Char('k'))
                    && !modifiers.contains(KeyModifiers::CONTROL)
                    && !vim_nav
                {
                    if let Some(ref mut picker) = self.inline_interactive_state {
                        picker.filter.push('k');
                        Self::apply_inline_interactive_filter(picker);
                    }
                    return Ok(());
                }
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.column == 0 {
                        picker.selected = picker.selected.saturating_sub(1);
                    } else if let Some(&idx) = picker.filtered.get(picker.selected) {
                        let entry = &mut picker.entries[idx];
                        entry.selected_option = entry.selected_option.saturating_sub(1);
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let vim_nav = self
                    .inline_interactive_state
                    .as_ref()
                    .map(|picker| picker.uses_compact_navigation())
                    .unwrap_or(false);
                if matches!(code, KeyCode::Char('j'))
                    && !modifiers.contains(KeyModifiers::CONTROL)
                    && !vim_nav
                {
                    if let Some(ref mut picker) = self.inline_interactive_state {
                        picker.filter.push('j');
                        Self::apply_inline_interactive_filter(picker);
                    }
                    return Ok(());
                }
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.column == 0 {
                        let max = picker.filtered.len().saturating_sub(1);
                        picker.selected = picker.selected.saturating_add(1).min(max);
                    } else if let Some(&idx) = picker.filtered.get(picker.selected) {
                        let entry = &mut picker.entries[idx];
                        let max = entry.options.len().saturating_sub(1);
                        entry.selected_option = (entry.selected_option + 1).min(max);
                    }
                }
            }
            KeyCode::Right => {
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.uses_compact_navigation() {
                        return Ok(());
                    }
                    if picker.column < picker.max_navigable_column()
                        && let Some(&idx) = picker.filtered.get(picker.selected)
                        && (picker.entries[idx].options.len() > 1 || picker.column > 0)
                    {
                        picker.column += 1;
                    }
                }
            }
            KeyCode::BackTab => {
                if self
                    .inline_interactive_state
                    .as_ref()
                    .map(picker_is_runtime_model_picker)
                    .unwrap_or(false)
                {
                    self.cycle_selected_model_favorite();
                    return Ok(());
                }
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.uses_compact_navigation() {
                        return Ok(());
                    }
                    if picker.column > 0 {
                        picker.column -= 1;
                    }
                }
            }
            KeyCode::Left => {
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.uses_compact_navigation() {
                        return Ok(());
                    }
                    if picker.column > 0 {
                        picker.column -= 1;
                    }
                }
            }
            KeyCode::Tab => {
                if let Some(ref mut picker) = self.inline_interactive_state {
                    if picker.uses_compact_navigation() {
                        return Ok(());
                    }
                    if picker.column == 0 && !picker.filter.is_empty() {
                        Self::tab_complete_inline_interactive_filter(picker);
                    } else if picker.column < picker.max_navigable_column()
                        && let Some(&idx) = picker.filtered.get(picker.selected)
                        && (picker.entries[idx].options.len() > 1 || picker.column > 0)
                    {
                        picker.column += 1;
                    }
                }
            }
            code if modifiers.contains(KeyModifiers::CONTROL)
                && key_char_eq_ignore_ascii_case(code, 'o') =>
            {
                if let Some(ref picker) = self.inline_interactive_state {
                    if !picker_is_runtime_model_picker(picker) {
                        return Ok(());
                    }
                    if picker.filtered.is_empty() {
                        return Ok(());
                    }
                    let idx = picker.filtered[picker.selected];
                    let entry = &picker.entries[idx];
                    if !matches!(entry.action, PickerAction::Model) {
                        return Ok(());
                    }
                    let route = entry.options.get(entry.selected_option);

                    let bare_name = model_entry_base_name(entry);
                    let entry_effort = entry.effort.clone();

                    let (model_spec, provider_key) = if let Some(r) = route {
                        let selection =
                            crate::provider::MultiProvider::default_model_selection_from_route(
                                &bare_name,
                                &r.api_method,
                                &r.provider,
                            );
                        (selection.model_spec, selection.provider_key)
                    } else {
                        (bare_name.clone(), None)
                    };

                    let notice = format!(
                        "Default → {} via {}",
                        model_spec,
                        provider_key.as_deref().unwrap_or("auto")
                    );

                    match crate::config::Config::set_default_model(
                        Some(&model_spec),
                        provider_key.as_deref(),
                    ) {
                        Ok(()) => {
                            // Persist the effort variant the user picked, so an
                            // effort-qualified entry (e.g. "Claude Opus 5 (high)")
                            // survives restarts instead of silently dropping the
                            // effort (issue #675).
                            if let Some(effort) = entry_effort.as_deref() {
                                let save_result = match provider_key.as_deref() {
                                    Some("claude-oauth") | Some("claude-api") => {
                                        Some(crate::config::Config::set_anthropic_reasoning_effort(
                                            Some(effort),
                                        ))
                                    }
                                    Some("openai-oauth") | Some("openai-api") => {
                                        Some(crate::config::Config::set_openai_reasoning_effort(
                                            Some(effort),
                                        ))
                                    }
                                    _ => None,
                                };
                                if let Some(Err(e)) = save_result {
                                    self.push_display_message(DisplayMessage::error(format!(
                                        "Saved default model, but failed to save effort: {}",
                                        e
                                    )));
                                }
                            }
                            self.invalidate_model_picker_cache();
                            if let Some(ref mut picker) = self.inline_interactive_state {
                                for entry in &mut picker.entries {
                                    entry.is_default = false;
                                }
                                if let Some(entry) = picker.entries.get_mut(idx) {
                                    entry.is_default = true;
                                }
                            }
                            self.push_display_message(DisplayMessage::system(format!(
                                "Saved default model: {} via {}. This affects future sessions.",
                                model_spec,
                                provider_key.as_deref().unwrap_or("auto")
                            )));
                            self.set_status_notice(notice)
                        }
                        Err(e) => self.set_status_notice(format!("Failed to save default: {}", e)),
                    }
                }
            }
            code if modifiers.contains(KeyModifiers::CONTROL)
                && key_char_eq_ignore_ascii_case(code, 'n') =>
            {
                self.toggle_selected_model_favorite();
            }
            KeyCode::Enter => {
                let Some(ref mut picker) = self.inline_interactive_state else {
                    return Ok(());
                };
                if picker.filtered.is_empty() {
                    return Ok(());
                }
                let idx = picker.filtered[picker.selected];
                let entry = picker.entries[idx].clone();

                // The loading placeholder is not a selectable route:
                // Enter while the catalog is still filling must not
                // "switch" to the current model through its stand-in
                // route and close the picker. Keep it open; the filled
                // list installs in place when the load lands.
                if matches!(entry.action, PickerAction::Model)
                    && picker.entries.len() == 1
                    && entry
                        .options
                        .first()
                        .is_some_and(|route| route.api_method == "current")
                    && self.pending_model_picker_load.is_some()
                {
                    self.set_status_notice("Updating model list\u{2026}");
                    return Ok(());
                }

                if matches!(entry.action, PickerAction::Model) {
                    if picker.column == 0 && entry.options.len() > 1 {
                        picker.column = 1;
                        return Ok(());
                    }
                    if picker.column == 1 {
                        picker.column = picker.max_navigable_column();
                        return Ok(());
                    }
                }

                let route = &entry.options[entry.selected_option];

                // Model rows report an unavailable route through the
                // `PickerAction::Model` arm below, which explains how to recover
                // and deliberately leaves the picker open so the user can pick
                // another model. Every other picker kind has no richer message,
                // so it keeps the terse close-and-notice behaviour.
                if !route.available && !matches!(entry.action, PickerAction::Model) {
                    let detail = if route.detail.is_empty() {
                        "not available".to_string()
                    } else {
                        route.detail.clone()
                    };
                    self.inline_interactive_state = None;
                    self.set_status_notice(format!("{} - {}", entry.name, detail));
                    return Ok(());
                }

                match entry.action {
                    PickerAction::Account(selection) => {
                        self.inline_interactive_state = None;
                        self.handle_account_picker_selection(selection);
                    }
                    PickerAction::Login(provider) => {
                        self.inline_interactive_state = None;
                        self.start_login_provider(provider);
                    }
                    PickerAction::Logout(provider) => {
                        self.inline_interactive_state = None;
                        self.start_logout_provider(provider);
                    }
                    PickerAction::LogoutAll => {
                        self.inline_interactive_state = None;
                        self.start_logout_all();
                    }
                    PickerAction::Usage {
                        title,
                        subtitle,
                        status,
                        detail_lines,
                        ..
                    } => {
                        self.inline_interactive_state = None;
                        let mut content = vec![format!("# {}", title), subtitle];
                        content.push(format!("status: {}", status.label_for_display()));
                        content.extend(detail_lines);
                        self.push_display_message(DisplayMessage::usage(content.join("\n")));
                        self.set_status_notice(format!("Usage → {}", title));
                    }
                    PickerAction::AgentTarget(target) => {
                        self.open_agent_model_picker(target);
                    }
                    PickerAction::AgentModelChoice {
                        target,
                        clear_override,
                    } => {
                        self.inline_interactive_state = None;
                        let result = if clear_override {
                            save_agent_model_override(target, None)
                        } else {
                            let spec = model_entry_saved_spec(&entry);
                            save_agent_model_override(target, Some(&spec))
                        };
                        match result {
                            Ok(()) => {
                                let label = agent_model_target_label(target);
                                if clear_override {
                                    self.push_display_message(DisplayMessage::system(format!(
                                        "{} model override cleared. It now inherits `{}`.",
                                        label,
                                        agent_model_default_summary(target, self)
                                    )));
                                    self.set_status_notice(format!("{} model: inherit", label));
                                } else {
                                    let spec = model_entry_saved_spec(&entry);
                                    self.push_display_message(DisplayMessage::system(format!(
                                        "Saved {} model override: `{}`.",
                                        label, spec
                                    )));
                                    self.set_status_notice(format!("{} model → {}", label, spec));
                                }
                            }
                            Err(error) => {
                                self.push_display_message(DisplayMessage::error(format!(
                                    "Failed to save {} model override: {}",
                                    agent_model_target_label(target),
                                    error
                                )));
                                self.set_status_notice("Agent model save failed");
                            }
                        }
                    }
                    PickerAction::Model => {
                        if !route.available {
                            self.push_display_message(DisplayMessage::error(
                                crate::alphacode_tui::tui::app::model_context::unavailable_model_route_message(
                                    &entry.name,
                                    &route.provider,
                                    &route.detail,
                                    self.is_remote,
                                ),
                            ));
                            self.set_status_notice("Model switch failed");
                            return Ok(());
                        }

                        let bare_name = model_entry_base_name(&entry);
                        let spec = if crate::provider::ModelRouteApiMethod::parse(&route.api_method)
                            .is_openrouter()
                            && route.provider == "auto"
                        {
                            openrouter_route_model_id(&bare_name)
                        } else {
                            picker_route_model_spec(&entry, route)
                        };
                        let route_selection = picker_route_selection(&entry, route);

                        let is_alphacloud = route.api_method
                            == format!(
                                "openai-compatible:{}",
                                crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID
                            );
                        let effort = if is_alphacloud {
                            None
                        } else {
                            entry.effort.clone()
                        };
                        record_model_picker_selection(&bare_name, route, effort.as_deref());
                        let method_label =
                            crate::provider::ModelRouteApiMethod::parse(&route.api_method)
                                .display_label();
                        // Placeholder routes ("remote-catalog"/"current") are
                        // catalog-refresh stand-ins, not real provider routes:
                        // surfacing them produced confusing notices like
                        // "Model → x via Claude (remote-catalog) · refreshing
                        // route details…" right before the real switch
                        // confirmation. Show just the model in that case.
                        let placeholder_route =
                            placeholder_routes::is_placeholder_route_method(&route.api_method);
                        let pretty_entry_name = if is_alphacloud {
                            crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE
                                .display_name
                                .to_string()
                        } else {
                            crate::alphacode_provider_metadata::internal_model_display_name(
                                &bare_name,
                            )
                            .unwrap_or(&entry.name)
                            .to_string()
                        };
                        let notice = if placeholder_route || is_alphacloud {
                            format!("Model → {}", pretty_entry_name)
                        } else {
                            format!(
                                "Model → {} via {} ({})",
                                pretty_entry_name, route.provider, method_label
                            )
                        };
                        let route_detail = if placeholder_route || is_alphacloud {
                            String::new()
                        } else {
                            route.detail.trim().to_string()
                        };

                        // Record exactly which model spec + route the user chose
                        // and how it will be applied. Pairs with the server-side
                        // model-switch logs so we can trace a `/model` choice all
                        // the way to the provider endpoint that ends up serving it
                        // (issues #292/#278: switch routes to wrong endpoint).
                        crate::logging::event_info(
                            "model_picker_select",
                            vec![
                                ("entry", entry.name.clone()),
                                ("spec", spec.clone()),
                                ("provider", route.provider.clone()),
                                ("api_method", route.api_method.clone()),
                                ("route_provider", route_selection.provider_label.clone()),
                                ("route_model", route_selection.model.clone()),
                                ("route_api_method", route_selection.api_method.clone()),
                                (
                                    "effort",
                                    effort.clone().unwrap_or_else(|| "none".to_string()),
                                ),
                                ("remote", self.is_remote.to_string()),
                            ],
                        );

                        if self.is_remote {
                            self.inline_interactive_state = None;
                            self.upstream_provider = None;
                            self.status_detail = None;
                            // Track the chosen method client-side so post-error
                            // fallback picks know which credential path the
                            // active route uses (remote sessions have no other
                            // route bookkeeping).
                            self.session.route_api_method =
                                Some(route_selection.api_method.clone());
                            self.pending_route_selection = Some(route_selection);
                            self.pending_model_switch = Some(spec);
                            // In remote mode `self.provider` is a local
                            // stand-in, so applying the picked effort variant
                            // to it does not reach the server. Stage it so the
                            // remote dispatcher forwards it right after the
                            // model switch; otherwise the server keeps its
                            // configured default (low) and silently runs e.g.
                            // "gpt-5.5 (high)" at low effort (issue #427).
                            self.pending_reasoning_effort = effort.clone();
                        } else {
                            match self.provider.set_route_selection(&route_selection) {
                                Ok(()) => {
                                    self.inline_interactive_state = None;
                                    self.provider_session_id = None;
                                    self.session.provider_session_id = None;
                                    self.upstream_provider = None;
                                    self.status_detail = None;
                                    self.invalidate_model_picker_cache();
                                    let active_model = self.provider.model();
                                    self.update_context_limit_for_model(&active_model);
                                    self.session.provider_key = crate::provider::MultiProvider::session_provider_key_after_model_switch(
                                        &spec,
                                        self.provider.name(),
                                        self.session.provider_key.as_deref(),
                                    );
                                    self.session.model = Some(active_model.clone());
                                    self.session.route_api_method =
                                        Some(route_selection.api_method.clone());
                                    crate::logging::event_info(
                                        "model_picker_select_applied",
                                        vec![
                                            ("spec", spec.clone()),
                                            ("active_model", active_model),
                                            ("provider", self.provider.name().to_string()),
                                            ("api_method", route_selection.api_method.clone()),
                                        ],
                                    );
                                }
                                Err(error) => {
                                    crate::logging::event_error(
                                        "model_picker_select_failed",
                                        vec![
                                            ("spec", spec.clone()),
                                            ("provider", route.provider.clone()),
                                            ("api_method", route_selection.api_method.clone()),
                                            ("error", error.to_string()),
                                        ],
                                    );
                                    self.push_display_message(DisplayMessage::error(
                                        crate::alphacode_tui::tui::app::model_context::model_switch_failure_message(
                                            &error.to_string(),
                                            self.is_remote,
                                        ),
                                    ));
                                    self.set_status_notice("Model switch failed");
                                    return Ok(());
                                }
                            }
                        }
                        // Remote effort is staged above for the server. The local
                        // stand-in may not implement reasoning controls at all.
                        if !self.is_remote {
                            let effort_error = effort.as_deref().and_then(|effort| {
                                match self.provider.set_reasoning_effort(effort) {
                                    Ok(()) => {
                                        self.record_local_reasoning_effort();
                                        None
                                    }
                                    Err(error) => Some(format!(
                                        "Model switched, but effort '{effort}' could not be applied: {error}"
                                    )),
                                }
                            });
                            // Persist the model and effort together. A second save
                            // can checkpoint the same transcript on the input thread.
                            if let Err(error) = self.session.save() {
                                crate::logging::warn(&format!("Failed to save session: {error}"));
                            }
                            if let Some(error) = effort_error {
                                self.push_display_message(DisplayMessage::error(error));
                                self.set_status_notice("Model switched; effort change failed");
                                return Ok(());
                            }
                        }
                        if !route_detail.is_empty() {
                            self.push_display_message(DisplayMessage::system(format!(
                                "{}\n{}",
                                notice, route_detail
                            )));
                        }
                        self.set_status_notice(if route_detail.is_empty() {
                            notice
                        } else {
                            format!("{} · {}", notice, route_detail)
                        });
                        // First-run onboarding: a model choice advances the flow.
                        self.onboarding_after_model_select();
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(ref mut picker) = self.inline_interactive_state
                    && !picker.filter.is_empty()
                {
                    let end = crate::alphacode_tui::tui::core::prev_grapheme_boundary(
                        &picker.filter,
                        picker.filter.len(),
                    );
                    picker.filter.truncate(end);
                    Self::apply_inline_interactive_filter(picker);
                }
            }
            KeyCode::Char(c) => {
                if let Some(ref mut picker) = self.inline_interactive_state
                    && !c.is_control()
                {
                    picker.filter.push(c);
                    Self::apply_inline_interactive_filter(picker);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn picker_fuzzy_score(
        pattern: &str,
        text: &str,
    ) -> Option<i32> {
        crate::alphacode_fuzzy::fuzzy_score_tokens(pattern, text)
    }
}

impl App {
    /// Apply filter if the debounce window has elapsed (for tick/refresh paths).
    pub(in crate::alphacode_tui::tui::app) fn apply_inline_interactive_filter(
        picker: &mut InlineInteractiveState,
    ) {
        // Skip only when filter text is unchanged (correctness-preserving).
        if picker.filter == picker.last_scored_filter {
            return;
        }
        if picker.filter.is_empty() {
            picker.filtered = (0..picker.entries.len()).collect();
        } else {
            let query = picker.filter.trim();
            // Prepare the query once per keystroke instead of re-parsing and
            // re-lowercasing it for every entry.
            let prepared = crate::alphacode_fuzzy::PreparedTokenQuery::new(&picker.filter);
            // Reuse the route search buffer across entries and alternate
            // routes; formatting a fresh String for every candidate adds
            // allocator churn while a user types in a large model catalog.
            let mut model_route_search = String::new();
            let mut scored: Vec<(usize, bool, i32, Option<usize>)> = picker
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    model_route_search.clear();
                    let is_model_entry =
                        picker.kind == PickerKind::Model && matches!(m.action, PickerAction::Model);
                    let pretty_model_family = is_model_entry.then(|| {
                        crate::alphacode_tui::tui::app::helpers::model_names::
                            pretty_known_model_family(&m.name)
                            .unwrap_or_default()
                    });
                    if is_model_entry {
                        let route = m.active_option();
                        model_route_search.push_str(&m.name);
                        model_route_search.push(' ');
                        model_route_search
                            .push_str(pretty_model_family.as_deref().unwrap_or_default());
                        if let Some(route) = route {
                            model_route_search.push(' ');
                            model_route_search.push_str(&route.provider);
                            model_route_search.push(' ');
                            model_route_search.push_str(&route.api_method);
                            model_route_search.push(' ');
                            model_route_search.push_str(&route.detail);
                        }
                    } else {
                        model_route_search.push_str(&picker.filter_text(m));
                    }
                    let mut matched = prepared
                        .score(&model_route_search)
                        .map(|score| (score, None));
                    // A model can have multiple providers. Search its other
                    // routes when the active one does not match, and select
                    // the matching route so Enter uses what the user found.
                    if matched.is_none() && is_model_entry && m.options.len() > 1 {
                        for (option_index, route) in m.options.iter().enumerate() {
                            if option_index == m.selected_option {
                                continue;
                            }
                            model_route_search.clear();
                            model_route_search.push_str(&m.name);
                            model_route_search.push(' ');
                            model_route_search
                                .push_str(pretty_model_family.as_deref().unwrap_or_default());
                            model_route_search.push(' ');
                            model_route_search.push_str(&route.provider);
                            model_route_search.push(' ');
                            model_route_search.push_str(&route.api_method);
                            model_route_search.push(' ');
                            model_route_search.push_str(&route.detail);
                            if let Some(score) = prepared.score(&model_route_search)
                                && matched.as_ref().is_none_or(|(best, _)| score > *best)
                            {
                                matched = Some((score, Some(option_index)));
                            }
                        }
                    }
                    matched.map(|(s, option)| {
                        let usage_bonus = m.usage_score.min(i32::MAX as u32) as i32;
                        let bonus = usage_bonus.saturating_add(if m.recommended { 5 } else { 0 });
                        (
                            i,
                            m.name.eq_ignore_ascii_case(query),
                            s.saturating_add(bonus),
                            option,
                        )
                    })
                })
                .collect();
            scored.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then(b.2.cmp(&a.2))
                    .then(
                        picker.entries[a.0]
                            .recommendation_rank
                            .cmp(&picker.entries[b.0].recommendation_rank),
                    )
                    .then_with(|| picker.entries[a.0].name.cmp(&picker.entries[b.0].name))
            });
            picker.filtered = scored
                .into_iter()
                .map(|(i, _, _, option)| {
                    if let Some(option) = option {
                        picker.entries[i].selected_option = option;
                    }
                    i
                })
                .collect();
        }
        if picker.filtered.is_empty() {
            picker.selected = 0;
        } else {
            picker.selected = picker.selected.min(picker.filtered.len() - 1);
        }
        // Cache empty results too so backspacing restores the previous matches.
        picker.last_scored_filter.clone_from(&picker.filter);
        picker.filter_score_at = Some(std::time::Instant::now());
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn tab_complete_inline_interactive_filter(
        picker: &mut InlineInteractiveState,
    ) {
        if picker.filtered.is_empty() {
            return;
        }
        if picker.filtered.len() == 1 {
            let name = picker.entries[picker.filtered[0]].name.clone();
            picker.filter = name;
            Self::apply_inline_interactive_filter(picker);
            return;
        }
        let names: Vec<&str> = picker
            .filtered
            .iter()
            .map(|&i| picker.entries[i].name.as_str())
            .collect();
        let first_chars: Vec<char> = names[0].chars().collect();
        let mut prefix_len = first_chars.len();
        for name in names.iter().skip(1) {
            let mut common = 0;
            for (a, b) in first_chars.iter().zip(name.chars()) {
                if a.to_lowercase().eq(b.to_lowercase()) {
                    common += 1;
                } else {
                    break;
                }
            }
            prefix_len = prefix_len.min(common);
        }
        if prefix_len > picker.filter.chars().count() {
            let first_original = &picker.entries[picker.filtered[0]].name;
            picker.filter = first_original.chars().take(prefix_len).collect();
            Self::apply_inline_interactive_filter(picker);
        }
    }
}
