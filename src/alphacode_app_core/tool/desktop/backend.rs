//! xa11y backend wrapper.
//!
//! All xa11y calls are isolated here so the rest of the desktop module never
//! imports `xa11y` directly — this keeps the abstraction boundary clean and
//! makes it easy to swap backends later.

use super::element::{ELEMENT_STORE, ElementInfo, ElementStore};
use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use std::process::{Command, Stdio};
use std::time::Duration;
use xa11y::AppExt as _;

// ---------------------------------------------------------------------------
// Application / window listing
// ---------------------------------------------------------------------------

/// Minimal application info for list_windows.
pub struct AppInfo {
    pub name: String,
    pub pid: Option<u32>,
    pub is_foreground: bool,
    pub windows: Vec<String>,
}

pub fn list_applications() -> Result<Vec<AppInfo>> {
    #[cfg(windows)]
    return native::recover(list_accessible_apps, native::list);
    #[cfg(not(windows))]
    list_accessible_apps()
}

#[cfg(windows)]
mod native;

fn list_accessible_apps() -> Result<Vec<AppInfo>> {
    let apps = xa11y::App::list().map_err(map_xa11y_error)?;
    let mut result = Vec::with_capacity(apps.len());

    for app in &apps {
        let windows: Vec<String> = app
            .children()
            .unwrap_or_default()
            .iter()
            .filter_map(|child| child.name.clone())
            .collect();

        // Check if this app reports focused state via its data
        let is_fg = app.data.states.focused;

        result.push(AppInfo {
            name: app.name.clone(),
            pid: app.pid,
            is_foreground: is_fg,
            windows,
        });
    }

    Ok(result)
}

// ---------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------

pub struct SnapshotResult {
    pub application_name: String,
    pub windows: Vec<WindowSnapshot>,
    pub element_count: usize,
    pub truncated: bool,
}

const MAX_FIND_VISITED_ELEMENTS: usize = 20_000;

pub struct WindowSnapshot {
    pub title: String,
    pub elements: Vec<ElementInfo>,
}

pub fn snapshot(
    application: Option<&str>,
    window: Option<&str>,
    depth: usize,
    interactive_only: bool,
    visible_only: bool,
) -> Result<SnapshotResult> {
    let app = resolve_application(application)?;
    let children = app.children().map_err(map_xa11y_error)?;
    // Record the owning application for follow-up observations; actions retain
    // the exact provider-backed element behind each `element_id`.
    let app_name = app.name.clone();

    let mut windows = Vec::new();
    let mut total_elements = 0;
    let mut truncated = false;

    for child in &children {
        // Filter by window title if specified
        if let Some(win_filter) = window {
            if let Some(ref title) = child.name {
                if !title.to_lowercase().contains(&win_filter.to_lowercase()) {
                    continue;
                }
            } else {
                continue;
            }
        }

        // Skip non-window elements
        if !is_window_role(child.role) {
            continue;
        }

        let title = child
            .name
            .clone()
            .unwrap_or_else(|| "(untitled)".to_string());
        let remaining = super::element::MAX_ELEMENTS.saturating_sub(total_elements);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let (elements, window_truncated) = collect_elements(
            child,
            Some(app_name.clone()),
            depth,
            interactive_only,
            visible_only,
            remaining,
        )?;
        total_elements += elements.len();
        truncated |= window_truncated;

        windows.push(WindowSnapshot { title, elements });
    }

    Ok(SnapshotResult {
        application_name: app.name.clone(),
        windows,
        element_count: total_elements,
        truncated,
    })
}

fn is_window_role(role: xa11y::Role) -> bool {
    let role = format!("{role:?}");
    ["Window", "Dialog", "Frame", "Pane"]
        .iter()
        .any(|window_role| role.contains(window_role))
}

fn is_window_action_target(element: &xa11y::Element) -> bool {
    is_window_role(element.role)
        && (element.role == xa11y::Role::Window
            || element.data().actions.iter().any(|action| {
                matches!(
                    action.as_str(),
                    "activate" | "minimize" | "maximize" | "restore" | "move_to" | "resize_to"
                )
            }))
}

fn select_window<'a>(
    windows: &'a [&'a xa11y::Element],
    application: &str,
    filter: Option<&str>,
) -> Result<&'a xa11y::Element> {
    let Some(first) = windows.first().copied() else {
        bail!(
            "No capturable window found for application '{}' with the requested title filter. Refusing to fall back to a full-screen screenshot.",
            filter.unwrap_or(application)
        );
    };
    if windows.len() == 1 {
        return Ok(first);
    }
    let focused: Vec<_> = windows
        .iter()
        .copied()
        .filter(|window| window.states.focused)
        .collect();
    if let [window] = focused.as_slice() {
        return Ok(*window);
    }
    let titles = windows
        .iter()
        .map(|window| window.name.as_deref().unwrap_or("(untitled)"))
        .collect::<Vec<_>>()
        .join("; ");
    bail!(
        "AmbiguousWindow: {} windows in '{}' matched '{}': {}. Pass a more specific window title.",
        windows.len(),
        application,
        filter.unwrap_or("(all windows)"),
        titles
    );
}

/// Recursively collect elements from an xa11y element tree.
fn collect_elements(
    element: &xa11y::Element,
    app_name: Option<String>,
    max_depth: usize,
    interactive_only: bool,
    visible_only: bool,
    max_elements: usize,
) -> Result<(Vec<ElementInfo>, bool)> {
    let mut result = Vec::new();
    let mut truncated = false;
    collect_elements_recursive(
        element,
        &app_name,
        0,
        max_depth,
        interactive_only,
        visible_only,
        &mut result,
        max_elements,
        &mut truncated,
    )?;
    Ok((result, truncated))
}

#[allow(clippy::too_many_arguments)]
fn collect_elements_recursive(
    element: &xa11y::Element,
    app_name: &Option<String>,
    current_depth: usize,
    max_depth: usize,
    interactive_only: bool,
    visible_only: bool,
    out: &mut Vec<ElementInfo>,
    max_elements: usize,
    truncated: &mut bool,
) -> Result<()> {
    if current_depth > max_depth {
        return Ok(());
    }

    // Filter by visibility
    if visible_only && !element.states.visible {
        return Ok(());
    }

    let is_interactive = is_interactive_role(element.role)
        || element.states.focusable
        || !element.actions.is_empty();

    if (!interactive_only || is_interactive) && out.len() >= max_elements {
        *truncated = true;
        return Ok(());
    }

    if interactive_only && !is_interactive {
        // Still recurse into children in case they contain interactive elements
        if let Ok(children) = element.children() {
            for child in &children {
                if *truncated {
                    break;
                }
                collect_elements_recursive(
                    child,
                    app_name,
                    current_depth + 1,
                    max_depth,
                    interactive_only,
                    visible_only,
                    out,
                    max_elements,
                    truncated,
                )?;
            }
        }
        return Ok(());
    }

    let store = ELEMENT_STORE.get_or_init(|| std::sync::Mutex::new(ElementStore::new()));
    let info = store
        .lock()
        .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?
        .register(element, app_name.clone());
    out.push(info);

    // Recurse into children
    if let Ok(children) = element.children() {
        for child in &children {
            if *truncated {
                break;
            }
            collect_elements_recursive(
                child,
                app_name,
                current_depth + 1,
                max_depth,
                interactive_only,
                visible_only,
                out,
                max_elements,
                truncated,
            )?;
        }
    }

    Ok(())
}

fn is_interactive_role(role: xa11y::Role) -> bool {
    use xa11y::Role::*;
    matches!(
        role,
        Button
            | CheckBox
            | RadioButton
            | TextField
            | TextArea
            | ComboBox
            | Link
            | Tab
            | MenuItem
            | Menu
            | Slider
            | Switch
            | SpinButton
            | ListItem
            | TreeItem
            | ScrollThumb
    )
}

// ---------------------------------------------------------------------------
// Element find
// ---------------------------------------------------------------------------

pub fn find_elements(
    application: Option<&str>,
    window: Option<&str>,
    role_filter: Option<&str>,
    name_filter: Option<&str>,
    value_filter: Option<&str>,
    max_matches: usize,
) -> Result<Vec<ElementInfo>> {
    let app = resolve_application(application)?;
    find_elements_in_app(
        &app,
        window,
        role_filter,
        name_filter,
        value_filter,
        max_matches,
    )
}

fn find_elements_in_app(
    app: &xa11y::App,
    window: Option<&str>,
    role_filter: Option<&str>,
    name_filter: Option<&str>,
    value_filter: Option<&str>,
    max_matches: usize,
) -> Result<Vec<ElementInfo>> {
    let children = app.children().map_err(map_xa11y_error)?;
    let matching_windows: Vec<_> = children
        .iter()
        .filter(|child| {
            is_window_role(child.role)
                && window.is_none_or(|filter| {
                    child
                        .name
                        .as_deref()
                        .is_some_and(|title| title.to_lowercase().contains(&filter.to_lowercase()))
                })
        })
        .collect();
    let window = select_window(&matching_windows, &app.name, window)?;
    // Record the owning application for follow-up observations; actions retain
    // the exact provider-backed element behind each `element_id`.
    let app_name = Some(app.name.clone());

    let mut matches = Vec::new();
    let mut visited = 0usize;
    let mut visit_limit_reached = false;
    find_in_subtree(
        window,
        FindTraversal {
            app_name: &app_name,
            role_filter,
            name_filter,
            value_filter,
            max_matches,
        },
        &mut matches,
        &mut visited,
        &mut visit_limit_reached,
    )?;

    if visit_limit_reached && matches.len() < max_matches {
        bail!(
            "desktop find exceeded the {MAX_FIND_VISITED_ELEMENTS}-element traversal limit before finding enough matches; narrow the search by role, name, or window"
        );
    }

    Ok(matches)
}

/// Wait for a visible semantic target. Subscribe before the first tree query
/// to close the find/subscribe race, and only re-query after an event. Polling
/// is retained as a fallback for providers without event subscriptions.
pub struct WaitForElementResult {
    pub element: Option<ElementInfo>,
    pub mechanism: &'static str,
}

pub fn wait_for_element(
    application: Option<&str>,
    window: Option<&str>,
    role: Option<&str>,
    name: &str,
    state: &str,
    timeout: Duration,
    is_stopped: impl Fn() -> bool,
) -> Result<WaitForElementResult> {
    anyhow::ensure!(
        matches!(
            state,
            "visible"
                | "hidden"
                | "enabled"
                | "disabled"
                | "focused"
                | "unfocused"
                | "selected"
                | "unselected"
                | "checked"
                | "unchecked"
                | "expanded"
                | "collapsed"
        ),
        "Unknown wait_for state '{state}'."
    );
    let timeout = timeout.min(Duration::from_secs(30));
    let deadline = std::time::Instant::now() + timeout;
    let app = resolve_application(application)?;
    let (mut subscription, mut mechanism) = match app.subscribe() {
        Ok(subscription) => (Some(subscription), "accessibility_event"),
        Err(_) => (None, "polling_fallback"),
    };

    loop {
        if is_stopped() {
            bail!("EmergencyStop: desktop wait was stopped.");
        }
        let matches = find_elements_in_app(&app, window, role, Some(name), None, 1)?;
        if let Some(element) = matches
            .into_iter()
            .find(|element| element_matches_state(element, state))
        {
            return Ok(WaitForElementResult {
                element: Some(element),
                mechanism,
            });
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Ok(WaitForElementResult {
                element: None,
                mechanism,
            });
        }

        if let Some(ref active_subscription) = subscription {
            let disconnected =
                match active_subscription.recv_status(remaining.min(Duration::from_millis(250))) {
                    xa11y::RecvStatus::Event(_) | xa11y::RecvStatus::Timeout => continue,
                    xa11y::RecvStatus::Disconnected => true,
                };
            if disconnected {
                subscription = None;
                mechanism = "polling_fallback";
            }
        } else {
            std::thread::sleep(remaining.min(Duration::from_millis(150)));
        }
    }
}

fn element_matches_state(element: &ElementInfo, state: &str) -> bool {
    let has = |value| element.states.split(", ").any(|part| part == value);
    match state {
        "visible" | "enabled" | "focused" | "selected" | "checked" | "expanded" => has(state),
        "hidden" => !has("visible"),
        "disabled" => !has("enabled"),
        "unfocused" => !has("focused"),
        "unselected" => !has("selected"),
        "unchecked" => has("unchecked"),
        "collapsed" => has("collapsed"),
        _ => false,
    }
}

#[derive(Clone, Copy)]
struct FindTraversal<'a> {
    app_name: &'a Option<String>,
    role_filter: Option<&'a str>,
    name_filter: Option<&'a str>,
    value_filter: Option<&'a str>,
    max_matches: usize,
}

fn find_in_subtree(
    element: &xa11y::Element,
    traversal: FindTraversal<'_>,
    out: &mut Vec<ElementInfo>,
    visited: &mut usize,
    visit_limit_reached: &mut bool,
) -> Result<()> {
    if out.len() >= traversal.max_matches {
        return Ok(());
    }
    if *visited >= MAX_FIND_VISITED_ELEMENTS {
        *visit_limit_reached = true;
        return Ok(());
    }
    *visited += 1;
    if element_matches(
        element,
        traversal.role_filter,
        traversal.name_filter,
        traversal.value_filter,
    ) {
        let store = ELEMENT_STORE.get_or_init(|| std::sync::Mutex::new(ElementStore::new()));
        let info = store
            .lock()
            .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?
            .register(element, traversal.app_name.clone());
        out.push(info);
    }

    if let Ok(children) = element.children() {
        for child in &children {
            find_in_subtree(child, traversal, out, visited, visit_limit_reached)?;
            if out.len() >= traversal.max_matches || *visit_limit_reached {
                break;
            }
        }
    }

    Ok(())
}

/// Fold a user-supplied or platform-supplied label for forgiving comparison:
/// lowercase ASCII, strip diacritics from common Latin letters, turn
/// punctuation into spaces, and collapse runs of whitespace. The model asks
/// for "open it" or "the play button" where the accessible name is "Open" or
/// "Play"; an exact substring test on raw bytes rejects those without saying
/// why.
fn normalize_label(text: &str) -> String {
    fn fold(ch: char) -> char {
        match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => 'i',
            'ñ' | 'ń' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' => 'y',
            'ł' => 'l',
            'ś' | 'š' => 's',
            'ź' | 'ż' | 'ž' => 'z',
            'ť' | 'ț' => 't',
            'ď' | 'đ' => 'd',
            'ř' => 'r',
            'ğ' => 'g',
            'ß' => 's',
            other => other,
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars().flat_map(char::to_lowercase) {
        let lower = fold(ch);
        if lower.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(lower);
        } else {
            pending_space = true;
        }
    }
    out
}

/// Words that name the interaction rather than the target; a query like
/// "the play button" or "click save" still means the element named Play/Save.
const LABEL_STOPWORDS: &[&str] = &[
    "the", "a", "an", "it", "this", "that", "these", "those", "its", "my", "your", "button", "btn",
    "control", "menu", "item", "tab", "link", "field", "box", "checkbox", "option", "click",
    "press", "tap", "select", "choose", "hit", "on", "of",
];

/// Whether `query` names `label` tolerantly: exact, substring, or — when the
/// query has several words — every remaining (non-stopword) query token
/// prefixes a label token.
fn label_matches(label: &str, query: &str) -> bool {
    let label = normalize_label(label);
    let query = normalize_label(query);
    if query.is_empty() {
        return true;
    }
    if label == query || label.contains(&query) {
        return true;
    }
    let label_tokens: Vec<&str> = label.split(' ').filter(|t| !t.is_empty()).collect();
    let query_tokens: Vec<&str> = query.split(' ').filter(|t| !t.is_empty()).collect();
    if query_tokens.is_empty() {
        return true;
    }
    let meaningful: Vec<&str> = query_tokens
        .iter()
        .copied()
        .filter(|t| !LABEL_STOPWORDS.contains(t))
        .collect();
    let tokens = if meaningful.is_empty() {
        &query_tokens
    } else {
        &meaningful
    };
    tokens.iter().all(|token| {
        label_tokens
            .iter()
            .any(|candidate| candidate.starts_with(token))
    })
}

fn element_matches(
    element: &xa11y::Element,
    role_filter: Option<&str>,
    name_filter: Option<&str>,
    value_filter: Option<&str>,
) -> bool {
    if let Some(role_str) = role_filter {
        let element_role = format!("{:?}", element.role);
        if !label_matches(&element_role, role_str) {
            return false;
        }
    }

    if let Some(name_str) = name_filter {
        match &element.name {
            Some(name) => {
                if !label_matches(name, name_str) {
                    return false;
                }
            }
            None => return false,
        }
    }

    if let Some(value_str) = value_filter {
        match &element.value {
            Some(value) => {
                if !label_matches(value, value_str) {
                    return false;
                }
            }
            None => return false,
        }
    }

    true
}

// ---------------------------------------------------------------------------
// Element info by ID
// ---------------------------------------------------------------------------

pub fn get_element_info(element_id: &str) -> Result<ElementInfo> {
    let store = ELEMENT_STORE.get_or_init(|| std::sync::Mutex::new(ElementStore::new()));
    let store = store
        .lock()
        .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?;
    store
        .get(element_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!(
            "ElementNotFound: element_id '{element_id}' is unavailable or stale. Inspect the current UI, then run `/desktop find <control label>` (or `computer find <control label>`) to get a fresh reference before acting."
        ))
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

fn checked_point(x: f64, y: f64) -> Result<xa11y::Point> {
    fn coordinate(value: f64, axis: &str) -> Result<i32> {
        let rounded = value.round();
        if !rounded.is_finite() || rounded < i32::MIN as f64 || rounded > i32::MAX as f64 {
            bail!("Desktop {axis} coordinate must be a finite i32-sized screen position");
        }
        Ok(rounded as i32)
    }

    Ok(xa11y::Point {
        x: coordinate(x, "x")?,
        y: coordinate(y, "y")?,
    })
}

pub fn click_element(element_id: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    press_or_activate_element(&element, None)
}

pub fn click_coordinates(x: f64, y: f64) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    // Round, don't truncate: truncation systematically off-targets clicks on
    // DPI-scaled displays (physical-pixel bounds from screenshots/UIA).
    let point = checked_point(x, y)?;
    sim.mouse().click(point).map_err(map_xa11y_error)?;
    Ok(format!("Clicked at ({x:.0}, {y:.0})."))
}

pub fn double_click_coordinates(x: f64, y: f64) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let point = checked_point(x, y)?;
    sim.mouse().double_click(point).map_err(map_xa11y_error)?;
    Ok(format!("Double-clicked at ({x:.0}, {y:.0})."))
}

pub fn right_click_coordinates(x: f64, y: f64) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let point = checked_point(x, y)?;
    sim.mouse().right_click(point).map_err(map_xa11y_error)?;
    Ok(format!("Right-clicked at ({x:.0}, {y:.0})."))
}

pub fn move_pointer(x: f64, y: f64) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let point = checked_point(x, y)?;
    sim.mouse().move_to(point).map_err(map_xa11y_error)?;
    Ok(format!("Moved pointer to ({x:.0}, {y:.0})."))
}

pub fn drag_coordinates(from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let from = checked_point(from_x, from_y)?;
    let to = checked_point(to_x, to_y)?;
    sim.mouse().drag(from, to).map_err(map_xa11y_error)?;
    Ok(format!(
        "Dragged from ({from_x:.0}, {from_y:.0}) to ({to_x:.0}, {to_y:.0})."
    ))
}

pub fn focus_element(element_id: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    element.focus().map_err(map_xa11y_error)?;
    let role = &element.role;
    Ok(format!(
        "Focused element '{}' [{role:?}].",
        element_name(&element)
    ))
}

pub fn focus_application(app_name: &str) -> Result<String> {
    #[cfg(windows)]
    return native::recover(
        || focus_accessible_application(app_name),
        || {
            native::focus(app_name)?.ok_or_else(|| {
                anyhow::anyhow!("ElementNotFound: no running application matches '{app_name}'.")
            })
        },
    );
    #[cfg(not(windows))]
    focus_accessible_application(app_name)
}

fn focus_accessible_application(app_name: &str) -> Result<String> {
    let app = resolve_application(Some(app_name))?;
    anyhow::ensure!(
        focus_app_window(&app)?,
        "WindowNotFound: '{}' is running but has no accessible window to focus.",
        app.name
    );
    Ok(format!("Focused application '{}'.", app.name))
}

fn focus_app_window(app: &xa11y::App) -> Result<bool> {
    // Windows synthesizes one Application per process. Only its window
    // children have live UIA handles, and they may appear after the process.
    #[cfg(windows)]
    {
        let windows = app.windows().map_err(map_xa11y_error)?;
        if windows.is_empty() {
            return Ok(false);
        }
        let candidates = windows.iter().collect::<Vec<_>>();
        select_window(&candidates, &app.name, None)?
            .focus()
            .map_err(map_xa11y_error)?;
    }
    #[cfg(not(windows))]
    app.as_element().focus().map_err(map_xa11y_error)?;
    Ok(true)
}

/// Wait briefly for an application launched through the OS registry to expose
/// an accessibility window, then focus it. `None` means launch succeeded but
/// no matching accessible window appeared before the deadline.
pub fn wait_for_application_window(app_name: &str, wait: Duration) -> Result<Option<String>> {
    let deadline = std::time::Instant::now() + wait;
    let poll = |lookup: fn(&str) -> Result<Option<String>>| loop {
        let result = lookup(app_name)?;
        if result.is_some() || std::time::Instant::now() >= deadline {
            return Ok(result);
        }
        std::thread::sleep(
            Duration::from_millis(200)
                .min(deadline.saturating_duration_since(std::time::Instant::now())),
        );
    };
    #[cfg(windows)]
    return native::recover(|| poll(focus_launched_window), || poll(native::focus));
    #[cfg(not(windows))]
    poll(focus_launched_window)
}

fn focus_launched_window(app_name: &str) -> Result<Option<String>> {
    let mut apps = xa11y::App::list().map_err(map_xa11y_error)?;
    let names: Vec<String> = apps.iter().map(|app| app.name.clone()).collect();
    let matches = match_app_candidates(&names, app_name);
    let mut matching_pids = Vec::new();
    for &index in &matches {
        if !matching_pids.contains(&apps[index].pid) {
            matching_pids.push(apps[index].pid);
        }
    }
    if matching_pids.len() > 1 {
        let candidates = matches
            .iter()
            .map(|&index| format!("pid={:?} title='{}'", apps[index].pid, names[index]))
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "AmbiguousApplication: launched app name '{app_name}' matches multiple accessible processes: {candidates}"
        );
    }
    if let Some(index) = matches.first().copied() {
        let app = apps.swap_remove(index);
        if !focus_app_window(&app)? {
            return Ok(None);
        }
        return Ok(Some(format!(
            "Opened and focused '{}' (accessible window '{}').",
            app_name, app.name
        )));
    }
    Ok(None)
}

/// Resolve one visible window by its title and register its exact native node
/// so a quick `close window <title>` command cannot fall back to a global key.
pub fn find_window_element_id(title_query: &str) -> Result<String> {
    let query = title_query.trim();
    anyhow::ensure!(!query.is_empty(), "Window title is required.");
    let apps = xa11y::App::list().map_err(map_xa11y_error)?;
    let mut matches = Vec::new();
    for app in apps {
        for window in app.children().map_err(map_xa11y_error)? {
            if !is_window_role(window.role) {
                continue;
            }
            let Some(title) = window.name.as_deref() else {
                continue;
            };
            if title.to_lowercase().contains(&query.to_lowercase())
                || app.name.to_lowercase().contains(&query.to_lowercase())
            {
                matches.push((title.to_string(), app.name.clone(), window));
            }
        }
    }
    let exact: Vec<_> = matches
        .iter()
        .filter(|(title, _, _)| title.eq_ignore_ascii_case(query))
        .cloned()
        .collect::<Vec<_>>();
    let candidates = if exact.is_empty() { matches } else { exact };
    let (_, app_name, window) = match candidates.as_slice() {
        [] => bail!(
            "WindowNotFound: no accessible window title matches '{query}'. Use list_windows or inspect to get the current title."
        ),
        [one] => one,
        many => bail!(
            "AmbiguousWindow: '{query}' matches {} windows: {}. Use a more specific title.",
            many.len(),
            many.iter()
                .take(8)
                .map(|(title, app, _)| format!("'{title}' ({app})"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let info = ELEMENT_STORE
        .get_or_init(|| std::sync::Mutex::new(ElementStore::new()))
        .lock()
        .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?
        .register(window, Some(app_name.clone()));
    Ok(info.element_id)
}

/// Launch an application registered with the operating system.
///
/// On Windows, resolve the display name through Start Apps, registered App
/// Paths, or PATH and launch its AppID or executable. The PowerShell program
/// is constant and the user's query is passed through an environment variable,
/// so app names are never interpreted as shell code.
pub fn launch_application(query: &str) -> Result<String> {
    let query = query.trim();
    anyhow::ensure!(
        !query.is_empty() && query.chars().count() <= 256 && !query.chars().any(char::is_control),
        "Application name must be plain text up to 256 characters."
    );

    #[cfg(windows)]
    {
        const SCRIPT: &str = r#"
$query = $env:ALPHACODE_APP_QUERY
$apps = @(Get-StartApps | Where-Object {
  $_.Name.IndexOf($query, [StringComparison]::OrdinalIgnoreCase) -ge 0
} | ForEach-Object { [PSCustomObject]@{ Name = $_.Name; AppID = $_.AppID } })
if ($apps.Count -eq 0) {
  $appPathRoots = @(
    'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths',
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\App Paths',
    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths'
  )
  foreach ($root in $appPathRoots) {
    foreach ($entry in (Get-ChildItem -LiteralPath $root -ErrorAction SilentlyContinue)) {
      $name = [IO.Path]::GetFileNameWithoutExtension($entry.PSChildName)
      if ($name.IndexOf($query, [StringComparison]::OrdinalIgnoreCase) -lt 0) { continue }
      $registered = (Get-ItemProperty -LiteralPath $entry.PSPath -ErrorAction SilentlyContinue).'(default)'
      if ($registered -and (Test-Path -LiteralPath $registered -PathType Leaf)) {
        $apps += [PSCustomObject]@{ Name = $name; AppID = $registered }
      }
    }
  }
  if ($apps.Count -eq 0) {
    Get-Command -CommandType Application -ErrorAction SilentlyContinue |
      Where-Object { $_.Name.IndexOf($query, [StringComparison]::OrdinalIgnoreCase) -ge 0 } |
      ForEach-Object { [PSCustomObject]@{ Name = [IO.Path]::GetFileNameWithoutExtension($_.Name); AppID = $_.Source } } |
      ForEach-Object { $apps += $_ }
  }
}
# Keep exact display-name matches ahead of substring matches. The Rust side
# applies the same rule, while retaining every exact duplicate AppID so it can
# report ambiguity instead of launching an arbitrary app.
$apps | ConvertTo-Json -Compress
"#;
        let output = crate::alphacode_base::platform::helper_command("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                SCRIPT,
            ])
            .env("ALPHACODE_APP_QUERY", query)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .output()
            .context("Could not query the Windows Start Apps catalog.")?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            bail!(
                "Windows app lookup failed{}",
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            );
        }
        let response: serde_json::Value = if output.stdout.iter().all(u8::is_ascii_whitespace) {
            bail!(
                "ApplicationNotFound: no installed Windows app matches '{query}' in the Start Apps catalog, registered executable paths, or PATH."
            );
        } else {
            let json = decode_powershell_output(&output.stdout);
            serde_json::from_str(json.trim_start_matches('\u{feff}'))
                .context("Windows returned an invalid Start Apps catalog response.")?
        };
        let entries = response.as_array().cloned().unwrap_or_else(|| {
            if response.is_object() {
                vec![response.clone()]
            } else {
                Vec::new()
            }
        });
        let query_lower = query.to_lowercase();
        let catalog: Vec<(String, String)> = entries
            .into_iter()
            .filter_map(|entry| {
                let name = entry.get("Name")?.as_str()?.trim().to_string();
                let app_id = entry.get("AppID")?.as_str()?.trim().to_string();
                (!name.is_empty() && !app_id.is_empty()).then_some((name, app_id))
            })
            .collect();
        let exact_matches: Vec<(String, String)> = catalog
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(query))
            .cloned()
            .collect();
        let mut matches = if exact_matches.is_empty() {
            catalog
                .into_iter()
                .filter(|(name, _)| name.to_lowercase().contains(&query_lower))
                .collect()
        } else {
            exact_matches
        };
        matches.sort_by(|left, right| left.0.to_lowercase().cmp(&right.0.to_lowercase()));
        matches.dedup_by(|left, right| left.1.eq_ignore_ascii_case(&right.1));
        let (name, app_id) = match matches.as_slice() {
            [] => bail!(
                "ApplicationNotFound: no installed Windows app matches '{query}' in the Start Apps catalog, registered executable paths, or PATH."
            ),
            [one] => one.clone(),
            many => bail!(
                "AmbiguousApplication: '{query}' matches {} installed apps: {}. Use a more specific app name.",
                many.len(),
                many.iter()
                    .take(8)
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let mut launch = if std::path::Path::new(&app_id).is_file() {
            Command::new(&app_id)
        } else {
            let mut command = Command::new("explorer.exe");
            command.arg(format!("shell:AppsFolder\\{app_id}"));
            command
        };
        launch
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| {
                format!("Windows could not launch '{name}' from the Start Apps catalog.")
            })?;
        Ok(format!(
            "Launched '{name}' from the Windows application registry."
        ))
    }

    #[cfg(target_os = "macos")]
    {
        let output = Command::new("open")
            .args(["-a", query])
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .output()
            .context("Could not query the macOS application registry.")?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            bail!(
                "ApplicationNotFound: macOS could not launch '{query}'{}",
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            );
        }
        return Ok(format!("Launched '{query}' using Launch Services."));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let desktop_id = resolve_linux_desktop_app(query)?;
        let output = Command::new("gtk-launch")
            .arg(&desktop_id)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .output()
            .context("Could not launch through the desktop application registry (gtk-launch is unavailable). Use the application desktop-file ID.")?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            bail!(
                "ApplicationNotFound: the desktop application registry could not launch '{query}'{}",
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            );
        }
        Ok(format!(
            "Launched '{query}' ({desktop_id}) through the desktop application registry."
        ))
    }
}

/// Resolve a human-readable Linux app name to the desktop-file ID expected by
/// `gtk-launch`. Search XDG application directories in precedence order and
/// avoid spawning a shell or interpreting any field from a desktop file.
#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_linux_desktop_app(query: &str) -> Result<String> {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn read_entries(
        root: &Path,
        current: &Path,
        depth: u8,
        entries: &mut BTreeMap<String, (String, bool)>,
    ) {
        if depth > 8 {
            return;
        }
        let Ok(children) = std::fs::read_dir(current) else {
            return;
        };
        for child in children.flatten() {
            let path = child.path();
            let Ok(file_type) = child.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                read_entries(root, &path, depth + 1, entries);
                continue;
            }
            if !file_type.is_file()
                || path
                    .extension()
                    .is_none_or(|extension| extension != "desktop")
            {
                continue;
            }
            let Ok(contents) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut in_desktop_entry = false;
            let mut name = None;
            let mut hidden = false;
            for line in contents.lines().map(str::trim) {
                if line.starts_with('[') && line.ends_with(']') {
                    in_desktop_entry = line == "[Desktop Entry]";
                    continue;
                }
                if !in_desktop_entry || line.starts_with('#') {
                    continue;
                }
                if let Some(value) = line.strip_prefix("Name=") {
                    name = Some(value.trim().to_string());
                } else if line.starts_with("Name[") && line.contains("]=") && name.is_none() {
                    name = line
                        .split_once("]=")
                        .map(|(_, value)| value.trim().to_string());
                } else if matches!(line, "Hidden=true" | "NoDisplay=true") {
                    hidden = true;
                }
            }
            let Some(name) = name.filter(|name| !name.is_empty()) else {
                continue;
            };
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let mut desktop_id = relative
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "-");
            if let Some(stem) = desktop_id.strip_suffix(".desktop") {
                desktop_id = stem.to_string();
            }
            // The first XDG directory wins for duplicate desktop IDs.
            entries.entry(desktop_id).or_insert((name, hidden));
        }
    }

    let mut data_dirs = Vec::<PathBuf>::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        data_dirs.push(PathBuf::from(home));
    } else if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        data_dirs.push(PathBuf::from(home).join(".local/share"));
    }
    for dir in std::env::var_os("XDG_DATA_DIRS")
        .and_then(|value| value.into_string().ok())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string())
        .split(':')
        .filter(|dir| !dir.is_empty())
    {
        data_dirs.push(PathBuf::from(dir));
    }

    let mut entries = BTreeMap::new();
    for root in data_dirs.into_iter().map(|dir| dir.join("applications")) {
        read_entries(&root, &root, 0, &mut entries);
    }
    let query_lower = query.to_lowercase();
    let mut matches: Vec<_> = entries
        .iter()
        .filter(|(_, (_, hidden))| !hidden)
        .filter(|(id, (name, _))| {
            id.to_lowercase() == query_lower || name.to_lowercase() == query_lower
        })
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect();
    if matches.is_empty() {
        matches = entries
            .iter()
            .filter(|(_, (_, hidden))| !hidden)
            .filter(|(id, (name, _))| {
                id.to_lowercase().contains(&query_lower)
                    || name.to_lowercase().contains(&query_lower)
            })
            .map(|(id, value)| (id.clone(), value.clone()))
            .collect();
    }
    match matches.as_slice() {
        [(id, _)] => Ok(id.clone()),
        [] => {
            // Preserve support for callers that already know the registered
            // desktop-file ID, even when an entry is hidden from menus.
            Ok(query.trim().to_string())
        }
        many => bail!(
            "AmbiguousApplication: '{query}' matches installed applications: {}. Use a more specific name.",
            many.iter()
                .take(8)
                .map(|(_, (name, _))| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(windows)]
fn decode_powershell_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || (bytes.len() > 1 && bytes[1] == 0) {
        let start = usize::from(bytes.starts_with(&[0xff, 0xfe])) * 2;
        let units: Vec<u16> = bytes[start..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn type_text_element(element_id: &str, text: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    element.type_text(text).map_err(map_xa11y_error)?;
    Ok(format!(
        "Typed {} characters into element '{}'.",
        text.chars().count(),
        element_name(&element)
    ))
}

/// Replace an element's full value through its accessibility provider.
/// This does not focus the element or synthesize keyboard input.
pub fn replace_text_element(element_id: &str, text: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    element.set_value(text).map_err(map_xa11y_error)?;
    Ok(format!(
        "Replaced the value of element '{}' with {} characters through Accessibility.",
        element_name(&element),
        text.chars().count()
    ))
}

pub fn type_text_focused(text: &str) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    sim.keyboard().type_text(text).map_err(map_xa11y_error)?;
    Ok(format!(
        "Typed {} characters into focused element.",
        text.chars().count()
    ))
}

pub fn press_key(keys: &str) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let parsed_keys = parse_key_chord(keys)?;
    let keyboard = sim.keyboard();
    if parsed_keys.len() == 1 {
        keyboard
            .press(parsed_keys[0].clone())
            .map_err(map_xa11y_error)?;
    } else if let Some((main, held)) = parsed_keys.split_last() {
        keyboard
            .chord(main.clone(), held)
            .map_err(map_xa11y_error)?;
    }
    Ok(format!("Pressed '{keys}'."))
}

pub fn scroll_element(element_id: &str, _dx: i32, dy: i32) -> Result<String> {
    let element = resolve_element(element_id)?;
    let point = element
        .bounds
        .as_ref()
        .map(|b| xa11y::Point {
            x: b.x + (b.width as i32) / 2,
            y: b.y + (b.height as i32) / 2,
        })
        .ok_or_else(|| anyhow::anyhow!("Element has no bounds for scrolling"))?;

    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let delta = xa11y::ScrollDelta::new(_dx, dy);
    sim.mouse().scroll(point, delta).map_err(map_xa11y_error)?;
    Ok(format!(
        "Scrolled element '{}' dy={dy}.",
        element_name(&element)
    ))
}

pub fn scroll_coordinates(x: f64, y: f64, dx: i32, dy: i32) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let point = checked_point(x, y)?;
    let delta = xa11y::ScrollDelta::new(dx, dy);
    sim.mouse().scroll(point, delta).map_err(map_xa11y_error)?;
    Ok(format!("Scrolled at ({x:.0}, {y:.0}) dx={dx} dy={dy}."))
}

pub fn scroll_at_pointer(dx: i32, dy: i32) -> Result<String> {
    let sim = xa11y::input_sim().map_err(map_xa11y_error)?;
    let delta = xa11y::ScrollDelta::new(dx, dy);
    let point = xa11y::Point { x: 0, y: 0 };
    sim.mouse().scroll(point, delta).map_err(map_xa11y_error)?;
    Ok(format!("Scrolled dx={dx} dy={dy}."))
}
pub fn toggle_element(element_id: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    element.toggle().map_err(map_xa11y_error)?;
    let role = &element.role;
    Ok(format!(
        "Toggled element '{}' [{role:?}].",
        element_name(&element)
    ))
}

/// Roles that the accessibility layer names but that do not implement
/// expand/collapse (a plain `Group` container, for example). Rather than
/// surfacing the raw `UnsupportedAction: 'expand' not supported on role
/// 'Group'`, try the closest action the element advertises, and when there
/// is none, return a message naming the actions this role does support so
/// the caller can pick a real one.
fn expand_or_collapse(
    element: &xa11y::Element,
    verb: &str,
    primary: impl FnOnce(&xa11y::Element) -> xa11y::Result<()>,
) -> Result<String> {
    let verb_past = if verb == "expand" {
        "Expanded"
    } else {
        "Collapsed"
    };
    let target = element_name(element);
    let role = &element.role;
    let result = primary(element);
    match result {
        Ok(()) => Ok(format!("{verb_past} element '{target}' [{role:?}].")),
        Err(xa11y::Error::ActionNotSupported { .. }) => {
            // Fall back to the closest advertised action: toggle for a
            // collapsible control, press for anything clickable.
            let actions = &element.data().actions;
            let advertised = |name: &str| actions.iter().any(|a| a.eq_ignore_ascii_case(name));
            if advertised("toggle") {
                element.toggle().map_err(map_xa11y_error)?;
                return Ok(format!(
                    "{verb_past} element '{target}' [{role:?}] via toggle \
                     (role does not expose a dedicated {verb} action)."
                ));
            }
            if advertised("press") {
                element.press().map_err(map_xa11y_error)?;
                return Ok(format!(
                    "{verb_past} element '{target}' [{role:?}] via press \
                     (role does not expose a dedicated {verb} action)."
                ));
            }
            let supported = if actions.is_empty() {
                "none advertised".to_string()
            } else {
                actions.join(", ")
            };
            bail!(
                "UnsupportedAction: '{verb}' is not supported on role '{role:?}' for element '{target}'. \
                 Actions this role does support: {supported}. \
                 Use one of them with desktop action='press'/'toggle', or pick a different element \
                 (e.g. the disclosure control itself rather than its container)."
            );
        }
        Err(error) => Err(map_xa11y_error(error)),
    }
}

pub fn expand_element(element_id: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    expand_or_collapse(&element, "expand", |e| e.expand())
}
pub fn collapse_element(element_id: &str) -> Result<String> {
    let element = resolve_element(element_id)?;
    expand_or_collapse(&element, "collapse", |e| e.collapse())
}

pub fn window_action(
    element_id: &str,
    operation: &str,
    x: Option<f64>,
    y: Option<f64>,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<String> {
    let element = resolve_element(element_id)?;
    match operation {
        "close" => element.close().map_err(map_xa11y_error)?,
        "minimize" => element.minimize().map_err(map_xa11y_error)?,
        "maximize" => element.maximize().map_err(map_xa11y_error)?,
        "restore" => element.restore().map_err(map_xa11y_error)?,
        "move" => {
            let x = x.context("window_action move requires `x`")?;
            let y = y.context("window_action move requires `y`")?;
            let point = checked_point(x, y)?;
            element.move_to(point.x, point.y).map_err(map_xa11y_error)?;
        }
        "resize" => {
            let width = width.context("window_action resize requires `w`")?;
            let height = height.context("window_action resize requires `h`")?;
            element.resize_to(width, height).map_err(map_xa11y_error)?;
        }
        other => bail!("Unsupported window operation '{other}'."),
    }
    Ok(format!(
        "Applied window operation '{operation}' to '{}'.",
        element_name(&element)
    ))
}

// ---------------------------------------------------------------------------
// Screenshot
// ---------------------------------------------------------------------------

const MAX_INLINE_SCREENSHOT_EDGE: u32 = 2048;

pub struct ScreenshotResult {
    pub text: String,
    pub image_base64: String,
    pub width: u32,
    pub height: u32,
    pub window_title: Option<String>,
    /// Desktop-space rectangle represented by the captured bitmap.
    pub screen_bounds: Option<[f64; 4]>,
    /// FNV-1a signature over the complete captured RGBA frame.
    pub visual_signature: u64,
    /// RGB samples from the same grid, used for a perceptual change score.
    pub visual_samples: Vec<[u8; 3]>,
}

/// Capture the selected native window once for both semantic and visual
/// observation, so duplicate or overlapping window titles cannot desync them.
pub fn inspect(
    application: Option<&str>,
    window_filter: Option<&str>,
    depth: usize,
    interactive_only: bool,
    visible_only: bool,
) -> Result<(SnapshotResult, Result<ScreenshotResult>)> {
    let app = resolve_application(application)?;
    let children = app.children().map_err(map_xa11y_error)?;
    let matching_windows: Vec<_> = children
        .iter()
        .filter(|child| {
            is_window_role(child.role)
                && window_filter.is_none_or(|filter| {
                    child
                        .name
                        .as_deref()
                        .is_some_and(|title| title.to_lowercase().contains(&filter.to_lowercase()))
                })
        })
        .collect();

    let mut snapshot = SnapshotResult {
        application_name: app.name.clone(),
        windows: Vec::new(),
        element_count: 0,
        truncated: false,
    };
    let window = select_window(&matching_windows, &app.name, window_filter)?;

    let title = window
        .name
        .clone()
        .unwrap_or_else(|| "(untitled)".to_string());
    let (elements, truncated) = collect_elements(
        window,
        Some(app.name.clone()),
        depth,
        interactive_only,
        visible_only,
        super::element::MAX_ELEMENTS,
    )?;
    snapshot.element_count = elements.len();
    snapshot.truncated = truncated;
    snapshot.windows.push(WindowSnapshot { title, elements });

    Ok((snapshot, capture_window(window, &app.name)))
}

pub fn screenshot(
    application: Option<&str>,
    window_filter: Option<&str>,
) -> Result<ScreenshotResult> {
    if application.is_some() || window_filter.is_some() {
        let app = resolve_application(application)?;
        let app_name = application.unwrap_or(&app.name);
        let children = app.children().map_err(map_xa11y_error)?;
        let matching_windows: Vec<_> = children
            .iter()
            .filter(|child| {
                is_window_role(child.role)
                    && window_filter.is_none_or(|filter| {
                        child.name.as_deref().is_some_and(|title| {
                            title.to_lowercase().contains(&filter.to_lowercase())
                        })
                    })
            })
            .collect();
        let window = select_window(&matching_windows, app_name, window_filter)?;
        return capture_window(window, app_name);
    }

    // Full screen capture
    let foreground = xa11y::App::foreground(Duration::from_secs(2))
        .map_err(map_xa11y_error)
        .context(
            "Could not identify the foreground app to protect secure fields before screen capture.",
        )?;
    let sensitive_bounds = sensitive_field_bounds(&foreground.as_element())?;
    let mut img = xa11y::screenshot().map_err(map_xa11y_error)?;
    let redacted_fields = mask_secure_fields(&mut img, &sensitive_bounds)?;
    let (png_bytes, encoded_width, encoded_height) =
        rgba_to_png(&img.pixels, img.width, img.height)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let redaction_note = if redacted_fields == 0 {
        String::new()
    } else {
        format!(
            " {} secure field(s) were masked before encoding.",
            redacted_fields
        )
    };
    let text = if (encoded_width, encoded_height) == (img.width, img.height) {
        format!(
            "Full screen screenshot captured ({}x{}).{redaction_note}",
            img.width, img.height,
        )
    } else {
        format!(
            "Full screen screenshot captured at {}x{}; inline image scaled to {}x{}.{}",
            img.width, img.height, encoded_width, encoded_height, redaction_note
        )
    };
    Ok(ScreenshotResult {
        text,
        image_base64: b64,
        width: encoded_width,
        height: encoded_height,
        window_title: None,
        screen_bounds: Some([0.0, 0.0, f64::from(img.width), f64::from(img.height)]),
        visual_signature: visual_signature(&img.pixels, img.width, img.height),
        visual_samples: visual_samples(&img.pixels, img.width, img.height),
    })
}

/// Capture the exact window that owns an ephemeral element reference. An app
/// may have several windows; resolving only by app name can select the wrong
/// foreground window and misalign visual guide annotations.
pub fn screenshot_for_element(
    element_id: &str,
    application_name: &str,
) -> Result<ScreenshotResult> {
    let element = ELEMENT_STORE
        .get_or_init(|| std::sync::Mutex::new(ElementStore::new()))
        .lock()
        .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?
        .get_element(element_id)
        .ok_or_else(|| anyhow::anyhow!("ElementNotFound: '{element_id}' is stale or unknown."))?;

    let mut current = element;
    for _ in 0..64 {
        if is_window_role(current.role) {
            return capture_window(&current, application_name);
        }
        let Some(parent) = current.parent().map_err(map_xa11y_error)? else {
            break;
        };
        current = parent;
    }
    bail!(
        "Could not find the owning window for desktop element '{element_id}'. Re-run find in its application and try again."
    )
}

fn capture_window(window: &xa11y::Element, application_name: &str) -> Result<ScreenshotResult> {
    let sensitive_bounds = sensitive_field_bounds(window)?;
    let mut img = xa11y::screenshot_element(window).map_err(map_xa11y_error)?;
    let screen_bounds = window.data().bounds.map(|bounds| {
        [
            f64::from(bounds.x),
            f64::from(bounds.y),
            f64::from(bounds.width),
            f64::from(bounds.height),
        ]
    });
    let redacted_fields = mask_secure_fields(&mut img, &sensitive_bounds)?;
    let (png_bytes, encoded_width, encoded_height) =
        rgba_to_png(&img.pixels, img.width, img.height)?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let title = window.name.as_deref().unwrap_or(application_name);
    let redaction_note = if redacted_fields == 0 {
        String::new()
    } else {
        format!(
            " {} secure field(s) were masked before encoding.",
            redacted_fields
        )
    };
    let text = if (encoded_width, encoded_height) == (img.width, img.height) {
        format!(
            "Screenshot of '{title}' captured ({}x{}).{redaction_note}",
            img.width, img.height
        )
    } else {
        format!(
            "Screenshot of '{title}' captured at {}x{}; inline image scaled to {}x{}.{}",
            img.width, img.height, encoded_width, encoded_height, redaction_note
        )
    };
    Ok(ScreenshotResult {
        text,
        image_base64,
        width: encoded_width,
        height: encoded_height,
        window_title: window.name.clone(),
        screen_bounds,
        visual_signature: visual_signature(&img.pixels, img.width, img.height),
        visual_samples: visual_samples(&img.pixels, img.width, img.height),
    })
}

const MAX_SECURE_FIELD_SCAN_NODES: usize = 20_000;

/// Locate visible secure or credential-shaped fields without collecting their
/// values. Failure is returned so callers can avoid sending an unredacted
/// screenshot when the accessibility scan is incomplete.
fn sensitive_field_bounds(root: &xa11y::Element) -> Result<Vec<xa11y::Rect>> {
    let mut stack = vec![root.clone()];
    let mut bounds = Vec::new();
    let mut visited = 0usize;
    while let Some(element) = stack.pop() {
        visited += 1;
        anyhow::ensure!(
            visited <= MAX_SECURE_FIELD_SCAN_NODES,
            "Secure-field scan exceeded {MAX_SECURE_FIELD_SCAN_NODES} accessibility elements; refusing to capture an unredacted screenshot."
        );
        let data = element.data();
        if data.states.visible
            && super::element::is_sensitive_text_control(
                data.role,
                data.states.password,
                data.name.as_deref(),
                data.description.as_deref(),
                &data.raw,
            )
        {
            let rect = data.bounds.context(
                "A visible secure field has no accessibility bounds; refusing to send an unredacted screenshot.",
            )?;
            anyhow::ensure!(
                rect.width > 0 && rect.height > 0,
                "A visible secure field has unusable accessibility bounds; refusing to send an unredacted screenshot."
            );
            bounds.push(rect);
        }
        stack.extend(element.children().map_err(map_xa11y_error)?);
    }
    anyhow::ensure!(
        visited > 1,
        "Accessibility returned no descendants for secure-field detection; refusing to send an unredacted screenshot."
    );
    Ok(bounds)
}

fn mask_secure_fields(
    img: &mut xa11y::Screenshot,
    sensitive_bounds: &[xa11y::Rect],
) -> Result<usize> {
    let mut redacted_fields = 0usize;
    for bounds in sensitive_bounds {
        // Leave a small safety margin around native bounds so text glyphs and
        // fractional-scale rounding cannot expose pixels at a field edge.
        let padded_bounds = xa11y::Rect {
            x: bounds.x.saturating_sub(12),
            y: bounds.y.saturating_sub(12),
            width: bounds.width.saturating_add(24),
            height: bounds.height.saturating_add(24),
        };
        let image_rects = img
            .desktop_rect_to_image(padded_bounds)
            .context("Could not map a secure field into the captured screen; refusing to send the unredacted image.")?;
        if image_rects.is_empty() {
            continue;
        }
        redacted_fields += 1;
        for rect in image_rects {
            let left = rect.x.max(0) as u32;
            let top = rect.y.max(0) as u32;
            let right = (rect.x.max(0) as u32)
                .saturating_add(rect.width)
                .min(img.width);
            let bottom = (rect.y.max(0) as u32)
                .saturating_add(rect.height)
                .min(img.height);
            for y in top..bottom {
                for x in left..right {
                    let offset = (y as usize * img.width as usize + x as usize) * 4;
                    if let Some(pixel) = img.pixels.get_mut(offset..offset + 4) {
                        pixel.copy_from_slice(&[0, 0, 0, 255]);
                    }
                }
            }
        }
    }
    Ok(redacted_fields)
}

pub struct ChangeWaitResult {
    pub summary: String,
    pub mechanism: &'static str,
    pub sampled_difference_percent: Option<f64>,
}

/// Wait for a UI change. Prefer native accessibility events, then fall back to
/// bounded screen sampling if this platform/app cannot subscribe to events.
pub fn wait_for_change(
    application: Option<&str>,
    window: Option<&str>,
    timeout: Duration,
    is_stopped: impl Fn() -> bool,
) -> Result<ChangeWaitResult> {
    if window.is_some() {
        return wait_for_visual_change(
            application,
            window,
            timeout,
            "window-scoped observation uses screenshot sampling".to_string(),
            &is_stopped,
        );
    }
    let app = resolve_application(application)?;
    let subscription = match app.subscribe() {
        Ok(subscription) => Some(subscription),
        Err(native_error) => {
            return wait_for_visual_change(
                application,
                window,
                timeout,
                native_error.to_string(),
                &is_stopped,
            );
        }
    };
    let deadline = std::time::Instant::now() + timeout.min(Duration::from_secs(30));
    let event = loop {
        if is_stopped() {
            bail!("EmergencyStop: desktop wait was stopped.");
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            bail!("Timeout: no accessibility event arrived before the desktop wait deadline.");
        }
        let mut disconnected = false;
        let event = if let Some(ref subscription) = subscription {
            match subscription.recv_status(remaining.min(Duration::from_millis(250))) {
                xa11y::RecvStatus::Event(event) => Some(*event),
                xa11y::RecvStatus::Timeout => None,
                xa11y::RecvStatus::Disconnected => {
                    disconnected = true;
                    None
                }
            }
        } else {
            None
        };
        if disconnected {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                bail!("Timeout: no accessibility event arrived before the desktop wait deadline.");
            }
            drop(subscription);
            return wait_for_visual_change(
                application,
                window,
                remaining,
                "accessibility event stream disconnected".to_string(),
                &is_stopped,
            );
        }
        if let Some(event) = event {
            break event;
        }
    };
    let (role, name) = event
        .target
        .as_ref()
        .map(|target| {
            (
                Some(format!("{:?}", target.role)),
                target
                    .name
                    .as_deref()
                    .map(super::security::sanitize_for_llm),
            )
        })
        .unwrap_or((None, None));
    let target = match (role, name) {
        (Some(role), Some(name)) if !name.is_empty() => format!(" on [{role}] {name}"),
        (Some(role), _) => format!(" on [{role}]"),
        _ => String::new(),
    };
    Ok(ChangeWaitResult {
        summary: format!(
            "Accessibility change: {}{} in '{}' (pid {}). Run a fresh snapshot to inspect the current UI.",
            event.kind.to_snake_case(),
            target,
            super::security::sanitize_for_llm(&event.app_name),
            event.app_pid
        ),
        mechanism: "accessibility_event",
        sampled_difference_percent: None,
    })
}

fn wait_for_visual_change(
    application: Option<&str>,
    window: Option<&str>,
    timeout: Duration,
    native_subscription_error: String,
    is_stopped: &impl Fn() -> bool,
) -> Result<ChangeWaitResult> {
    let started = std::time::Instant::now();
    let deadline = std::time::Instant::now() + timeout.min(Duration::from_secs(30));
    let initial = screenshot(application, window)?;
    let mut previous_signature = initial.visual_signature;
    let mut previous_samples = initial.visual_samples;
    loop {
        if is_stopped() {
            bail!("EmergencyStop: desktop wait was stopped.");
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            bail!(
                "Timeout: no visual change detected; native accessibility subscription was unavailable ({native_subscription_error})."
            );
        }
        std::thread::sleep(remaining.min(Duration::from_millis(150)));
        let current = screenshot(application, window)?;
        if current.visual_signature != previous_signature {
            let difference = sampled_difference_percent(&previous_samples, &current.visual_samples);
            return Ok(ChangeWaitResult {
                summary: format!(
                    "Visual change detected after {} ms; take a fresh accessibility snapshot to inspect the UI.",
                    started.elapsed().as_millis()
                ),
                mechanism: "visual_fallback",
                sampled_difference_percent: difference,
            });
        }
        previous_signature = current.visual_signature;
        previous_samples = current.visual_samples;
    }
}

/// Hash the complete captured RGBA frame. This is an exact pixel-change signal
/// (within the collision limits of 64-bit FNV-1a), unlike the sampled summary.
fn visual_signature(pixels: &[u8], width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 {
        return 0;
    }
    let mut hash = 0xcbf29ce484222325u64;
    for byte in width.to_le_bytes().into_iter().chain(height.to_le_bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for byte in pixels {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Average every pixel into a 32×18 RGB tile grid for a normalized difference
/// score. Averaging the full frame makes small UI changes less likely to fall
/// between sparse sample points.
fn visual_samples(pixels: &[u8], width: u32, height: u32) -> Vec<[u8; 3]> {
    let mut samples = Vec::with_capacity(32 * 18);
    if width == 0 || height == 0 {
        return samples;
    }
    for row in 0..18u32 {
        let y0 = ((u64::from(row) * u64::from(height)) / 18).min(u64::from(height - 1)) as u32;
        let y1 = (((u64::from(row + 1) * u64::from(height)) / 18).max(u64::from(y0 + 1)))
            .min(u64::from(height)) as u32;
        for column in 0..32u32 {
            let x0 = ((u64::from(column) * u64::from(width)) / 32).min(u64::from(width - 1)) as u32;
            let x1 = (((u64::from(column + 1) * u64::from(width)) / 32).max(u64::from(x0 + 1)))
                .min(u64::from(width)) as u32;
            let mut sums = [0u64; 3];
            let mut count = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let offset = ((u64::from(y) * u64::from(width) + u64::from(x)) * 4) as usize;
                    for (channel, sum) in sums.iter_mut().enumerate() {
                        *sum += u64::from(*pixels.get(offset + channel).unwrap_or(&0));
                    }
                    count += 1;
                }
            }
            samples.push(sums.map(|sum| (sum / count.max(1)) as u8));
        }
    }
    samples
}

pub fn sampled_difference_percent(previous: &[[u8; 3]], current: &[[u8; 3]]) -> Option<f64> {
    if previous.is_empty() || previous.len() != current.len() {
        return None;
    }
    let difference: u64 = previous
        .iter()
        .zip(current)
        .flat_map(|(before, after)| before.iter().zip(after))
        .map(|(before, after)| u64::from(before.abs_diff(*after)))
        .sum();
    let maximum = (previous.len() * 3 * u8::MAX as usize) as f64;
    Some(difference as f64 / maximum * 100.0)
}

/// Convert raw RGBA8 pixels to PNG bytes.
fn rgba_to_png(pixels: &[u8], width: u32, height: u32) -> Result<(Vec<u8>, u32, u32)> {
    let img = image::RgbaImage::from_raw(width, height, pixels.to_vec())
        .ok_or_else(|| anyhow::anyhow!("Failed to create RGBA image from screenshot pixels"))?;
    let longest_edge = width.max(height);
    let (img, encoded_width, encoded_height) = if longest_edge > MAX_INLINE_SCREENSHOT_EDGE {
        let scale = f64::from(MAX_INLINE_SCREENSHOT_EDGE) / f64::from(longest_edge);
        let resized_width = (f64::from(width) * scale).round().max(1.0) as u32;
        let resized_height = (f64::from(height) * scale).round().max(1.0) as u32;
        (
            image::imageops::resize(
                &img,
                resized_width,
                resized_height,
                image::imageops::FilterType::Triangle,
            ),
            resized_width,
            resized_height,
        )
    } else {
        (img, width, height)
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| anyhow::anyhow!("PNG encoding failed: {e}"))?;
    Ok((buf.into_inner(), encoded_width, encoded_height))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Resolve an application by name, or the foreground app when no name is
/// given.
///
/// On Windows the accessibility layer exposes one top-level element per
/// process whose *name is the mutable window title* (`list_apps` yields one
/// top-level Window element per PID). An exact `App::by_name("Firefox")`
/// therefore misses the very application the agent just saw in
/// `list_windows` output (`<page> — Mozilla Firefox`). Preferred order:
/// exact platform match (fast path) → case-insensitive → substring, with
/// multi-process ambiguity reported as an error listing the candidates.
fn resolve_application(name: Option<&str>) -> Result<xa11y::App> {
    match name {
        None => xa11y::App::find(Duration::from_secs(1), |data| data.states.focused)
            .map_err(map_xa11y_error),
        Some(app_name) if app_name.trim().is_empty() => bail!(
            "application name is empty; pass a window-title fragment (e.g. 'Firefox') or omit \
             `application` to target the foreground app"
        ),
        Some(app_name) => resolve_application_by_name(app_name),
    }
}

/// Case-insensitive, substring-tolerant application lookup. The ranked
/// matching logic lives in [`match_app_candidates`] so it stays unit-testable
/// without a live accessibility tree.
fn resolve_application_by_name(query: &str) -> Result<xa11y::App> {
    // Fast path: the platform's own exact match.
    if let Ok(app) = xa11y::App::by_name(query, Duration::from_secs(3)) {
        return Ok(app);
    }
    let provider = xa11y::provider().map_err(map_xa11y_error)?;
    let mut apps = xa11y::App::list_with(provider).map_err(map_xa11y_error)?;
    let names: Vec<String> = apps.iter().map(|app| app.name.trim().to_string()).collect();

    let ranked = match_app_candidates(&names, query);
    let Some(first) = ranked.first().copied() else {
        return Err(anyhow::anyhow!(
            "ElementNotFound: no running application matches '{query}' (exact or substring). If the user asked to open or launch this app, use open_application instead of focus; list_windows shows running apps only.{}",
            running_apps_hint(&names)
        ));
    };

    // Windows reports one entry per top-level window, so several candidates
    // can belong to the same process — only genuinely different processes are
    // ambiguous.
    let mut distinct_pids: Vec<Option<u32>> = Vec::new();
    for &idx in &ranked {
        if !distinct_pids.contains(&apps[idx].pid) {
            distinct_pids.push(apps[idx].pid);
        }
    }
    if distinct_pids.len() > 1 {
        let candidates = ranked
            .iter()
            .filter(|&&idx| !names[idx].is_empty())
            .map(|&idx| format!("  - pid={:?} name='{}'", apps[idx].pid, names[idx]))
            .collect::<Vec<_>>()
            .join("\n");
        bail!(
            "ElementNotFound: '{query}' matches {count} applications from different processes; \
             be more specific (full window title or a longer fragment):\n{candidates}",
            count = candidates.lines().count()
        );
    }

    Ok(apps.swap_remove(first))
}

/// Rank app names for a fuzzy query: case-insensitive exact matches win
/// outright (when a process's window title is exactly what was asked for,
/// substring candidates are noise and would only manufacture ambiguity);
/// otherwise substring matches in either direction (`query ⊂ name` covers
/// 'Firefox' → '<page> — Mozilla Firefox'; `name ⊂ query` covers an agent
/// pasting yesterday's full title after the page shortened it). Returns
/// indices into `names`; empty/blank names never match.
fn match_app_candidates(names: &[String], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut exact = Vec::new();
    let mut contains = Vec::new();
    for (idx, name) in names.iter().enumerate() {
        let lower = name.trim().to_lowercase();
        if lower.is_empty() {
            continue;
        }
        if lower == query {
            exact.push(idx);
        } else if lower.contains(&query) || query.contains(&lower) {
            contains.push(idx);
        }
    }
    if !exact.is_empty() {
        return exact;
    }
    contains
}

/// "These are the apps that are running" appendix for not-found errors — turn
/// a dead end into a glanceable correction.
fn running_apps_hint(names: &[String]) -> String {
    let mut listed: Vec<&str> = Vec::new();
    for name in names {
        let trimmed = name.trim();
        if trimmed.is_empty() || listed.iter().any(|seen| seen.eq_ignore_ascii_case(trimmed)) {
            continue;
        }
        listed.push(trimmed);
        if listed.len() >= 8 {
            break;
        }
    }
    if listed.is_empty() {
        return " No applications are visible to the accessibility layer right now; run desktop \
                action='list_windows' to check."
            .to_string();
    }
    format!(
        " Applications currently visible: {}.",
        listed
            .iter()
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Resolve an element by its ephemeral ID.
fn resolve_element(element_id: &str) -> Result<xa11y::Element> {
    let store = ELEMENT_STORE.get_or_init(|| std::sync::Mutex::new(ElementStore::new()));
    let store = store
        .lock()
        .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?;
    store.get_element(element_id).ok_or_else(|| {
        anyhow::anyhow!(
            "ElementNotFound: element_id '{element_id}' is unavailable or stale. Inspect the current UI, then run `/desktop find <control label>` (or `computer find <control label>`) to get a fresh reference before acting."
        )
    })
}

/// Build an xa11y selector string from ElementInfo.
#[cfg(test)]
fn build_selector(info: &ElementInfo) -> String {
    let role_snake = info.role.to_lowercase();
    if let Some(stable_id) = info.stable_id.as_deref() {
        let safe_stable_id = stable_id.replace('"', "\\\"");
        return format!("{role_snake}[stable_id=\"{safe_stable_id}\"]");
    }
    if let Some(ref name) = info.name {
        let safe_name = name.replace('"', "\\\"");
        format!("{role_snake}[name=\"{safe_name}\"]")
    } else {
        role_snake
    }
}

/// Parse an app-level selector — `application[name="X"]` / `window[name="X"]`
/// (optionally with whitespace and single quotes) — into the app name.
///
/// This is the exact shape xa11y's own not-found diagnostics print
/// (`application[name="<name>"]`), so agents copy it back into the tool
/// verbatim. The selector grammar has no escape for quotes inside attribute
/// values (a11y-core rejects such names), so the value is taken literally.
pub(crate) fn parse_application_selector(selector: &str) -> Option<String> {
    let trimmed = selector.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["application[", "window["] {
        if !lower.starts_with(prefix) {
            continue;
        }
        let rest = trimmed[prefix.len()..].trim_start();
        let rest = rest.strip_prefix("name")?.trim_start().strip_prefix('=')?;
        let attr = rest.trim_start();
        let quote = *attr.as_bytes().first()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let value = attr.get(1..)?;
        let end = value.find(quote as char)?;
        let name = value[..end].trim();
        if name.is_empty() {
            return None;
        }
        return Some(name.to_string());
    }
    None
}

/// Locate an element from an xa11y selector and register it so follow-up
/// actions can use the returned `element_id`.
///
/// App-level selectors resolve the application tolerantly (exact →
/// case-insensitive → substring over the running apps) and hand out its
/// top-level element; other selectors resolve inside the focused
/// application. App-level resolution bypasses `App::locator`, which only
/// matches *descendants* of the app node — a locator search for
/// `application[...]` could therefore never return the app itself.
pub fn register_selector(
    selector: &str,
    application: Option<&str>,
    window: Option<&str>,
) -> Result<ElementInfo> {
    let (element, owning_app) = match parse_application_selector(selector) {
        Some(name) => {
            let app = resolve_application(Some(&name))?;
            (app.as_element(), app.name)
        }
        None => {
            let app = resolve_application(application)?;
            let element = if let Some(window_filter) = window {
                let children = app.children().map_err(map_xa11y_error)?;
                let matching_windows: Vec<_> = children
                    .iter()
                    .filter(|child| {
                        is_window_role(child.role)
                            && child.name.as_deref().is_some_and(|title| {
                                title.to_lowercase().contains(&window_filter.to_lowercase())
                            })
                    })
                    .collect();
                let window_element =
                    select_window(&matching_windows, &app.name, Some(window_filter))?;
                xa11y::Locator::new_for_app(
                    window_element.provider().clone(),
                    window_element.data().clone(),
                    selector,
                )
                .element()
                .map_err(map_xa11y_error)?
            } else {
                app.locator(selector).element().map_err(map_xa11y_error)?
            };
            (element, app.name)
        }
    };

    let store = ELEMENT_STORE.get_or_init(|| std::sync::Mutex::new(ElementStore::new()));
    let info = store
        .lock()
        .map_err(|_| anyhow::anyhow!("element store lock poisoned"))?
        .register(&element, Some(owning_app));
    Ok(info)
}

/// Click via an xa11y selector.
///
/// App-level targets (`application[name="..."]`) are activated rather than
/// pressed: Window/Application role elements usually have no `press` action.
/// Other selectors resolve inside the selected application window and are
/// pressed like stored elements.
pub fn click_selector(
    selector: &str,
    application: Option<&str>,
    window: Option<&str>,
) -> Result<String> {
    let info = register_selector(selector, application, window)?;
    let element = resolve_element(&info.element_id)?;

    press_or_activate_element(&element, Some(selector))
}

fn element_name(element: &xa11y::Element) -> String {
    element
        .name
        .clone()
        .unwrap_or_else(|| "(unnamed)".to_string())
}

fn press_or_activate_element(element: &xa11y::Element, selector: Option<&str>) -> Result<String> {
    let target = element_name(element);
    match element.press() {
        Ok(()) => Ok(match selector {
            Some(selector) => format!("Clicked element '{target}' from selector '{selector}'."),
            None => format!("Clicked element '{target}' [{:?}].", element.role),
        }),
        Err(xa11y::Error::ActionNotSupported { .. }) if is_window_action_target(element) => {
            element.activate().map_err(map_xa11y_error)?;
            Ok(match selector {
                Some(selector) => {
                    format!("Activated window '{target}' from selector '{selector}'.")
                }
                None => format!("Activated window '{target}' [{:?}].", element.role),
            })
        }
        Err(error) => Err(map_xa11y_error(error)),
    }
}

/// Map xa11y errors to anyhow errors with useful diagnostics.
fn map_xa11y_error(err: xa11y::Error) -> anyhow::Error {
    match err {
        xa11y::Error::PermissionDenied { instructions } => {
            anyhow::anyhow!("PermissionDenied: {instructions}")
        }
        xa11y::Error::AccessibilityNotEnabled { app, instructions } => {
            anyhow::anyhow!("AccessibilityNotEnabled for '{app}': {instructions}")
        }
        xa11y::Error::SelectorNotMatched {
            selector,
            diagnosis,
        } => {
            let diag = diagnosis
                .map(|d| format!("\nDiagnosis: {d:?}"))
                .unwrap_or_default();
            anyhow::anyhow!(
                "ElementNotFound: selector '{selector}' did not match any element.{diag}"
            )
        }
        xa11y::Error::ElementStale {
            reason, element, ..
        } => {
            anyhow::anyhow!("StaleElement: {reason} ({element:?}). Re-run desktop action='find'.")
        }
        xa11y::Error::Timeout { elapsed, diagnosis } => {
            let diag = diagnosis
                .map(|d| format!("\nDiagnosis: {d:?}"))
                .unwrap_or_default();
            anyhow::anyhow!("Timeout after {:.1}s.{diag}", elapsed.as_secs_f64())
        }
        xa11y::Error::ActionNotSupported { action, role } => {
            anyhow::anyhow!("UnsupportedAction: '{action}' not supported on role '{role:?}'.")
        }
        xa11y::Error::Unsupported { feature } => {
            anyhow::anyhow!("Unsupported: {feature} is not available on this platform.")
        }
        xa11y::Error::Platform { code, message, .. } => {
            anyhow::anyhow!("PlatformError (code {code}): {message}")
        }
        other => anyhow::anyhow!("xa11y error: {other}"),
    }
}

/// Parse a key chord string like "ctrl+c", "alt+tab", "enter" into xa11y Keys.
fn parse_key_chord(chord: &str) -> Result<Vec<xa11y::Key>> {
    let parts: Vec<&str> = chord.split('+').map(|s| s.trim()).collect();
    let mut keys = Vec::with_capacity(parts.len());

    for part in &parts {
        let key = match part.to_lowercase().as_str() {
            "ctrl" | "control" => xa11y::Key::Ctrl,
            "alt" | "option" => xa11y::Key::Alt,
            "shift" => xa11y::Key::Shift,
            "meta" | "cmd" | "command" | "super" | "win" | "logo" => xa11y::Key::Meta,
            "enter" | "return" => xa11y::Key::Enter,
            "tab" => xa11y::Key::Tab,
            "escape" | "esc" => xa11y::Key::Escape,
            "backspace" => xa11y::Key::Backspace,
            "delete" | "del" => xa11y::Key::Delete,
            "insert" => xa11y::Key::Insert,
            "up" => xa11y::Key::ArrowUp,
            "down" => xa11y::Key::ArrowDown,
            "left" => xa11y::Key::ArrowLeft,
            "right" => xa11y::Key::ArrowRight,
            "home" => xa11y::Key::Home,
            "end" => xa11y::Key::End,
            "pageup" | "page_up" => xa11y::Key::PageUp,
            "pagedown" | "page_down" => xa11y::Key::PageDown,
            "space" => xa11y::Key::Space,
            "f1" => xa11y::Key::F(1),
            "f2" => xa11y::Key::F(2),
            "f3" => xa11y::Key::F(3),
            "f4" => xa11y::Key::F(4),
            "f5" => xa11y::Key::F(5),
            "f6" => xa11y::Key::F(6),
            "f7" => xa11y::Key::F(7),
            "f8" => xa11y::Key::F(8),
            "f9" => xa11y::Key::F(9),
            "f10" => xa11y::Key::F(10),
            "f11" => xa11y::Key::F(11),
            "f12" => xa11y::Key::F(12),
            s if s.chars().count() == 1 => {
                let Some(ch) = s.chars().next() else {
                    bail!("Key must not be empty");
                };
                xa11y::Key::Char(ch)
            }
            other => bail!(
                "Unknown key: '{other}'. Valid keys: ctrl, alt, shift, meta, enter, tab, escape, backspace, delete, arrows, f1-f12, or a single character."
            ),
        };
        keys.push(key);
    }

    if keys.is_empty() {
        bail!("Empty key chord");
    }

    Ok(keys)
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    #[ignore = "requires a running Spotify window and changes desktop focus"]
    fn spotify_focus_uses_live_window_for_both_open_paths() {
        super::focus_accessible_application("Spotify").unwrap();
        assert!(super::focus_launched_window("Spotify").unwrap().is_some());
    }

    use super::*;

    #[test]
    fn parse_simple_key() {
        let keys = parse_key_chord("enter").unwrap();
        assert_eq!(keys.len(), 1);
    }

    #[test]
    fn parse_modifier_chord() {
        let keys = parse_key_chord("ctrl+c").unwrap();
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn parse_invalid_key() {
        let result = parse_key_chord("notakey");
        assert!(result.is_err());
    }

    #[test]
    fn build_selector_with_name() {
        let info = ElementInfo {
            element_id: "test".to_string(),
            role: "Button".to_string(),
            name: Some("Save".to_string()),
            value: None,
            description: None,
            bounds: None,
            states: "enabled".to_string(),
            actions: vec![],
            app_name: None,
            stable_id: None,
        };
        let sel = build_selector(&info);
        assert_eq!(sel, "button[name=\"Save\"]");
    }

    #[test]
    fn build_selector_prefers_stable_id_over_duplicate_name() {
        let info = ElementInfo {
            element_id: "test".to_string(),
            role: "Button".to_string(),
            name: Some("Delete".to_string()),
            value: None,
            description: None,
            bounds: None,
            states: "enabled".to_string(),
            actions: vec![],
            app_name: None,
            stable_id: Some("delete-secondary".to_string()),
        };
        assert_eq!(
            build_selector(&info),
            "button[stable_id=\"delete-secondary\"]"
        );
    }

    #[test]
    fn build_selector_without_name() {
        let info = ElementInfo {
            element_id: "test".to_string(),
            role: "TextField".to_string(),
            name: None,
            value: None,
            description: None,
            bounds: None,
            states: "enabled".to_string(),
            actions: vec![],
            app_name: None,
            stable_id: None,
        };
        let sel = build_selector(&info);
        assert_eq!(sel, "textfield");
    }

    #[test]
    fn wait_state_matching_handles_positive_and_inverse_states() {
        let element = ElementInfo {
            element_id: "test".to_string(),
            role: "CheckBox".to_string(),
            name: Some("Consent".to_string()),
            value: None,
            description: None,
            bounds: None,
            states: "visible, disabled, unchecked, collapsed".to_string(),
            actions: vec![],
            app_name: None,
            stable_id: None,
        };
        assert!(element_matches_state(&element, "visible"));
        assert!(element_matches_state(&element, "disabled"));
        assert!(element_matches_state(&element, "unchecked"));
        assert!(element_matches_state(&element, "collapsed"));
        assert!(!element_matches_state(&element, "enabled"));
        assert!(!element_matches_state(&element, "checked"));
    }

    #[test]
    fn is_interactive_detects_buttons() {
        assert!(is_interactive_role(xa11y::Role::Button));
        assert!(is_interactive_role(xa11y::Role::TextField));
        assert!(!is_interactive_role(xa11y::Role::StaticText));
    }

    #[test]
    fn label_matching_is_forgiving_about_case_diacritics_and_filler_words() {
        // Exact, prefix and substring forms still match.
        assert!(label_matches("Save", "save"));
        assert!(label_matches("Save changes", "save"));
        assert!(label_matches("Save", "sa"));
        // Case, diacritics and punctuation fold together.
        assert!(label_matches("Configurações", "configuracoes"));
        assert!(label_matches("Résumé.pdf", "resume pdf"));
        // The model's natural-language phrasing still finds the element.
        assert!(label_matches("Play", "the play button"));
        assert!(label_matches("Save", "click save"));
        assert!(label_matches("Open", "open it"));
        // A different control is still rejected.
        assert!(!label_matches("Save", "delete"));
        assert!(!label_matches("Cancel", "confirm"));
        assert!(!label_matches("Play", "playlist settings"));
        // An empty query matches everything, as before.
        assert!(label_matches("anything", ""));
    }

    #[test]
    fn app_matching_prefers_exact_then_substring() {
        let names = vec![
            "Mozilla Firefox".to_string(),
            "Notes — Slack | Mozilla Firefox".to_string(),
            "Settings".to_string(),
            String::new(),
            "Firefox".to_string(),
        ];

        // A case-insensitive exact match short-circuits: substring candidates
        // are not considered alongside it.
        let ranked = match_app_candidates(&names, "firefox");
        let ranked_names: Vec<&str> = ranked.iter().map(|&i| names[i].as_str()).collect();
        assert_eq!(ranked_names, vec!["Firefox"]);

        // Same, regardless of the query's own casing.
        assert_eq!(match_app_candidates(&names, "FIREFOX"), vec![4]);

        // Substring fallback in both directions when nothing is exact.
        assert_eq!(match_app_candidates(&names, "slack"), vec![1]);

        // Query longer than the current titles (agent pasted a full title
        // from earlier) still matches via the reverse containment: both
        // "Mozilla Firefox" and "Firefox" are fragments of the query.
        assert_eq!(
            match_app_candidates(&names, "Mozilla Firefox Nightly"),
            vec![0, 4]
        );

        // Blank queries and empty app names never participate.
        assert!(match_app_candidates(&names, "   ").is_empty());
        let one_empty = vec![String::new()];
        assert!(match_app_candidates(&one_empty, "x").is_empty());
    }

    #[test]
    fn application_selector_parsing() {
        // The exact shape xa11y prints in its not-found diagnosis.
        assert_eq!(
            parse_application_selector(r#"application[name="Firefox"]"#),
            Some("Firefox".to_string())
        );
        // Whitespace, single quotes, and the window alias are tolerated.
        assert_eq!(
            parse_application_selector(r#" window[ name = 'Notepad' ] "#),
            Some("Notepad".to_string())
        );
        // Non-app selectors are rejected so they resolve inside the focused
        // application instead.
        assert_eq!(parse_application_selector(r#"button[name="Save"]"#), None);
        assert_eq!(parse_application_selector("textfield"), None);
        // Empty and unterminated values are rejected.
        assert_eq!(parse_application_selector(r#"application[name=""]"#), None);
        assert_eq!(parse_application_selector(r#"application[name="X"#), None);
    }

    #[test]
    fn sampled_difference_is_normalized_and_rejects_mismatched_frames() {
        let black = vec![[0, 0, 0]; 2];
        let white = vec![[255, 255, 255]; 2];
        assert_eq!(sampled_difference_percent(&black, &black), Some(0.0));
        assert_eq!(sampled_difference_percent(&black, &white), Some(100.0));
        assert_eq!(sampled_difference_percent(&black, &white[..1]), None);
    }
}
