#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WsAuth {
    pub(super) token: String,
    pub(super) source: WsAuthSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WsAuthSource {
    Header,
    Query,
}

#[expect(
    clippy::result_large_err,
    reason = "Tungstenite handshake APIs require returning ErrorResponse directly"
)]
pub(super) fn extract_ws_auth(
    request: &tokio_tungstenite::tungstenite::handshake::server::Request,
) -> std::result::Result<WsAuth, tokio_tungstenite::tungstenite::handshake::server::ErrorResponse> {
    let header_token = match request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
    {
        Some(auth) => Some(parse_bearer_token(auth).ok_or_else(|| {
            ws_error_response(
                401,
                "Unauthorized",
                "Authorization must be 'Bearer <token>'",
            )
        })?),
        None => None,
    };
    let query_token = request.uri().query().and_then(parse_query_token);

    let (token, source) = match (header_token, query_token) {
        (Some(header), Some(query)) if header != query => {
            return Err(ws_error_response(
                401,
                "Unauthorized",
                "Conflicting auth token sources",
            ));
        }
        (Some(header), _) => (header, WsAuthSource::Header),
        (None, Some(query)) => (query, WsAuthSource::Query),
        (None, None) => {
            return Err(ws_error_response(
                401,
                "Unauthorized",
                "Missing Authorization header or token query parameter",
            ));
        }
    };

    if !is_valid_hex_token(token) {
        return Err(ws_error_response(
            401,
            "Unauthorized",
            "Malformed auth token",
        ));
    }

    Ok(WsAuth {
        token: token.to_string(),
        source,
    })
}

/// Refuse an extracted auth that came from the query string.
///
/// Query-string tokens end up in proxy logs, browser history and server
/// access logs, so the gateway never accepts them: the device must send
/// `Authorization: Bearer <token>`. The decision used to be inlined in the
/// handshake callback (with a second copy as a post-handshake bail); it
/// lives here so the refusal itself is unit-testable.
// The error type is tungstenite's handshake `ErrorResponse`, fixed by the
// callback signature this feeds; it cannot be boxed without changing the
// protocol-facing type.
#[allow(clippy::result_large_err)]
pub(super) fn refuse_query_token_source(
    auth: &WsAuth,
) -> std::result::Result<(), tokio_tungstenite::tungstenite::handshake::server::ErrorResponse> {
    if auth.source == WsAuthSource::Query {
        return Err(ws_error_response(
            401,
            "Unauthorized",
            "Query-string tokens are not accepted; use the Authorization: Bearer header",
        ));
    }
    Ok(())
}

pub(crate) fn parse_bearer_token(header_value: &str) -> Option<&str> {
    let mut parts = header_value.split_whitespace();
    let scheme = parts.next()?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if token.is_empty() {
        return None;
    }
    Some(token)
}

pub(crate) fn parse_query_token(query: &str) -> Option<&str> {
    for param in query.split('&') {
        if let Some(token) = param.strip_prefix("token=")
            && !token.is_empty()
        {
            return Some(token);
        }
    }
    None
}

pub(crate) fn is_valid_hex_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Device identity resolved during the WebSocket handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AuthorizedDevice {
    pub(super) name: String,
    pub(super) id: String,
}

/// Validate a token against the device registry at handshake time.
///
/// Returning `ErrorResponse` here makes Tungstenite reject the upgrade with a
/// real 401, so clients with revoked/unknown tokens see an auth failure they
/// can react to (re-pair) instead of an accepted-then-dropped socket that is
/// indistinguishable from a network problem.
#[expect(
    clippy::result_large_err,
    reason = "Tungstenite handshake APIs require returning ErrorResponse directly"
)]
pub(super) fn authorize_ws_device(
    registry: &super::DeviceRegistry,
    token: &str,
) -> std::result::Result<
    AuthorizedDevice,
    tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
> {
    match registry.validate_token(token) {
        Some(device) => Ok(AuthorizedDevice {
            name: device.name.clone(),
            id: device.id.clone(),
        }),
        None => Err(ws_error_response(
            401,
            "Unauthorized",
            "Unknown or revoked auth token; re-pair this device",
        )),
    }
}

pub(super) fn ws_error_response(
    status: u16,
    reason: &str,
    body: &str,
) -> tokio_tungstenite::tungstenite::handshake::server::ErrorResponse {
    let primary = tokio_tungstenite::tungstenite::http::Response::builder()
        .status(status)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Connection", "close")
        .body(Some(format!("{}\n", body)));
    if let Ok(response) = primary {
        return response;
    }

    let fallback = tokio_tungstenite::tungstenite::http::Response::builder()
        .status(500)
        .body(Some(format!("{}\n", reason)));
    if let Ok(response) = fallback {
        return response;
    }

    let mut response =
        tokio_tungstenite::tungstenite::http::Response::new(Some(format!("{}\n", reason)));
    *response.status_mut() =
        tokio_tungstenite::tungstenite::http::StatusCode::INTERNAL_SERVER_ERROR;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    type Request = tokio_tungstenite::tungstenite::handshake::server::Request;

    fn make_request(uri: &str, authorization: Option<String>) -> Request {
        let mut builder = tokio_tungstenite::tungstenite::http::Request::builder().uri(uri);
        if let Some(value) = authorization {
            builder = builder.header("authorization", value);
        }
        builder.body(()).expect("static request builds")
    }

    fn valid_token() -> String {
        "a1".repeat(32)
    }

    fn other_token() -> String {
        "b2".repeat(32)
    }

    #[test]
    fn header_token_extracts_as_header_source_and_is_accepted() {
        let token = valid_token();
        let request = make_request("/ws", Some(format!("Bearer {token}")));
        let auth = extract_ws_auth(&request).expect("header token extracts");
        assert_eq!(auth.source, WsAuthSource::Header);
        assert_eq!(auth.token, token);
        assert!(refuse_query_token_source(&auth).is_ok());
    }

    #[test]
    fn query_token_extracts_as_query_source_and_is_refused() {
        // The extraction still *finds* the query token (so the refusal is a
        // deliberate policy decision, not a parse miss), and the refusal is
        // what the handshake callback returns: a 401.
        let token = valid_token();
        let request = make_request(&format!("/ws?token={token}"), None);
        let auth = extract_ws_auth(&request).expect("query token extracts");
        assert_eq!(auth.source, WsAuthSource::Query);
        let error = refuse_query_token_source(&auth).expect_err("query tokens are refused");
        assert_eq!(error.status().as_u16(), 401);
    }

    #[test]
    fn conflicting_header_and_query_tokens_are_rejected() {
        let request = make_request(
            &format!("/ws?token={}", other_token()),
            Some(format!("Bearer {}", valid_token())),
        );
        let error = extract_ws_auth(&request).expect_err("conflicting sources are rejected");
        assert_eq!(error.status().as_u16(), 401);
    }

    #[test]
    fn identical_header_and_query_tokens_resolve_to_the_header() {
        let token = valid_token();
        let request = make_request(
            &format!("/ws?token={token}"),
            Some(format!("Bearer {token}")),
        );
        let auth = extract_ws_auth(&request).expect("matching tokens extract");
        assert_eq!(auth.source, WsAuthSource::Header);
        assert!(refuse_query_token_source(&auth).is_ok());
    }

    #[test]
    fn malformed_and_missing_tokens_are_rejected() {
        // Well-formed source, malformed token (not 64 hex chars).
        let request = make_request("/ws?token=short", None);
        let error = extract_ws_auth(&request).expect_err("malformed token is rejected");
        assert_eq!(error.status().as_u16(), 401);

        // No token anywhere.
        let request = make_request("/ws", None);
        let error = extract_ws_auth(&request).expect_err("missing token is rejected");
        assert_eq!(error.status().as_u16(), 401);

        // A non-Bearer authorization scheme is not a token source.
        let request = make_request("/ws", Some(format!("Token {}", valid_token())));
        let error = extract_ws_auth(&request).expect_err("wrong scheme is rejected");
        assert_eq!(error.status().as_u16(), 401);
    }
}

// ---------------------------------------------------------------------------
// HTTP handler for POST /pair and GET /health
// ---------------------------------------------------------------------------
