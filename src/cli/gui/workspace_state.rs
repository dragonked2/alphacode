//! Workspace state.
use super::*;

const GUI_LAUNCH_DIR_ENV: &str = "ALPHACODE_GUI_LAUNCH_DIR";

pub(super) fn is_program_install_dir(path: &Path) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(exe_dir) = exe.parent() else {
        return false;
    };
    let Ok(canon_path) = std::fs::canonicalize(path) else {
        return false;
    };
    let Ok(canon_exe_dir) = std::fs::canonicalize(exe_dir) else {
        return false;
    };
    canon_path == canon_exe_dir
}

/// Explorer shortcuts and service launchers often give GUI processes a
/// generic OS directory as their working directory. That is not a project
/// selection; fall back to the user's saved workspace instead.
pub(super) fn is_generic_os_launch_dir(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let candidates = [
            (std::env::var_os("WINDIR").map(PathBuf::from), true),
            (std::env::var_os("ProgramFiles").map(PathBuf::from), false),
            (
                std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
                false,
            ),
        ];
        candidates.into_iter().any(|(root, exclude_children)| {
            let Some(root) = root else {
                return false;
            };
            let (Ok(path), Ok(root)) = (std::fs::canonicalize(path), std::fs::canonicalize(root))
            else {
                return false;
            };
            let path = path.to_string_lossy().to_ascii_lowercase();
            let root = root
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_ascii_lowercase();
            path == root
                || (exclude_children
                    && path.strip_prefix(&root).is_some_and(|suffix| {
                        suffix
                            .chars()
                            .next()
                            .is_some_and(|ch| ch == '\\' || ch == '/')
                    }))
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

pub(super) fn is_user_home_dir(path: &Path) -> bool {
    let mut home_candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("USERPROFILE") {
        home_candidates.push(PathBuf::from(p));
    }
    if let Some(p) = std::env::var_os("HOME") {
        home_candidates.push(PathBuf::from(p));
    }
    if let Some(p) = dirs::home_dir() {
        home_candidates.push(p);
    }
    let canon_target = std::fs::canonicalize(path).ok();
    let lex_target = lexically_normalize_path(path);
    home_candidates.into_iter().any(|home| {
        if let (Some(ct), Ok(ch)) = (&canon_target, std::fs::canonicalize(&home))
            && ct == &ch
        {
            return true;
        }
        let lex_home = lexically_normalize_path(&home);
        #[cfg(windows)]
        {
            lex_target
                .to_string_lossy()
                .eq_ignore_ascii_case(&lex_home.to_string_lossy())
        }
        #[cfg(not(windows))]
        {
            lex_target == lex_home
        }
    })
}

pub(super) fn user_home_dir_or_install(path: &Path) -> bool {
    is_program_install_dir(path) || is_user_home_dir(path)
}

#[cfg(test)]
pub(super) fn load_gui_state() -> GuiPersistentState {
    db::GuiDb::open_default()
        .and_then(|db| db.load_gui_state())
        .unwrap_or_default()
}

pub(super) fn save_gui_state(state: &GuiPersistentState) -> Result<()> {
    db::GuiDb::open_default()?.save_gui_state(state)
}

pub(super) fn normalize_existing_dir(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    if !path.is_dir() {
        return None;
    }
    std::fs::canonicalize(path)
        .ok()
        .map(|p| {
            let s = p.to_string_lossy().into_owned();
            #[cfg(windows)]
            {
                s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
            }
            #[cfg(not(windows))]
            {
                s
            }
        })
        .or_else(|| Some(trimmed.to_string()))
}

pub(super) fn push_unique_workspace(list: &mut Vec<String>, dir: &str) {
    let key = dir.trim();
    if key.is_empty() {
        return;
    }
    if let Some(pos) = list.iter().position(|item| item.eq_ignore_ascii_case(key)) {
        list.remove(pos);
    }
    list.insert(0, key.to_string());
    if list.len() > 24 {
        list.truncate(24);
    }
}

pub(super) fn resolve_default_startup_working_dir(
    gui_state: &GuiPersistentState,
    launch_dir: Option<&Path>,
) -> Option<String> {
    // The process launch directory is the user's strongest startup signal.
    // In particular, launching `alphacode --gui` from a project folder must
    // bind the first chat there even when that folder is also the user's home.
    // The install directory remains excluded because it is never a project.
    if let Some(dir) = launch_dir
        .filter(|path| {
            path.is_dir() && !is_program_install_dir(path) && !is_generic_os_launch_dir(path)
        })
        // Use the same canonicalization as every other workspace path so
        // Windows extended-length `\\?\` prefixes do not leak into UI state.
        .and_then(|path| normalize_existing_dir(&path.to_string_lossy()))
    {
        return Some(dir);
    }

    // Saved workspace choices are explicit user state and may legitimately
    // point at the home directory. Avoid only auto-binding the application
    // install directory.
    gui_state
        .active_workspace
        .iter()
        .chain(gui_state.last_working_dir.iter())
        // Older GUI state can have a recent workspace entry without either
        // of the newer active/last fields. Reuse the most recently visited
        // valid project instead of starting with an unbound chat.
        .chain(gui_state.workspaces.iter())
        .filter_map(|path| normalize_existing_dir(path.as_str()))
        .find(|dir| !is_program_install_dir(Path::new(dir)))
}

impl Bridge {
    pub(super) fn with_saved_state() -> Self {
        let mut gui_state = if let Ok(db) = db::GuiDb::open_default() {
            // History discovery refreshes the index on demand. Opening a
            // window only needs workspace preferences, even with a large index.
            match db.load_gui_state() {
                Ok(state) => state,
                Err(err) => {
                    eprintln!(
                        "[gui] failed to load saved GUI state, starting with defaults: {err:#}"
                    );
                    GuiPersistentState::default()
                }
            }
        } else {
            GuiPersistentState::default()
        };
        gui_state
            .workspaces
            .retain(|w| Path::new(w).is_dir() && !is_program_install_dir(Path::new(w)));
        gui_state
            .pinned_workspaces
            .retain(|w| Path::new(w).is_dir() && !is_program_install_dir(Path::new(w)));
        gui_state
            .collapsed_workspaces
            .retain(|w| Path::new(w).is_dir() && !is_program_install_dir(Path::new(w)));
        gui_state.last_chat_by_workspace.retain(|w, chat_id| {
            !chat_id.trim().is_empty()
                && chat_id.trim() != OWN_CHAT
                && Path::new(w).is_dir()
                && !is_program_install_dir(Path::new(w))
        });
        gui_state.active_workspace = gui_state
            .active_workspace
            .as_deref()
            .and_then(normalize_existing_dir)
            .filter(|dir| !is_program_install_dir(Path::new(dir)));
        gui_state.last_working_dir = gui_state
            .last_working_dir
            .as_deref()
            .and_then(normalize_existing_dir)
            .filter(|dir| !is_program_install_dir(Path::new(dir)));
        // The UI bridge is a child process. Carry the desktop process's
        // launch folder explicitly so startup binding does not depend on the
        // child process inheriting an unchanged working directory.
        let launch_dir = std::env::var_os(GUI_LAUNCH_DIR_ENV)
            .map(PathBuf::from)
            .filter(|path| {
                path.is_dir() && !is_program_install_dir(path) && !is_generic_os_launch_dir(path)
            })
            .or_else(|| std::env::current_dir().ok());
        let startup_dir = resolve_default_startup_working_dir(&gui_state, launch_dir.as_deref());
        if let Some(dir) = &startup_dir {
            gui_state.active_workspace = Some(dir.clone());
            push_unique_workspace(&mut gui_state.workspaces, dir);
        }
        let bridge = Self {
            gui_state,
            ..Self::default()
        };
        if let Some(dir) = startup_dir {
            bridge
                .owned
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .working_dir = Some(dir);
        }
        bridge
    }
}

impl Bridge {
    pub(super) fn record_workspace_visit(&mut self, dir: &str, update_last: bool) {
        let Some(clean) = normalize_existing_dir(dir) else {
            return;
        };
        if !is_program_install_dir(Path::new(&clean)) {
            push_unique_workspace(&mut self.gui_state.workspaces, &clean);
            if let Ok(db) = db::GuiDb::open_default()
                && let Err(err) = db.upsert_workspace(&clean, None, true)
            {
                eprintln!("[gui] failed to record workspace visit for {clean}: {err:#}");
            }
        }
        if update_last && !is_program_install_dir(Path::new(&clean)) {
            self.gui_state.last_working_dir = Some(clean.clone());
            self.gui_state.active_workspace = Some(clean);
        }
        if let Err(err) = save_gui_state(&self.gui_state) {
            eprintln!("[gui] failed to save GUI state after workspace visit: {err:#}");
        }
    }

    pub(super) fn record_workspace_last_chat(&mut self, dir: &str, session_id: &str) {
        let sid = session_id.trim();
        if sid.is_empty() || sid == OWN_CHAT {
            return;
        }
        let Some(clean) = normalize_existing_dir(dir) else {
            return;
        };
        if user_home_dir_or_install(Path::new(&clean)) {
            return;
        }
        let existing_key = self
            .gui_state
            .last_chat_by_workspace
            .keys()
            .find(|k| db::workspace_paths_equal(k, &clean))
            .cloned();
        if let Some(old_key) = existing_key {
            self.gui_state.last_chat_by_workspace.remove(&old_key);
        }
        self.gui_state
            .last_chat_by_workspace
            .insert(clean, sid.to_string());
        while self.gui_state.last_chat_by_workspace.len() > 48 {
            if let Some(first_key) = self.gui_state.last_chat_by_workspace.keys().next().cloned() {
                self.gui_state.last_chat_by_workspace.remove(&first_key);
            } else {
                break;
            }
        }
    }

    pub(super) fn last_chat_for_workspace(&self, dir: &str) -> Option<String> {
        self.gui_state
            .last_chat_by_workspace
            .iter()
            .find(|(ws, _)| db::workspace_paths_equal(ws, dir))
            .map(|(_, chat_id)| chat_id.clone())
    }
}

impl Bridge {
    pub(super) fn gui_state_get(&self) -> Value {
        json!({
            "ok": true,
            "action": "gui_state_get",
            "state": self.gui_state,
            "active_working_dir": self.owned.lock().unwrap_or_else(|e| e.into_inner()).working_dir,
        })
    }
}

impl Bridge {
    pub(super) fn workspace_select(&mut self, request: &BridgeRequest) -> Value {
        let raw = request
            .working_dir
            .as_deref()
            .or(request.path.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return json!({"ok": false, "action": "workspace_select", "error": "Workspace path is required"});
        }
        let Some(clean) = normalize_existing_dir(raw) else {
            return json!({"ok": false, "action": "workspace_select", "error": format!("Workspace directory not found: {raw}")});
        };
        if is_program_install_dir(Path::new(&clean)) {
            return json!({"ok": false, "action": "workspace_select", "error": "Program install directory cannot be used as a workspace"});
        }
        push_unique_workspace(&mut self.gui_state.workspaces, &clean);
        self.gui_state.active_workspace = Some(clean.clone());
        self.gui_state.last_working_dir = Some(clean.clone());
        if let Ok(db) = db::GuiDb::open_default()
            && let Err(err) = db.upsert_workspace(&clean, request.name.as_deref(), true)
        {
            eprintln!("[gui] failed to persist selected workspace {clean}: {err:#}");
        }
        if let Err(err) = save_gui_state(&self.gui_state) {
            return json!({"ok": false, "action": "workspace_select", "error": format!("{err:#}")});
        }
        let mut reset_idle_connection = false;
        {
            let mut owned = self.owned.lock().unwrap_or_else(|e| e.into_inner());
            // Choosing another folder must not move the chat that is open: a chat with history belongs to the
            // folder it was started in, and only an empty draft follows the selection.
            let has_history = !owned.transcript.is_empty() || !owned.reply.is_empty();
            if !owned.busy && !has_history {
                let changed = owned
                    .working_dir
                    .as_deref()
                    .is_none_or(|prev| !db::workspace_paths_equal(prev, &clean));
                owned.working_dir = Some(clean.clone());
                if changed && owned.transcript.is_empty() && owned.reply.is_empty() {
                    reset_idle_connection = true;
                }
            }
        }
        if reset_idle_connection {
            self.replace_owned_chat(OwnedChat {
                working_dir: Some(clean.clone()),
                ..OwnedChat::default()
            });
            self.prompt_tx = None;
            self.input_tx = None;
            self.cancel_tx = None;
            self.control_tx = None;
            self.runtime_for = None;
            if self.owned_watch.is_some() {
                self.ensure_owned_chat();
            }
        }
        let last_chat_id = self.last_chat_for_workspace(&clean);
        json!({
            "ok": true,
            "action": "workspace_select",
            "working_dir": clean,
            "active_workspace": self.gui_state.active_workspace,
            "last_chat_id": last_chat_id,
            "state": self.gui_state,
        })
    }
}

impl Bridge {
    pub(super) fn workspace_add(&mut self, request: &BridgeRequest) -> Value {
        let raw = request
            .working_dir
            .as_deref()
            .or(request.path.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return json!({"ok": false, "action": "workspace_add", "error": "Workspace path is required"});
        }
        let Some(clean) = normalize_existing_dir(raw) else {
            return json!({"ok": false, "action": "workspace_add", "error": format!("Workspace directory not found: {raw}")});
        };
        if is_program_install_dir(Path::new(&clean)) {
            return json!({"ok": false, "action": "workspace_add", "error": "Program install directory cannot be added as a workspace"});
        }
        push_unique_workspace(&mut self.gui_state.workspaces, &clean);
        if let Ok(db) = db::GuiDb::open_default()
            && let Err(err) = db.upsert_workspace(&clean, request.name.as_deref(), true)
        {
            eprintln!("[gui] failed to persist added workspace {clean}: {err:#}");
        }
        if let Err(err) = save_gui_state(&self.gui_state) {
            return json!({"ok": false, "action": "workspace_add", "error": format!("{err:#}")});
        }
        json!({
            "ok": true,
            "action": "workspace_add",
            "working_dir": clean,
            "state": self.gui_state,
        })
    }
}

impl Bridge {
    pub(super) fn workspace_remove(&mut self, request: &BridgeRequest) -> Value {
        let raw = request
            .working_dir
            .as_deref()
            .or(request.path.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return json!({"ok": false, "action": "workspace_remove", "error": "Workspace path is required"});
        }
        let target = normalize_existing_dir(raw).unwrap_or_else(|| raw.to_string());
        let before_len = self.gui_state.workspaces.len();
        self.gui_state.workspaces.retain(|w| {
            !db::workspace_paths_equal(w, &target) && !db::workspace_paths_equal(w, raw)
        });
        self.gui_state.pinned_workspaces.retain(|w| {
            !db::workspace_paths_equal(w, &target) && !db::workspace_paths_equal(w, raw)
        });
        self.gui_state.collapsed_workspaces.retain(|w| {
            !db::workspace_paths_equal(w, &target) && !db::workspace_paths_equal(w, raw)
        });
        self.gui_state.last_chat_by_workspace.retain(|w, _| {
            !db::workspace_paths_equal(w, &target) && !db::workspace_paths_equal(w, raw)
        });
        if self.gui_state.active_workspace.as_deref().is_some_and(|w| {
            db::workspace_paths_equal(w, &target) || db::workspace_paths_equal(w, raw)
        }) {
            self.gui_state.active_workspace = None;
        }
        if self.gui_state.last_working_dir.as_deref().is_some_and(|w| {
            db::workspace_paths_equal(w, &target) || db::workspace_paths_equal(w, raw)
        }) {
            self.gui_state.last_working_dir = None;
        }
        {
            let mut owned = self.owned.lock().unwrap_or_else(|e| e.into_inner());
            if !owned.busy
                && owned.working_dir.as_deref().is_some_and(|w| {
                    db::workspace_paths_equal(w, &target) || db::workspace_paths_equal(w, raw)
                })
            {
                owned.working_dir = None;
            }
        }
        let db_removed = db::GuiDb::open_default()
            .and_then(|db| db.remove_workspace(&target))
            .unwrap_or(false);
        if let Err(err) = save_gui_state(&self.gui_state) {
            eprintln!("[gui] failed to save GUI state after workspace removal: {err:#}");
        }
        json!({
            "ok": true,
            "action": "workspace_remove",
            "working_dir": target,
            "removed": db_removed || self.gui_state.workspaces.len() < before_len,
            "state": self.gui_state,
        })
    }
}

impl Bridge {
    pub(super) fn workspace_pin(&mut self, request: &BridgeRequest) -> Value {
        let raw = request
            .working_dir
            .as_deref()
            .or(request.path.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return json!({"ok": false, "action": "workspace_pin", "error": "Workspace path is required"});
        }
        let Some(clean) = normalize_existing_dir(raw) else {
            return json!({"ok": false, "action": "workspace_pin", "error": format!("Workspace directory not found: {raw}")});
        };
        let requested = request
            .pinned
            .or(request.saved)
            .or_else(|| request.value.as_ref().and_then(Value::as_bool));
        if !self
            .gui_state
            .workspaces
            .iter()
            .any(|w| db::workspace_paths_equal(w, &clean))
        {
            push_unique_workspace(&mut self.gui_state.workspaces, &clean);
        }
        let currently_pinned = self
            .gui_state
            .pinned_workspaces
            .iter()
            .any(|w| db::workspace_paths_equal(w, &clean));
        let next_pinned = requested.unwrap_or(!currently_pinned);
        self.gui_state
            .pinned_workspaces
            .retain(|w| !db::workspace_paths_equal(w, &clean));
        if next_pinned {
            self.gui_state.pinned_workspaces.push(clean.clone());
        }
        if let Ok(db) = db::GuiDb::open_default()
            && let Err(err) = db.set_workspace_pinned(&clean, Some(next_pinned))
        {
            eprintln!("[gui] failed to persist workspace pin for {clean}: {err:#}");
        }
        if let Err(err) = save_gui_state(&self.gui_state) {
            return json!({"ok": false, "action": "workspace_pin", "error": format!("{err:#}")});
        }
        json!({
            "ok": true,
            "action": "workspace_pin",
            "working_dir": clean,
            "pinned": next_pinned,
            "state": self.gui_state,
        })
    }
}

impl Bridge {
    pub(super) fn workspace_collapse(&mut self, request: &BridgeRequest) -> Value {
        let raw = request
            .working_dir
            .as_deref()
            .or(request.path.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return json!({"ok": false, "action": "workspace_collapse", "error": "Workspace path is required"});
        }
        let Some(clean) = normalize_existing_dir(raw) else {
            return json!({"ok": false, "action": "workspace_collapse", "error": format!("Workspace directory not found: {raw}")});
        };
        let requested = request
            .collapsed
            .or(request.saved)
            .or_else(|| request.value.as_ref().and_then(Value::as_bool));
        if !self
            .gui_state
            .workspaces
            .iter()
            .any(|w| db::workspace_paths_equal(w, &clean))
        {
            push_unique_workspace(&mut self.gui_state.workspaces, &clean);
        }
        let currently_collapsed = self
            .gui_state
            .collapsed_workspaces
            .iter()
            .any(|w| db::workspace_paths_equal(w, &clean));
        let next_collapsed = requested.unwrap_or(!currently_collapsed);
        self.gui_state
            .collapsed_workspaces
            .retain(|w| !db::workspace_paths_equal(w, &clean));
        if next_collapsed {
            self.gui_state.collapsed_workspaces.push(clean.clone());
        }
        if let Ok(db) = db::GuiDb::open_default()
            && let Err(err) = db.set_workspace_collapsed(&clean, Some(next_collapsed))
        {
            eprintln!("[gui] failed to persist workspace collapse for {clean}: {err:#}");
        }
        if let Err(err) = save_gui_state(&self.gui_state) {
            return json!({"ok": false, "action": "workspace_collapse", "error": format!("{err:#}")});
        }
        json!({
            "ok": true,
            "action": "workspace_collapse",
            "working_dir": clean,
            "collapsed": next_collapsed,
            "state": self.gui_state,
        })
    }
}

impl Bridge {
    pub(super) fn gui_state_set(&mut self, request: &BridgeRequest) -> Value {
        let patch = request
            .updates
            .as_ref()
            .or(request.value.as_ref())
            .and_then(Value::as_object);
        let Some(obj) = patch else {
            return json!({"ok": false, "action": "gui_state_set", "error": "Expected state object"});
        };
        if let Some(v) = obj.get("last_working_dir") {
            if v.is_null() {
                self.gui_state.last_working_dir = None;
            } else if let Some(s) = v.as_str()
                && let Some(clean) = normalize_existing_dir(s)
                && !is_program_install_dir(Path::new(&clean))
            {
                self.gui_state.last_working_dir = Some(clean.clone());
                self.gui_state.active_workspace = Some(clean.clone());
                push_unique_workspace(&mut self.gui_state.workspaces, &clean);
                let mut owned = self.owned.lock().unwrap_or_else(|e| e.into_inner());
                if !owned.busy {
                    owned.working_dir = Some(clean);
                }
            }
        }
        if let Some(v) = obj.get("active_workspace") {
            if v.is_null() {
                self.gui_state.active_workspace = None;
            } else if let Some(s) = v.as_str()
                && let Some(clean) = normalize_existing_dir(s)
                && !is_program_install_dir(Path::new(&clean))
            {
                self.gui_state.active_workspace = Some(clean.clone());
                self.gui_state.last_working_dir = Some(clean.clone());
                push_unique_workspace(&mut self.gui_state.workspaces, &clean);
                let mut owned = self.owned.lock().unwrap_or_else(|e| e.into_inner());
                if !owned.busy {
                    owned.working_dir = Some(clean);
                }
            }
        }
        if let Some(arr) = obj.get("workspaces").and_then(Value::as_array) {
            self.gui_state.workspaces = arr
                .iter()
                .filter_map(Value::as_str)
                .filter_map(normalize_existing_dir)
                .filter(|w| !is_program_install_dir(Path::new(w)))
                .take(24)
                .collect();
        }
        if let Some(arr) = obj.get("pinned_workspaces").and_then(Value::as_array) {
            self.gui_state.pinned_workspaces = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .take(24)
                .collect();
        }
        if let Some(arr) = obj.get("collapsed_workspaces").and_then(Value::as_array) {
            self.gui_state.collapsed_workspaces = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(48)
                .collect();
        }
        if let Some(arr) = obj.get("pinned_chats").and_then(Value::as_array) {
            self.gui_state.pinned_chats = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .take(64)
                .collect();
        }
        if let Some(v) = obj.get("last_session_id") {
            self.gui_state.last_session_id = v.as_str().map(str::to_string);
        }
        if let Some(map) = obj.get("last_chat_by_workspace").and_then(Value::as_object) {
            for (ws_raw, val) in map {
                let target_ws =
                    normalize_existing_dir(ws_raw).unwrap_or_else(|| ws_raw.trim().to_string());
                match val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(chat_id) if chat_id != OWN_CHAT => {
                        self.record_workspace_last_chat(ws_raw, chat_id);
                    }
                    _ => {
                        self.gui_state.last_chat_by_workspace.retain(|w, _| {
                            !db::workspace_paths_equal(w, &target_ws)
                                && !db::workspace_paths_equal(w, ws_raw)
                        });
                    }
                }
            }
        }
        if let Some(v) = obj.get("theme").and_then(Value::as_str)
            && matches!(
                v,
                "dark"
                    | "light"
                    | "high-contrast-dark"
                    | "high-contrast-light"
                    | "colorblind-dark"
                    | "colorblind-light"
                    | "monochrome-dark"
            )
        {
            self.gui_state.theme = Some(v.to_string());
        }
        if let Some(v) = obj.get("lang").and_then(Value::as_str)
            && matches!(v, "en" | "ar")
        {
            self.gui_state.lang = Some(v.to_string());
        }
        if let Some(v) = obj.get("font_size").and_then(Value::as_u64)
            && (10..=24).contains(&v)
        {
            self.gui_state.font_size = Some(v as u32);
        }
        if let Some(v) = obj.get("sidebar_open").and_then(Value::as_bool) {
            self.gui_state.sidebar_open = Some(v);
        }
        if let Err(err) = save_gui_state(&self.gui_state) {
            return json!({"ok": false, "action": "gui_state_set", "error": format!("{err:#}")});
        }
        json!({"ok": true, "action": "gui_state_set", "state": self.gui_state})
    }
}

impl Bridge {
    pub(super) async fn delete_stored_chat(&mut self, id: &str) -> Result<Value> {
        let id = id.trim();
        anyhow::ensure!(is_safe_session_id(id), "Invalid session identifier");
        let (owned_id, busy) = {
            let owned = self.owned.lock().unwrap_or_else(|error| error.into_inner());
            (owned.session_id.clone(), owned.busy)
        };
        let targets_owned = id == OWN_CHAT || owned_id.as_deref() == Some(id);
        // A parked chat is this window's own background connection, not
        // another window's: it gets the owned chat's delete rules, not the
        // "close it in its other window" refusal.
        let targets_parked = !targets_owned && self.parked_chat_busy(id).is_some();
        if targets_owned || targets_parked {
            let busy = if targets_owned {
                busy
            } else {
                self.parked_chat_busy(id).unwrap_or(false)
            };
            anyhow::ensure!(!busy, "Stop the current turn before deleting this chat");
        } else {
            anyhow::ensure!(
                self.sessions
                    .get(id)
                    .is_none_or(|session| session.state == "offline")
                    && !crate::session::user_session_presence()
                        .iter()
                        .any(|presence| presence.session_id == id),
                "Close this chat in its other AlphaCode window before deleting it"
            );
        }

        // Rotating the daemon session closes and persists the old conversation
        // before it acknowledges the new ID. Deleting a still-connected
        // session would let normal disconnect cleanup write it back to disk.
        let rotated = targets_owned
            && owned_id.is_some()
            && self
                .control_tx
                .as_ref()
                .is_some_and(|sender| !sender.is_closed());
        if rotated {
            self.send_owned_control(OwnedControl::Clear).await?;
        } else if targets_parked {
            // Rotate the parked chat's session through its own worker, like
            // the owned chat above, then release the worker before deleting
            // the stored files.
            if let Some(parked) = self.take_parked_chat(id)
                && let Some(control_tx) = parked.control_tx.as_ref().filter(|tx| !tx.is_closed())
            {
                let (reply_tx, reply_rx) = oneshot::channel();
                if control_tx.send(OwnedControl::Clear(reply_tx)).await.is_ok() {
                    let _ = tokio::time::timeout(Duration::from_secs(20), reply_rx).await;
                }
            }
        } else if targets_owned && let Some(owned_id) = owned_id.as_deref() {
            anyhow::ensure!(
                !crate::session::user_session_presence()
                    .iter()
                    .any(|presence| presence.session_id == owned_id),
                "The chat connection is still closing. Try again once it closes"
            );
        }

        let stored_id = if targets_owned {
            owned_id.as_deref()
        } else {
            Some(id)
        };
        let mut removed = false;
        if let Some(stored_id) = stored_id.filter(|id| *id != OWN_CHAT) {
            let stored = stored_id.to_owned();
            removed = tokio::task::spawn_blocking(move || -> Result<bool> {
                let snapshot = crate::session::session_path(&stored)?;
                let journal = crate::session::session_journal_path(&stored)?;
                let remove = |path: &Path| match std::fs::remove_file(path) {
                    Ok(()) => Ok(true),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                    Err(error) => Err(error),
                };
                let deleted_journal =
                    remove(&journal).context("Could not delete the chat journal")?;
                let deleted_snapshot =
                    remove(&snapshot).context("Could not delete the chat history")?;
                if let Ok(db) = db::GuiDb::open_default()
                    && let Err(err) = db.delete_chat(&stored)
                {
                    eprintln!("[gui] failed to delete a chat from the index: {err:#}");
                }
                Ok(deleted_snapshot || deleted_journal)
            })
            .await??;
            self.stored_ids.remove(stored_id);
            self.gui_state
                .pinned_chats
                .retain(|pinned| pinned != stored_id);
            if self.gui_state.last_session_id.as_deref() == Some(stored_id) {
                self.gui_state.last_session_id = None;
            }
            self.gui_state
                .last_chat_by_workspace
                .retain(|_, chat_id| chat_id != stored_id);
            if let Err(err) = save_gui_state(&self.gui_state) {
                eprintln!("[gui] failed to save GUI state after chat deletion: {err:#}");
            }
            crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        }

        let replacement_dir = if rotated {
            self.owned
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .working_dir
                .clone()
        } else if targets_owned {
            self.submit_new_chat(None).await?["working_dir"]
                .as_str()
                .map(str::to_owned)
        } else {
            None
        };
        Ok(json!({
            "ok": true,
            "action": "delete_chat",
            "session_id": id,
            "deleted": removed || targets_owned,
            "reset_owned": targets_owned,
            "working_dir": replacement_dir,
        }))
    }
}

impl Bridge {
    pub(super) async fn open_path_in_os(&self, raw_path: Option<&str>) -> Value {
        let Some(raw) = raw_path.map(str::trim).filter(|s| !s.is_empty()) else {
            return json!({"ok": false, "action": "open_path", "error": "Missing path"});
        };
        let target = PathBuf::from(raw);
        if !target.is_file() {
            return json!({"ok": false, "action": "open_path", "error": format!("File not found: {raw}")});
        }
        #[cfg(windows)]
        let res = std::process::Command::new("explorer.exe")
            .arg(&target)
            .spawn();
        #[cfg(target_os = "macos")]
        let res = std::process::Command::new("open").arg(&target).spawn();
        #[cfg(all(not(windows), not(target_os = "macos")))]
        let res = std::process::Command::new("xdg-open").arg(&target).spawn();

        match res {
            Ok(_) => {
                json!({"ok": true, "action": "open_path", "path": target.display().to_string()})
            }
            Err(err) => json!({"ok": false, "action": "open_path", "error": format!("{err}")}),
        }
    }

    pub(super) async fn reveal_path_in_os(&self, raw_path: Option<&str>) -> Value {
        let Some(raw) = raw_path.map(str::trim).filter(|s| !s.is_empty()) else {
            return json!({"ok": false, "action": "reveal_path", "error": "Missing path"});
        };
        let target = PathBuf::from(raw);
        if !target.exists() {
            return json!({"ok": false, "action": "reveal_path", "error": format!("Path not found: {raw}")});
        }
        #[cfg(windows)]
        let res = {
            let mut cmd = std::process::Command::new("explorer.exe");
            if target.is_file() {
                cmd.arg(format!("/select,{}", target.display()));
            } else {
                cmd.arg(&target);
            }
            cmd.spawn()
        };
        #[cfg(target_os = "macos")]
        let res = std::process::Command::new("open").arg(&target).spawn();
        #[cfg(all(not(windows), not(target_os = "macos")))]
        let res = std::process::Command::new("xdg-open").arg(&target).spawn();

        match res {
            Ok(_) => {
                json!({"ok": true, "action": "reveal_path", "path": target.display().to_string()})
            }
            Err(err) => {
                json!({"ok": false, "action": "reveal_path", "error": format!("{err}")})
            }
        }
    }
}
