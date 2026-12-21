//! GUI uploads.
//!
//! Chunked, byte-exact persistence for files the composer attaches by
//! reference instead of inlining them into the prompt. The
//! browser sends one `save_upload` request per chunk; chunks assemble
//! into a `.part` file under `<alphacode_dir>/uploads/<session_id>/`
//! next to a small `.meta` state file, and the final chunk renames the
//! part file to the sanitized file name and reports its absolute path.
//! Bytes are never decoded as text, so binary formats survive intact. This
//! handler persists uploads; the agent reads document files through its
//! available file tools and CAD models through `cad_inspect`.

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::io::Write as _;

/// Hard cap on an assembled upload. CAD inspection uses the same ceiling.
pub(crate) const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;

/// Raw bytes per chunk. The composer slices files at exactly this size
/// (only the final chunk may be short); base64 inflates a chunk to
/// ~5.3 MiB, comfortably under the bridge WebSocket's frame limits.
/// Must match the GUI's `CAD_UPLOAD_CHUNK_BYTES` protocol constant.
pub(crate) const UPLOAD_CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Remove files for an upload the client abandoned, including a completed
/// file whose final response was lost before the composer received its path.
pub(crate) fn discard_incomplete_upload(
    uploads_root: &Path,
    session_id: &str,
    upload_id: &str,
) -> Result<()> {
    if !is_safe_session_id(session_id) {
        bail!("Invalid session id for upload cleanup");
    }
    if !is_safe_session_id(upload_id) {
        bail!("Invalid upload id");
    }
    let dir = uploads_root.join(session_id);
    let meta_path = dir.join(format!("{upload_id}.meta"));
    if let Ok(raw) = std::fs::read(&meta_path)
        && let Ok(meta) = serde_json::from_slice::<UploadMeta>(&raw)
        && let Some(complete_path) = meta.complete_path
    {
        let complete_path = PathBuf::from(complete_path);
        if complete_path.parent() == Some(dir.as_path()) {
            match std::fs::remove_file(&complete_path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("Failed to remove {}", complete_path.display()));
                }
            }
        }
        match std::fs::remove_file(&meta_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Failed to remove {}", meta_path.display()));
            }
        }
        return Ok(());
    }
    for path in [dir.join(format!("{upload_id}.part")), meta_path] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("Failed to remove {}", path.display()));
            }
        }
    }
    Ok(())
}

/// Extensions accepted by the byte-preserving upload route. This is a
/// daemon-side backstop; the composer classifies the same file families.
const UPLOAD_EXTENSIONS: &[&str] = &[
    "dxf", "ifc", "stl", "obj", "svg", "pdf", "docx", "docm", "dotx", "dotm", "xlsx", "xlsm",
    "xltx", "xltm", "pptx", "pptm", "potx", "potm", "ppsx", "ppsm", "odt", "ods", "odp", "zip",
    "tar", "gz", "tgz", "7z", "rar", "bz2", "xz", "zst",
];

/// Assembly state persisted next to the `.part` file so chunk ordering
/// and retries are verifiable without trusting the client's bookkeeping.
#[derive(serde::Deserialize, serde::Serialize)]
struct UploadMeta {
    file_name: String,
    next_index: u32,
    bytes: u64,
    #[serde(default)]
    complete_path: Option<String>,
}

/// Reduce a client-supplied file name to a bare, safe name inside the
/// session's upload directory: directory components are stripped, and
/// the name must carry an explicitly supported document or CAD extension.
fn sanitize_upload_file_name(requested: &str) -> Result<String> {
    let base = requested
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.len() > 255
        || base.chars().any(|ch| ch.is_control())
    {
        bail!("Invalid upload file name: {requested}");
    }
    let extension = Path::new(&base)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !UPLOAD_EXTENSIONS.contains(&extension.as_str()) {
        bail!("This file type is not supported for binary upload");
    }
    Ok(base)
}

/// First free destination name for a completed upload, suffixing `-1`,
/// `-2`, … when a file with the same name already exists in the session
/// directory, so a re-upload never silently overwrites an earlier one.
fn available_upload_name(dir: &Path, name: &str) -> String {
    if !dir.join(name).exists() {
        return name.to_string();
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "upload".to_string());
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 1.. {
        let candidate = format!("{stem}-{n}.{extension}");
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
    unreachable!("the counter always finds a free name")
}

fn write_upload_meta(meta_path: &Path, meta: &UploadMeta) -> Result<()> {
    let tmp_path = meta_path.with_extension("meta.tmp");
    std::fs::write(&tmp_path, serde_json::to_vec(meta)?)
        .with_context(|| format!("Failed to write {}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, meta_path)
        .with_context(|| format!("Failed to store {}", meta_path.display()))?;
    Ok(())
}

/// Apply one chunk of an upload. `max_bytes` is a parameter (rather than
/// always [`MAX_UPLOAD_BYTES`]) so tests can exercise the cap without
/// assembling a 64 MiB fixture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_upload_chunk(
    uploads_root: &Path,
    session_id: &str,
    upload_id: &str,
    file_name: &str,
    chunk_index: u32,
    chunk_count: u32,
    data_base64: &str,
    max_bytes: u64,
) -> Result<Value> {
    if !is_safe_session_id(session_id) {
        bail!("Invalid session id for upload");
    }
    if !is_safe_session_id(upload_id) {
        bail!("Invalid upload id");
    }
    if chunk_count == 0 || chunk_index >= chunk_count {
        bail!("Invalid chunk {chunk_index} of {chunk_count}");
    }
    let file_name = sanitize_upload_file_name(file_name)?;
    let bytes = STANDARD
        .decode(data_base64)
        .context("Upload chunk is not valid base64")?;
    if bytes.len() > UPLOAD_CHUNK_BYTES {
        bail!("Upload chunk exceeds {UPLOAD_CHUNK_BYTES} bytes");
    }
    let is_final = chunk_index + 1 == chunk_count;
    if !is_final && bytes.len() != UPLOAD_CHUNK_BYTES {
        bail!("Non-final upload chunks must be exactly {UPLOAD_CHUNK_BYTES} bytes");
    }

    let dir = uploads_root.join(session_id);
    std::fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let part_path = dir.join(format!("{upload_id}.part"));
    let meta_path = dir.join(format!("{upload_id}.meta"));

    let meta: Option<UploadMeta> = if meta_path.exists() {
        let raw = std::fs::read(&meta_path)
            .with_context(|| format!("Failed to read {}", meta_path.display()))?;
        Some(
            serde_json::from_slice(&raw)
                .with_context(|| format!("Corrupt upload state in {}", meta_path.display()))?,
        )
    } else {
        None
    };

    // A re-sent final chunk (its response may have been lost in transit)
    // gets the original answer instead of an error or a duplicate file.
    if let Some(done) = meta.as_ref().and_then(|m| m.complete_path.clone()) {
        if is_final {
            let total = meta.as_ref().map(|m| m.bytes).unwrap_or(0);
            return Ok(json!({
                "ok": true,
                "action": "save_upload",
                "complete": true,
                "path": done,
                "bytes_written": total,
            }));
        }
        bail!("Upload {upload_id} already completed");
    }

    let mut meta = match meta {
        Some(meta) => {
            if meta.file_name != file_name {
                bail!("Upload file name changed mid-upload");
            }
            meta
        }
        None => {
            if chunk_index != 0 {
                bail!("Unknown upload {upload_id}");
            }
            UploadMeta {
                file_name: file_name.clone(),
                next_index: 0,
                bytes: 0,
                complete_path: None,
            }
        }
    };

    if chunk_index != meta.next_index {
        // A duplicate of the chunk applied most recently is idempotent
        // when the assembled bytes provably match what it carried: the
        // client retries because the response, not the chunk, was lost.
        let is_duplicate = meta.next_index > 0 && chunk_index + 1 == meta.next_index;
        if is_duplicate && !is_final {
            let assembled = std::fs::read(&part_path)
                .with_context(|| format!("Failed to read {}", part_path.display()))?;
            let tail_start = assembled.len().saturating_sub(bytes.len());
            if assembled.len() as u64 == meta.bytes && assembled[tail_start..] == bytes[..] {
                return Ok(json!({
                    "ok": true,
                    "action": "save_upload",
                    "complete": false,
                    "received_bytes": meta.bytes,
                }));
            }
        }
        bail!(
            "Out-of-order upload chunk {chunk_index}; expected {}",
            meta.next_index
        );
    }

    let new_total = meta.bytes + bytes.len() as u64;
    if new_total > max_bytes {
        let _ = std::fs::remove_file(&part_path);
        let _ = std::fs::remove_file(&meta_path);
        bail!(
            "Upload exceeds the {} MiB limit; place the file in the workspace folder and reference it by path instead",
            max_bytes / (1024 * 1024)
        );
    }

    {
        let mut part = if chunk_index == 0 {
            std::fs::File::create(&part_path)
                .with_context(|| format!("Failed to create {}", part_path.display()))?
        } else {
            std::fs::OpenOptions::new()
                .append(true)
                .open(&part_path)
                .with_context(|| format!("Failed to open {}", part_path.display()))?
        };
        part.write_all(&bytes)
            .with_context(|| format!("Failed to write {}", part_path.display()))?;
    }
    meta.bytes = new_total;
    meta.next_index = chunk_index + 1;

    if is_final {
        let final_name = available_upload_name(&dir, &file_name);
        let final_path = dir.join(&final_name);
        std::fs::rename(&part_path, &final_path).with_context(|| {
            format!(
                "Failed to move {} to {}",
                part_path.display(),
                final_path.display()
            )
        })?;
        let reported = final_path.to_string_lossy().replace('\\', "/");
        meta.complete_path = Some(reported.clone());
        write_upload_meta(&meta_path, &meta)?;
        return Ok(json!({
            "ok": true,
            "action": "save_upload",
            "complete": true,
            "path": reported,
            "bytes_written": new_total,
        }));
    }

    write_upload_meta(&meta_path, &meta)?;
    Ok(json!({
        "ok": true,
        "action": "save_upload",
        "complete": false,
        "received_bytes": new_total,
    }))
}

impl Bridge {
    pub(super) async fn discard_upload(&self, request: &BridgeRequest) -> Value {
        let session_id = request.session_id.clone().unwrap_or_default();
        let upload_id = request.upload_id.clone().unwrap_or_default();
        let result = tokio::task::spawn_blocking(move || {
            let uploads_root = crate::storage::alphacode_dir()?.join("uploads");
            discard_incomplete_upload(&uploads_root, &session_id, &upload_id)
        })
        .await;
        match result {
            Ok(Ok(())) => json!({"ok": true, "action": "discard_upload"}),
            Ok(Err(error)) => {
                json!({"ok": false, "action": "discard_upload", "error": format!("{error:#}")})
            }
            Err(error) => {
                json!({"ok": false, "action": "discard_upload", "error": format!("{error}")})
            }
        }
    }

    pub(super) async fn save_upload(&self, request: &BridgeRequest) -> Value {
        let session_id = request.session_id.clone().unwrap_or_default();
        let upload_id = request.upload_id.clone().unwrap_or_default();
        let file_name = request.file_name.clone().unwrap_or_default();
        let chunk_index = request.chunk_index.unwrap_or(u32::MAX);
        let chunk_count = request.chunk_count.unwrap_or(0);
        let data = request.data.clone().unwrap_or_default();
        let result = tokio::task::spawn_blocking(move || {
            let uploads_root = crate::storage::alphacode_dir()?.join("uploads");
            save_upload_chunk(
                &uploads_root,
                &session_id,
                &upload_id,
                &file_name,
                chunk_index,
                chunk_count,
                &data,
                MAX_UPLOAD_BYTES,
            )
        })
        .await;
        match result {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => {
                json!({"ok": false, "action": "save_upload", "error": format!("{err:#}")})
            }
            Err(err) => json!({"ok": false, "action": "save_upload", "error": format!("{err}")}),
        }
    }
}
