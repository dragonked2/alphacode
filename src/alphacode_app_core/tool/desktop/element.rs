//! Ephemeral element ID system.
//!
//! Elements discovered by desktop actions receive a short, opaque ID that the
//! agent can pass to subsequent actions. IDs retain the exact provider-backed
//! element in a bounded, thread-safe store; stale native references fail at
//! action time instead of being redirected to another same-named control.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Maximum number of element entries to keep before evicting oldest.
pub(crate) const MAX_ELEMENTS: usize = 500;
const MAX_ELEMENT_NAME_CHARS: usize = 512;
const MAX_ELEMENT_VALUE_CHARS: usize = 2_048;
const MAX_ELEMENT_DESCRIPTION_CHARS: usize = 1_024;
const MAX_ELEMENT_ACTIONS: usize = 32;
const MAX_ELEMENT_ACTION_CHARS: usize = 128;

/// Global element store — lazily initialized, shared across tool invocations.
pub(crate) static ELEMENT_STORE: OnceLock<Mutex<ElementStore>> = OnceLock::new();

/// Process-wide element ID sequence. Keeping this outside the store prevents
/// IDs from being reused when an element store is cleared.
static ELEMENT_ID_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Compact representation of an element for LLM consumption and action
/// targeting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementInfo {
    pub element_id: String,
    pub role: String,
    pub name: Option<String>,
    pub value: Option<String>,
    pub description: Option<String>,
    pub bounds: Option<String>,
    pub states: String,
    pub actions: Vec<String>,
    pub app_name: Option<String>,
    /// Platform identity retained internally and never sent to the model.
    #[serde(default, skip_serializing)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub stable_id: Option<String>,
}

/// Thread-safe store for ephemeral element references.
#[derive(Debug)]
pub(crate) struct ElementStore {
    entries: HashMap<String, StoredElement>,
    /// Insertion order of element IDs, used to evict the *oldest* entry.
    order: std::collections::VecDeque<String>,
    counter: u64,
}

#[derive(Debug)]
struct StoredElement {
    info: ElementInfo,
    element: xa11y::Element,
}

impl ElementStore {
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
            counter: 0,
        }
    }

    /// Register an xa11y element and return its ElementInfo.
    ///
    /// `app_name` records which application (window title) the element came
    /// from for scoped follow-up observations. The exact provider-backed
    /// element is retained separately for subsequent actions.
    pub fn register(&mut self, element: &xa11y::Element, app_name: Option<String>) -> ElementInfo {
        self.counter = self.counter.saturating_add(1);
        let id = format!(
            "desk_{:016x}",
            ELEMENT_ID_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let data = element.data();

        let bounds_str = data
            .bounds
            .map(|b| format!("({},{}) {}x{}", b.x, b.y, b.width, b.height));

        let states = format_states(&data.states);
        let actions = data
            .actions
            .iter()
            .take(MAX_ELEMENT_ACTIONS)
            .map(|action| bounded_metadata(action, MAX_ELEMENT_ACTION_CHARS))
            .collect();
        let sensitive_value = is_sensitive_text_control(
            data.role,
            data.states.password,
            data.name.as_deref(),
            data.description.as_deref(),
            &data.raw,
        );

        let info = ElementInfo {
            element_id: id.clone(),
            role: format!("{:?}", data.role),
            name: data
                .name
                .as_deref()
                .map(|value| bounded_metadata(value, MAX_ELEMENT_NAME_CHARS)),
            value: if sensitive_value {
                data.value
                    .as_ref()
                    .map(|_| "[REDACTED: sensitive field]".to_string())
            } else {
                data.value
                    .as_deref()
                    .map(|value| bounded_metadata(value, MAX_ELEMENT_VALUE_CHARS))
            },
            description: data
                .description
                .as_deref()
                .map(|value| bounded_metadata(value, MAX_ELEMENT_DESCRIPTION_CHARS)),
            bounds: bounds_str,
            states,
            actions,
            app_name,
            stable_id: data.stable_id.clone(),
        };

        // Evict oldest if at capacity. `order` records insertion order, so
        // popping from the front evicts the genuinely oldest entry (a
        // HashMap's iteration order used to evict an arbitrary one).
        while self.entries.len() >= MAX_ELEMENTS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(id.clone());

        // Retain the exact native node for safe actions without retaining its
        // current text value or arbitrary raw platform properties. Provider
        // actions operate on the handle; Windows revalidation also needs the
        // captured control type to detect recycled handles.
        let mut action_data = element.data().clone();
        action_data.value = None;
        action_data
            .raw
            .retain(|key, _| key.eq_ignore_ascii_case("control_type_id"));
        let action_element = xa11y::Element::new(action_data, element.provider().clone());

        self.entries.insert(
            id,
            StoredElement {
                info: info.clone(),
                element: action_element,
            },
        );

        info
    }

    /// Get a stored element info by ID.
    pub fn get(&self, element_id: &str) -> Option<&ElementInfo> {
        self.entries.get(element_id).map(|e| &e.info)
    }

    /// Clone the exact provider-backed element discovered for this ID.
    pub fn get_element(&self, element_id: &str) -> Option<xa11y::Element> {
        self.entries
            .get(element_id)
            .map(|stored| stored.element.clone())
    }

    /// Clear all stored elements (e.g. on session reset).
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.counter = 0;
    }
}

fn bounded_metadata(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars();
    let mut bounded = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        bounded.push('…');
    }
    bounded
}

pub(super) fn is_sensitive_text_control(
    role: xa11y::Role,
    platform_password: bool,
    name: Option<&str>,
    description: Option<&str>,
    raw: &HashMap<String, serde_json::Value>,
) -> bool {
    if platform_password {
        return true;
    }
    if role != xa11y::Role::TextField && role != xa11y::Role::TextArea {
        return false;
    }

    let platform_secure = raw.iter().any(|(key, value)| {
        let key = key.to_ascii_lowercase();
        let value = value.as_str().unwrap_or_default().to_ascii_lowercase();
        (key.contains("password") && value == "true")
            || (key == "ax_subrole" && value.contains("secure"))
            || (key == "ax_role" && value.contains("secure"))
            || (key == "atspi_role" && value.contains("password"))
    });
    if platform_secure {
        return true;
    }

    [name, description].into_iter().flatten().any(|text| {
        let normalized = text.to_ascii_lowercase();
        [
            "password",
            "passcode",
            "passphrase",
            "secret",
            "credential",
            "api key",
            "one-time code",
            "otp",
        ]
        .iter()
        .any(|hint| normalized.contains(hint))
            || normalized
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|word| word == "pin")
    })
}

/// Format StateSet into a compact string for LLM consumption.
fn format_states(states: &xa11y::StateSet) -> String {
    let mut parts = Vec::new();
    if states.enabled {
        parts.push("enabled");
    }
    if states.visible {
        parts.push("visible");
    }
    if states.focused {
        parts.push("focused");
    }
    if states.editable {
        parts.push("editable");
    }
    if states.focusable {
        parts.push("focusable");
    }
    if states.modal {
        parts.push("modal");
    }
    if states.required {
        parts.push("required");
    }
    if states.busy {
        parts.push("busy");
    }
    if states.selected {
        parts.push("selected");
    }
    if let Some(checked) = &states.checked {
        match checked {
            xa11y::Toggled::On => parts.push("checked"),
            xa11y::Toggled::Off => parts.push("unchecked"),
            xa11y::Toggled::Mixed => parts.push("mixed"),
        }
    }
    if let Some(expanded) = &states.expanded {
        if *expanded {
            parts.push("expanded");
        } else {
            parts.push("collapsed");
        }
    }
    if parts.is_empty() {
        "normal".to_string()
    } else {
        parts.join(", ")
    }
}

impl Default for ElementStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_states_default() {
        let states = xa11y::StateSet::default();
        let formatted = format_states(&states);
        assert!(formatted.contains("enabled"));
        assert!(formatted.contains("visible"));
    }

    #[test]
    fn format_states_focused() {
        let mut states = xa11y::StateSet::default();
        states.focused = true;
        let formatted = format_states(&states);
        assert!(formatted.contains("focused"));
    }

    #[test]
    fn format_states_checked() {
        let mut states = xa11y::StateSet::default();
        states.checked = Some(xa11y::Toggled::On);
        let formatted = format_states(&states);
        assert!(formatted.contains("checked"));
    }

    #[test]
    fn element_store_counter_increments() {
        let mut store = ElementStore::new();
        assert_eq!(store.counter, 0);
        store.counter = 10;
        assert_eq!(store.counter, 10);
    }

    #[test]
    fn secure_text_roles_are_sensitive_without_a_label() {
        let raw = HashMap::from([(
            "ax_role".to_string(),
            serde_json::Value::String("AXSecureTextField".to_string()),
        )]);
        assert!(is_sensitive_text_control(
            xa11y::Role::TextField,
            false,
            None,
            None,
            &raw
        ));
    }

    #[test]
    fn credential_labels_are_sensitive_but_pin_substrings_are_not() {
        let raw = HashMap::new();
        assert!(is_sensitive_text_control(
            xa11y::Role::TextField,
            false,
            Some("API key"),
            None,
            &raw
        ));
        assert!(!is_sensitive_text_control(
            xa11y::Role::TextField,
            false,
            Some("Shipping"),
            None,
            &raw
        ));
        assert!(!is_sensitive_text_control(
            xa11y::Role::Button,
            false,
            Some("Password"),
            None,
            &raw
        ));
    }

    #[test]
    fn native_password_flag_redacts_unnamed_fields() {
        assert!(is_sensitive_text_control(
            xa11y::Role::TextField,
            true,
            None,
            None,
            &HashMap::new()
        ));
    }
}
