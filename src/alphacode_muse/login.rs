//! Import and validate a user-selected Muse account session.

use std::path::Path;

use anyhow::{Context, Result};

use super::auth;

pub async fn import_session(path: &Path) -> Result<()> {
    let export = tokio::fs::read_to_string(path)
        .await
        .context("Could not read the Muse session export")?;
    let cookie = auth::normalize_cookie_header(&export);
    if !auth::contains_session_cookie(&cookie) {
        anyhow::bail!("The export does not contain a Muse.ai session.");
    }
    let validated = auth::validate(&cookie)
        .await
        .context("Muse session validation failed")?;
    auth::save(&cookie, Some(validated.vm_id))?;
    crate::alphacode_base::auth::AuthStatus::invalidate_cached_status();
    Ok(())
}

pub fn has_stored_session() -> bool {
    auth::load().is_some()
}
