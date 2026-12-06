/// Write a redacted JSON export and a companion redaction-count manifest.
pub fn write_json_export(path: &std::path::Path, value: &serde_json::Value) -> anyhow::Result<()> {
    let (redacted, count) = redact_json_for_export(value);
    crate::alphacode_security_core::research_session::write_private_atomic(
        path,
        &serde_json::to_vec_pretty(&redacted)?,
    )?;
    let manifest = path.with_extension("redactions.json");
    crate::alphacode_security_core::research_session::write_private_atomic(
        &manifest,
        &serde_json::to_vec_pretty(&serde_json::json!({"redactions":count}))?,
    )?;
    Ok(())
}

pub fn redact_json_for_export(value: &serde_json::Value) -> (serde_json::Value, usize) {
    match value {
        serde_json::Value::String(text) => {
            let result = super::redact_for_export(text, None);
            (serde_json::Value::String(result.redacted), result.count)
        }
        serde_json::Value::Array(items) => {
            let mut count = 0;
            let values = items
                .iter()
                .map(|item| {
                    let (value, n) = redact_json_for_export(item);
                    count += n;
                    value
                })
                .collect();
            (serde_json::Value::Array(values), count)
        }
        serde_json::Value::Object(fields) => {
            let mut count = 0;
            let fields = fields
                .iter()
                .map(|(key, item)| {
                    let (value, n) = redact_json_for_export(item);
                    count += n;
                    (key.clone(), value)
                })
                .collect();
            (serde_json::Value::Object(fields), count)
        }
        _ => (value.clone(), 0),
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn redacts_export_and_preserves_raw_source() {
        let key = "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz";
        let raw = serde_json::json!({"evidence":key,"nested":[{"text":key}]});
        let (export, count) = super::redact_json_for_export(&raw);
        assert!(count >= 2);
        assert!(!export.to_string().contains(key));
        assert_eq!(raw["evidence"], key);
    }
}
