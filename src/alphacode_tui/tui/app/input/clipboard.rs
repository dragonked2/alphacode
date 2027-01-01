//! Clipboard.
use super::*;

pub(in crate::alphacode_tui::tui::app) struct ClipboardPasteEcho {
    pub(super) at: Instant,
    pub(super) text: String,
    pub(super) consumed: usize,
    pub(super) cursor: usize,
    pub(super) session_id: String,
}

pub(in crate::alphacode_tui::tui::app) fn paste_from_clipboard(app: &mut App) {
    request_clipboard_paste(app, false);
}

pub(in crate::alphacode_tui::tui::app) fn paste_from_clipboard_shortcut(
    app: &mut App,
    modifiers: KeyModifiers,
) {
    request_clipboard_paste(app, modifiers.contains(KeyModifiers::CONTROL));
}

pub(super) fn request_clipboard_paste(app: &mut App, native_echo_expected: bool) {
    let session_id = active_clipboard_session_id(app);
    if app
        .clipboard_paste_draft
        .as_ref()
        .is_some_and(|(id, _, _)| *id == session_id)
    {
        return;
    }
    app.clipboard_paste_echo = None;
    app.clipboard_paste_native_echo_expected = native_echo_expected;
    app.clipboard_paste_draft = Some((session_id, app.input.clone(), app.cursor_pos));
    app.set_status_notice("Reading clipboard...");
    spawn_clipboard_paste(app, ClipboardPasteKind::Smart);
}

pub(in crate::alphacode_tui::tui::app) fn is_clipboard_paste_shortcut(
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    matches!(code, KeyCode::Char('v' | 'V'))
        && modifiers.intersects(
            KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::META,
        )
}

pub(super) fn active_clipboard_session_id(app: &App) -> String {
    app.active_client_session_id()
        .unwrap_or(app.session.id.as_str())
        .to_string()
}

pub(super) fn publish_clipboard_result(
    session_id: String,
    kind: ClipboardPasteKind,
    content: ClipboardPasteContent,
) {
    Bus::global().publish(BusEvent::ClipboardPasteCompleted(ClipboardPasteCompleted {
        session_id,
        kind,
        content,
    }));
}

pub(super) fn spawn_clipboard_paste(app: &App, kind: ClipboardPasteKind) {
    let session_id = active_clipboard_session_id(app);
    let task_kind = kind.clone();
    spawn_blocking_or_thread(move || {
        let content = read_clipboard_for_paste(&task_kind);
        publish_clipboard_result(session_id, task_kind, content);
    });
}

pub(super) fn spawn_blocking_or_thread<F>(task: F)
where
    F: FnOnce() + Send + 'static,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::spawn_blocking(task);
    } else {
        std::thread::spawn(task);
    }
}

pub(super) fn read_clipboard_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        let output = std::process::Command::new("termux-clipboard-get")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        return String::from_utf8(output.stdout).ok();
    }

    #[cfg(not(target_os = "android"))]
    {
        let text = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.get_text())
            .ok();

        // arboard can read Wayland directly when the compositor exposes data
        // control. Keep wl-paste for compositors and MIME types it cannot read.
        #[cfg(target_os = "linux")]
        if text.as_ref().is_none_or(|text| text.trim().is_empty())
            && std::env::var_os("WAYLAND_DISPLAY").is_some()
        {
            return read_wayland_clipboard_text().or(text);
        }

        text
    }
}

#[cfg(target_os = "linux")]
pub(super) fn read_wayland_clipboard_text() -> Option<String> {
    // Bounded: this runs on a blocking thread behind the paste-draft
    // guard, so a selection owner that never answers used to wedge
    // paste for the session and leak the thread; the text itself was
    // buffered without a cap.
    let mut types_command = std::process::Command::new("wl-paste");
    types_command.arg("--list-types");
    let types_output = crate::alphacode_base::platform::command_output_capped(
        &mut types_command,
        std::time::Duration::from_secs(5),
        64 * 1024,
    )
    .ok()?;
    if !types_output.status.is_some_and(|status| status.success()) {
        return None;
    }

    let types = String::from_utf8_lossy(&types_output.stdout);
    let wl_type = preferred_wayland_text_type(&types)?;
    let mut command = std::process::Command::new("wl-paste");
    command.args(["--type", wl_type, "--no-newline"]);
    let output = crate::alphacode_base::platform::command_output_capped(
        &mut command,
        std::time::Duration::from_secs(5),
        8 * 1024 * 1024,
    )
    .ok()?;
    if !output.status.is_some_and(|status| status.success()) {
        return None;
    }

    String::from_utf8(output.stdout).ok()
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn preferred_wayland_text_type(types: &str) -> Option<&'static str> {
    let has_type = |needle: &str| types.lines().any(|line| line.trim() == needle);
    if has_type("text/plain;charset=utf-8") {
        Some("text/plain;charset=utf-8")
    } else if has_type("text/plain") {
        Some("text/plain")
    } else if has_type("UTF8_STRING") {
        Some("UTF8_STRING")
    } else if has_type("TEXT") {
        Some("TEXT")
    } else if has_type("STRING") {
        Some("STRING")
    } else {
        None
    }
}

pub(super) fn image_content(media_type: String, base64_data: String) -> ClipboardPasteContent {
    ClipboardPasteContent::Image {
        media_type,
        base64_data,
    }
}

pub(super) fn download_image_url_content(url: &str) -> Option<ClipboardPasteContent> {
    super::super::download_image_url(url)
        .map(|(media_type, base64_data)| image_content(media_type, base64_data))
}

pub(super) fn read_clipboard_for_paste(kind: &ClipboardPasteKind) -> ClipboardPasteContent {
    read_clipboard_for_paste_with(
        kind,
        read_clipboard_text,
        super::super::clipboard_image,
        download_image_url_content,
    )
}

pub(super) fn read_clipboard_for_paste_with<ReadText, ReadImage, DownloadImageUrl>(
    kind: &ClipboardPasteKind,
    mut read_text: ReadText,
    mut read_image: ReadImage,
    mut download_image_url: DownloadImageUrl,
) -> ClipboardPasteContent
where
    ReadText: FnMut() -> Option<String>,
    ReadImage: FnMut() -> Option<(String, String)>,
    DownloadImageUrl: FnMut(&str) -> Option<ClipboardPasteContent>,
{
    match kind {
        ClipboardPasteKind::Smart => {
            // Only treat the clipboard as text when it has *non-empty* text.
            // Image-only clipboards (especially on Wayland/arboard) frequently
            // expose an empty text target, which previously short-circuited the
            // image path and produced a silent "0 char" paste.
            if let Some(text) = read_text().filter(|t| !t.trim().is_empty()) {
                if let Some(url) = super::super::extract_image_url(&text)
                    && let Some(content) = download_image_url(&url)
                {
                    return content;
                }
                return ClipboardPasteContent::Text(text);
            }
            if let Some((media_type, base64_data)) = read_image() {
                return image_content(media_type, base64_data);
            }
            ClipboardPasteContent::Empty
        }
        ClipboardPasteKind::ImageOnly => {
            if let Some((media_type, base64_data)) = read_image() {
                return image_content(media_type, base64_data);
            }
            if let Some(text) = read_text() {
                if let Some(url) = super::super::extract_image_url(&text) {
                    return download_image_url(&url).unwrap_or_else(|| {
                        ClipboardPasteContent::Error("Failed to download image".to_string())
                    });
                }
                return ClipboardPasteContent::Text(text);
            }
            ClipboardPasteContent::Empty
        }
        ClipboardPasteKind::ImageUrl { fallback_text } => {
            let Some(url) = fallback_text
                .as_deref()
                .and_then(super::super::extract_image_url)
            else {
                return ClipboardPasteContent::Empty;
            };
            download_image_url(&url).unwrap_or_else(|| {
                ClipboardPasteContent::Error("Failed to download image".to_string())
            })
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn cut_input_line_to_clipboard(app: &mut App) -> bool {
    cut_input_line_to_clipboard_with(app, super::super::copy_to_clipboard)
}

pub(crate) fn cut_input_line_to_clipboard_with<F>(app: &mut App, mut copy_text: F) -> bool
where
    F: FnMut(&str) -> bool,
{
    if app.input.is_empty() {
        return false;
    }

    if !copy_text(&app.pasted_contents.expand(&app.input)) {
        app.set_status_notice("Failed to copy input line");
        return false;
    }

    app.remember_input_undo_state();
    app.input.clear();
    app.pasted_contents.clear();
    app.cursor_pos = 0;
    app.clear_input_selection();
    app.reset_tab_completion();
    app.sync_model_picker_preview_from_input();
    app.set_status_notice("✂ Cut input line");
    true
}
