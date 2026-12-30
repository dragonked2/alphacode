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
                            crate::alphacode_tui::tui::app::helpers::model_names::canonical_model_display_name(
                                &entry.name,
                            )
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

/// Normalize a search token/identity for comparison: lowercase alphanumerics
/// only, so `provider-a`, `Provider A`, and `providera` are the same key and
/// a concatenated query (`deepseekflash`) can match a segmented model id
/// (`deepseek-v4-flash`) as a subsequence.
pub(super) fn model_search_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn model_search_is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|want| chars.any(|got| got == want))
}

/// Provider identities a route can be scoped by: its provider label, its
/// api method, and the profile id of an `openai-compatible:<profile>`
/// method. Provider and method stay distinct columns; either may scope.
pub(super) fn model_route_provider_keys(option: &PickerOption) -> Vec<String> {
    let mut keys = vec![
        model_search_key(&option.provider),
        model_search_key(&option.api_method),
    ];
    if let Some((_, profile)) = option.api_method.split_once(':') {
        keys.push(model_search_key(profile));
    }
    keys.retain(|key| !key.is_empty());
    keys.sort();
    keys.dedup();
    keys
}

/// Whether a query token names this route's provider. Exact normalized
/// match, or a short prefix (>= 2 chars) like `lm` for `lmstudio`.
/// Deliberately NOT fuzzy: a provider token must never fuzzy-match a
/// different provider's method (the reported bug, where naming one
/// provider listed another provider's models).
pub(super) fn model_route_matches_provider_scope(option: &PickerOption, scope_key: &str) -> bool {
    model_route_provider_keys(option)
        .iter()
        .any(|key| key == scope_key || (scope_key.len() >= 2 && key.starts_with(scope_key)))
}

/// Provider keys for configured providers, including ones whose models
/// have not reached the catalog yet, so naming one scopes the search
/// (possibly to an explained empty result) instead of falling through to
/// fuzzy-matching other providers.
fn configured_provider_scope_keys() -> Vec<String> {
    let mut keys = Vec::new();
    for profile in crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .copied()
    {
        if crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
            let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
            keys.push(model_search_key(&resolved.id));
            keys.push(model_search_key(&resolved.display_name));
        }
    }
    for name in crate::config::config().providers.keys() {
        keys.push(model_search_key(name));
    }
    keys.retain(|key| !key.is_empty());
    keys
}

pub(super) const MODEL_EFFORT_QUERY_TOKENS: &[&str] = &[
    "none", "minimal", "low", "med", "medium", "high", "xhigh", "max",
];

/// Split a model-picker query into (provider scope, effort, model tokens).
/// A token scopes the search when it names a provider present in the
/// entries or a configured provider; an effort token filters variants.
pub(super) fn parse_model_picker_query(
    picker: &InlineInteractiveState,
) -> (Option<String>, Option<String>, Vec<String>) {
    let tokens: Vec<String> = picker
        .filter
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let configured = configured_provider_scope_keys();
    let mut scope = None;
    let mut effort = None;
    let mut model_tokens = Vec::new();
    // Also treat the full normalized query as a provider scope (e.g. "lm stu" -> "lmstu").
    let full_key = model_search_key(&picker.filter);
    let full_scope = if !full_key.is_empty() && full_key.len() >= 2 {
        configured
            .iter()
            .any(|known| known == &full_key || known.starts_with(&full_key))
            || picker.entries.iter().any(|entry| {
                entry.options.iter().any(|option| {
                    model_route_provider_keys(option)
                        .iter()
                        .any(|known| known == &full_key || known.starts_with(&full_key))
                })
            })
    } else {
        false
    };
    if full_scope {
        return (Some(full_key), None, Vec::new());
    }
    for (token_index, token) in tokens.into_iter().enumerate() {
        let key = model_search_key(&token);
        if key.is_empty() {
            continue;
        }
        if scope.is_none()
            && (configured.iter().any(|known| {
                known == &key || (token_index == 0 && key.len() >= 2 && known.starts_with(&key))
            }) || picker.entries.iter().any(|entry| {
                entry.options.iter().any(|option| {
                    model_route_provider_keys(option).iter().any(|known| {
                        known == &key
                            || (token_index == 0 && key.len() >= 2 && known.starts_with(&key))
                    })
                })
            }))
        {
            scope = Some(key);
        } else if effort.is_none()
            && MODEL_EFFORT_QUERY_TOKENS.contains(&key.as_str())
            && picker.entries.iter().any(|entry| entry.effort.is_some())
        {
            effort = Some(match key.as_str() {
                "med" => "medium".to_string(),
                other => other.to_string(),
            });
        } else {
            model_tokens.push(token);
        }
    }
    (scope, effort, model_tokens)
}

/// Score model tokens against a model name. Every token must match (AND
/// semantics): as a normalized subsequence (concatenated query against a
/// segmented id) or by the typo-tolerant fuzzy matcher.
fn model_tokens_score(tokens: &[String], name: &str, pretty_family: &str) -> Option<i32> {
    if tokens.is_empty() {
        return Some(0);
    }
    let name_key = model_search_key(name);
    let pretty_key = model_search_key(pretty_family);
    let mut total = 0i32;
    for token in tokens {
        let key = model_search_key(token);
        let subsequence = (!key.is_empty()
            && (model_search_is_subsequence(&key, &name_key)
                || model_search_is_subsequence(&key, &pretty_key)))
        .then_some(120 + (key.len() as i32) * 4);
        let fuzzy = crate::alphacode_fuzzy::fuzzy_score_tokens(token, name)
            .into_iter()
            .chain(crate::alphacode_fuzzy::fuzzy_score_tokens(
                token,
                pretty_family,
            ))
            .max();
        total = total.saturating_add(subsequence.into_iter().chain(fuzzy).max()?);
    }
    Some(total)
}

/// Collapse reasoning-effort variants to one row per model+route,
/// keeping the current, then default, then `high` variant as the
/// representative. Order of first appearance is preserved.
pub(super) fn collapse_model_effort_variants(
    picker: &InlineInteractiveState,
    indices: Vec<usize>,
) -> Vec<usize> {
    fn preference(entry: &PickerEntry) -> (bool, bool, bool) {
        (
            entry.is_current,
            entry.is_default,
            entry.effort.as_deref() == Some("high"),
        )
    }
    let mut out: Vec<usize> = Vec::new();
    let mut groups: std::collections::HashMap<(String, String, String), usize> =
        std::collections::HashMap::new();
    for index in indices {
        let entry = &picker.entries[index];
        if entry.effort.is_none() {
            out.push(index);
            continue;
        }
        let base = entry
            .name
            .rsplit_once(" (")
            .map(|(base, _)| base.to_string())
            .unwrap_or_else(|| entry.name.clone());
        let route = entry.active_option();
        let key = (
            base,
            route.map(|r| r.provider.clone()).unwrap_or_default(),
            route.map(|r| r.api_method.clone()).unwrap_or_default(),
        );
        match groups.get(&key) {
            None => {
                groups.insert(key, out.len());
                out.push(index);
            }
            Some(&position) => {
                if preference(entry) > preference(&picker.entries[out[position]]) {
                    out[position] = index;
                }
            }
        }
    }
    out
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
            let all: Vec<usize> = (0..picker.entries.len()).collect();
            picker.filtered = if picker.kind == PickerKind::Model {
                collapse_model_effort_variants(picker, all)
            } else {
                all
            };
        } else {
            let query = picker.filter.trim();
            let is_model_picker = picker.kind == PickerKind::Model
                && picker
                    .entries
                    .iter()
                    .any(|entry| matches!(entry.action, PickerAction::Model));
            // Model search is scoped, not a fuzzy bag of columns: a token
            // naming a provider restricts results to that provider's
            // routes, an effort token filters variants, and the remaining
            // tokens must all match the model name. Other pickers keep the
            // generic fuzzy filter.
            let (scope, effort_filter, model_tokens) = if is_model_picker {
                parse_model_picker_query(picker)
            } else {
                (None, None, Vec::new())
            };
            let prepared = crate::alphacode_fuzzy::PreparedTokenQuery::new(&picker.filter);
            let mut scored: Vec<(usize, bool, i32, Option<usize>)> = picker
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let is_model_entry =
                        picker.kind == PickerKind::Model && matches!(m.action, PickerAction::Model);
                    let matched: Option<(i32, Option<usize>)> = if is_model_entry {
                        if let Some(effort) = &effort_filter
                            && m.effort.as_deref() != Some(effort.as_str())
                        {
                            return None;
                        }
                        let pretty = crate::alphacode_tui::tui::app::helpers::model_names::
                            pretty_known_model_family(&m.name)
                            .unwrap_or_default();
                        let name_score = model_tokens_score(&model_tokens, &m.name, &pretty)?;
                        // Pick the route the user scoped to (or the best
                        // configured route) so Enter uses what they found.
                        let mut best: Option<(i32, Option<usize>)> = None;
                        for (option_index, route) in m.options.iter().enumerate() {
                            if let Some(scope_key) = &scope
                                && !model_route_matches_provider_scope(route, scope_key)
                            {
                                continue;
                            }
                            // Configured custom-provider routes rank above
                            // generic catalog routes for the same model.
                            let configured_bonus = if route.available
                                && route.api_method.starts_with("openai-compatible:")
                            {
                                40
                            } else if route.available {
                                10
                            } else {
                                0
                            };
                            let score = name_score + configured_bonus;
                            if best
                                .as_ref()
                                .is_none_or(|(best_score, _)| score > *best_score)
                            {
                                best = Some((
                                    score,
                                    (option_index != m.selected_option).then_some(option_index),
                                ));
                            }
                        }
                        if m.options.is_empty() && scope.is_none() {
                            Some((name_score, None))
                        } else {
                            best
                        }
                    } else {
                        prepared
                            .score(&picker.filter_text(m))
                            .map(|score| (score, None))
                    };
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
            if is_model_picker {
                // Batch variants are a different product surface: hide
                // them unless queried (or they are the only matches).
                let wants_batch = model_tokens
                    .iter()
                    .any(|token| model_search_key(token).contains("batch"));
                if !wants_batch
                    && scored
                        .iter()
                        .any(|(i, ..)| !picker.entries[*i].name.contains(":batch"))
                {
                    scored.retain(|(i, ..)| !picker.entries[*i].name.contains(":batch"));
                }
            }
            let mut filtered: Vec<usize> = scored
                .into_iter()
                .map(|(i, _, _, option)| {
                    if let Some(option) = option {
                        picker.entries[i].selected_option = option;
                    }
                    i
                })
                .collect();
            if is_model_picker && effort_filter.is_none() {
                filtered = collapse_model_effort_variants(picker, filtered);
            }
            picker.filtered = filtered;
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
