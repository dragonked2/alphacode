#[cfg(test)]
use super::TEST_CLIPBOARD;
#[cfg(all(not(test), not(any(windows, target_os = "macos"))))]
use super::clipboard_helper;
// Clipboard io.

/// Test-only: route clipboard writes into an in-process sink instead of the OS.
#[cfg(test)]
pub(crate) fn capture_clipboard_for_tests() {
    if let Ok(mut sink) = TEST_CLIPBOARD.lock() {
        *sink = Some(String::new());
    }
}

/// Test-only: the last text written while capture was enabled.
#[cfg(test)]
pub(crate) fn captured_clipboard_for_tests() -> Option<String> {
    TEST_CLIPBOARD.lock().ok().and_then(|sink| sink.clone())
}

/// Test-only: stop capturing and drop any captured text.
#[cfg(test)]
pub(crate) fn stop_capturing_clipboard_for_tests() {
    if let Ok(mut sink) = TEST_CLIPBOARD.lock() {
        *sink = None;
    }
}

/// Copy text to clipboard. On Windows and macOS, the native clipboard API
/// (arboard) is authoritative, with OSC 52 as a remote-session fallback.
/// Elsewhere, try wl-copy (Wayland), then xclip/xsel (X11, which keep owning
/// the selection unlike arboard), then arboard, then OSC 52 as the
/// remote-session fallback (SSH / Docker / tmux).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, allow(dead_code))] // native/forwarding branches are disabled in tests
pub(in crate::alphacode_tui::tui::app) enum ClipboardWriteResult {
    Copied,
    /// The terminal accepted the escape bytes; clipboard access has no ACK.
    Forwarded,
    Failed,
}

pub(in crate::alphacode_tui::tui::app) fn copy_to_clipboard(text: &str) -> bool {
    !matches!(copy_to_clipboard_status(text), ClipboardWriteResult::Failed)
}

#[cfg(not(test))]
pub(super) fn terminal_clipboard_result(written: bool) -> ClipboardWriteResult {
    if written {
        ClipboardWriteResult::Forwarded
    } else {
        ClipboardWriteResult::Failed
    }
}

pub(in crate::alphacode_tui::tui::app) fn copy_to_clipboard_status(
    text: &str,
) -> ClipboardWriteResult {
    // Under test, never touch the OS clipboard. Beyond making results identical
    // on a desktop and a headless runner, the Linux path below spawns `wl-copy`,
    // which forks a clipboard server that does not exit; waiting on it hangs the
    // test binary indefinitely. Tests that assert copied text call
    // `capture_clipboard_for_tests` first and then read the sink; tests that
    // only assert "a copy happened" get a truthy result either way.
    //
    // The OS paths are cfg'd out (not merely skipped) so the test build does
    // not carry an unreachable tail after this block's `return`.
    #[cfg(test)]
    {
        if let Ok(mut sink) = TEST_CLIPBOARD.lock() {
            match sink.as_mut() {
                Some(captured) => {
                    captured.clear();
                    captured.push_str(text);
                }
                None => *sink = Some(text.to_string()),
            }
        }
        ClipboardWriteResult::Copied
    }

    #[cfg(not(test))]
    {
        // On Windows, the native clipboard API must run before OSC 52. Writing an
        // OSC 52 sequence to stdout "succeeds" even when the console (conhost,
        // older Windows Terminal) silently ignores it, which reported "Copied"
        // while leaving the clipboard empty (issue #497). arboard talks to the
        // Win32 clipboard directly and is authoritative there.
        #[cfg(windows)]
        {
            if arboard::Clipboard::new()
                .and_then(|mut cb| cb.set_text(text.to_string()))
                .is_ok()
            {
                return ClipboardWriteResult::Copied;
            }
            terminal_clipboard_result(copy_to_clipboard_osc52(text))
        }

        // Same class of bug on macOS: Apple Terminal (Terminal.app) silently
        // ignores OSC 52, yet writing the sequence to stdout "succeeds", so we
        // reported "Copied" while leaving the clipboard untouched. NSPasteboard
        // via arboard (with pbcopy as a belt-and-braces fallback) is authoritative
        // for local sessions; OSC 52 remains as the final remote-session fallback.
        #[cfg(target_os = "macos")]
        {
            if arboard::Clipboard::new()
                .and_then(|mut cb| cb.set_text(text.to_string()))
                .is_ok()
            {
                return ClipboardWriteResult::Copied;
            }
            if let Ok(mut child) = std::process::Command::new("pbcopy")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                use std::io::Write;
                if let Some(stdin) = child.stdin.as_mut()
                    && stdin.write_all(text.as_bytes()).is_ok()
                {
                    drop(child.stdin.take());
                    if child.wait().map(|s| s.success()).unwrap_or(false) {
                        return ClipboardWriteResult::Copied;
                    }
                }
            }
            return terminal_clipboard_result(copy_to_clipboard_osc52(text));
        }

        // Linux has the same failure class (issue #504, Kali/X11): wl-copy fails
        // outside Wayland, and many terminals (xterm, older VTE) silently ignore
        // OSC 52 while the stdout write still "succeeds", so the arboard fallback
        // never ran. Prefer native clipboards when a display is available:
        // wl-copy (Wayland), then xclip/xsel (X11, which keep owning the
        // selection), then arboard, and only then OSC 52 for genuinely
        // headless/remote sessions (SSH, Docker, tmux) where the native paths
        // fail fast for lack of a display server.
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            #[cfg(target_os = "android")]
            {
                if clipboard_helper::copy_via_clipboard_helper("termux-clipboard-set", &[], text) {
                    return ClipboardWriteResult::Copied;
                }
                return terminal_clipboard_result(copy_to_clipboard_osc52(text));
            }
            #[cfg(not(target_os = "android"))]
            {
                if clipboard_helper::copy_via_clipboard_helper("wl-copy", &[], text) {
                    return ClipboardWriteResult::Copied;
                }
                // X11: prefer xclip/xsel over arboard. arboard's X11 backend sets the
                // selection on a connection it owns and then closes it when the
                // `Clipboard` is dropped, so the selection owner disappears and the
                // clipboard silently reverts (issue #684) even though `set_text`
                // returned Ok. xclip and xsel fork a background process that keeps
                // owning the selection until a paste, which is what users expect.
                if clipboard_helper::copy_via_clipboard_helper(
                    "xclip",
                    &["-selection", "clipboard"],
                    text,
                ) {
                    return ClipboardWriteResult::Copied;
                }
                if clipboard_helper::copy_via_clipboard_helper(
                    "xsel",
                    &["--clipboard", "--input"],
                    text,
                ) {
                    return ClipboardWriteResult::Copied;
                }
                if arboard::Clipboard::new()
                    .and_then(|mut cb| cb.set_text(text.to_string()))
                    .is_ok()
                {
                    return ClipboardWriteResult::Copied;
                }
                terminal_clipboard_result(copy_to_clipboard_osc52(text))
            }
        }
    }
}

/// Copy to clipboard using the OSC 52 terminal escape sequence. This asks the
/// terminal emulator to set the system clipboard without needing a local
/// display server, making it work over SSH, inside Docker, and under tmux
/// (with `set -g set-clipboard on`). Returns false if stdout is not a TTY.
#[cfg(not(test))]
pub(super) fn copy_to_clipboard_osc52(text: &str) -> bool {
    use base64::Engine as _;
    use std::io::{IsTerminal, Write};

    let out = std::io::stdout();
    if !out.is_terminal() {
        return false;
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    // Keep a large clipboard escape intact when rendering happens concurrently.
    let mut out = out.lock();
    // OSC 52: ESC ] 52 ; c ; <base64> BEL
    let seq = format!("\x1b]52;c;{}\x07", encoded);
    out.write_all(seq.as_bytes()).is_ok() && out.flush().is_ok()
}

/// Try to get an image from the system clipboard.
///
/// Returns `Some((media_type, base64_data))` if an image is available.
/// Uses `wl-paste` on Wayland, `osascript` on macOS, falls back to `arboard::get_image()`.
pub(in crate::alphacode_tui::tui::app) fn clipboard_image() -> Option<(String, String)> {
    use base64::Engine;

    // Try wl-paste first (native Wayland - better image format support)
    // Bounded subprocess reads throughout: a hung selection owner must
    // not wedge the paste thread, and image bytes are capped before the
    // base64 expansion (the download path already caps at 10 MB).
    let wl_types = std::env::var("WAYLAND_DISPLAY").is_ok().then(|| {
        let mut command = std::process::Command::new("wl-paste");
        command.arg("--list-types");
        crate::alphacode_base::platform::command_output_capped(
            &mut command,
            std::time::Duration::from_secs(5),
            64 * 1024,
        )
    });
    if let Some(Ok(output)) = wl_types {
        let types = String::from_utf8_lossy(&output.stdout);
        crate::logging::info(&format!(
            "clipboard_image: wl-paste types: {:?}",
            types.trim()
        ));
        let (mime, wl_type) = if types.lines().any(|t| t.trim() == "image/png") {
            ("image/png", "image/png")
        } else if types.lines().any(|t| t.trim() == "image/jpeg") {
            ("image/jpeg", "image/jpeg")
        } else if types.lines().any(|t| t.trim() == "image/webp") {
            ("image/webp", "image/webp")
        } else if types.lines().any(|t| t.trim() == "image/gif") {
            ("image/gif", "image/gif")
        } else {
            ("", "")
        };

        let img_output = (!mime.is_empty()).then(|| {
            let mut command = std::process::Command::new("wl-paste");
            command.args(["--type", wl_type, "--no-newline"]);
            crate::alphacode_base::platform::command_output_capped(
                &mut command,
                std::time::Duration::from_secs(10),
                16 * 1024 * 1024,
            )
        });
        if let Some(Ok(img_output)) = img_output
            && img_output.status.is_some_and(|status| status.success())
            && !img_output.stdout.is_empty()
        {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&img_output.stdout);
            return Some((mime.to_string(), b64));
        }

        // Fallback: check text/html for <img> tags (Discord copies HTML with image URLs)
        let html_output = types.lines().any(|t| t.trim() == "text/html").then(|| {
            let mut command = std::process::Command::new("wl-paste");
            command.args(["--type", "text/html"]);
            crate::alphacode_base::platform::command_output_capped(
                &mut command,
                std::time::Duration::from_secs(5),
                1024 * 1024,
            )
        });
        if let Some(Ok(html_output)) = html_output
            && html_output.status.is_some_and(|status| status.success())
            && !html_output.stdout.is_empty()
        {
            let html = String::from_utf8_lossy(&html_output.stdout);
            crate::logging::info(&format!(
                "clipboard_image: checking HTML for img tags ({} bytes)",
                html.len()
            ));
            if let Some(url) = extract_image_url(&html) {
                crate::logging::info(&format!(
                    "clipboard_image: found image URL in HTML: {}",
                    crate::alphacode_core::util::truncate_str(&url, 80)
                ));
                if let Some(result) = download_image_url(&url) {
                    return Some(result);
                }
            }
        }
    }

    // macOS: use osascript to check clipboard for images and save as PNG via temp file
    #[cfg(target_os = "macos")]
    {
        let temp_path = std::env::temp_dir().join("alphacode_clipboard.png");
        let script = format!(
            r#"use framework \"AppKit\"
            set pb to current application's NSPasteboard's generalPasteboard()
            set imgClasses to current application's NSArray's arrayWithObject:(current application's NSImage)
            if (pb's canReadObjectForClasses:imgClasses options:(missing value)) then
                set imgList to pb's readObjectsForClasses:imgClasses options:(missing value)
                set img to item 1 of imgList
                set tiffData to img's TIFFRepresentation()
                set bitmapRep to current application's NSBitmapImageRep's imageRepWithData:tiffData
                set pngData to bitmapRep's representationUsingType:(current application's NSBitmapImageFileTypePNG) properties:(missing value)
                pngData's writeToFile:\"{}\" atomically:true
                return \"ok\"
            else
                return \"none\"
            end if"#,
            temp_path.to_string_lossy()
        );
        let mut osascript = std::process::Command::new("osascript");
        osascript.args(["-l", "AppleScript", "-e", &script]);
        if let Ok(output) = crate::alphacode_base::platform::command_output_capped(
            &mut osascript,
            std::time::Duration::from_secs(10),
            64 * 1024,
        ) {
            let result = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if result == "ok" {
                if let Ok(data) = std::fs::read(&temp_path) {
                    let _ = std::fs::remove_file(&temp_path);
                    if !data.is_empty() {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
                        return Some(("image/png".to_string(), b64));
                    }
                }
            }
        }
    }

    // Fallback: arboard (works on X11/XWayland and macOS via NSPasteboard)
    #[cfg(not(target_os = "android"))]
    if let Ok(mut clipboard) = arboard::Clipboard::new()
        && let Ok(img) = clipboard.get_image()
        && let Some(png_data) = encode_rgba_as_png(img.width, img.height, &img.bytes)
    {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png_data);
        return Some(("image/png".to_string(), b64));
    }

    None
}

/// Extract an image URL from text that looks like an HTML img tag or a bare image URL.
/// Returns the URL if found.
pub(in crate::alphacode_tui::tui::app) fn extract_image_url(text: &str) -> Option<String> {
    let trimmed = text.trim();

    // Check for <img src="..."> pattern (Discord web copies)
    if let Some(start) = trimmed.find("<img") {
        if let Some(src_start) = trimmed[start..].find("src=\"") {
            let url_start = start + src_start + 5;
            if let Some(url_end) = trimmed[url_start..].find('"') {
                let url = &trimmed[url_start..url_start + url_end];
                if url.starts_with("http") {
                    return Some(url.to_string());
                }
            }
        }
        if let Some(src_start) = trimmed[start..].find("src='") {
            let url_start = start + src_start + 5;
            if let Some(url_end) = trimmed[url_start..].find('\'') {
                let url = &trimmed[url_start..url_start + url_end];
                if url.starts_with("http") {
                    return Some(url.to_string());
                }
            }
        }
    }

    // Check for bare image URL
    if trimmed.starts_with("http")
        && (trimmed.contains(".png")
            || trimmed.contains(".jpg")
            || trimmed.contains(".jpeg")
            || trimmed.contains(".gif")
            || trimmed.contains(".webp"))
    {
        // Strip query params for extension check but return full URL
        return Some(trimmed.to_string());
    }

    None
}

/// Download an image from a URL and return (media_type, base64_data).
/// Uses curl for simplicity (available on all platforms).
///
/// The URL is pasted/user-supplied, so it goes through the same SSRF guard
/// as `webfetch` before curl ever sees it: loopback, private, link-local,
/// and cloud-metadata targets (by name, literal, or resolved address) are
/// refused. Redirects are *not* followed (no `-L`): a redirect target would
/// bypass the guard, and re-validating each hop by hand is what `webfetch`
/// already does with its own transport. The trade-off is that image hosts
/// which answer with a redirect no longer resolve here; the caller falls
/// back to treating the paste as text. `--proto` pins curl itself to
/// http/https as defence in depth behind the guard's scheme check.
pub(in crate::alphacode_tui::tui::app) fn download_image_url(
    url: &str,
) -> Option<(String, String)> {
    use base64::Engine;

    if crate::tool::webfetch::guard_target_blocking(url).is_err() {
        return None;
    }

    let output = std::process::Command::new("curl")
        .args([
            "-s",
            "--proto",
            "=http,https",
            "--max-time",
            "10",
            "--max-filesize",
            "10000000",
            "--",
            url,
        ])
        .output()
        .ok()?;

    if !output.status.success() || output.stdout.is_empty() {
        return None;
    }

    // Detect image type from magic bytes
    let data = &output.stdout;
    let media_type = if data.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "image/png"
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if data.starts_with(b"GIF8") {
        "image/gif"
    } else if data.starts_with(b"RIFF") && data.len() > 12 && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };

    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    Some((media_type.to_string(), b64))
}

/// Encode raw RGBA pixel data as PNG bytes.
pub(in crate::alphacode_tui::tui::app) fn encode_rgba_as_png(
    width: usize,
    height: usize,
    rgba: &[u8],
) -> Option<Vec<u8>> {
    use image::{ImageBuffer, RgbaImage};
    use std::io::Cursor;

    let img: RgbaImage = ImageBuffer::from_raw(width as u32, height as u32, rgba.to_vec())?;
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .ok()?;
    Some(buf)
}
