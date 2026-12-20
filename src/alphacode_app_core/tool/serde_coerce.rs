//! Lenient serde deserializers for tool-input fields.
//!
//! Some providers (notably Claude's tool calling) emit numeric and boolean
//! tool arguments as JSON *strings* — e.g. `{"compactions": "0"}` instead of
//! `{"compactions": 0}` — even when the tool's JSON schema declares the field
//! as `integer`/`boolean`. `serde_json` is strict by default and rejects these
//! with errors like `invalid type: string "0", expected u32`, which causes the
//! whole tool call to fail (see issue #106 for `end_ambient_cycle`).
//!
//! These helpers accept either the native JSON type or a string representation
//! and coerce to the target type, so tool inputs survive that provider quirk.
//! Apply them per-field with `#[serde(deserialize_with = ...)]` on fields whose
//! schema declares a numeric or boolean type.

use serde::{Deserialize, Deserializer, de};
use std::fmt;

/// Deserialize from a JSON value by reference. `serde_json::from_value` takes
/// ownership, so callers that need the input for a fallback path would
/// otherwise deep-clone the complete value first.
pub(crate) fn from_value_ref<T>(value: &serde_json::Value) -> Result<T, serde_json::Error>
where
    T: serde::de::DeserializeOwned,
{
    T::deserialize(value)
}

/// Largest integer that an IEEE-754 `f64` can represent without rounding.
/// Larger values must arrive as integer JSON numbers or decimal strings.
const MAX_EXACT_F64_INTEGER: f64 = 9_007_199_254_740_991.0;

fn max_exact_usize_f64() -> f64 {
    MAX_EXACT_F64_INTEGER.min(usize::MAX as f64)
}

struct U32OrString;

impl<'de> de::Visitor<'de> for U32OrString {
    type Value = u32;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a u32 or a string representing a u32")
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<u32, E> {
        u32::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for u32")))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<u32, E> {
        u32::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for u32")))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<u32, E> {
        if v.fract() == 0.0 && v >= 0.0 && v <= f64::from(u32::MAX) {
            Ok(v as u32)
        } else {
            Err(E::custom(format!("number {v} is not a valid u32")))
        }
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<u32, E> {
        let trimmed = v.trim();
        trimmed
            .parse::<u32>()
            .map_err(|_| E::custom(format!("string {trimmed:?} is not a valid u32")))
    }
}

/// Deserialize a `u32` from either a JSON number or a numeric string.
pub fn u32_from_string_or_number<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(U32OrString)
}

/// Deserialize an `Option<u32>` from either a JSON number, a numeric string,
/// or null/missing. Empty strings deserialize to `None`.
pub fn opt_u32_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    // Accept null, missing, number, or string.
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => s
            .trim()
            .parse::<u32>()
            .map(Some)
            .map_err(|_| de::Error::custom(format!("string {:?} is not a valid u32", s.trim()))),
        Some(serde_json::Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                u32::try_from(u)
                    .map(Some)
                    .map_err(|_| de::Error::custom(format!("number {u} out of range for u32")))
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f >= 0.0 && f <= f64::from(u32::MAX) {
                    Ok(Some(f as u32))
                } else {
                    Err(de::Error::custom(format!("number {f} is not a valid u32")))
                }
            } else {
                Err(de::Error::custom("number is not a valid u32"))
            }
        }
        Some(other) => Err(de::Error::custom(format!(
            "expected u32 or numeric string, got {other}"
        ))),
    }
}

fn parse_usize_lenient(s: &str) -> Result<usize, String> {
    let trimmed = s.trim();
    // Plain integer first.
    if let Ok(v) = trimmed.parse::<usize>() {
        return Ok(v);
    }
    // Float like 100.0 (models sometimes emit floats for ints).
    if let Ok(f) = trimmed.parse::<f64>()
        && f.fract() == 0.0
        && f >= 0.0
        && f <= max_exact_usize_f64()
    {
        return Ok(f as usize);
    }
    Err(format!("string {trimmed:?} is not a valid usize"))
}

/// Deserialize an `Option<usize>` from a JSON number, numeric string, float,
/// or null/missing. Empty strings become `None`. This fixes
/// `invalid type: string "100", expected usize` when models send
/// `{"offset": "100"}` for the read tool.
pub fn opt_usize_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<usize>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => {
            parse_usize_lenient(&s).map(Some).map_err(de::Error::custom)
        }
        Some(serde_json::Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                usize::try_from(u)
                    .map(Some)
                    .map_err(|_| de::Error::custom(format!("number {u} out of range for usize")))
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f >= 0.0 && f <= max_exact_usize_f64() {
                    Ok(Some(f as usize))
                } else {
                    Err(de::Error::custom(format!(
                        "number {f} is not a valid usize"
                    )))
                }
            } else {
                Err(de::Error::custom("number is not a valid usize"))
            }
        }
        Some(other) => Err(de::Error::custom(format!(
            "expected usize or numeric string, got {other}"
        ))),
    }
}

fn parse_u64_lenient(s: &str) -> Result<u64, String> {
    let trimmed = s.trim();
    if let Ok(v) = trimmed.parse::<u64>() {
        return Ok(v);
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && f.fract() == 0.0
        && (0.0..=MAX_EXACT_F64_INTEGER).contains(&f)
    {
        return Ok(f as u64);
    }
    Err(format!("string {trimmed:?} is not a valid u64"))
}

/// Deserialize an `Option<u64>` leniently (number, numeric string, float,
/// null/missing). Used for timeouts and other u64 tool fields.
pub fn opt_u64_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => {
            parse_u64_lenient(&s).map(Some).map_err(de::Error::custom)
        }
        Some(serde_json::Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                Ok(Some(u))
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && (0.0..=MAX_EXACT_F64_INTEGER).contains(&f) {
                    Ok(Some(f as u64))
                } else {
                    Err(de::Error::custom(format!("number {f} is not a valid u64")))
                }
            } else {
                Err(de::Error::custom("number is not a valid u64"))
            }
        }
        Some(other) => Err(de::Error::custom(format!(
            "expected u64 or numeric string, got {other}"
        ))),
    }
}

struct BoolOrString;

impl<'de> de::Visitor<'de> for BoolOrString {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a bool or a string representing a bool")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
        Ok(v)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
        match v.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => Ok(true),
            "false" | "0" | "no" | "n" | "" => Ok(false),
            other => Err(E::custom(format!("string {other:?} is not a valid bool"))),
        }
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<bool, E> {
        match v {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(E::custom(format!(
                "number {v} is not a valid bool; use 0 or 1"
            ))),
        }
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<bool, E> {
        match v {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(E::custom(format!(
                "number {v} is not a valid bool; use 0 or 1"
            ))),
        }
    }
}

/// Deserialize a `bool` from either a JSON bool or a string/number representation.
pub fn bool_from_string_or_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(BoolOrString)
}

fn parse_bool_lenient(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" => Ok(true),
        "false" | "0" | "no" | "n" => Ok(false),
        other => Err(format!("string {other:?} is not a valid bool")),
    }
}

/// Deserialize an `Option<bool>` from either a JSON bool, a string/number
/// representation, or null/missing. Empty strings deserialize to `None`.
/// This is the optional sibling of [`bool_from_string_or_bool`]; most tool
/// inputs declare their flags as `Option<bool>`, and a provider emitting
/// `"True"` for one of them otherwise fails the whole tool call.
pub fn opt_bool_from_string_or_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Bool(b)) => Ok(Some(b)),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => {
            parse_bool_lenient(&s).map(Some).map_err(de::Error::custom)
        }
        Some(serde_json::Value::Number(n)) => {
            if let Some(u) = n.as_u64() {
                match u {
                    0 => Ok(Some(false)),
                    1 => Ok(Some(true)),
                    _ => Err(de::Error::custom(format!(
                        "number {u} is not a valid bool; use 0 or 1"
                    ))),
                }
            } else if let Some(i) = n.as_i64() {
                match i {
                    0 => Ok(Some(false)),
                    1 => Ok(Some(true)),
                    _ => Err(de::Error::custom(format!(
                        "number {i} is not a valid bool; use 0 or 1"
                    ))),
                }
            } else if let Some(f) = n.as_f64() {
                match f {
                    0.0 => Ok(Some(false)),
                    1.0 => Ok(Some(true)),
                    _ => Err(de::Error::custom(format!(
                        "number {f} is not a valid bool; use 0 or 1"
                    ))),
                }
            } else {
                Err(de::Error::custom("number is not a valid bool"))
            }
        }
        Some(other) => Err(de::Error::custom(format!(
            "expected bool or bool string, got {other}"
        ))),
    }
}

/// Shared body for the narrow optional-unsigned helpers: extract an
/// `Option<u64>` leniently, then range-check into the target type.
fn opt_unsigned_narrow<T, F>(
    value: Option<serde_json::Value>,
    convert: F,
    type_name: &str,
) -> Result<Option<T>, String>
where
    F: Fn(u64) -> Option<T>,
{
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let parsed = parse_u64_lenient(&s)?;
            convert(parsed)
                .map(Some)
                .ok_or_else(|| format!("number {parsed} out of range for {type_name}"))
        }
        Some(serde_json::Value::Number(n)) => {
            let parsed = if let Some(u) = n.as_u64() {
                u
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && (0.0..=MAX_EXACT_F64_INTEGER).contains(&f) {
                    f as u64
                } else {
                    return Err(format!("number {f} is not a valid {type_name}"));
                }
            } else {
                return Err(format!("number is not a valid {type_name}"));
            };
            convert(parsed)
                .map(Some)
                .ok_or_else(|| format!("number {parsed} out of range for {type_name}"))
        }
        Some(other) => Err(format!(
            "expected {type_name} or numeric string, got {other}"
        )),
    }
}

/// Deserialize an `Option<u8>` leniently (number, numeric string, float,
/// null/missing). Used for small bounded fields like risk/level/progress.
pub fn opt_u8_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    opt_unsigned_narrow(value, |v| u8::try_from(v).ok(), "u8").map_err(de::Error::custom)
}

/// Deserialize an `Option<u16>` leniently (number, numeric string, float,
/// null/missing). Used for port fields.
pub fn opt_u16_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<u16>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    opt_unsigned_narrow(value, |v| u16::try_from(v).ok(), "u16").map_err(de::Error::custom)
}

fn parse_i64_lenient(s: &str) -> Result<i64, String> {
    let trimmed = s.trim();
    if let Ok(v) = trimmed.parse::<i64>() {
        return Ok(v);
    }
    if let Ok(f) = trimmed.parse::<f64>()
        && f.fract() == 0.0
        && (-MAX_EXACT_F64_INTEGER..=MAX_EXACT_F64_INTEGER).contains(&f)
    {
        return Ok(f as i64);
    }
    Err(format!("string {trimmed:?} is not a valid i64"))
}

fn opt_i64_value(value: Option<serde_json::Value>) -> Result<Option<i64>, String> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => parse_i64_lenient(&s).map(Some),
        Some(serde_json::Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(Some(i))
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u)
                    .map(Some)
                    .map_err(|_| format!("number {u} out of range for i64"))
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && (-MAX_EXACT_F64_INTEGER..=MAX_EXACT_F64_INTEGER).contains(&f)
                {
                    Ok(Some(f as i64))
                } else {
                    Err(format!("number {f} is not a valid i64"))
                }
            } else {
                Err("number is not a valid i64".to_string())
            }
        }
        Some(other) => Err(format!("expected i64 or numeric string, got {other}")),
    }
}

/// Deserialize an `Option<i64>` leniently (number, numeric string, float,
/// null/missing). Used for signed index/count fields.
pub fn opt_i64_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    opt_i64_value(value).map_err(de::Error::custom)
}

/// Deserialize an `Option<i32>` leniently (number, numeric string, float,
/// null/missing). Used for signed delta fields like drag offsets.
pub fn opt_i32_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<i32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match opt_i64_value(value).map_err(de::Error::custom)? {
        None => Ok(None),
        Some(v) => i32::try_from(v)
            .map(Some)
            .map_err(|_| de::Error::custom(format!("number {v} out of range for i32"))),
    }
}

// The non-optional i64 helper's first consumer is the CAD writer's
// `LayerSpec.color`, which lives on the CAD integration branch that has not
// landed on main yet; keep the helper (and its tests) ready for it.
#[allow(dead_code)]
struct I64OrString;

impl<'de> de::Visitor<'de> for I64OrString {
    type Value = i64;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an i64 or a string representing an i64")
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<i64, E> {
        Ok(v)
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<i64, E> {
        i64::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for i64")))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<i64, E> {
        if v.fract() == 0.0 && (-MAX_EXACT_F64_INTEGER..=MAX_EXACT_F64_INTEGER).contains(&v) {
            Ok(v as i64)
        } else {
            Err(E::custom(format!("number {v} is not a valid i64")))
        }
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<i64, E> {
        parse_i64_lenient(v).map_err(E::custom)
    }
}

/// Deserialize an `i64` from either a JSON number or a numeric string.
#[allow(dead_code)] // First consumer (CAD `LayerSpec.color`) is on an unmerged branch; see above.
pub fn i64_from_string_or_number<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(I64OrString)
}

struct UsizeOrString;

impl<'de> de::Visitor<'de> for UsizeOrString {
    type Value = usize;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a usize or a string representing a usize")
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<usize, E> {
        usize::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for usize")))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<usize, E> {
        usize::try_from(v).map_err(|_| E::custom(format!("number {v} out of range for usize")))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<usize, E> {
        if v.fract() == 0.0 && v >= 0.0 && v <= max_exact_usize_f64() {
            Ok(v as usize)
        } else {
            Err(E::custom(format!("number {v} is not a valid usize")))
        }
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<usize, E> {
        parse_usize_lenient(v).map_err(E::custom)
    }
}

/// Deserialize a `usize` from either a JSON number or a numeric string.
pub fn usize_from_string_or_number<'de, D>(deserializer: D) -> Result<usize, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(UsizeOrString)
}

fn opt_f64_value(value: Option<serde_json::Value>) -> Result<Option<f64>, String> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let parsed = s
                .trim()
                .parse::<f64>()
                .map_err(|_| format!("string {:?} is not a valid f64", s.trim()))?;
            if parsed.is_finite() {
                Ok(Some(parsed))
            } else {
                Err(format!("string {:?} is not a finite f64", s.trim()))
            }
        }
        Some(serde_json::Value::Number(n)) => n
            .as_f64()
            .map(Some)
            .ok_or_else(|| "number is not a valid f64".to_string()),
        Some(other) => Err(format!("expected f64 or numeric string, got {other}")),
    }
}

/// Deserialize an `Option<f64>` leniently (number, numeric string,
/// null/missing). Used for coordinate/expiry fields whose schema declares
/// `number` but a provider may emit as a string.
pub fn opt_f64_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    opt_f64_value(value).map_err(de::Error::custom)
}

/// Deserialize an `Option<f32>` leniently (number, numeric string,
/// null/missing).
pub fn opt_f32_from_string_or_number<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    opt_f64_value(value)
        .map_err(de::Error::custom)
        .map(|opt| opt.map(|v| v as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Demo {
        #[serde(deserialize_with = "u32_from_string_or_number")]
        n: u32,
        #[serde(default, deserialize_with = "opt_u32_from_string_or_number")]
        maybe: Option<u32>,
        #[serde(default, deserialize_with = "bool_from_string_or_bool")]
        flag: bool,
    }

    #[test]
    fn accepts_native_number() {
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 5})).unwrap();
        assert_eq!(d.n, 5);
    }

    #[test]
    fn accepts_string_number() {
        // The #106 case: Claude sends {"compactions": "0"}.
        let d: Demo = serde_json::from_value(serde_json::json!({"n": "0"})).unwrap();
        assert_eq!(d.n, 0);
        let d: Demo = serde_json::from_value(serde_json::json!({"n": "42"})).unwrap();
        assert_eq!(d.n, 42);
    }

    #[test]
    fn rejects_garbage_string() {
        let r: Result<Demo, _> = serde_json::from_value(serde_json::json!({"n": "abc"}));
        assert!(r.is_err());
    }

    #[test]
    fn optional_handles_null_empty_string_and_values() {
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1})).unwrap();
        assert_eq!(d.maybe, None);
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "maybe": null})).unwrap();
        assert_eq!(d.maybe, None);
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "maybe": ""})).unwrap();
        assert_eq!(d.maybe, None);
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "maybe": "7"})).unwrap();
        assert_eq!(d.maybe, Some(7));
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "maybe": 9})).unwrap();
        assert_eq!(d.maybe, Some(9));
    }

    #[test]
    fn bool_accepts_string_and_native() {
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "flag": true})).unwrap();
        assert!(d.flag);
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "flag": "true"})).unwrap();
        assert!(d.flag);
        let d: Demo = serde_json::from_value(serde_json::json!({"n": 1, "flag": "false"})).unwrap();
        assert!(!d.flag);
    }

    #[derive(Deserialize)]
    struct OptDemo {
        #[serde(default, deserialize_with = "opt_bool_from_string_or_bool")]
        flag: Option<bool>,
        #[serde(default, deserialize_with = "opt_u8_from_string_or_number")]
        small: Option<u8>,
        #[serde(default, deserialize_with = "opt_u16_from_string_or_number")]
        port: Option<u16>,
        #[serde(default, deserialize_with = "opt_i64_from_string_or_number")]
        signed: Option<i64>,
        #[serde(default, deserialize_with = "opt_i32_from_string_or_number")]
        delta: Option<i32>,
        #[serde(default, deserialize_with = "opt_f64_from_string_or_number")]
        coord: Option<f64>,
        #[serde(default, deserialize_with = "opt_f32_from_string_or_number")]
        weight: Option<f32>,
    }

    #[test]
    fn opt_bool_accepts_capitalized_string_forms() {
        // The browser-tool failure: a provider emits "True" for a boolean flag.
        let d: OptDemo = serde_json::from_value(serde_json::json!({"flag": "True"})).unwrap();
        assert_eq!(d.flag, Some(true));
        let d: OptDemo = serde_json::from_value(serde_json::json!({"flag": "false"})).unwrap();
        assert_eq!(d.flag, Some(false));
        let d: OptDemo = serde_json::from_value(serde_json::json!({"flag": "1"})).unwrap();
        assert_eq!(d.flag, Some(true));
        let d: OptDemo = serde_json::from_value(serde_json::json!({"flag": true})).unwrap();
        assert_eq!(d.flag, Some(true));
        let d: OptDemo = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(d.flag, None);
        let d: OptDemo = serde_json::from_value(serde_json::json!({"flag": null})).unwrap();
        assert_eq!(d.flag, None);
    }

    #[test]
    fn opt_bool_rejects_garbage_string() {
        let r: Result<OptDemo, _> = serde_json::from_value(serde_json::json!({"flag": "banana"}));
        assert!(r.is_err());
    }

    #[test]
    fn opt_narrow_unsigned_accepts_strings_and_range_checks() {
        let d: OptDemo =
            serde_json::from_value(serde_json::json!({"small": "7", "port": "8080"})).unwrap();
        assert_eq!(d.small, Some(7));
        assert_eq!(d.port, Some(8080));
        let r: Result<OptDemo, _> = serde_json::from_value(serde_json::json!({"small": "300"}));
        assert!(r.is_err());
        let r: Result<OptDemo, _> = serde_json::from_value(serde_json::json!({"port": "70000"}));
        assert!(r.is_err());
    }

    #[test]
    fn opt_signed_accepts_negative_strings() {
        let d: OptDemo =
            serde_json::from_value(serde_json::json!({"signed": "-42", "delta": "-3"})).unwrap();
        assert_eq!(d.signed, Some(-42));
        assert_eq!(d.delta, Some(-3));
        let r: Result<OptDemo, _> =
            serde_json::from_value(serde_json::json!({"delta": "3000000000"}));
        assert!(r.is_err());
    }

    #[test]
    fn opt_float_accepts_numeric_strings() {
        let d: OptDemo =
            serde_json::from_value(serde_json::json!({"coord": "1.5", "weight": "0.25"})).unwrap();
        assert_eq!(d.coord, Some(1.5));
        assert_eq!(d.weight, Some(0.25));
        let d: OptDemo = serde_json::from_value(serde_json::json!({"coord": 2.5})).unwrap();
        assert_eq!(d.coord, Some(2.5));
        let r: Result<OptDemo, _> = serde_json::from_value(serde_json::json!({"coord": "north"}));
        assert!(r.is_err());
    }

    #[derive(Deserialize)]
    struct RequiredDemo {
        #[serde(deserialize_with = "i64_from_string_or_number")]
        color: i64,
        #[serde(deserialize_with = "usize_from_string_or_number")]
        offset: usize,
    }

    #[test]
    fn required_signed_and_usize_accept_strings() {
        let d: RequiredDemo =
            serde_json::from_value(serde_json::json!({"color": "-16777216", "offset": "40"}))
                .unwrap();
        assert_eq!(d.color, -16777216);
        assert_eq!(d.offset, 40);
        let d: RequiredDemo =
            serde_json::from_value(serde_json::json!({"color": 255, "offset": 0})).unwrap();
        assert_eq!(d.color, 255);
        assert_eq!(d.offset, 0);
        let r: Result<RequiredDemo, _> =
            serde_json::from_value(serde_json::json!({"color": "red", "offset": 0}));
        assert!(r.is_err());
    }
}
