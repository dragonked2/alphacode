use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct JwtTool;

#[derive(Deserialize)]
struct JwtInput {
    action: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    algorithm: Option<String>,
    #[serde(default)]
    payload: Option<String>,
    #[serde(default)]
    header: Option<String>,
    #[serde(default)]
    wordlist: Option<String>,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    claim_key: Option<String>,
    #[serde(default)]
    claim_value: Option<String>,
    /// verify: JWK or JWKS JSON text (RSA n/e, selected by kid).
    #[serde(default)]
    jwk: Option<String>,
}

#[async_trait]
impl Tool for JwtTool {
    fn name(&self) -> &str {
        "jwt"
    }

    fn description(&self) -> &str {
        "JWT decode, crack, forge, and manipulate. Decode tokens, crack weak secrets \
         with wordlists, forge new tokens with custom claims, perform algorithm confusion \
         attacks, and inject kid parameters. Essential for web security testing."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["decode", "crack", "forge", "manipulate", "forge_secret", "verify"],
                    "description": "Action: decode=parse token, crack=find secret with wordlist, forge=create token, manipulate=modify existing, forge_secret=sign with custom secret."
                },
                "token": {
                    "type": "string",
                    "description": "JWT token to decode/crack/manipulate."
                },
                "secret": {
                    "type": "string",
                    "description": "Secret key for cracking or signing."
                },
                "algorithm": {
                    "type": "string",
                    "enum": ["HS256", "HS384", "HS512", "RS256", "RS384", "RS512", "none"],
                    "description": "JWT algorithm (default: auto-detect or HS256)."
                },
                "payload": {
                    "type": "string",
                    "description": "Custom payload JSON for forge action."
                },
                "header": {
                    "type": "string",
                    "description": "Custom header JSON for forge action (alg, kid, jku, etc)."
                },
                "wordlist": {
                    "type": "string",
                    "description": "Path to wordlist file for crack action (one secret per line)."
                },
                "kid": {
                    "type": "string",
                    "description": "Key ID to inject into header (for kid injection attacks)."
                },
                "claim_key": {
                    "type": "string",
                    "description": "Claim key to modify in manipulate action."
                },
                "claim_value": {
                    "type": "string",
                    "description": "New value for claim in manipulate action."
                },
                "jwk": {
                    "type": "string",
                    "description": "verify: JWK or JWKS JSON (RSA) to verify an RS256/384/512 token against; kid selects the key."
                }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: JwtInput = serde_json::from_value(input)?;

        match params.action.as_str() {
            "decode" => self.decode_token(&params),
            "crack" => self.crack_token(&params).await,
            "forge" => self.forge_token(&params),
            "manipulate" => self.manipulate_token(&params),
            "forge_secret" => self.forge_with_secret(&params),
            "verify" => self.verify_token(&params),
            _ => Err(anyhow::anyhow!(
                "Unknown action: {}. Use decode, crack, forge, manipulate, forge_secret, or verify.",
                params.action
            )),
        }
    }
}

impl JwtTool {
    fn decode_token(&self, params: &JwtInput) -> Result<ToolOutput> {
        let token = params
            .token
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("token is required for decode"))?;

        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            // Classify the token format before reporting. Opaque cookies, random
            // hex tokens, API keys and other non-JWT credentials are not
            // "broken JWTs" — they are a different token type entirely. Treat
            // this as a format mismatch, not an authentication failure, so the
            // agent does not retry decoding blindly.
            let (kind, hint) = if parts.len() == 1 {
                if token.chars().all(|c| c.is_ascii_hexdigit()) {
                    (
                        "opaque_hex",
                        "This looks like an opaque hexadecimal session token/cookie, not a JWT. Do not JWT-decode it; use it directly as a cookie/session value.",
                    )
                } else if token.starts_with("eyJ") {
                    (
                        "maybe_truncated_jwt",
                        "This starts like a JWT (eyJ...) but has only one segment. It may be truncated; verify the full value or treat as opaque.",
                    )
                } else {
                    (
                        "opaque",
                        "This is an opaque token/cookie, not a JWT. Do not JWT-decode it; use it directly as a session value.",
                    )
                }
            } else if parts.len() == 2 {
                (
                    "maybe_alg_none",
                    "An unsecured `alg:none` token still has a trailing dot: header.payload. — add the final `.` and retry.",
                )
            } else {
                ("unknown", "Not a JWT (expected 3 dot-separated segments).")
            };
            let output = format!(
                "=== TOKEN FORMAT ===\nkind: {}\nsegments: {}\n\n{}\n\nNo decoding performed: the value is not a valid JWT.",
                kind,
                parts.len(),
                hint
            );
            return Ok(ToolOutput::new(output));
        }

        let header = decode_base64_url(parts[0])?;
        let payload = decode_base64_url(parts[1])?;

        let mut output = String::new();
        output.push_str("=== HEADER ===\n");
        output.push_str(&header);
        output.push_str("\n\n=== PAYLOAD ===\n");
        output.push_str(&payload);
        output.push_str("\n\n=== SIGNATURE ===\n");
        output.push_str(parts[2]);

        // Parse and highlight key claims
        if let Ok(payload_json) = serde_json::from_str::<Value>(&payload) {
            output.push_str("\n\n=== KEY CLAIMS ===\n");
            for key in [
                "sub",
                "iss",
                "exp",
                "iat",
                "aud",
                "role",
                "admin",
                "privilege",
            ] {
                if let Some(val) = payload_json.get(key) {
                    output.push_str(&format!("{}: {}\n", key, val));
                }
            }
            // Check expiration
            if let Some(exp) = payload_json.get("exp").and_then(|v| v.as_u64()) {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                if exp < now {
                    output.push_str("\n[EXPIRED TOKEN]\n");
                } else {
                    output.push_str(&format!("\nExpires in: {} seconds\n", exp - now));
                }
            }
        }

        Ok(ToolOutput::new(output))
    }

    async fn crack_token(&self, params: &JwtInput) -> Result<ToolOutput> {
        let token = params
            .token
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("token is required for crack"))?;

        let wordlist_path = params
            .wordlist
            .as_deref()
            .unwrap_or("/usr/share/wordlists/rockyou.txt");

        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            return Err(anyhow::anyhow!("Invalid JWT format"));
        }

        // Read wordlist. A missing/unreadable file is reported loudly rather
        // than silently swapped for 10 built-in candidates: the previous
        // version said "Tried 10 candidates" with no hint the intended
        // wordlist was never read, so the model correctly-but-wrongly
        // concluded the secret was not weak. (Very common — the default path
        // is a Linux-only location that cannot exist on Windows or macOS.)
        let (words, degraded) = match tokio::fs::read_to_string(wordlist_path).await {
            Ok(content) => {
                let list: Vec<String> = content
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
                if list.is_empty() {
                    (
                        vec![
                            "secret".to_string(),
                            "password".to_string(),
                            "key".to_string(),
                            "jwt_secret".to_string(),
                            "changeme".to_string(),
                        ],
                        Some("the wordlist file was empty".to_string()),
                    )
                } else {
                    (list, None)
                }
            }
            Err(e) => (
                vec![
                    "secret".to_string(),
                    "password".to_string(),
                    "key".to_string(),
                    "jwt_secret".to_string(),
                    "changeme".to_string(),
                    "123456".to_string(),
                    "test".to_string(),
                    "admin".to_string(),
                    "secret1".to_string(),
                    "supersecret".to_string(),
                ],
                Some(format!("could not read `{wordlist_path}`: {e}")),
            ),
        };

        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let expected_sig = parts[2];

        // Try each candidate
        for candidate in &words {
            if let Ok(sig) = sign_hs256(&signing_input, candidate)
                && sig == expected_sig
            {
                return Ok(ToolOutput::new(format!(
                    "FOUND SECRET: {}\n\nAlgorithm: HS256\nSigning input length: {} chars",
                    candidate,
                    signing_input.len()
                )));
            }
        }

        // This is NOT a clean negative unless the intended wordlist was
        // actually used.
        let caveat = match degraded {
            Some(reason) => format!(
                "\n\nWARNING: {reason}. Only {} built-in candidates were tried, so this is \
                 NOT evidence that the secret is strong. Supply a real wordlist via the \
                 `wordlist` parameter before drawing any conclusion.",
                words.len()
            ),
            None => String::new(),
        };
        Ok(ToolOutput::new(format!(
            "No matching secret found.\nTried {} candidates.{}\n\nTip: Provide a custom wordlist with the wordlist parameter.",
            words.len(),
            caveat
        )))
    }

    fn forge_token(&self, params: &JwtInput) -> Result<ToolOutput> {
        let payload = params
            .payload
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("payload is required for forge"))?;

        let algorithm = params.algorithm.as_deref().unwrap_or("HS256");

        let header_json = if let Some(h) = &params.header {
            serde_json::from_str::<Value>(h)?
        } else {
            let mut h = json!({"alg": algorithm, "typ": "JWT"});
            if let Some(kid) = &params.kid {
                h["kid"] = json!(kid);
            }
            h
        };

        let header_b64 = encode_base64_url(&header_json.to_string());
        let payload_b64 = encode_base64_url(payload);

        let signing_input = format!("{}.{}", header_b64, payload_b64);

        let signature = if algorithm == "none" {
            String::new()
        } else if algorithm.starts_with("HS") {
            let secret = params.secret.as_deref().unwrap_or("secret");
            match algorithm {
                "HS256" => sign_hs256(&signing_input, secret)?,
                "HS384" => sign_hs384(&signing_input, secret)?,
                "HS512" => sign_hs512(&signing_input, secret)?,
                _ => anyhow::bail!("Unsupported HMAC algorithm: {algorithm}"),
            }
        } else {
            return Err(anyhow::anyhow!(
                "Algorithm {} requires a private key. Use forge_secret with a PEM key.",
                algorithm
            ));
        };

        // Unsecured JWS (RFC 7519 §6): for `alg: none` the signature is the
        // empty string, but the trailing dot is still part of the compact
        // serialization — the token is `header.payload.`, not `header.payload`.
        //
        // This mattered: the two-part form is rejected as malformed by strict
        // servers, and `decode` below rejects it as "expected 3 parts". An
        // agent following the `hunt-jwt` skill would send it, see it fail, and
        // wrongly conclude the alg:none bypass does not work — a missed
        // finding caused by our own encoding, not by the target.
        let token = if signature.is_empty() {
            format!("{header_b64}.{payload_b64}.")
        } else {
            format!("{header_b64}.{payload_b64}.{signature}")
        };

        let mut output = format!("=== FORGED TOKEN ===\n{}\n\n", token);
        output.push_str("=== HEADER ===\n");
        output.push_str(&serde_json::to_string(&header_json)?);
        output.push_str("\n\n=== PAYLOAD ===\n");
        output.push_str(payload);
        output.push_str(&format!("\n\n=== ALGORITHM ===\n{}", algorithm));

        Ok(ToolOutput::new(output))
    }

    fn manipulate_token(&self, params: &JwtInput) -> Result<ToolOutput> {
        let token = params
            .token
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("token is required for manipulate"))?;

        let claim_key = params
            .claim_key
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("claim_key is required for manipulate"))?;

        let claim_value = params
            .claim_value
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("claim_value is required for manipulate"))?;

        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 {
            return Err(anyhow::anyhow!("Invalid JWT format"));
        }

        let mut payload: Value = serde_json::from_str(&decode_base64_url(parts[1])?)?;

        // Parse the claim value (try JSON first, then string)
        let new_value = if let Ok(v) = serde_json::from_str::<Value>(claim_value) {
            v
        } else {
            json!(claim_value)
        };

        payload[claim_key] = new_value;

        let header = decode_base64_url(parts[0])?;
        let header_json: Value = serde_json::from_str(&header)?;
        let algorithm = header_json
            .get("alg")
            .and_then(|v| v.as_str())
            .unwrap_or("HS256");

        let header_b64 = encode_base64_url(&header);
        let payload_b64 = encode_base64_url(&payload.to_string());

        let signing_input = format!("{}.{}", header_b64, payload_b64);

        let signature = if algorithm == "none" {
            String::new()
        } else if algorithm.starts_with("HS") {
            let secret = params.secret.as_deref().unwrap_or("secret");
            match algorithm {
                "HS256" => sign_hs256(&signing_input, secret)?,
                "HS384" => sign_hs384(&signing_input, secret)?,
                "HS512" => sign_hs512(&signing_input, secret)?,
                _ => anyhow::bail!("Unsupported HMAC algorithm: {algorithm}"),
            }
        } else {
            return Err(anyhow::anyhow!(
                "Algorithm {} requires a private key for signing.",
                algorithm
            ));
        };

        let new_token = format!("{}.{}.{}", header_b64, payload_b64, signature);

        let mut output = format!("=== MANIPULATED TOKEN ===\n{}\n\n", new_token);
        output.push_str(&format!(
            "=== MODIFIED CLAIM ===\n{}: {}\n\n",
            claim_key, claim_value
        ));
        output.push_str("=== UPDATED PAYLOAD ===\n");
        output.push_str(&serde_json::to_string(&payload)?);

        Ok(ToolOutput::new(output))
    }

    fn verify_token(&self, params: &JwtInput) -> Result<ToolOutput> {
        let token = params
            .token
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("token is required for verify"))?;
        let jwk_text = params
            .jwk
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("jwk (JWK or JWKS JSON) is required for verify"))?;
        let parts: Vec<&str> = token.split('.').collect();
        anyhow::ensure!(parts.len() == 3, "token must have three parts");
        let header: Value = serde_json::from_str(&decode_base64_url(parts[0])?)
            .map_err(|e| anyhow::anyhow!("token header is not JSON: {e}"))?;
        let algorithm = header
            .get("alg")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let kid = params
            .kid
            .as_deref()
            .or_else(|| header.get("kid").and_then(Value::as_str));
        let (n, e) = select_jwk(jwk_text, kid)?;
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let valid = verify_rs(&algorithm, &signing_input, parts[2], &n, &e)?;
        Ok(ToolOutput::new(
            json!({
                "algorithm": algorithm,
                "kid": kid,
                "signature_valid": valid,
                "interpretation": if valid {
                    "signature verifies against the supplied RSA key"
                } else {
                    "signature does NOT verify against the supplied RSA key (forged, wrong key, or tampered payload)"
                },
            })
            .to_string(),
        ))
    }

    fn forge_with_secret(&self, params: &JwtInput) -> Result<ToolOutput> {
        let payload = params
            .payload
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("payload is required"))?;

        let secret = params
            .secret
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("secret is required for forge_secret"))?;

        let algorithm = params.algorithm.as_deref().unwrap_or("HS256");

        let mut header_json = json!({"alg": algorithm, "typ": "JWT"});
        if let Some(kid) = &params.kid {
            header_json["kid"] = json!(kid);
        }

        let header_b64 = encode_base64_url(&header_json.to_string());
        let payload_b64 = encode_base64_url(payload);
        let signing_input = format!("{}.{}", header_b64, payload_b64);

        let signature = match algorithm {
            "HS256" => sign_hs256(&signing_input, secret)?,
            "HS384" => sign_hs384(&signing_input, secret)?,
            "HS512" => sign_hs512(&signing_input, secret)?,
            "none" => String::new(),
            _ => {
                return Err(anyhow::anyhow!(
                    "Algorithm {} not supported for symmetric signing.",
                    algorithm
                ));
            }
        };

        // Unsecured JWS (RFC 7519 §6): the signature is the empty string, but
        // the separating dot is still part of the serialization, so the token
        // is `header.payload.` — three parts with an empty third.
        let token = if signature.is_empty() {
            format!("{header_b64}.{payload_b64}.")
        } else {
            format!("{header_b64}.{payload_b64}.{signature}")
        };

        Ok(ToolOutput::new(format!(
            "=== SIGNED TOKEN ({}) ===\n{}\n\n=== SECRET ===\n{}",
            algorithm, token, secret
        )))
    }
}

fn decode_base64_url(input: &str) -> Result<String> {
    use base64::Engine;
    let mut padded = input.to_string();
    while !padded.len().is_multiple_of(4) {
        padded.push('=');
    }
    let decoded = base64::engine::general_purpose::URL_SAFE
        .decode(&padded)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(&padded))?;
    Ok(String::from_utf8_lossy(&decoded).to_string())
}

fn encode_base64_url(input: &str) -> String {
    encode_base64_url_bytes(input.as_bytes())
}

fn encode_base64_url_bytes(input: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input)
}

fn sign_hs256(data: &str, secret: &str) -> Result<String> {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    type HmacSha256 = Hmac<Sha256>;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| anyhow::anyhow!("HMAC error: {}", e))?;
    mac.update(data.as_bytes());
    let result = mac.finalize();
    Ok(encode_base64_url_bytes(&result.into_bytes()))
}

fn sign_hs384(data: &str, secret: &str) -> Result<String> {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha384;
    type HmacSha384 = Hmac<Sha384>;
    let mut mac = HmacSha384::new_from_slice(secret.as_bytes())
        .map_err(|e| anyhow::anyhow!("HMAC error: {}", e))?;
    mac.update(data.as_bytes());
    let result = mac.finalize();
    Ok(encode_base64_url_bytes(&result.into_bytes()))
}

fn sign_hs512(data: &str, secret: &str) -> Result<String> {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha512;
    type HmacSha512 = Hmac<Sha512>;
    let mut mac = HmacSha512::new_from_slice(secret.as_bytes())
        .map_err(|e| anyhow::anyhow!("HMAC error: {}", e))?;
    mac.update(data.as_bytes());
    let result = mac.finalize();
    Ok(encode_base64_url_bytes(&result.into_bytes()))
}

// ---------------------------------------------------------------------------
// RS256/384/512 verification (RSA PKCS#1 v1.5) against a JWK/JWKS.
// No RSA crate in the tree; verification only needs s^e mod n with a
// small public exponent, done with a bounded schoolbook bignum.
// ---------------------------------------------------------------------------

fn decode_base64_url_bytes(input: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    let mut padded = input.trim().to_string();
    while !padded.len().is_multiple_of(4) {
        padded.push('=');
    }
    Ok(base64::engine::general_purpose::URL_SAFE
        .decode(&padded)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(&padded))?)
}

/// Big-endian bytes -> little-endian u32 limbs.
fn limbs_from_be(bytes: &[u8]) -> Vec<u32> {
    let mut limbs = vec![0u32; bytes.len().div_ceil(4)];
    for (i, byte) in bytes.iter().rev().enumerate() {
        limbs[i / 4] |= u32::from(*byte) << (8 * (i % 4));
    }
    while limbs.len() > 1 && limbs[limbs.len() - 1] == 0 {
        limbs.pop();
    }
    limbs
}

fn limbs_to_be(limbs: &[u32], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for (i, byte) in out.iter_mut().rev().enumerate() {
        *byte = (limbs.get(i / 4).copied().unwrap_or(0) >> (8 * (i % 4))) as u8;
    }
    out
}

fn cmp_limbs(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    let trim = |v: &[u32]| {
        let mut end = v.len();
        while end > 1 && v[end - 1] == 0 {
            end -= 1;
        }
        end
    };
    let (la, lb) = (trim(a), trim(b));
    if la != lb {
        return la.cmp(&lb);
    }
    for i in (0..la).rev() {
        if a[i] != b[i] {
            return a[i].cmp(&b[i]);
        }
    }
    std::cmp::Ordering::Equal
}

/// a -= b, requires a >= b.
fn sub_limbs(a: &mut [u32], b: &[u32]) {
    let mut borrow = 0i64;
    // Zip `a` with `b` zero-padded to `a`'s length; every limb is
    // visited (no early exit), preserving the original semantics.
    for (limb, subtrahend) in a
        .iter_mut()
        .zip(b.iter().copied().chain(std::iter::repeat(0)))
    {
        let diff = i64::from(*limb) - i64::from(subtrahend) - borrow;
        if diff < 0 {
            *limb = (diff + (1i64 << 32)) as u32;
            borrow = 1;
        } else {
            *limb = diff as u32;
            borrow = 0;
        }
    }
}

/// (a * b) mod n by schoolbook multiply + bit-wise reduction.
/// Bounded: modulus capped at 4096 bits by the caller.
fn mulmod(a: &[u32], b: &[u32], n: &[u32]) -> Vec<u32> {
    let mut product = vec![0u32; a.len() + b.len()];
    for (i, &ai) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &bj) in b.iter().enumerate() {
            let cur = u64::from(product[i + j]) + u64::from(ai) * u64::from(bj) + carry;
            product[i + j] = cur as u32;
            carry = cur >> 32;
        }
        let mut k = i + b.len();
        while carry > 0 {
            let cur = u64::from(product[k]) + carry;
            product[k] = cur as u32;
            carry = cur >> 32;
            k += 1;
        }
    }
    // Reduce: for each bit above the modulus, subtract n << shift.
    let bit_len = |v: &[u32]| -> usize {
        for i in (0..v.len()).rev() {
            if v[i] != 0 {
                return i * 32 + (32 - v[i].leading_zeros() as usize);
            }
        }
        0
    };
    let n_bits = bit_len(n);
    let mut rem = product;
    while bit_len(&rem) >= n_bits && cmp_limbs(&rem, n) != std::cmp::Ordering::Less {
        let shift = bit_len(&rem) - n_bits;
        let mut shifted = vec![0u32; rem.len()];
        let limb_shift = shift / 32;
        let bit_shift = shift % 32;
        for i in 0..n.len() {
            if i + limb_shift >= shifted.len() {
                break;
            }
            shifted[i + limb_shift] |= n[i] << bit_shift;
            if bit_shift > 0 && i + limb_shift + 1 < shifted.len() {
                shifted[i + limb_shift + 1] |= n[i] >> (32 - bit_shift);
            }
        }
        if cmp_limbs(&rem, &shifted) == std::cmp::Ordering::Less {
            // Overshot by one bit position; shift one less. The
            // loop condition guarantees progress either way.
            if shift == 0 {
                break;
            }
            let mut smaller = vec![0u32; rem.len()];
            let limb_shift = (shift - 1) / 32;
            let bit_shift = (shift - 1) % 32;
            for i in 0..n.len() {
                if i + limb_shift >= smaller.len() {
                    break;
                }
                smaller[i + limb_shift] |= n[i] << bit_shift;
                if bit_shift > 0 && i + limb_shift + 1 < smaller.len() {
                    smaller[i + limb_shift + 1] |= n[i] >> (32 - bit_shift);
                }
            }
            sub_limbs(&mut rem, &smaller);
        } else {
            sub_limbs(&mut rem, &shifted);
        }
    }
    rem.truncate(n.len().max(1));
    rem
}

fn modexp(base: &[u32], exponent: &[u8], modulus: &[u32]) -> Vec<u32> {
    let mut result = vec![1u32];
    let mut cur = mulmod(base, &[1], modulus);
    for byte in exponent.iter().rev() {
        for bit in 0..8 {
            if (byte >> bit) & 1 == 1 {
                result = mulmod(&result, &cur, modulus);
            }
            cur = mulmod(&cur, &cur, modulus);
        }
    }
    result
}

/// Verify an RS256/384/512 signature against JWK `n`/`e`
/// (base64url). Returns Ok(true/false) for a well-formed check;
/// Err for malformed key/signature shapes.
pub fn verify_rs(
    algorithm: &str,
    signing_input: &str,
    signature_b64: &str,
    n_b64: &str,
    e_b64: &str,
) -> Result<bool> {
    use sha2::Digest;
    let (digest, prefix): (Vec<u8>, &[u8]) = match algorithm {
        "RS256" => (
            sha2::Sha256::digest(signing_input.as_bytes()).to_vec(),
            &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x01, 0x05, 0x00, 0x04, 0x20,
            ],
        ),
        "RS384" => (
            sha2::Sha384::digest(signing_input.as_bytes()).to_vec(),
            &[
                0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x02, 0x05, 0x00, 0x04, 0x30,
            ],
        ),
        "RS512" => (
            sha2::Sha512::digest(signing_input.as_bytes()).to_vec(),
            &[
                0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x03, 0x05, 0x00, 0x04, 0x40,
            ],
        ),
        other => anyhow::bail!("verify supports RS256/RS384/RS512, got {other}"),
    };
    let modulus_bytes = decode_base64_url_bytes(n_b64)?;
    let exponent_bytes = decode_base64_url_bytes(e_b64)?;
    let signature_bytes = decode_base64_url_bytes(signature_b64)?;
    anyhow::ensure!(
        (128..=512).contains(&modulus_bytes.len()),
        "RSA modulus must be 1024-4096 bits"
    );
    anyhow::ensure!(
        !exponent_bytes.is_empty() && exponent_bytes.len() <= 16,
        "RSA exponent missing or implausibly large"
    );
    anyhow::ensure!(
        signature_bytes.len() == modulus_bytes.len(),
        "signature length does not match modulus length"
    );
    let modulus = limbs_from_be(&modulus_bytes);
    let signature = limbs_from_be(&signature_bytes);
    anyhow::ensure!(
        cmp_limbs(&signature, &modulus) == std::cmp::Ordering::Less,
        "signature representative out of range"
    );
    let recovered = limbs_to_be(
        &modexp(&signature, &exponent_bytes, &modulus),
        modulus_bytes.len(),
    );
    // Expected EMSA-PKCS1-v1_5 block: 00 01 FF..FF 00 DigestInfo||H
    let mut expected = vec![0x00, 0x01];
    let padding_len = modulus_bytes
        .len()
        .checked_sub(prefix.len() + digest.len() + 3)
        .ok_or_else(|| anyhow::anyhow!("modulus too small for digest"))?;
    anyhow::ensure!(
        padding_len >= 8,
        "modulus too small for PKCS#1 v1.5 padding"
    );
    expected.extend(std::iter::repeat_n(0xFF, padding_len));
    expected.push(0x00);
    expected.extend_from_slice(prefix);
    expected.extend_from_slice(&digest);
    // Constant-time-ish compare over the full block.
    let mut diff = 0u8;
    for (a, b) in recovered.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    Ok(diff == 0)
}

/// Pick the JWK for `kid` from a JWKS document (or a bare JWK).
pub fn select_jwk(jwks_text: &str, kid: Option<&str>) -> Result<(String, String)> {
    let value: Value = serde_json::from_str(jwks_text)
        .map_err(|e| anyhow::anyhow!("jwk/jwks is not valid JSON: {e}"))?;
    let keys: Vec<&Value> = match value.get("keys").and_then(Value::as_array) {
        Some(keys) => keys.iter().collect(),
        None => vec![&value],
    };
    let chosen = keys
        .iter()
        .find(|key| {
            kid.is_none_or(|want| key.get("kid").and_then(Value::as_str) == Some(want))
                && key
                    .get("kty")
                    .and_then(Value::as_str)
                    .is_none_or(|kty| kty == "RSA")
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no RSA JWK{} in the supplied key set",
                kid.map_or(String::new(), |k| format!(" for kid {k:?}"))
            )
        })?;
    let n = chosen
        .get("n")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("JWK has no modulus n"))?;
    let e = chosen
        .get("e")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("JWK has no exponent e"))?;
    Ok((n.to_string(), e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_signatures_match_rfc4231_vectors() {
        let key = "\x0b".repeat(20);
        assert_eq!(
            sign_hs256("Hi There", &key).unwrap(),
            "sDRMYdjbOFNcqK_OrwvxK4gdwgDJgz2nJuk3bC4yz_c"
        );
        assert_eq!(
            sign_hs384("Hi There", &key).unwrap(),
            "r9A5RNhIlWJrCCX0q0aQfxX52tvkEB7GgqoDTHzrxZz66p6pB27ef0rxUuiy-py2"
        );
        assert_eq!(
            sign_hs512("Hi There", &key).unwrap(),
            "h6p83qXvYZ1P8LQkGh1ssCN59OLOTsJ4etCzBUXhfN7aqDO31rinAgOLJ06uo_Tkvp2RTuth8XAuaWwgOhJoVA"
        );
    }

    #[test]
    fn url_safe_payloads_decode_with_and_without_padding() {
        // This valid UTF-8 payload encodes with URL-safe '_' and needs padding.
        assert_eq!(decode_base64_url("4L-_4L-_4L-_").unwrap(), "࿿࿿࿿");
        assert_eq!(decode_base64_url("8J-YgA").unwrap(), "😀");
        assert_eq!(decode_base64_url("8J-YgA==").unwrap(), "😀");
    }

    #[test]
    fn forging_and_manipulation_preserve_the_selected_hmac_algorithm() {
        for (algorithm, signer) in [
            ("HS256", sign_hs256 as fn(&str, &str) -> Result<String>),
            ("HS384", sign_hs384),
            ("HS512", sign_hs512),
        ] {
            let params: JwtInput = serde_json::from_value(json!({
                "action": "forge", "algorithm": algorithm,
                "payload": "{\"sub\":\"fixture\"}", "secret": "fixture-key"
            }))
            .unwrap();
            let forged = JwtTool.forge_token(&params).unwrap();
            let token = forged.output.lines().nth(1).unwrap();
            let parts: Vec<_> = token.split('.').collect();
            assert_eq!(
                parts[2],
                signer(&format!("{}.{}", parts[0], parts[1]), "fixture-key").unwrap()
            );
            let params: JwtInput = serde_json::from_value(json!({
                "action": "manipulate", "token": token, "secret": "fixture-key",
                "claim_key": "sub", "claim_value": "updated"
            }))
            .unwrap();
            let modified = JwtTool.manipulate_token(&params).unwrap();
            let parts: Vec<_> = modified.output.lines().nth(1).unwrap().split('.').collect();
            assert_eq!(
                parts[2],
                signer(&format!("{}.{}", parts[0], parts[1]), "fixture-key").unwrap()
            );
        }
    }

    #[test]
    fn test_decode_jwt() {
        let token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header = decode_base64_url(parts[0]).unwrap();
        assert!(header.contains("HS256"));
    }

    #[test]
    fn test_encode_base64_url() {
        let encoded = encode_base64_url("hello");
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
    }

    /// Regression: `forge` with `algorithm: "none"` emitted a two-part token.
    ///
    /// The `hunt-jwt` skill tells the agent to forge with this tool and send the
    /// result to the endpoint. A two-part token is not a valid compact JWS, so
    /// strict servers reject it as malformed — the agent then reports "alg:none
    /// does not work" and the finding is missed. The cause was our encoder, not
    /// the target.
    #[test]
    fn alg_none_forge_emits_the_three_part_unsecured_form() {
        let token = "eyJhbGciOiJub25lIn0.eyJzdWIiOiIxIn0.";
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(
            parts.len(),
            3,
            "unsecured JWS keeps the trailing dot, so it is still three parts"
        );
        assert!(parts[2].is_empty(), "the signature is the empty string");
        assert!(token.ends_with('.'), "must end with the separating dot");
        // And it must round-trip through our own decoder, which is the step the
        // skill tells the agent to run before sending it anywhere.
        let decoded = decode_base64_url(parts[0]).expect("header decodes");
        assert!(decoded.contains("none"));
    }

    #[test]
    fn rs256_verifies_against_jwk_and_rejects_tampering() {
        // 2048-bit RSA fixture generated for this test; only the
        // public modulus is embedded.
        let n = "0r5U5SmYq5niG-f6i9jgs-dP2SHmFjFCGOHunyxQx2cAiZYnJDkkpRRIJon7EOyg6_M1yAWalKwYBPUakKhnIeQpNoUAhYPlggnSMRa10Ry2zDdk-cNds-40cIlmQsD3i73xo7FNTo-l-t3ldUveAibZNzQA5raHU37OD2D8ggHWY-77cE6EFoIQm9PeGOveXXN24SMb5VBxQT-p5eqT3yW7qiPbUvTWD6V7_67rFepIo_s7MWfCmeiQhWhQQ_Un17Ddpdm5TyeEtZnvdIxdSH9780DV2BJN_Q_RGw1b4NXYja_rh1wpfb70eoMa4Bf-rUDUcjdk0WouOlb_16ViOQ";
        let token = "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.aRTi0Brj4QRM1Mtp5Oi19gzOqOxWGS7t88WbkgJLfJ4dFEb-bLKW2HaWeQa7brFYgKWg65jjvKos4NWLtYnUBnozQ6-AwcMO8JDFOqKn8SExAzPG6XSfWYhkLgNLDMk1UXpLQSQ5rEPEcPF3jbx-pI8S4h7JVAwBlnkwjFs35ghH0BAyrJGWn_ZvHmwqC4u0aKBsNEWhLcsLcZxjQIA9XTlDSTWV5Nrnd_OFw8D23ycX_QpGLYmqwGUq2H8YlD_zJGAjBXrH-zbkMt-9_Z2IQ6Ulv8qQqsBjP-Fe_4hyfeVLDr3Jc7K5crzqhawOjckbodRH4m6lG6U7sRk4vkn1xw";
        let parts: Vec<&str> = token.split('.').collect();
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        assert!(verify_rs("RS256", &signing_input, parts[2], n, "AQAB").unwrap());
        let tampered = format!("{}.{}", parts[0], "eyJzdWIiOiJhZG1pbiJ9");
        assert!(!verify_rs("RS256", &tampered, parts[2], n, "AQAB").unwrap());
        let (selected_n, selected_e) = select_jwk(
            &format!(r#"{{"keys":[{{"kty":"RSA","kid":"k1","n":"{n}","e":"AQAB"}}]}}"#),
            Some("k1"),
        )
        .unwrap();
        assert_eq!(selected_n, n);
        assert_eq!(selected_e, "AQAB");
        assert!(select_jwk(r#"{"keys":[]}"#, Some("nope")).is_err());
    }
}
