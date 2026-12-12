//! RFC 6238 SHA-1 TOTP for caller-owned login fixtures only.
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TotpRefresh {
    pub secret_base32: String,
    pub digits: u32,
    pub period_seconds: u64,
}
impl TotpRefresh {
    pub fn code(&self, unix_seconds: u64) -> Result<String, String> {
        if !matches!(self.digits, 6 | 8) || self.period_seconds == 0 || self.period_seconds > 300 {
            return Err("TOTP requires 6 or 8 digits and a 1..300 second period".into());
        }
        let encoded = self.secret_base32.trim_end_matches('=');
        if !matches!(encoded.len() % 8, 0 | 2 | 4 | 5 | 7) {
            return Err("invalid base32 secret length".into());
        }
        let mut key = zeroize::Zeroizing::new(Vec::new());
        let mut bits = 0u32;
        let mut available = 0u32;
        for ch in self.secret_base32.trim_end_matches('=').chars() {
            let value = match ch.to_ascii_uppercase() {
                'A'..='Z' => ch.to_ascii_uppercase() as u32 - 'A' as u32,
                '2'..='7' => ch as u32 - '2' as u32 + 26,
                _ => return Err("invalid base32 TOTP secret".into()),
            };
            bits = (bits << 5) | value;
            available += 5;
            if available >= 8 {
                available -= 8;
                key.push((bits >> available) as u8);
                bits &= (1 << available) - 1;
            }
        }
        if key.is_empty() || bits != 0 {
            return Err("empty or ngraphnonical base32 TOTP secret".into());
        }
        let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&key).map_err(|_| "invalid TOTP key")?;
        mac.update(&(unix_seconds / self.period_seconds).to_be_bytes());
        let digest = mac.finalize().into_bytes();
        let offset = usize::from(digest[19] & 15);
        let value = u32::from_be_bytes([
            digest[offset],
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]) & 0x7fff_ffff;
        Ok(format!(
            "{:0width$}",
            value % 10u32.pow(self.digits),
            width = self.digits as usize
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rfc6238_sha1_vectors_include_post_2038_and_leading_zero() {
        let config = TotpRefresh {
            secret_base32: "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into(),
            digits: 8,
            period_seconds: 30,
        };
        for (time, expected) in [
            (59, "94287082"),
            (1111111109, "07081804"),
            (1111111111, "14050471"),
            (1234567890, "89005924"),
            (2000000000, "69279037"),
            (20000000000, "65353130"),
        ] {
            assert_eq!(config.code(time).unwrap(), expected);
        }
    }
    #[test]
    fn malformed_settings_fail_before_login() {
        assert!(
            TotpRefresh {
                secret_base32: "!!!".into(),
                digits: 6,
                period_seconds: 30
            }
            .code(59)
            .is_err()
        );
        assert!(
            TotpRefresh {
                secret_base32: "AA".into(),
                digits: 6,
                period_seconds: 0
            }
            .code(59)
            .is_err()
        );
    }
}
