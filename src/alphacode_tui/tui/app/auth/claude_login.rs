//! Claude login.
use super::*;

impl App {
    pub(super) fn start_claude_login(&mut self) {
        let label = crate::alphacode_base::auth::claude::login_target_label(None)
            .unwrap_or_else(|_| crate::alphacode_base::auth::claude::primary_account_label());
        self.start_claude_login_for_account(&label);
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn start_claude_login_for_account(
        &mut self,
        label: &str,
    ) {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};

        let verifier: String = {
            use rand::Rng;
            const CHARSET: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
            let mut rng = rand::rng();
            (0..64)
                .map(|_| {
                    let idx = rng.random_range(0..CHARSET.len());
                    CHARSET[idx] as char
                })
                .collect()
        };

        let mut hasher = Sha256::new();
        hasher.update(verifier.as_bytes());
        let hash = hasher.finalize();
        let challenge = URL_SAFE_NO_PAD.encode(hash);

        // Try a loopback callback first so the user never has to copy/paste the
        // authorization code (mirrors the OpenAI/Gemini flows). Claude uses the
        // PKCE verifier as the OAuth `state`, so we wait for that on the
        // listener. If binding fails we fall back to manual paste with the
        // hosted redirect page.
        let callback_listener = crate::alphacode_base::auth::oauth::bind_callback_listener(0).ok();
        let callback_port = callback_listener
            .as_ref()
            .and_then(|l| l.local_addr().ok())
            .map(|addr| addr.port());
        let callback_available = callback_listener.is_some() && callback_port.is_some();

        let (auth_url, redirect_uri) = match callback_port {
            Some(port) if callback_available => {
                let redirect_uri = format!("http://localhost:{}/callback", port);
                let auth_url = crate::alphacode_base::auth::oauth::claude_auth_url(
                    &redirect_uri,
                    &challenge,
                    &verifier,
                );
                (auth_url, redirect_uri)
            }
            _ => {
                let redirect_uri =
                    crate::alphacode_base::auth::oauth::claude::REDIRECT_URI.to_string();
                let auth_url = crate::alphacode_base::auth::oauth::claude_auth_url(
                    &redirect_uri,
                    &challenge,
                    &verifier,
                );
                (auth_url, redirect_uri)
            }
        };
        let qr_section = crate::login_qr::markdown_section_for_tui(
            &auth_url,
            "Scan this on another device if this machine has no browser:",
        )
        .map(|section| format!("\n\n{section}"))
        .unwrap_or_default();

        let browser_opened = Self::open_auth_browser(&auth_url);
        let preflight = Self::record_oauth_preflight(
            "claude",
            browser_opened,
            callback_port.map(|p| format!("localhost:{}", p)).as_deref(),
            Some(callback_available),
        );

        // Spawn the loopback waiter. On success it publishes LoginCompleted just
        // like the manual paste path, so onboarding and account UI react
        // identically.
        if let (Some(listener), true) = (callback_listener, callback_available) {
            let verifier_clone = verifier.clone();
            let label_clone = label.to_string();
            let redirect_clone = redirect_uri.clone();
            tokio::spawn(async move {
                match Self::claude_login_callback(
                    verifier_clone,
                    label_clone,
                    redirect_clone,
                    listener,
                )
                .await
                {
                    Ok(msg) => {
                        crate::logging::info(&format!("Claude login: {}", msg));
                        Bus::global().publish(BusEvent::LoginCompleted(LoginCompleted {
                            provider: "claude".to_string(),
                            success: true,
                            message: msg,
                        }));
                    }
                    Err(e) => {
                        crate::logging::info(&format!(
                            "Claude automatic callback did not complete: {}",
                            e
                        ));
                    }
                }
            });
        }

        let callback_line = if callback_available {
            "Waiting for the browser callback... (this completes automatically)\n".to_string()
        } else {
            "After logging in, copy the callback URL or authorization code and paste it here.\n"
                .to_string()
        };

        self.push_display_message(DisplayMessage::system(format!(
            "Claude OAuth Login (account: {})\n\n\
             Opening browser for authentication...\n\n\
             If the browser didn't open, visit:\n{}\n\n\
             {}{}{}\
             Or paste the full callback URL or authorization code here to finish from another device. Type /cancel to abort.{}",
            label,
            auth_url,
            if preflight.is_empty() {
                String::new()
            } else {
                format!("{}\n", preflight)
            },
            callback_line,
            if preflight.is_empty() {
                String::new()
            } else {
                "Manual-safe fallback is already active here.\n".to_string()
            },
            qr_section
        )));
        if callback_available {
            self.set_status_notice(format!("Login [{}]: waiting...", label));
        } else {
            self.set_status_notice(format!("Login [{}]: paste code...", label));
        }
        self.begin_pending_login(PendingLogin::ClaudeAccount {
            verifier,
            label: label.to_string(),
            redirect_uri: if callback_available {
                Some(redirect_uri)
            } else {
                None
            },
        });
    }
}

impl App {
    pub(super) async fn claude_login_callback(
        verifier: String,
        label: String,
        redirect_uri: String,
        listener: tokio::net::TcpListener,
    ) -> Result<String, String> {
        // Claude uses the PKCE verifier as the OAuth `state` value.
        let code = tokio::time::timeout(
            std::time::Duration::from_secs(300),
            crate::alphacode_base::auth::oauth::wait_for_callback_async_on_listener(
                listener, &verifier,
            ),
        )
        .await
        .map_err(|_| "Login timed out after 5 minutes. Please try again.".to_string())?
        .map_err(|e| format!("Callback failed: {}", e))?;

        Self::claude_token_exchange(verifier, code, &label, Some(redirect_uri)).await
    }
}

impl App {
    pub(super) async fn claude_token_exchange(
        verifier: String,
        input: String,
        label: &str,
        redirect_uri: Option<String>,
    ) -> Result<String, String> {
        let fallback_redirect_uri = redirect_uri.unwrap_or_else(|| {
            crate::alphacode_base::auth::oauth::claude::REDIRECT_URI.to_string()
        });
        let redirect_uri = crate::alphacode_base::auth::oauth::claude_redirect_uri_for_input(
            input.trim(),
            &fallback_redirect_uri,
        );
        let oauth_tokens = crate::alphacode_base::auth::oauth::exchange_claude_code(
            &verifier,
            input.trim(),
            &redirect_uri,
        )
        .await
        .map_err(|e| e.to_string())?;

        crate::alphacode_base::auth::oauth::save_claude_tokens_for_account(&oauth_tokens, label)
            .map_err(|e| format!("Failed to save tokens: {}", e))?;

        let profile_suffix =
            match crate::alphacode_base::auth::oauth::update_claude_account_profile(
                label,
                &oauth_tokens.access_token,
            )
            .await
            {
                Ok(Some(email)) => format!(" (email: {})", mask_email(&email)),
                Ok(None) => String::new(),
                Err(e) => {
                    crate::logging::warn(&format!(
                        "Claude login [{}] profile fetch failed: {}",
                        label, e
                    ));
                    String::new()
                }
            };

        Ok(format!(
            "Successfully logged in to Claude! (account: {}){}",
            label, profile_suffix
        ))
    }
}
