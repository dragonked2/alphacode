//! Model preferences.
use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ModelPickerUsageEntry {
    pub(super) count: u32,
    pub(super) last_selected_unix_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ModelPickerUsageStore {
    pub(super) version: u8,
    pub(super) selections: HashMap<String, ModelPickerUsageEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ModelPickerFavoritesStore {
    pub(super) version: u8,
    pub(super) favorites: HashSet<String>,
}

pub(super) fn model_picker_usage_path() -> Option<std::path::PathBuf> {
    crate::storage::app_config_dir()
        .ok()
        .map(|dir| dir.join(MODEL_PICKER_USAGE_FILE))
}

pub(super) fn model_picker_favorites_path() -> Option<std::path::PathBuf> {
    crate::storage::app_config_dir()
        .ok()
        .map(|dir| dir.join(MODEL_PICKER_FAVORITES_FILE))
}

pub(super) fn model_picker_usage_key(
    model_name: &str,
    route: &PickerOption,
    effort: Option<&str>,
) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{}",
        model_name,
        route.provider,
        route.api_method,
        effort.unwrap_or("")
    )
}

pub(super) fn load_model_picker_usage_store() -> ModelPickerUsageStore {
    let Some(path) = model_picker_usage_path() else {
        return ModelPickerUsageStore::default();
    };
    let Ok(bytes) = std::fs::read(path) else {
        return ModelPickerUsageStore::default();
    };
    let Ok(mut store) = serde_json::from_slice::<ModelPickerUsageStore>(&bytes) else {
        return ModelPickerUsageStore::default();
    };
    if store.version != MODEL_PICKER_USAGE_VERSION {
        return ModelPickerUsageStore::default();
    }
    store.selections.retain(|_, entry| entry.count > 0);
    store
}

pub(super) fn save_model_picker_usage_store(store: &ModelPickerUsageStore) {
    let Some(path) = model_picker_usage_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec_pretty(store) {
        let _ = std::fs::write(path, json);
    }
}

pub(super) fn model_picker_usage_score(
    store: &ModelPickerUsageStore,
    model_name: &str,
    route: &PickerOption,
    effort: Option<&str>,
) -> u32 {
    store
        .selections
        .get(&model_picker_usage_key(model_name, route, effort))
        .map(|entry| entry.count.saturating_mul(100).saturating_add(50))
        .unwrap_or(0)
}

pub(super) fn record_model_picker_selection(
    model_name: &str,
    route: &PickerOption,
    effort: Option<&str>,
) {
    let mut store = load_model_picker_usage_store();
    store.version = MODEL_PICKER_USAGE_VERSION;
    let key = model_picker_usage_key(model_name, route, effort);
    let entry = store.selections.entry(key).or_default();
    entry.count = entry.count.saturating_add(1);
    entry.last_selected_unix_secs = remote_model_catalog_observed_at_unix_secs();
    save_model_picker_usage_store(&store);
}

pub(super) fn load_model_picker_favorites_store() -> ModelPickerFavoritesStore {
    let Some(path) = model_picker_favorites_path() else {
        return ModelPickerFavoritesStore::default();
    };
    let Ok(bytes) = std::fs::read(path) else {
        return ModelPickerFavoritesStore::default();
    };
    let Ok(mut store) = serde_json::from_slice::<ModelPickerFavoritesStore>(&bytes) else {
        return ModelPickerFavoritesStore::default();
    };
    if store.version != MODEL_PICKER_FAVORITES_VERSION {
        return ModelPickerFavoritesStore::default();
    }
    store.favorites.retain(|key| !key.trim().is_empty());
    store
}

pub(super) fn save_model_picker_favorites_store(store: &ModelPickerFavoritesStore) {
    let Some(path) = model_picker_favorites_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec_pretty(store) {
        let _ = std::fs::write(path, json);
    }
}

pub(super) fn model_picker_is_favorite(
    store: &ModelPickerFavoritesStore,
    model_name: &str,
    route: &PickerOption,
    effort: Option<&str>,
) -> bool {
    store
        .favorites
        .contains(&model_picker_usage_key(model_name, route, effort))
}

pub(super) fn picker_is_runtime_model_picker(picker: &InlineInteractiveState) -> bool {
    picker.kind == PickerKind::Model
        && picker
            .entries
            .iter()
            .any(|entry| matches!(entry.action, PickerAction::Model))
}
