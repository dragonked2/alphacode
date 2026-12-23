//! Validate required fields before hooks, network permits, or tool side effects.
//! Scalar coercion remains the tool's responsibility: several native tools
//! deliberately accept provider-generated string forms of numbers and booleans.
use serde_json::Value;

/// Longest schema-derived example worth putting in an error. Beyond this the
/// caller is better served by re-reading the schema than by a truncated JSON
/// fragment that no longer parses.
const MAX_EXAMPLE_CHARS: usize = 600;

/// Repair unambiguous provider scalar encodings using the live tool contract.
/// Do not descend into request bodies or coerce unions that also accept strings.
pub(super) fn normalize_scalar_arguments(schema: &Value, input: &mut Value) {
    let (Some(properties), Some(arguments)) =
        (schema["properties"].as_object(), input.as_object_mut())
    else {
        return;
    };
    for (name, property) in properties {
        let Some(value) = arguments.get_mut(name) else {
            continue;
        };
        let Some(text) = value.as_str().map(str::trim) else {
            continue;
        };
        let replacement = match property["type"].as_str() {
            Some("integer") => text
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| text.parse::<u64>().map(Value::from))
                .ok(),
            Some("boolean") => match text {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            _ => None,
        };
        if let Some(replacement) = replacement {
            *value = replacement;
        }
    }
}

/// Recover a provider that serialized a schema-declared array/object as a
/// JSON string. This is unambiguous only when the property does not also allow
/// strings; ordinary string fields and request bodies are left untouched.
/// Returns the number of top-level fields repaired.
pub(super) fn normalize_structured_arguments(schema: &Value, input: &mut Value) -> usize {
    let (Some(properties), Some(arguments)) =
        (schema["properties"].as_object(), input.as_object_mut())
    else {
        return 0;
    };

    let mut repaired = 0;
    for (name, property) in properties {
        let Some(value) = arguments.get_mut(name) else {
            continue;
        };
        let Some(text) = value.as_str() else {
            continue;
        };
        let Some(types) = property["type"].as_array() else {
            if !matches!(property["type"].as_str(), Some("array" | "object")) {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(text)
                && ((property["type"] == "array" && parsed.is_array())
                    || (property["type"] == "object" && parsed.is_object()))
            {
                *value = parsed;
                repaired += 1;
            }
            continue;
        };

        // A union that accepts a string is intentionally not rewritten.
        if types.iter().any(|kind| kind.as_str() == Some("string")) {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        let parsed_type = if parsed.is_array() {
            "array"
        } else if parsed.is_object() {
            "object"
        } else if parsed.is_null() {
            "null"
        } else {
            continue;
        };
        if types.iter().any(|kind| kind.as_str() == Some(parsed_type)) {
            *value = parsed;
            repaired += 1;
        }
    }
    repaired
}

/// Repair an enum-typed string argument whose value is a corrupted form
/// of exactly one declared member: surrounding whitespace or quotes, a
/// case difference, or trailing markup junk. The observed failure was
/// `status">` — a valid `bg` action with a fragment of markup glued to
/// it. It is a perfectly valid JSON string, so every structural repair
/// passed it through and the tool rejected it as an unknown action,
/// three times in a row. Anything that is not an unambiguous corruption
/// of one member is left untouched for `validate_call` to reject with
/// the valid set. Returns the number of fields repaired.
pub(super) fn normalize_enum_arguments(schema: &Value, input: &mut Value) -> usize {
    let (Some(properties), Some(arguments)) =
        (schema["properties"].as_object(), input.as_object_mut())
    else {
        return 0;
    };
    let mut repaired = 0;
    for (name, property) in properties {
        let Some(members) = enum_members(property) else {
            continue;
        };
        let Some(value) = arguments.get_mut(name) else {
            continue;
        };
        let Some(text) = value.as_str() else {
            continue;
        };
        if members.iter().any(|member| member.as_str() == Some(text)) {
            continue;
        }
        if let Some(member) = repair_enum_value(text, members) {
            *value = Value::String(member.to_string());
            repaired += 1;
        }
    }
    repaired
}

fn enum_members(property: &Value) -> Option<&[Value]> {
    let members = property["enum"].as_array()?;
    members.iter().any(Value::is_string).then_some(members)
}

fn repair_enum_value<'a>(text: &str, members: &'a [Value]) -> Option<&'a str> {
    let cleaned = text.trim().trim_matches(|c| c == '"' || c == '\'');
    // Repair case/quote differences or trailing markup only when exactly one
    // member matches. Borrow members and compare without lowercase allocations.
    let junk = |c: char| {
        matches!(
            c,
            '"' | '\'' | '>' | '<' | '/' | ')' | ']' | '}' | ' ' | '\t'
        )
    };
    let mut candidates = members.iter().filter_map(Value::as_str).filter(|member| {
        cleaned
            .get(..member.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(member))
            && cleaned[member.len()..].chars().all(junk)
    });
    let candidate = candidates.next()?;
    candidates.next().is_none().then_some(candidate)
}

/// Reject a string value that is not one of the schema's declared enum
/// members, naming the received value and the valid set. Enum fields are
/// categorical by design (action names, modes), so echoing the value is
/// what makes the error actionable — the tool's own "unknown action"
/// error does the same, one dispatch later and with no chance to repair.
fn validate_enum_value(schema: &Value, input: &Value, path: &str) -> Result<(), String> {
    let Some(members) = schema["enum"].as_array() else {
        return Ok(());
    };
    let Some(text) = input.as_str() else {
        return Ok(());
    };
    if !members.iter().any(Value::is_string)
        || members.iter().any(|member| member.as_str() == Some(text))
    {
        return Ok(());
    }
    // Bound misrouted documents/commands and escape controls in diagnostics.
    let end = text
        .char_indices()
        .nth(120)
        .map_or(text.len(), |(index, _)| index);
    let preview = &text[..end];
    let omitted = if end < text.len() { "…" } else { "" };
    let mut allowed = String::new();
    let mut shown = 0usize;
    let mut total = 0usize;
    for member in members.iter().filter_map(Value::as_str) {
        total += 1;
        let separator = if shown == 0 { "" } else { ", " };
        if allowed.len() + separator.len() + member.len() > MAX_EXAMPLE_CHARS {
            continue;
        }
        allowed.push_str(separator);
        allowed.push_str(member);
        shown += 1;
    }
    if shown < total {
        use std::fmt::Write as _;
        let remaining = total - shown;
        let separator = if shown == 0 { "" } else { ", " };
        let _ = write!(allowed, "{separator}… ({remaining} more)");
    }
    Err(format!(
        "{path}: unknown value {preview:?}{omitted}. Valid values: {}. Send exactly one of them, with no extra characters.",
        allowed
    ))
}

pub(super) fn validate_call(tool: &str, schema: &Value, input: &Value) -> Result<(), String> {
    // These native parsers recover aliases and truncated provider payloads.
    // Their advertised required keys are stricter than their accepted input;
    // keep their existing validation until canonicalization is shared here.
    //
    // The exemption list is the contract for what the tool will actually
    // accept. Adding a tool here means that tool's serde aliases / manual
    // normalization are the reason the preflight must not run — not that the
    // tool is permissive. Removing an exemption requires sharing that tool's
    // canonicalization with the preflight instead.
    if matches!(
        tool,
        "bash"
            | "read"
            | "write"
            | "websearch"
            | "webfetch"
            | "scrapling"
            | "feroxbuster"
            | "assetfinder"
            | "amass"
            | "katana"
            | "dalfox"
            | "nmap"
            | "gobuster"
            | "nikto"
            | "subfinder"
            | "sqlmap"
            | "unfurl"
            | "edit"
            | "browser"
            | "batch"
            | "skill_manage"
            | "alphagrep"
            | "open"
            // swarm canonicalizes action aliases itself (launch->spawn,
            // inbox->read, ...); enum preflight rejected those aliases
            // before the tool could recover them.
            | "swarm"
            // investigation canonicalizes action aliases itself
            // (dispatch->execute, unblock->reopen, validate->verify).
            | "investigation"
    ) {
        // These tools perform their own alias/required-field recovery, but a
        // value whose declared structural type is wrong is still not safely
        // recoverable by the tool parser. Check it without imposing the
        // schema's stricter required-key list.
        return validate_structured_types(schema, input, "$", 0);
    }
    validate_required(schema, input)
}

pub(super) fn validate_required(schema: &Value, input: &Value) -> Result<(), String> {
    check(schema, input, "$", 0)
}

fn check(schema: &Value, input: &Value, path: &str, depth: usize) -> Result<(), String> {
    // External MCP schemas can be arbitrarily deep. Leave unsupported schema
    // constructs and deeper validation to their owning tool.
    if depth >= 64 {
        return Ok(());
    }
    validate_one_structured_type(schema, input, path)?;
    validate_enum_value(schema, input, path)?;
    if let Some(object) = input.as_object() {
        let missing: Vec<_> = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|key| !object.contains_key(*key))
            .collect();
        if !missing.is_empty() {
            // Name the keys that WERE received (never values): the common
            // case is a near-miss field name — `url` sent where `target`
            // is required — and the received list is what lets the caller
            // see the mismatch in one glance instead of re-reading the
            // schema.
            let received: Vec<&str> = object.keys().map(String::as_str).collect();
            let received_note = if received.is_empty() {
                "No arguments were received.".to_string()
            } else {
                format!("Received arguments: {}.", received.join(", "))
            };
            // A schema-derived skeleton of the smallest valid call. It is
            // built only from `required`/`properties`/`enum`/`type`, so it
            // can never echo argument values — the caller sees the shape it
            // must produce without the model having to re-read the schema.
            // Omitted when it would be too long to be a useful hint.
            let shape_note = minimal_shape(schema, 0)
                .and_then(|shape| serde_json::to_string(&shape).ok())
                .filter(|text| text.len() <= MAX_EXAMPLE_CHARS)
                .map(|text| format!(" Minimal shape at {path}: {text}."))
                .unwrap_or_default();
            return Err(format!(
                "Missing required arguments at {path}: {}. {received_note}{shape_note} Correct the arguments before retrying.",
                missing.join(", ")
            ));
        }
        if let Some(properties) = schema["properties"].as_object() {
            for (key, child_schema) in properties {
                if let Some(value) = object.get(key) {
                    check(child_schema, value, &format!("{path}.{key}"), depth + 1)?;
                }
            }
        }
    }
    if let Some(items) = input.as_array()
        && schema["items"].is_object()
    {
        for (index, item) in items.iter().enumerate() {
            check(
                &schema["items"],
                item,
                &format!("{path}[{index}]"),
                depth + 1,
            )?;
        }
    }
    if let Some(branches) = schema["allOf"].as_array() {
        for branch in branches {
            check(branch, input, path, depth + 1)?;
        }
    }
    Ok(())
}

/// Build the smallest valid-looking JSON value for a schema, for error hints.
///
/// This is deliberately shallow: required object members are filled, arrays are
/// empty, strings are placeholders, and enum/const/default/example values win
/// when the schema supplies one. It never reads caller input, so an error cannot
/// leak a token or password through the hint. `None` means the schema is not one
/// we can describe (for example a `$ref` we do not resolve).
fn minimal_shape(schema: &Value, depth: usize) -> Option<Value> {
    if depth > 3 {
        return None;
    }
    if let Some(example) = schema.get("example") {
        return Some(example.clone());
    }
    if let Some(constant) = schema.get("const") {
        return Some(constant.clone());
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return Some(
            values
                .first()
                .cloned()
                .unwrap_or_else(|| Value::String("<value>".into())),
        );
    }
    if let Some(default) = schema.get("default") {
        return Some(default.clone());
    }
    for branch_key in ["oneOf", "anyOf", "allOf"] {
        if let Some(branch) = schema
            .get(branch_key)
            .and_then(Value::as_array)
            .and_then(|branches| branches.first())
        {
            return minimal_shape(branch, depth);
        }
    }

    let type_name = match schema.get("type") {
        Some(Value::String(name)) => name.as_str(),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|name| *name != "null")?,
        _ if schema.get("properties").is_some() => "object",
        _ => return None,
    };

    match type_name {
        "object" => {
            let properties = schema.get("properties")?;
            let mut object = serde_json::Map::new();
            for key in schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                // A required key the schema does not describe is still a
                // required key: name it with a placeholder rather than failing
                // the whole hint.
                let value = properties
                    .get(key)
                    .and_then(|child| minimal_shape(child, depth + 1))
                    .unwrap_or_else(|| Value::String("<value>".into()));
                object.insert(key.to_string(), value);
            }
            Some(Value::Object(object))
        }
        "array" => Some(Value::Array(Vec::new())),
        "string" => Some(Value::String("<string>".into())),
        "integer" => Some(Value::from(0)),
        "number" => Some(Value::from(0.0)),
        "boolean" => Some(Value::from(false)),
        "null" => Some(Value::Null),
        _ => None,
    }
}

fn validate_structured_types(
    schema: &Value,
    input: &Value,
    path: &str,
    depth: usize,
) -> Result<(), String> {
    if depth >= 64 {
        return Ok(());
    }
    validate_one_structured_type(schema, input, path)?;
    if let (Some(object), Some(properties)) = (input.as_object(), schema["properties"].as_object())
    {
        for (key, child_schema) in properties {
            if let Some(value) = object.get(key) {
                validate_structured_types(
                    child_schema,
                    value,
                    &format!("{path}.{key}"),
                    depth + 1,
                )?;
            }
        }
    }
    if let Some(items) = input.as_array() {
        let item_schema = &schema["items"];
        if item_schema.is_object() {
            for (index, item) in items.iter().enumerate() {
                validate_structured_types(
                    item_schema,
                    item,
                    &format!("{path}[{index}]"),
                    depth + 1,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_one_structured_type(schema: &Value, input: &Value, path: &str) -> Result<(), String> {
    let allowed: Vec<&str> = match &schema["type"] {
        Value::String(kind) => vec![kind.as_str()],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => return Ok(()),
    };
    if !allowed
        .iter()
        .any(|kind| matches!(*kind, "array" | "object"))
    {
        return Ok(());
    }
    // `Option<T>` inputs are often represented by schemas that omit `null`.
    // Preserve serde's established acceptance of null for absent optional
    // fields instead of making the preflight stricter than the tool parser.
    if input.is_null() {
        return Ok(());
    }
    let actual_matches = allowed.iter().any(|kind| match *kind {
        "array" => input.is_array(),
        "object" => input.is_object(),
        "string" => input.is_string(),
        "boolean" => input.is_boolean(),
        "integer" => input.as_i64().is_some() || input.as_u64().is_some(),
        "number" => input.is_number(),
        "null" => input.is_null(),
        _ => false,
    });
    if !actual_matches {
        let expected = allowed
            .iter()
            .map(|kind| match *kind {
                "array" => "JSON array",
                "object" => "JSON object",
                other => other,
            })
            .collect::<Vec<_>>()
            .join(" or ");
        return Err(format!(
            "{path}: expected {expected}, received {}; pass structured data as an unquoted JSON array/object, not a quoted JSON string",
            crate::alphacode_app_core::tool::json_type_name(input)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scalar_repair_is_lossless_and_limited_to_declared_top_level_fields() {
        let schema = json!({"properties": {
            "limit":{"type":"integer"},"enabled":{"type":"boolean"},
            "query":{"type":"string"},"union":{"type":["integer","string"]},
            "input":{"type":"object","properties":{"limit":{"type":"integer"}}}
        }});
        let mut input = json!({"limit":" 50 ","enabled":"false","query":"50",
            "union":"50","input":{"limit":"50"},"unknown":"50"});
        normalize_scalar_arguments(&schema, &mut input);
        assert_eq!(
            input,
            json!({"limit":50,"enabled":false,"query":"50",
            "union":"50","input":{"limit":"50"},"unknown":"50"})
        );
        for invalid in ["1.5", "1e2", "18446744073709551616", "NaN"] {
            let mut input = json!({"limit":invalid});
            normalize_scalar_arguments(&schema, &mut input);
            assert_eq!(input["limit"], invalid);
        }
    }

    #[test]
    fn repairs_a_stringified_browser_form_fields_array_from_its_schema() {
        let schema = json!({
            "required": ["action"],
            "properties": {
                "action": {"type": "string"},
                "fields": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["selector", "value"],
                        "properties": {
                            "selector": {"type": "string"},
                            "value": {"type": "string"}
                        }
                    }
                }
            }
        });
        let mut input = json!({
            "action": "fill_form",
            "fields": "[{\"selector\":\"input[name=\\\"display_name\\\"]\",\"value\":\"Casey Example\"}]"
        });

        assert_eq!(normalize_structured_arguments(&schema, &mut input), 1);
        assert!(input["fields"].is_array());
        assert_eq!(input["fields"][0]["value"], "Casey Example");
        assert!(validate_call("browser", &schema, &input).is_ok());
    }

    #[test]
    fn rejects_an_unparseable_structured_string_with_the_argument_path() {
        let schema = json!({
            "required": ["action"],
            "properties": {
                "action": {"type": "string"},
                "fields": {"type": "array"}
            }
        });
        let mut input = json!({"action": "fill_form", "fields": "not-json"});
        assert_eq!(normalize_structured_arguments(&schema, &mut input), 0);
        let error = validate_call("browser", &schema, &input).unwrap_err();
        assert!(error.contains("$.fields"), "{error}");
        assert!(error.contains("JSON array"), "{error}");
        assert!(error.contains("received a string"), "{error}");
        assert!(
            !error.contains("not-json"),
            "do not echo user data: {error}"
        );
    }

    #[test]
    fn does_not_parse_a_union_that_legitimately_accepts_strings() {
        let schema = json!({"properties": {
            "payload": {"type": ["string", "array"], "items": {"type": "string"}}
        }});
        let mut input = json!({"payload": "[\"literal string\"]"});
        assert_eq!(normalize_structured_arguments(&schema, &mut input), 0);
        assert_eq!(input["payload"], "[\"literal string\"]");
        assert!(validate_structured_types(&schema, &input, "$", 0).is_ok());
    }

    #[test]
    fn optional_structured_fields_still_accept_null() {
        let schema = json!({"properties": {"fields": {"type": "array"}}});
        assert!(validate_call("browser", &schema, &json!({"fields": null})).is_ok());
    }

    #[test]
    fn repairs_a_markup_corrupted_enum_value() {
        // The observed failure: `bg` called with action `status">` three
        // times in a row — a valid member with markup glued to it.
        let schema = json!({"properties": {
            "action": {"type": "string", "enum": ["list", "status", "output", "wait"]}
        }});
        let mut input = json!({"action": "status\">"});
        assert_eq!(normalize_enum_arguments(&schema, &mut input), 1);
        assert_eq!(input["action"], "status");
        assert!(validate_required(&schema, &input).is_ok());
    }

    #[test]
    fn repairs_case_and_quote_corruption_but_not_real_values() {
        let schema = json!({"properties": {
            "action": {"type": "string", "enum": ["list", "status", "wait"]}
        }});
        for (given, expected) in [
            ("STATUS", "status"),
            ("'wait'", "wait"),
            (" status ", "status"),
        ] {
            let mut input = json!({"action": given});
            assert_eq!(normalize_enum_arguments(&schema, &mut input), 1, "{given}");
            assert_eq!(input["action"], expected);
        }
        // A value that is not a corruption of any member is left for
        // validation, and an ambiguous prefix is never guessed.
        let mut input = json!({"action": "stat"});
        assert_eq!(normalize_enum_arguments(&schema, &mut input), 0);
        assert_eq!(input["action"], "stat");
    }

    #[test]
    fn rejects_an_unknown_enum_value_with_the_valid_set() {
        let schema = json!({"properties": {
            "action": {"type": "string", "enum": ["list", "status", "wait"]}
        }});
        let error = validate_required(&schema, &json!({"action": "explode"})).unwrap_err();
        assert!(error.contains("$.action"), "{error}");
        assert!(error.contains("explode"), "{error}");
        assert!(error.contains("list, status, wait"), "{error}");
        assert!(validate_required(&schema, &json!({"action": "wait"})).is_ok());
    }

    #[test]
    fn ambiguous_enum_repairs_are_not_guessed() {
        let schema = json!({"properties": {
            "action": {"type": "string", "enum": ["list", "LIST"]}
        }});
        let mut input = json!({"action": "List"});
        assert_eq!(normalize_enum_arguments(&schema, &mut input), 0);
        assert!(validate_required(&schema, &input).is_err());
        for exact in ["list", "LIST"] {
            let mut input = json!({"action": exact});
            assert_eq!(normalize_enum_arguments(&schema, &mut input), 0);
            assert!(validate_required(&schema, &input).is_ok());
        }
    }

    #[test]
    fn enum_error_previews_are_bounded_and_escape_controls() {
        let schema = json!({"properties": {
            "action": {"type": "string", "enum": ["list", "wait"]}
        }});
        let error = validate_required(
            &schema,
            &json!({
                "action": format!("\n\u{1b}[31m{}", "🦀".repeat(100_000))
            }),
        )
        .unwrap_err();
        assert!(error.len() < 1000);
        assert!(!error.contains('\n'));
        assert!(!error.contains('\u{1b}'));
        assert!(error.contains('…'));
        assert!(error.contains("list, wait"));
    }

    #[test]
    fn reports_all_missing_fields_without_echoing_values() {
        let schema = json!({"required": ["url", "action"]});
        let error = validate_required(&schema, &json!({"token": "secret"})).unwrap_err();
        assert!(error.contains("url, action"));
        assert!(!error.contains("secret"));
    }

    #[test]
    fn missing_required_error_includes_a_schema_derived_minimal_shape() {
        let schema = json!({
            "type": "object",
            "required": ["target", "action", "request"],
            "properties": {
                "target": {"type": "string"},
                "action": {"type": "string", "enum": ["start", "status"]},
                "request": {
                    "type": "object",
                    "required": ["method", "workflow_state"],
                    "properties": {
                        "method": {"type": "string"},
                        "workflow_state": {"type": "string"},
                        "optional": {"type": "string"}
                    }
                }
            }
        });
        let error = validate_required(&schema, &json!({"secret_hint": "do not echo"})).unwrap_err();
        assert!(error.contains("Minimal shape at $"), "{error}");
        assert!(error.contains("\"target\":\"<string>\""), "{error}");
        assert!(error.contains("\"action\":\"start\""), "{error}");
        assert!(error.contains("\"workflow_state\":\"<string>\""), "{error}");
        assert!(!error.contains("optional"), "{error}");
        assert!(!error.contains("do not echo"), "{error}");
    }

    #[test]
    fn validates_nested_batch_arguments() {
        let schema = json!({"properties": {"calls": {"items": {
            "allOf": [{"required": ["name"]}, {"required": ["input"]}]
        }}}});
        let error = validate_required(&schema, &json!({"calls": [{"name": "read"}]})).unwrap_err();
        assert!(error.contains("$.calls[0]: input"));
    }

    #[test]
    fn preserves_optional_fields_and_native_coercion() {
        let schema = json!({"required": ["count"], "properties": {
            "count": {"type": "integer"}, "optional": {"required": ["value"]}
        }});
        assert!(validate_required(&schema, &json!({"count": "2"})).is_ok());
        assert!(validate_required(&schema, &json!({"count": 2, "optional": {}})).is_err());
    }

    #[test]
    fn native_alias_recovery_remains_available_without_exempting_external_tools() {
        let schema = json!({"required": ["url"]});
        let input = json!({"target": "https://example.com"});
        assert!(validate_call("webfetch", &schema, &input).is_ok());
        assert!(validate_call("mcp_webfetch", &schema, &input).is_err());
    }

    /// `edit` recovers a half-dozen serde aliases (`path`, `file`, `old`,
    /// `new`, …) that the advertised schema rejects. The preflight must not
    /// block a call the tool itself accepts, or the model burns its retry
    /// budget on calls that would have succeeded.
    #[test]
    fn edit_alias_recovery_is_not_blocked_by_preflight() {
        let schema = json!({
            "required": ["file_path", "old_string", "new_string"],
            "properties": {
                "file_path": {"type": "string"},
                "old_string": {"type": "string"},
                "new_string": {"type": "string"}
            }
        });
        let input = json!({"file": "a.rs", "old": "x", "new": "y"});
        assert!(
            validate_call("edit", &schema, &input).is_ok(),
            "edit must accept the `file`/`old`/`new` aliases it advertises recovery for"
        );
    }

    /// `browser` accepts `tabId`/`windowId`/`containerId` aliases for the
    /// `tab_id`/`window_id`/`container_id` fields it advertises.
    #[test]
    fn browser_id_alias_recovery_is_not_blocked_by_preflight() {
        let schema = json!({
            "required": ["action"],
            "properties": {
                "action": {"type": "string"},
                "tab_id": {"type": "string"},
                "window_id": {"type": "string"},
                "container_id": {"type": "string"}
            }
        });
        let input =
            json!({"action": "navigate", "tabId": "1", "windowId": "2", "containerId": "c"});
        assert!(
            validate_call("browser", &schema, &input).is_ok(),
            "browser must accept camelCase id aliases it advertises recovery for"
        );
    }

    /// `batch` accepts `name`/`arguments`/`args`/`input` aliases for the
    /// `tool`/`parameters` fields it advertises.
    #[test]
    fn batch_alias_recovery_is_not_blocked_by_preflight() {
        let schema = json!({
            "required": ["tool_calls"],
            "properties": {
                "tool_calls": {
                    "type": "array",
                    "items": {
                        "required": ["tool", "parameters"],
                        "properties": {
                            "tool": {"type": "string"},
                            "parameters": {"type": "object"}
                        }
                    }
                }
            }
        });
        let input = json!({"tool_calls": [{"name": "read", "arguments": {"path": "a.rs"}}]});
        assert!(
            validate_call("batch", &schema, &input).is_ok(),
            "batch must accept the `name`/`arguments` aliases it advertises recovery for"
        );
    }

    /// `skill_manage` accepts `skill` as an alias for `name`.
    #[test]
    fn skill_alias_recovery_is_not_blocked_by_preflight() {
        let schema = json!({
            "properties": {
                "action": {"type": "string"},
                "name": {"type": "string"}
            }
        });
        let input = json!({"action": "load", "skill": "bugbounty"});
        assert!(
            validate_call("skill_manage", &schema, &input).is_ok(),
            "skill_manage must accept the `skill` alias it advertises recovery for"
        );
    }

    /// `open` accepts `url`/`path` as aliases for `target`: in a hunt the
    /// model reaches for the URL it wants to open and names the field
    /// `url`, and the desktop opener's own parser is the layer that
    /// recovers it.
    #[test]
    fn open_alias_recovery_is_not_blocked_by_preflight() {
        let schema = json!({
            "required": ["target"],
            "properties": {
                "target": {"type": "string"},
                "action": {"type": "string"}
            }
        });
        assert!(validate_call("open", &schema, &json!({"url": "https://example.com"})).is_ok());
        assert!(validate_call("open", &schema, &json!({"path": "/tmp/x"})).is_ok());
        // A non-exempt tool with the same schema keeps the strict check.
        assert!(
            validate_call(
                "other_tool",
                &schema,
                &json!({"url": "https://example.com"})
            )
            .is_err()
        );
    }

    #[test]
    fn missing_required_error_names_received_keys_not_values() {
        let schema = json!({"required": ["target"]});
        let error =
            validate_required(&schema, &json!({"url": "https://secret.example"})).unwrap_err();
        assert!(
            error.contains("Missing required arguments at $: target"),
            "{error}"
        );
        assert!(error.contains("Received arguments: url"), "{error}");
        assert!(
            !error.contains("secret.example"),
            "values stay private: {error}"
        );
        let error = validate_required(&schema, &json!({})).unwrap_err();
        assert!(error.contains("No arguments were received."), "{error}");
    }

    /// `alphagrep` accepts `pattern`/`file_path`/`include` aliases for the
    /// `query`/`file`/`glob` fields it advertises.
    #[test]
    fn alphagrep_alias_recovery_is_not_blocked_by_preflight() {
        let schema = json!({
            "properties": {
                "query": {"type": "string"},
                "file": {"type": "string"},
                "glob": {"type": "string"}
            }
        });
        let input = json!({"pattern": "foo", "file_path": "a.rs", "include": "*.rs"});
        assert!(
            validate_call("alphagrep", &schema, &input).is_ok(),
            "alphagrep must accept the `pattern`/`file_path`/`include` aliases it advertises recovery for"
        );
    }
}
