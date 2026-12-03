//! Paste.
use super::*;

pub(in crate::alphacode_tui::tui::app) fn consume_paste_trailing_enter() -> bool {
    paste_guard::consume_paste_trailing_enter()
}

pub(in crate::alphacode_tui::tui::app) fn handle_paste(app: &mut App, text: String) {
    if app.transcript_search_is_open() {
        paste_guard::note_paste();
        let query = crate::alphacode_tui_render::single_line_text(&text.replace("\r\n", "\n"));
        app.insert_transcript_search_text(&query);
        return;
    }
    if app.help_scroll.is_some() {
        paste_guard::note_paste();
        app.paste_help_query(&text);
        return;
    }
    // Some Windows terminals deliver both Ctrl+V and the clipboard text. The
    // explicit clipboard read can finish before a coalesced native echo. Match
    // that echo once (including chunked delivery), never an unrelated draft.
    if let Some(mut echo) = app.clipboard_paste_echo.take() {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if echo.at.elapsed() < Duration::from_millis(500)
            && echo.session_id == active_clipboard_session_id(app)
            && echo.cursor == app.cursor_pos
            && echo
                .text
                .get(echo.consumed..)
                .is_some_and(|remaining| remaining.starts_with(&normalized))
        {
            echo.consumed += normalized.len();
            if echo.consumed < echo.text.len() {
                app.clipboard_paste_echo = Some(echo);
            }
            paste_guard::note_paste();
            return;
        }
    }
    paste_guard::note_paste();
    // Count newlines so the paste guard can scale its suppression window for
    // very long pastes that arrive slowly over SSH.
    paste_guard::count_paste_newlines(text.matches('\n').count());
    // Note: clipboard_image() is NOT checked here. Bracketed paste events from the
    // terminal always deliver text. Checking clipboard_image() here caused a bug where
    // text pastes were misidentified as images when the clipboard also had image data
    // (common on Wayland where apps advertise multiple MIME types). Image pasting is
    // handled by explicit clipboard shortcuts instead (Ctrl+V/Alt+V/Cmd+V smart-paste).
    if let Some(paths) = parse_dropped_paths(&text) {
        let item_count = paths.len();
        let mut image_count = 0;
        let mut file_count = 0;

        for (index, path) in paths.into_iter().enumerate() {
            if index > 0 {
                insert_input_text(app, " ");
            }

            if let Some(media_type) = image_media_type(&path)
                && let Ok(data) = std::fs::read(&path)
            {
                attach_image(
                    app,
                    media_type.to_string(),
                    base64::engine::general_purpose::STANDARD.encode(data),
                );
                image_count += 1;
            } else {
                insert_input_text(app, &format_dropped_path(&path, item_count > 1));
                file_count += 1;
            }
        }

        let notice = match (image_count, file_count) {
            (images, 0) => format!(
                "Dropped {images} image{}",
                if images == 1 { "" } else { "s" }
            ),
            (0, files) => format!("Dropped {files} file{}", if files == 1 { "" } else { "s" }),
            (images, files) => format!(
                "Dropped {images} image{} and {files} file{}",
                if images == 1 { "" } else { "s" },
                if files == 1 { "" } else { "s" }
            ),
        };
        app.set_status_notice(notice);
    } else if let Some(url) = super::super::extract_image_url(&text) {
        crate::logging::info(&format!("Downloading image from pasted URL: {}", url));
        app.set_status_notice("Downloading image...");
        let session_id = active_clipboard_session_id(app);
        spawn_blocking_or_thread(move || {
            let content = download_image_url_content(&url).unwrap_or_else(|| {
                ClipboardPasteContent::Error("Failed to download image".to_string())
            });
            publish_clipboard_result(
                session_id,
                ClipboardPasteKind::ImageUrl {
                    fallback_text: Some(text),
                },
                content,
            );
        });
    } else {
        handle_text_paste(app, text);
    }
}

pub(super) fn format_dropped_path(path: &std::path::Path, quote_whitespace: bool) -> String {
    let value = path.to_string_lossy();
    if quote_whitespace && value.chars().any(char::is_whitespace) {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        value.into_owned()
    }
}

pub(super) fn dropped_image_files(text: &str) -> Option<Vec<(String, Vec<u8>)>> {
    let paths = dropped_image_paths_with(text, |path| path.is_file())?;
    paths
        .into_iter()
        .map(|path| {
            let media_type = image_media_type(&path)?;
            let data = std::fs::read(path).ok()?;
            Some((media_type.to_string(), data))
        })
        .collect()
}

pub(super) fn dropped_image_paths_with(
    text: &str,
    is_file: impl FnMut(&std::path::Path) -> bool,
) -> Option<Vec<PathBuf>> {
    // This runs after EVERY printable key. Ordinary drafts (especially compact
    // paste/image tokens) must never reach filesystem metadata calls. An image
    // can only be complete once its extension is present. Keep immediate native
    // terminal drops, but defer arbitrary path detection to paste/submit.
    let candidate = text.trim().trim_matches(['\'', '"']);
    if candidate.is_empty()
        || candidate.contains(['\r', '\n'])
        || candidate.contains(PASTE_PLACEHOLDER)
        || candidate.contains("[image ")
        || candidate.contains("://") && !candidate.starts_with("file://")
        || image_media_type(std::path::Path::new(candidate)).is_none()
        || candidate.chars().any(char::is_whitespace)
            && !(candidate.starts_with(['/', '\\', '.'])
                || candidate.as_bytes().get(1) == Some(&b':')
                || text.trim().starts_with(['\'', '"']))
    {
        return None;
    }
    parse_dropped_paths_with(text, is_file)
}

/// Terminal emulators normally send file drops as bracketed paste, but some send
/// the path as ordinary key events. Promote a complete image-path-only composer
/// value before command/skill routing so an absolute `/...` path is never treated
/// as a slash command.
pub(in crate::alphacode_tui::tui::app) fn promote_dropped_images(app: &mut App) -> bool {
    let Some(images) = dropped_image_files(&app.input) else {
        return false;
    };
    let count = images.len();
    app.input.clear();
    app.cursor_pos = 0;
    for (media_type, data) in images {
        attach_image(
            app,
            media_type,
            base64::engine::general_purpose::STANDARD.encode(data),
        );
    }
    app.set_status_notice(format!(
        "Dropped {count} image{}",
        if count == 1 { "" } else { "s" }
    ));
    true
}

pub(in crate::alphacode_tui::tui::app) fn parse_dropped_paths(text: &str) -> Option<Vec<PathBuf>> {
    parse_dropped_paths_with(text, |path| path.is_file())
}

pub(super) fn parse_dropped_paths_with(
    text: &str,
    mut is_file: impl FnMut(&std::path::Path) -> bool,
) -> Option<Vec<PathBuf>> {
    // A paste may contain megabytes of source or logs. Keep path parsing
    // and filesystem probes bounded before treating it as ordinary text.
    const MAX_DROP_BYTES: usize = 128 * 1024;
    if text.len() > MAX_DROP_BYTES {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let literal_path = std::path::Path::new(trimmed);
    if is_file(literal_path) {
        return Some(vec![literal_path.to_path_buf()]);
    }

    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            token.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            // A backslash is only an escape when it escapes a meaningful char
            // (space, backslash, or a quote). On Windows a backslash is also a
            // path separator (`C:\Users\...`), so `\U` must pass through as a
            // literal backslash, not be consumed as an escape.
            let next = chars.peek().copied();
            if matches!(next, Some('\\') | Some('\'') | Some('"'))
                || next.is_some_and(char::is_whitespace)
            {
                escaped = true;
            } else {
                token.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            } else {
                token.push(ch);
            }
        } else if ch.is_whitespace() && quote.is_none() {
            if !token.is_empty() {
                tokens.push(std::mem::take(&mut token));
            }
        } else {
            token.push(ch);
        }
    }
    if escaped || quote.is_some() {
        return None;
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    if tokens.is_empty() {
        return None;
    }

    tokens
        .into_iter()
        .map(|token| {
            let path = if token.starts_with("file://") {
                url::Url::parse(&token).ok()?.to_file_path().ok()?
            } else {
                PathBuf::from(token)
            };
            is_file(&path).then_some(path)
        })
        .collect()
}

pub(super) fn is_inline_word_paste(text: &str) -> bool {
    text.len() <= 64
        && text.chars().any(char::is_alphanumeric)
        && text
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

pub(in crate::alphacode_tui::tui::app) fn handle_text_paste(app: &mut App, text: String) {
    if text.is_empty() {
        return;
    }

    if is_inline_word_paste(&text) && !app.input.trim_start().starts_with(['/', '!']) {
        insert_input_text(app, &text);
        return;
    }

    // Fold larger or structured text into a single composer item. The
    // original text is restored on explicit submit; file and image drops are
    // handled separately.
    insert_input_text(app, PASTE_PLACEHOLDER);
    // Register the payload against the placeholder that was actually
    // inserted, located from the text itself. Computing the position as
    // `cursor_pos - PASTE_PLACEHOLDER.len()` assumed the insertion always
    // advanced the cursor by exactly the placeholder length; if an
    // insertion path ever swallows or shifts it (selection replacement,
    // picker separator insertion), that subtraction underflows in debug
    // builds and registers the payload at a corrupt position in release
    // builds, silently losing the pasted text on submit.
    let placeholder_start = app
        .input
        .get(..app.cursor_pos)
        .and_then(|before_cursor| before_cursor.rfind(PASTE_PLACEHOLDER))
        .filter(|start| start + PASTE_PLACEHOLDER.len() == app.cursor_pos);
    match placeholder_start {
        Some(start) => app.pasted_contents.insert(start, text),
        None => {
            // The placeholder never landed: keep the pasted text as literal
            // input rather than dropping it.
            insert_input_text(app, &text);
        }
    }
    app.set_status_notice("Paste folded · Alt+Shift+E to edit at cursor");
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_clipboard_paste_completed(
        &mut self,
        result: ClipboardPasteCompleted,
    ) -> bool {
        if self.active_client_session_id() != Some(result.session_id.as_str()) {
            return false;
        }

        let native_echo_expected = matches!(result.kind, ClipboardPasteKind::Smart)
            && std::mem::take(&mut self.clipboard_paste_native_echo_expected);
        let draft = if matches!(result.kind, ClipboardPasteKind::Smart) {
            self.clipboard_paste_draft.take()
        } else {
            None
        };

        match result.content {
            ClipboardPasteContent::Image {
                media_type,
                base64_data,
            } => {
                attach_image(self, media_type, base64_data);
                true
            }
            ClipboardPasteContent::Text(text) => {
                paste_guard::note_paste();
                paste_guard::count_paste_newlines(text.matches('\n').count());
                let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                let mut echoed_prefix = 0;
                // Reconcile terminal delivery regardless of whether the OS
                // clipboard read wins the race or native text arrives first.
                if let Some((_, before, cursor)) = draft
                    && before.is_char_boundary(cursor)
                    && self.input.starts_with(&before[..cursor])
                    && self.input.ends_with(&before[cursor..])
                    && self.input.len() >= before.len()
                {
                    let end = self.input.len() - (before.len() - cursor);
                    let inserted = self.input[cursor..end].to_string();
                    let tokens = inserted.matches(PASTE_PLACEHOLDER).count();
                    let token_text = self
                        .pasted_contents
                        .text_in_token_range(&self.input, cursor..end);
                    let token_delivery = token_text.is_some();
                    let native = token_text.unwrap_or_else(|| inserted.clone());
                    let native = native.replace("\r\n", "\n").replace('\r', "\n");
                    if !native.is_empty()
                        && (native == normalized
                            || (token_delivery && normalized.starts_with(&native)))
                    {
                        if native == normalized
                            && ((tokens == 1 && token_delivery)
                                || (!token_delivery && is_inline_word_paste(&text)))
                        {
                            return true;
                        }
                        self.remember_input_undo_state();
                        self.replace_input_range(cursor..end, "");
                        self.cursor_pos = cursor;
                        echoed_prefix = native.len();
                    }
                }
                handle_text_paste(self, text);
                self.clipboard_paste_echo = (native_echo_expected
                    && echoed_prefix < normalized.len())
                .then(|| ClipboardPasteEcho {
                    at: Instant::now(),
                    text: normalized,
                    consumed: echoed_prefix,
                    cursor: self.cursor_pos,
                    session_id: active_clipboard_session_id(self),
                });
                true
            }
            ClipboardPasteContent::Empty => {
                match result.kind {
                    ClipboardPasteKind::Smart => {
                        self.set_status_notice("No text or image in clipboard");
                    }
                    ClipboardPasteKind::ImageOnly => {
                        self.set_status_notice("No image in clipboard")
                    }
                    ClipboardPasteKind::ImageUrl { fallback_text } => {
                        if let Some(text) = fallback_text {
                            handle_text_paste(self, text);
                        } else {
                            self.set_status_notice("Failed to download image");
                        }
                    }
                }
                true
            }
            ClipboardPasteContent::Error(message) => {
                if let ClipboardPasteKind::ImageUrl {
                    fallback_text: Some(text),
                } = result.kind
                {
                    self.set_status_notice(message);
                    handle_text_paste(self, text);
                } else {
                    self.set_status_notice(message);
                }
                true
            }
        }
    }
}

/// Strip terminal escape-sequence remnants from text headed for the composer.
///
/// Mouse reporting, bracketed paste, and focus events all arrive as CSI
/// sequences. When a read is torn mid-sequence (a fast wheel flick split across
/// two reads, a loaded machine, a slow SSH link), the terminal-event parser can
/// resynchronize partway through and hand the tail of the sequence back as
/// ordinary text, which then lands in the draft as noise like `[<65;50;24M`
/// (issue #540). Whether that happens depends on the terminal and on timing, so
/// rather than rely on the parser never mis-syncing, drop the remnants at the
/// single insertion boundary every input path shares.
///
/// Deliberately conservative: only ESC-introduced sequences and bare CSI-shaped
/// runs are removed, plus C0 control characters other than tab and newline.
///
/// A *bare* run (one whose ESC introducer was consumed by the torn read) is only
/// stripped when it looks unmistakably like a terminal report: `[`, at least one
/// parameter byte, and a final byte that terminals actually emit for the
/// sequences we enable (`M`/`m` mouse, `~` bracketed paste and special keys,
/// `R` cursor position, `I`/`O` focus). This is what keeps ordinary typed text
/// such as `array[0]`, `list[1]`, or `[TODO]` intact, since `]` and letters like
/// `O` only qualify with a preceding numeric parameter for the specific finals
/// listed. Anything else is left alone: a missed remnant is cosmetic, whereas
/// eating a user's real characters is not.
pub(in crate::alphacode_tui::tui::app) fn strip_terminal_control_sequences(
    text: &str,
) -> std::borrow::Cow<'_, str> {
    let looks_suspicious = text
        .chars()
        .any(|ch| ch == '\x1b' || ch == '\u{9b}' || (ch.is_control() && ch != '\t' && ch != '\n'));
    let has_csi_run = text.contains("\x1b[") || text.contains('\u{9b}') || {
        let bytes = text.as_bytes();
        bytes.iter().enumerate().any(|(index, byte)| {
            *byte == b'[' && bare_terminal_report_length(&bytes[index..]).is_some()
        })
    };
    if !looks_suspicious && !has_csi_run {
        return std::borrow::Cow::Borrowed(text);
    }

    let bytes = text.as_bytes();
    let mut cleaned = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        // ESC-introduced sequence: skip the introducer, then the body.
        if byte == 0x1b {
            index += 1;
            if index < bytes.len() && bytes[index] == b'[' {
                // CSI sequence: parameter bytes, intermediate bytes, final byte.
                match csi_run_length(&bytes[index..]) {
                    Some(len) => index += len,
                    // Unterminated: the rest is a truncated sequence, drop it.
                    None => index = bytes.len(),
                }
            } else if index < bytes.len()
                && matches!(bytes[index], b']' | b'P' | b'X' | b'^' | b'_')
            {
                // OSC (ESC ]), DCS (ESC P), SOS (ESC X), PM (ESC ^), APC (ESC _):
                // string sequences terminated by BEL (\x07) or ST (ESC \).
                index += 1;
                index = osc_string_end(bytes, index);
            }
            // Any other byte after ESC is left in place. A lone ESC is a
            // remnant (it is what a torn read or Windows VT input leaves behind
            // before ordinary text), and a two-character escape such as ESC O
            // shares its final byte range with printable ASCII. Consuming the
            // next byte unconditionally therefore deleted the first character
            // of a paste that a stray ESC preceded: `ESC` + "try to hunt
            // something" became "ry to hunt something" (issue #37). Dropping
            // only the ESC means the worst case is a single stray letter from a
            // genuinely torn multi-byte escape, never silent loss of the user's
            // text. The `[` and string-introducer branches above still consume
            // their bodies, so real remnants are removed as before.
            continue;
        }
        // 8-bit CSI introducer (UTF-8 encoded U+009B).
        if byte == 0xc2 && bytes.get(index + 1) == Some(&0x9b) {
            // 8-bit CSI introducer (U+009B).
            index += 2;
            if bytes.get(index) == Some(&b'[') {
                match csi_run_length(&bytes[index..]) {
                    Some(len) => index += len,
                    None => index = bytes.len(),
                }
            }
            continue;
        }
        // 8-bit OSC/DCS/... introducer (U+009D = C1 OSC).
        if byte == 0xc2 && bytes.get(index + 1) == Some(&0x9d) {
            index += 2;
            index = osc_string_end(bytes, index);
            continue;
        }
        // A bare report-shaped run left behind by a torn read.
        if byte == b'['
            && let Some(len) = bare_terminal_report_length(&bytes[index..])
        {
            index += len;
            continue;
        }
        // Drop stray C0 controls; keep tab and newline, which are meaningful.
        if byte < 0x20 && byte != b'\t' && byte != b'\n' {
            index += 1;
            continue;
        }
        // Copy one whole UTF-8 character.
        let char_len = text[index..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
        cleaned.push_str(&text[index..index + char_len]);
        index += char_len;
    }

    std::borrow::Cow::Owned(cleaned)
}

/// Length of a CSI run starting at `bytes[0]` (the `[`), including its final
/// byte, or `None` when the run is unterminated.
///
/// A CSI body is parameter bytes `0x30..=0x3f`, then intermediate bytes
/// `0x20..=0x2f`, then one final byte `0x40..=0x7e`.
pub(super) fn csi_run_length(bytes: &[u8]) -> Option<usize> {
    debug_assert_eq!(bytes.first(), Some(&b'['));
    let mut index = 1usize;
    while index < bytes.len() && (0x30..=0x3f).contains(&bytes[index]) {
        index += 1;
    }
    while index < bytes.len() && (0x20..=0x2f).contains(&bytes[index]) {
        index += 1;
    }
    let final_byte = *bytes.get(index)?;
    if (0x40..=0x7e).contains(&final_byte) {
        Some(index + 1)
    } else {
        None
    }
}

/// Length of a bare (ESC-less) run that is unmistakably a terminal report, or
/// `None` when the run could plausibly be text the user typed.
///
/// Requires at least one parameter byte and one of the final bytes emitted by
/// the reporting modes alphacode enables, so `array[0]` and `[TODO]` are left alone
/// while `[<65;50;24M` and `[200~` are recognized.
///
/// Exception: bare focus reports `[I` (focus-in) and `[O` (focus-out) carry
/// *no* parameter bytes by design (they are `ESC[I` / `ESC[O` with the ESC
/// torn off by a split read or a multiplexer). Those two are stripped even
/// with empty params because they are virtually never intentional user input
/// and otherwise leak into the draft as `[I[O[I[O...` when switching terminal
/// tabs/windows.
pub(super) fn bare_terminal_report_length(bytes: &[u8]) -> Option<usize> {
    debug_assert_eq!(bytes.first(), Some(&b'['));
    let len = csi_run_length(bytes)?;
    let params = &bytes[1..len - 1];
    let final_byte = bytes[len - 1];
    // Focus reports have no params by spec — strip them bare.
    if params.is_empty() {
        return matches!(final_byte, b'I' | b'O').then_some(len);
    }
    // Mouse/paste/cursor/focus reports carry digits, `;`, and an optional
    // leading `<`. Reject anything with other parameter bytes.
    if !params
        .iter()
        .all(|byte| byte.is_ascii_digit() || *byte == b';' || *byte == b'<')
    {
        return None;
    }
    const REPORT_FINALS: [u8; 6] = *b"Mm~RIO";
    REPORT_FINALS.contains(&bytes[len - 1]).then_some(len)
}

/// Advance past an OSC/DCS/SOS/PM/APC string payload starting at `start`.
/// Returns the index one past the terminator (BEL or ST). If the string is
/// unterminated, returns `bytes.len()` to drop the trailing fragment.
pub(super) fn osc_string_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            // BEL terminates the string.
            0x07 => return i + 1,
            // ESC may start ST (ESC \).
            0x1b if i + 1 < bytes.len() && bytes[i + 1] == b'\\' => return i + 2,
            _ => i += 1,
        }
    }
    // Unterminated: consume the rest as a truncated sequence.
    bytes.len()
}

pub(in crate::alphacode_tui::tui::app) fn insert_input_text(app: &mut App, text: &str) {
    if text.is_empty() {
        return;
    }

    // Drop terminal escape remnants before they can land in the draft (#540).
    let sanitized = strip_terminal_control_sequences(text);
    let text: &str = &sanitized;
    if text.is_empty() {
        return;
    }

    // Composer insertions should behave the same in local and remote modes.
    // Unless the user explicitly enabled typing scroll lock, beginning or
    // continuing a draft resumes tail-follow before the input height can change.
    // Keeping this at the shared insertion boundary also covers paste and
    // Shift+Enter, rather than relying on individual key dispatchers to remember
    // to reconcile the transcript viewport.
    app.follow_chat_bottom_for_typing();

    // Preserve the entire pre-edit draft before removing a selection, so
    // replacement (including paste) is a single reversible editing action.
    let replacing_selection = app.input_selection_range().is_some();
    if replacing_selection {
        app.remember_input_undo_state();
    }
    app.take_input_selection_for_insert();

    let at_end = app.cursor_pos == app.input.len();

    // A habitual space typed after an auto-inserted picker separator would
    // only add noise. Swallow it so command + space + filter still produces
    // a single separator.
    if text == " " && at_end && matches!(app.input.trim_start(), "/login " | "/model " | "/models ")
    {
        return;
    }

    if !replacing_selection {
        app.remember_input_undo_state();
    }

    // After a picker command is fully typed (or completed without a trailing
    // space), the next printable character starts its filter. Insert the
    // separator instead of extending the command token and closing the picker.
    if at_end
        && matches!(app.input.trim_start(), "/login" | "/model" | "/models")
        && !text.starts_with(char::is_whitespace)
    {
        app.input.push(' ');
        app.cursor_pos = app.input.len();
    }

    app.replace_input_range(app.cursor_pos..app.cursor_pos, text);
    app.cursor_pos += text.len();

    // Typing the final command character immediately arms picker filtering.
    // Without this, users can keep typing the command token or press Enter
    // without realizing the visible picker is ready to filter.
    if app.cursor_pos == app.input.len()
        && matches!(app.input.trim_start(), "/login" | "/model" | "/models")
        && !app.input.ends_with(' ')
    {
        app.input.push(' ');
        app.cursor_pos = app.input.len();
    }

    app.reset_tab_completion();
    app.sync_model_picker_preview_from_input();
}

pub(in crate::alphacode_tui::tui::app) fn handle_text_input(app: &mut App, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }

    paste_guard::note_text_edit();

    let onboarding_suggestions = matches!(
        app.onboarding_phase(),
        Some(crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase::Suggestions)
    );
    if app.input.is_empty() && !app.is_processing && onboarding_suggestions {
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && let Some(digit) = c.to_digit(10)
        {
            let suggestions = app.suggestion_prompts();
            let idx = digit as usize;
            if idx >= 1 && idx <= suggestions.len() {
                let (_label, prompt) = &suggestions[idx - 1];
                if !prompt.starts_with('/') {
                    app.remember_input_undo_state();
                    app.input = prompt.clone();
                    app.cursor_pos = app.input.len();
                    app.follow_chat_bottom_for_typing();
                    app.submit_input();
                    return true;
                }
            }
        }
    }

    insert_input_text(app, text);
    // promote_dropped_images is deliberately NOT called here: it runs on every
    // keystroke (this path) and on Enter/submit (handle_enter, submit_input).
    // Dropping it from typing keeps the per-key path allocation-free and avoids
    // repeated path.is_file() stat() calls. Image-path promotion still happens
    // at submit time before command/skill routing.
    true
}

pub(in crate::alphacode_tui::tui::app) fn expand_paste_placeholders(
    app: &mut App,
    input: &str,
) -> String {
    if app.pasted_contents.is_empty() {
        return input.to_string();
    }
    if !input.contains(PASTE_PLACEHOLDER) {
        // The user removed or cleared the pasted token. Drop its backing text
        // so the next ordinary prompt cannot inherit an abandoned paste.
        app.pasted_contents.clear();
        return input.to_string();
    }

    app.pasted_contents.expand(input)
}
