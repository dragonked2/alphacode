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

/// In-process cache for the two preference stores. Opening the picker
/// builds entries twice on a cold open (simplified snapshot, then the full
/// catalog), and each build used to re-read and re-parse both JSON files
/// from disk. The cache is keyed by path plus file length/mtime, so an
/// external edit is still picked up on the next open; in-process saves
/// invalidate it outright.
struct CachedPreferenceStore<T> {
    path: std::path::PathBuf,
    len: Option<u64>,
    modified: Option<std::time::SystemTime>,
    store: T,
}

fn preference_store_stamp(path: &std::path::Path) -> (Option<u64>, Option<std::time::SystemTime>) {
    match std::fs::metadata(path) {
        Ok(metadata) => (Some(metadata.len()), metadata.modified().ok()),
        Err(_) => (None, None),
    }
}

static USAGE_STORE_CACHE: std::sync::Mutex<Option<CachedPreferenceStore<ModelPickerUsageStore>>> =
    std::sync::Mutex::new(None);
static FAVORITES_STORE_CACHE: std::sync::Mutex<
    Option<CachedPreferenceStore<ModelPickerFavoritesStore>>,
> = std::sync::Mutex::new(None);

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
    let (len, modified) = preference_store_stamp(&path);
    if let Ok(cache) = USAGE_STORE_CACHE.lock()
        && let Some(cached) = cache.as_ref()
        && cached.path == path
        && cached.len == len
        && cached.modified == modified
    {
        return cached.store.clone();
    }
    let store = load_model_picker_usage_store_uncached(&path);
    if let Ok(mut cache) = USAGE_STORE_CACHE.lock() {
        *cache = Some(CachedPreferenceStore {
            path,
            len,
            modified,
            store: store.clone(),
        });
    }
    store
}

fn load_model_picker_usage_store_uncached(path: &std::path::Path) -> ModelPickerUsageStore {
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
    if let Ok(mut cache) = USAGE_STORE_CACHE.lock() {
        *cache = None;
    }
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

pub(super) fn model_picker_preferences(
    usage: &ModelPickerUsageStore,
    favorites: &ModelPickerFavoritesStore,
    model_name: &str,
    route: &PickerOption,
    effort: Option<&str>,
) -> (u32, bool) {
    // Most installs have empty stores; formatting a lookup key for every
    // entry (thousands per build) to query two empty maps is pure waste.
    if usage.selections.is_empty() && favorites.favorites.is_empty() {
        return (0, false);
    }
    let key = model_picker_usage_key(model_name, route, effort);
    let usage_score = usage
        .selections
        .get(&key)
        .map(|entry| entry.count.saturating_mul(100).saturating_add(50))
        .unwrap_or(0);
    (usage_score, favorites.favorites.contains(&key))
}

pub(super) fn record_model_picker_selection(
    model_name: &str,
    route: &PickerOption,
    effort: Option<&str>,
) {
    // Usage bookkeeping is a disk read-modify-write; it must not sit on the
    // selection-apply path ahead of the actual model switch. Record it on
    // a detached thread (tests stay synchronous so assertions on the store
    // are deterministic). A picker reopened before the write lands simply
    // ranks by the previous counts once.
    if !cfg!(test) {
        let model_name = model_name.to_string();
        let route = route.clone();
        let effort = effort.map(str::to_string);
        std::thread::spawn(move || {
            record_model_picker_selection_now(&model_name, &route, effort.as_deref());
        });
        return;
    }
    record_model_picker_selection_now(model_name, route, effort);
}

fn record_model_picker_selection_now(model_name: &str, route: &PickerOption, effort: Option<&str>) {
    // Serialize the read-modify-write now that recording runs on detached
    // threads: two rapid selections must not lose each other's increment.
    static RECORD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = RECORD_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    let (len, modified) = preference_store_stamp(&path);
    if let Ok(cache) = FAVORITES_STORE_CACHE.lock()
        && let Some(cached) = cache.as_ref()
        && cached.path == path
        && cached.len == len
        && cached.modified == modified
    {
        return cached.store.clone();
    }
    let store = load_model_picker_favorites_store_uncached(&path);
    if let Ok(mut cache) = FAVORITES_STORE_CACHE.lock() {
        *cache = Some(CachedPreferenceStore {
            path,
            len,
            modified,
            store: store.clone(),
        });
    }
    store
}

fn load_model_picker_favorites_store_uncached(path: &std::path::Path) -> ModelPickerFavoritesStore {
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
    if let Ok(mut cache) = FAVORITES_STORE_CACHE.lock() {
        *cache = None;
    }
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

pub(super) fn picker_is_runtime_model_picker(picker: &InlineInteractiveState) -> bool {
    picker.kind == PickerKind::Model
        && picker
            .entries
            .iter()
            .any(|entry| matches!(entry.action, PickerAction::Model))
}
