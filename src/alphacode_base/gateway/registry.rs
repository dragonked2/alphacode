use anyhow::Result;
use sha2::{Digest, Sha256};

use crate::alphacode_gateway_types::{PairedDevice, PairingCode};
use crate::storage;

// ---------------------------------------------------------------------------
// Device registry (persisted to ~/.alphacode/devices.json)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DeviceRegistry {
    pub devices: Vec<PairedDevice>,
    #[serde(default)]
    pub pending_codes: Vec<PairingCode>,
}

impl DeviceRegistry {
    /// Load from ~/.alphacode/devices.json
    pub fn load() -> Self {
        let path = match storage::alphacode_dir() {
            Ok(d) => d.join("devices.json"),
            Err(_) => return Self::default(),
        };
        if !path.exists() {
            return Self::default();
        }
        match std::fs::read_to_string(&path) {
            Ok(contents) => serde_json::from_str(&contents).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Save to ~/.alphacode/devices.json
    ///
    /// The file holds paired-device token hashes and push tokens, so
    /// it is written owner-only (0600 on Unix) rather than with the
    /// process umask: a world-readable token store lets any local
    /// account lift hashes for offline guessing. Permissions are set
    /// on the open file before the contents land, and re-asserted on
    /// every save so a pre-existing loose file is tightened.
    pub fn save(&self) -> Result<()> {
        let path = storage::alphacode_dir()?.join("devices.json");
        self.save_to(&path)
    }

    fn save_to(&self, path: &std::path::Path) -> Result<()> {
        use std::io::Write as _;
        let contents = serde_json::to_string_pretty(self)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(contents.as_bytes())?;
        Ok(())
    }

    /// Generate a 6-digit pairing code, valid for 5 minutes
    pub fn generate_pairing_code(&mut self) -> String {
        use rand::Rng;
        let code: String = format!("{:06}", rand::rng().random_range(0..1_000_000u32));
        let now = chrono::Utc::now();
        let expires = now + chrono::Duration::minutes(5);

        // Clean up expired codes
        let now_str = now.to_rfc3339();
        self.pending_codes.retain(|c| c.expires_at > now_str);

        self.pending_codes.push(PairingCode {
            code: code.clone(),
            created_at: now.to_rfc3339(),
            expires_at: expires.to_rfc3339(),
        });

        let _ = self.save();
        code
    }

    /// Validate a pairing code and consume it. Returns true if valid.
    pub fn validate_code(&mut self, code: &str) -> bool {
        let now = chrono::Utc::now().to_rfc3339();
        if let Some(idx) = self
            .pending_codes
            .iter()
            .position(|c| c.code == code && c.expires_at > now)
        {
            self.pending_codes.remove(idx);
            let _ = self.save();
            true
        } else {
            false
        }
    }

    /// Register a new paired device. Returns the auth token.
    pub fn pair_device(
        &mut self,
        device_id: String,
        device_name: String,
        apns_token: Option<String>,
    ) -> String {
        use rand::Rng;
        // Generate a random auth token
        let token_bytes: [u8; 32] = rand::rng().random();
        let token = hex::encode(token_bytes);

        // Store hash of token, not the token itself
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let token_hash = format!("sha256:{}", hex::encode(hasher.finalize()));

        let now = chrono::Utc::now().to_rfc3339();

        // Remove existing device with same ID (re-pairing)
        self.devices.retain(|d| d.id != device_id);

        self.devices.push(PairedDevice {
            id: device_id,
            name: device_name,
            apns_token,
            token_hash,
            paired_at: now.clone(),
            last_seen: now,
        });

        let _ = self.save();
        token
    }

    /// Validate an auth token. Returns the device if valid.
    pub fn validate_token(&self, token: &str) -> Option<&PairedDevice> {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let token_hash = format!("sha256:{}", hex::encode(hasher.finalize()));

        self.devices.iter().find(|d| d.token_hash == token_hash)
    }

    /// Update last_seen for a device
    pub fn touch_device(&mut self, token: &str) {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let token_hash = format!("sha256:{}", hex::encode(hasher.finalize()));
        let now = chrono::Utc::now().to_rfc3339();

        if let Some(device) = self.devices.iter_mut().find(|d| d.token_hash == token_hash) {
            device.last_seen = now;
            let _ = self.save();
        }
    }
}

// ---------------------------------------------------------------------------
// Pairing attempt limiter (review-28 #6)
// ---------------------------------------------------------------------------

/// Maximum consecutive failed pairing attempts from one peer before lockout.
pub const MAX_PAIRING_FAILURES: u32 = 5;
/// How long a peer stays locked out after too many failed pairing attempts.
pub const PAIRING_LOCKOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// In-memory brute-force guard for the pairing endpoint.
///
/// A pairing code is only six digits and was previously attemptable without
/// limit for its whole 5-minute life: an attacker who could reach the
/// gateway could simply enumerate it. This limiter counts *consecutive*
/// failures per peer; reaching [`MAX_PAIRING_FAILURES`] locks that peer out
/// for [`PAIRING_LOCKOUT`], and a successful pairing clears the counter.
/// It is deliberately kept out of the persisted [`DeviceRegistry`] struct:
/// lockouts are ephemeral rate-limit state, not device data, and adding
/// fields to the persisted struct would break its on-disk/constructors'
/// shape for a purely runtime concern.
#[derive(Debug, Clone)]
pub struct PairingAttemptLimiter {
    max_failures: u32,
    lockout: std::time::Duration,
    consecutive_failures: u32,
    locked_until: Option<std::time::Instant>,
}

impl Default for PairingAttemptLimiter {
    fn default() -> Self {
        Self::with_limits(MAX_PAIRING_FAILURES, PAIRING_LOCKOUT)
    }
}

impl PairingAttemptLimiter {
    pub fn with_limits(max_failures: u32, lockout: std::time::Duration) -> Self {
        Self {
            max_failures: max_failures.max(1),
            lockout,
            consecutive_failures: 0,
            locked_until: None,
        }
    }

    /// True while `now` is inside an active lockout window. An expired
    /// lockout clears itself (and the failure counter) on observation.
    pub fn is_locked_out(&mut self, now: std::time::Instant) -> bool {
        match self.locked_until {
            Some(until) if now < until => true,
            Some(_) => {
                self.locked_until = None;
                self.consecutive_failures = 0;
                false
            }
            None => false,
        }
    }

    /// Record a failed attempt. Returns true if this failure engaged (or
    /// extended an already active) lockout.
    pub fn record_failure(&mut self, now: std::time::Instant) -> bool {
        if self.is_locked_out(now) {
            return true;
        }
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= self.max_failures {
            self.locked_until = Some(now + self.lockout);
            true
        } else {
            false
        }
    }

    /// A successful pairing clears the counter and any lockout.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.locked_until = None;
    }

    /// Diagnostic/test accessor; production code only needs the lockout state.
    #[allow(dead_code)]
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn pairing_limiter_locks_out_after_max_consecutive_failures() {
        let mut limiter = PairingAttemptLimiter::with_limits(3, Duration::from_secs(60));
        let now = Instant::now();
        assert!(!limiter.is_locked_out(now));
        assert!(!limiter.record_failure(now));
        assert!(!limiter.record_failure(now));
        assert!(limiter.record_failure(now), "third failure must lock out");
        assert!(limiter.is_locked_out(now));
        assert_eq!(limiter.consecutive_failures(), 3);
    }

    #[test]
    fn pairing_limiter_success_clears_counter_and_lockout() {
        let mut limiter = PairingAttemptLimiter::with_limits(2, Duration::from_secs(60));
        let now = Instant::now();
        assert!(!limiter.record_failure(now));
        limiter.record_success();
        // Counter was cleared: one more failure must not lock out.
        assert!(!limiter.record_failure(now));
        assert!(limiter.record_failure(now));
        assert!(limiter.is_locked_out(now));
        limiter.record_success();
        assert!(!limiter.is_locked_out(now));
    }

    #[test]
    fn pairing_limiter_lockout_expires() {
        // A zero-length lockout is already expired when next observed.
        let mut limiter = PairingAttemptLimiter::with_limits(1, Duration::ZERO);
        let now = Instant::now();
        assert!(limiter.record_failure(now));
        assert!(!limiter.is_locked_out(now));
        assert_eq!(limiter.consecutive_failures(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn devices_file_is_saved_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir =
            std::env::temp_dir().join(format!("alphacode-devices-perms-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("devices.json");
        // A pre-existing world-readable file is tightened on save.
        std::fs::write(&path, "{}").expect("seed file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("loosen perms");
        DeviceRegistry::default().save_to(&path).expect("save");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "devices.json must be owner-only");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pairing_limiter_default_limits_are_the_documented_constants() {
        let limiter = PairingAttemptLimiter::default();
        assert_eq!(limiter.max_failures, MAX_PAIRING_FAILURES);
        assert_eq!(limiter.lockout, PAIRING_LOCKOUT);
        assert!(
            limiter.max_failures >= 3,
            "lockout must not be trivially far away"
        );
    }
}
