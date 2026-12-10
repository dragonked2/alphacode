//! Durable, private screenshot files shared by browser and desktop capture.
use anyhow::{Context, Result};
use std::io::Write;
use std::path::PathBuf;

pub(super) const MAX_SCREENSHOT_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn persist_screenshot(bytes: &[u8], media_type: &str) -> Result<PathBuf> {
    anyhow::ensure!(!bytes.is_empty(), "Screenshot image was empty");
    anyhow::ensure!(
        bytes.len() <= MAX_SCREENSHOT_BYTES,
        "Screenshot exceeds the 64 MiB limit"
    );
    let extension = match media_type {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        _ => anyhow::bail!("Unsupported screenshot image type: {media_type}"),
    };
    let directory = crate::storage::alphacode_dir()?.join("screenshots");
    std::fs::create_dir_all(&directory)?;
    crate::alphacode_core::fs::set_directory_permissions_owner_only(&directory)?;
    let path = directory.join(format!("screenshot-{}.{}", uuid::Uuid::new_v4(), extension));
    let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
    crate::alphacode_core::fs::set_permissions_owner_only(temporary.path())?;
    temporary
        .write_all(bytes)
        .context("Could not write screenshot")?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(&path)
        .context("Could not save screenshot")?;
    Ok(path)
}
