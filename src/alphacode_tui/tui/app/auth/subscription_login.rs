//! Subscription login.
use super::*;

impl App {
    pub(super) fn start_alphacode_login(&mut self) {
        self.push_display_message(DisplayMessage::system(
            "Alphacode Account Login\n\nRequesting a secure browser approval flow. No email or API key will be requested in the terminal."
                .to_string(),
        ));
        self.set_status_notice("Alphacode account: requesting browser approval");
        let session_id = self.session.id.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.push_display_message(DisplayMessage::error(
                "Alphacode account login requires the async runtime.".to_string(),
            ));
            return;
        };
        handle.spawn(async move {
            use crate::alphacode_tui::subscription_api::{
                ActivationOutcome, PollingBackoff, TokenPollOutcome,
            };
            use std::time::Duration;

            let publish = |message: String, status: &'static str| {
                crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                    crate::bus::UiActivity::background(
                        Some(session_id.clone()),
                        message,
                        Some(status),
                    ),
                ));
            };
            let client = crate::provider::shared_http_client();
            let api_base = crate::subscription_api::configured_api_base();
            let device = match crate::subscription_api::request_device_authorization(
                &client,
                &api_base,
                Some(crate::subscription_catalog::AlphacodeTier::Pro),
            )
            .await
            {
                Ok(device) => device,
                Err(error) => {
                    publish(
                        format!(
                            "Alphacode Account Login\n\nCould not start browser approval: {}\n\nRetry /account alphacode login. No credential was saved.",
                            error
                        ),
                        "Alphacode account login failed",
                    );
                    return;
                }
            };

            let opened = App::open_auth_browser(&device.verification_uri_complete);
            publish(
                format!(
                    "Alphacode Account Login\n\n{}\n\nApprove the request in the same browser. Alphacode is waiting for the single-use exchange.{}",
                    device.verification_uri_complete,
                    if opened {
                        ""
                    } else {
                        "\n\nThe browser could not be opened automatically. Open the public URL above manually."
                    }
                ),
                "Alphacode account: waiting for browser approval",
            );

            let approved = {
                let deadline = tokio::time::Instant::now()
                    + Duration::from_secs(device.expires_in.max(device.interval));
                let mut backoff = PollingBackoff::new(Duration::from_secs(device.interval));
                loop {
                    let delay = backoff.delay();
                    if tokio::time::Instant::now() + delay >= deadline {
                        break Err("Browser approval timed out. No credential was saved.".to_string());
                    }
                    tokio::time::sleep(delay).await;
                    match crate::subscription_api::poll_device_token_once(
                        &client,
                        &api_base,
                        &device.device_code,
                    )
                    .await
                    {
                        Ok(TokenPollOutcome::Pending) => backoff.on_pending(),
                        Ok(TokenPollOutcome::SlowDown { retry_after }) => {
                            backoff.on_slow_down(retry_after)
                        }
                        Ok(TokenPollOutcome::Approved(key)) => break Ok(key),
                        Ok(TokenPollOutcome::Expired) => break Err(
                            "The browser approval expired or was already exchanged. Start a new login."
                                .to_string(),
                        ),
                        Ok(TokenPollOutcome::Denied) => break Err(
                            "Alphacode account login was canceled or denied in the browser."
                                .to_string(),
                        ),
                        Err(error) if error.is_temporary() => backoff.on_offline_error(),
                        Err(error) => break Err(error.to_string()),
                    }
                }
            };
            let approved = match approved {
                Ok(approved) => approved,
                Err(error) => {
                    publish(
                        format!("Alphacode Account Login\n\n{error}\n\nRetry /account alphacode login."),
                        "Alphacode account login stopped",
                    );
                    return;
                }
            };

            if let Err(error) = crate::subscription_catalog::persist_account_credentials(
                &approved.api_key,
                Some(&approved.account_id),
                Some(&approved.email),
                Some(&approved.tier),
            ) {
                publish(
                    format!("Alphacode Account Login\n\nBrowser approval succeeded, but secure credential persistence failed: {error}"),
                    "Alphacode account credential save failed",
                );
                return;
            }
            crate::alphacode_base::auth::AuthStatus::invalidate_cache();
            publish(
                format!(
                    "Alphacode Account Approved\n\nSigned in as {}. The key is stored with owner-only permissions. Waiting for an active paid plan on /v1/me...",
                    approved.email
                ),
                "Alphacode account: waiting for plan activation",
            );

            match crate::subscription_api::poll_for_paid_activation(
                &client,
                &api_base,
                &approved.api_key,
                crate::subscription_api::ACTIVATION_TIMEOUT,
                Duration::from_secs(device.interval.max(2)),
            )
            .await
            {
                ActivationOutcome::Active(me) => publish(
                    format!(
                        "Alphacode Account Ready\n\n{} is active for {}.\n\nStatus: /account alphacode status\nManage: /account alphacode manage\nLogout: /account alphacode logout",
                        me.parsed_tier()
                            .map(|tier| tier.display_name().to_string())
                            .unwrap_or(me.tier),
                        me.email
                    ),
                    "Alphacode account plan active",
                ),
                ActivationOutcome::Canceled(_) => publish(
                    "Alphacode Account Login\n\nCheckout was canceled. The valid account key remains saved, but no paid plan is active.\n\nStatus: /account alphacode status\nManage: /account alphacode manage\nLogout: /account alphacode logout".to_string(),
                    "Alphacode account plan not active",
                ),
                ActivationOutcome::TimedOut { last_error_was_offline } => publish(
                    format!(
                        "Alphacode Account Login\n\nPlan activation was not confirmed before timeout{}. The valid account key remains saved.\n\nStatus: /account alphacode status\nManage: /account alphacode manage\nLogout: /account alphacode logout",
                        if last_error_was_offline { " because the API remained unreachable" } else { "" }
                    ),
                    "Alphacode account activation pending",
                ),
                ActivationOutcome::Revoked | ActivationOutcome::Denied => {
                    let _ = crate::subscription_catalog::clear_account_credentials();
                    publish(
                        "Alphacode Account Login\n\nThe issued key was revoked or denied during activation checks. Local credentials were cleared. Retry /account alphacode login.".to_string(),
                        "Alphacode account key rejected",
                    );
                }
            }
        });
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn open_alphacode_account_management(&mut self) {
        let url = crate::subscription_catalog::ALPHACODE_ACCOUNT_URL;
        let opened = Self::open_auth_browser(url);
        self.push_display_message(DisplayMessage::system(format!(
            "Alphacode Account Management\n\n{}{}",
            url,
            if opened {
                "\n\nOpened in your browser."
            } else {
                "\n\nThe browser could not be opened automatically. Open the public URL above manually."
            }
        )));
        self.set_status_notice("Alphacode account management");
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn start_alphacode_account_logout(&mut self) {
        self.set_status_notice("Alphacode account: logging out");
        let session_id = self.session.id.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            let result = crate::subscription_catalog::clear_account_credentials();
            match result {
                Ok(()) => self.push_display_message(DisplayMessage::system(
                    "Alphacode account credentials and cache were cleared locally. Remote revocation could not be attempted without the async runtime."
                        .to_string(),
                )),
                Err(error) => self.push_display_message(DisplayMessage::error(format!(
                    "Failed to clear local Alphacode account credentials: {error}"
                ))),
            }
            return;
        };
        handle.spawn(async move {
            let api_key = crate::subscription_catalog::configured_api_key();
            let remote = if let Some(api_key) = api_key.as_deref() {
                crate::subscription_api::revoke_current_key(
                    &crate::provider::shared_http_client(),
                    &crate::subscription_api::configured_api_base(),
                    api_key,
                )
                .await
            } else {
                Ok(())
            };
            let local = crate::subscription_catalog::clear_account_credentials();
            crate::alphacode_base::auth::AuthStatus::invalidate_cache();
            let message = match local {
                Err(error) => format!(
                    "Alphacode Account Logout\n\nFailed to securely clear local credentials: {error}"
                ),
                Ok(()) => match (api_key.is_some(), remote) {
                    (false, _) => "Alphacode Account Logout\n\nNo local credential was present. Local account cache is clear.".to_string(),
                    (true, Ok(())) => "Alphacode Account Logout\n\nThe current key was revoked. Local credentials and account cache were securely cleared.".to_string(),
                    (true, Err(crate::subscription_api::AccountApiError::Unauthorized)) => "Alphacode Account Logout\n\nThe key was already revoked. Local credentials and account cache were securely cleared.".to_string(),
                    (true, Err(crate::subscription_api::AccountApiError::Offline(_))) => "Alphacode Account Logout\n\nLocal credentials and account cache were securely cleared. The API was offline, so remote revocation could not be confirmed.".to_string(),
                    (true, Err(error)) => format!("Alphacode Account Logout\n\nLocal credentials and account cache were securely cleared. Remote revocation could not be confirmed: {error}"),
                },
            };
            crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                crate::bus::UiActivity::background(
                    Some(session_id),
                    message,
                    Some("Alphacode account logout complete"),
                ),
            ));
        });
    }
}
