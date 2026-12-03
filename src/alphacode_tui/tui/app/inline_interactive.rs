use super::*;
use crate::alphacode_tui::tui::config_overlay::ConfigOverlayState;
use crate::alphacode_tui::tui::session_picker::{
    self, OverlayAction, PickerResult, ResumeTarget, SessionPicker,
};
use crate::alphacode_tui::tui::{
    AccountPickerAction, InlineInteractiveState, PickerAction, PickerEntry, PickerKind,
    PickerOption,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "inline_interactive/helpers.rs"]
mod helpers;
#[path = "inline_interactive/openers.rs"]
mod openers;
#[path = "inline_interactive/preview.rs"]
mod preview;
#[path = "inline_interactive/preview_request.rs"]
mod preview_request;
use helpers::{
    agent_model_default_summary, agent_model_target_label, catchup_candidates,
    catchup_queue_position, model_entry_base_name, model_entry_saved_spec,
    openrouter_route_model_id, picker_route_model_spec, picker_route_selection,
    save_agent_model_override,
};

const REMOTE_MODEL_CATALOG_CACHE_FILE: &str = "remote_model_catalog_cache.json";
const REMOTE_MODEL_CATALOG_CACHE_VERSION: u8 = 3;
const REMOTE_MODEL_CATALOG_CACHE_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const REMOTE_MODEL_CATALOG_CACHE_MAX_BYTES: u64 = 16 * 1024 * 1024;
const REMOTE_MODEL_CATALOG_MAX_ROUTES: usize = 10_000;
const REMOTE_MODEL_CATALOG_MAX_MODEL_BYTES: usize = 4 * 1024;
const REMOTE_MODEL_CATALOG_MAX_PROVIDER_BYTES: usize = 512;
const REMOTE_MODEL_CATALOG_MAX_DETAIL_BYTES: usize = 16 * 1024;
const MODEL_PICKER_USAGE_FILE: &str = "model_picker_usage.json";
const MODEL_PICKER_USAGE_VERSION: u8 = 1;
const MODEL_PICKER_FAVORITES_FILE: &str = "model_picker_favorites.json";
const MODEL_PICKER_FAVORITES_VERSION: u8 = 1;

type ModelPickerSelection = (String, Option<String>, Option<(String, String)>);

#[path = "inline_interactive_placeholder_routes.rs"]
mod placeholder_routes;
use placeholder_routes::route_supports_reasoning_effort;

fn key_char_eq_ignore_ascii_case(code: KeyCode, expected: char) -> bool {
    matches!(code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&expected))
}

#[cfg(test)]
#[path = "inline_interactive/tests.rs"]
mod tests;

#[path = "inline_interactive/model_picker.rs"]
mod model_picker;
pub(crate) use model_picker::refresh_inline_interactive_filter_if_due;

#[path = "inline_interactive/model_catalog.rs"]
mod model_catalog;
use model_catalog::filter_available_model_routes;
use model_catalog::filter_routes_by_provider_allowlist;
use model_catalog::remote_model_catalog_observed_at_unix_secs;

#[path = "inline_interactive/model_preferences.rs"]
mod model_preferences;
use model_preferences::load_model_picker_favorites_store;
use model_preferences::load_model_picker_usage_store;
use model_preferences::model_picker_is_favorite;
use model_preferences::model_picker_usage_key;
use model_preferences::model_picker_usage_score;
use model_preferences::picker_is_runtime_model_picker;
use model_preferences::record_model_picker_selection;
use model_preferences::save_model_picker_favorites_store;

#[path = "inline_interactive/picker_input.rs"]
mod picker_input;

#[path = "inline_interactive/configuration.rs"]
mod configuration;

#[path = "inline_interactive/session_picker.rs"]
mod session_picker_ui;
