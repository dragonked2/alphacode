//! Bounded, export-scope-redacted support bundles.
use anyhow::Result;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
const MAX_LOG_BYTES: u64 = 256 * 1024;

pub fn render_bundle(logs: &str) -> Result<serde_json::Value> {
    let redacted = crate::alphacode_app_core::secret_management::redact_for_export(logs, None);
    Ok(serde_json::json!({
        "version": crate::alphacode_build_meta::version(),
        "platform": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "redactions": redacted.count,
        "logs": redacted.redacted,
    }))
}

pub fn collect_bundle() -> Result<serde_json::Value> {
    let mut logs = String::new();
    if let Some(path) = super::log_path() {
        let mut file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(MAX_LOG_BYTES)))?;
        let mut bytes = Vec::new();
        file.take(MAX_LOG_BYTES).read_to_end(&mut bytes)?;
        logs = String::from_utf8_lossy(&bytes).into_owned();
    }
    render_bundle(&logs)
}

pub fn write_bundle(output: &Path) -> Result<PathBuf> {
    let bundle = serde_json::to_vec_pretty(&collect_bundle()?)?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    crate::alphacode_core::fs::set_permissions_owner_only(temporary.path())?;
    use std::io::Write;
    temporary.write_all(&bundle)?;
    temporary.persist(output).map_err(|e| e.error)?;
    Ok(output.to_path_buf())
}

#[cfg(test)]
mod tests {
    #[test]
    fn seeded_secret_is_absent_from_support_bundle() {
        let key = "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz";
        let bundle = super::render_bundle(&format!("key={key}")).unwrap();
        assert!(!bundle.to_string().contains(key));
        assert!(bundle["redactions"].as_u64().unwrap() > 0);
    }
}
