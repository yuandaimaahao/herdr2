//! Device token persistence, one-time pairing codes, rate limiting, and terminal QR rendering.

use crate::drove::crypto::{rand_id, rand_secret, secure_eq, sha256_hex};
use crate::paths::read_state;
use crate::rpc::RpcError;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAX_ACTIVE_PAIRS: usize = 5;
const MAX_PAIR_FAILURES_PER_MINUTE: usize = 5;
const PAIR_WINDOW_MS: u64 = 60_000;
const DEFAULT_PAIR_TTL_SECS: u64 = 300;
const MIN_PAIR_TTL_SECS: u64 = 30;
const MAX_PAIR_TTL_SECS: u64 = 900;

/// Unambiguous uppercase alphabet (no 0/O, 1/I/L) for human-typed pairing codes.
const PAIR_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    /// Lowercase hex SHA-256 of the raw bearer token (raw token is never persisted).
    pub token_hash: String,
    pub created_ms: u64,
    pub last_seen_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersistedGateway {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    #[serde(default)]
    pub devices: Vec<StoredDevice>,
}

#[derive(Clone, Debug)]
pub struct PendingPair {
    pub code: String,
    pub created_ms: u64,
    pub expires_ms: u64,
}

#[derive(Clone, Debug)]
pub struct AuthenticatedDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct PairedToken {
    pub device: StoredDevice,
    pub token: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairExchangeError {
    RateLimited,
    InvalidOrExpired,
    BadRequest(&'static str),
}

pub struct AuthStore {
    path: PathBuf,
    pub persisted: PersistedGateway,
    pending_pairs: Vec<PendingPair>,
    failed_pair_attempts_ms: VecDeque<u64>,
}

impl AuthStore {
    pub fn open(state_dir: &Path) -> io::Result<Self> {
        let path = state_dir.join("gateway.json");
        let persisted: PersistedGateway = read_state(&path)?;
        Ok(Self { path, persisted, pending_pairs: Vec::new(), failed_pair_attempts_ms: VecDeque::new() })
    }

    pub fn save(&self) -> Result<(), RpcError> {
        let bytes = serde_json::to_vec_pretty(&self.persisted).map_err(|e| RpcError::internal(e.to_string()))?;
        let tmp = self.path.with_extension(format!("tmp.{}", crate::platform::random_hex()));
        let write_res = (|| -> io::Result<()> {
            let mut f = crate::platform::private_file(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(RpcError::internal(format!("save {}: {e}", self.path.display())));
        }
        Ok(())
    }

    pub fn create_pair(&mut self, now_ms: u64, ttl_secs: Option<u64>) -> PendingPair {
        self.prune_pairs(now_ms);
        let ttl = ttl_secs.unwrap_or(DEFAULT_PAIR_TTL_SECS).clamp(MIN_PAIR_TTL_SECS, MAX_PAIR_TTL_SECS);
        let code = generate_pair_code();
        let entry = PendingPair { code, created_ms: now_ms, expires_ms: now_ms.saturating_add(ttl * 1000) };
        while self.pending_pairs.len() >= MAX_ACTIVE_PAIRS {
            self.pending_pairs.remove(0);
        }
        self.pending_pairs.push(entry.clone());
        entry
    }

    pub fn exchange_pair(
        &mut self,
        raw_code: &str,
        device_name: &str,
        platform: &str,
        now_ms: u64,
    ) -> Result<PairedToken, PairExchangeError> {
        self.prune_failures(now_ms);
        if self.failed_pair_attempts_ms.len() >= MAX_PAIR_FAILURES_PER_MINUTE {
            return Err(PairExchangeError::RateLimited);
        }
        self.prune_pairs(now_ms);

        let normalized = normalize_pair_code(raw_code);
        if normalized.len() != 8 {
            self.failed_pair_attempts_ms.push_back(now_ms);
            return Err(PairExchangeError::InvalidOrExpired);
        }

        let name = device_name.trim();
        if name.is_empty() || name.len() > 80 {
            return Err(PairExchangeError::BadRequest("device name must be 1..=80 characters"));
        }
        let platform = platform.trim();
        let platform = if platform.is_empty() { "unknown" } else { &platform[..platform.len().min(32)] };

        let matched_idx = self.pending_pairs.iter().position(|p| secure_eq(&normalize_pair_code(&p.code), &normalized));
        let Some(idx) = matched_idx else {
            self.failed_pair_attempts_ms.push_back(now_ms);
            return Err(PairExchangeError::InvalidOrExpired);
        };
        // Single-use: consume immediately.
        self.pending_pairs.remove(idx);

        let token = format!("h2g_{}", rand_secret());
        let token_hash = sha256_hex(token.as_bytes());
        let device = StoredDevice {
            id: rand_id("dev"),
            name: name.to_string(),
            platform: platform.to_string(),
            token_hash,
            created_ms: now_ms,
            last_seen_ms: now_ms,
        };
        self.persisted.devices.push(device.clone());
        let _ = self.save();
        Ok(PairedToken { device, token })
    }

    pub fn authenticate_bearer(&mut self, token: &str, now_ms: u64) -> Option<AuthenticatedDevice> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidate_hash = sha256_hex(trimmed.as_bytes());
        let mut matched = None;
        for dev in &mut self.persisted.devices {
            if secure_eq(&candidate_hash, &dev.token_hash) {
                dev.last_seen_ms = now_ms;
                matched = Some(AuthenticatedDevice { id: dev.id.clone(), name: dev.name.clone() });
            }
        }
        if matched.is_some() {
            let _ = self.save();
        }
        matched
    }

    pub fn revoke(&mut self, device_id: &str) -> Result<bool, RpcError> {
        let before = self.persisted.devices.len();
        self.persisted.devices.retain(|d| d.id != device_id);
        let removed = self.persisted.devices.len() < before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    fn prune_pairs(&mut self, now_ms: u64) {
        self.pending_pairs.retain(|p| p.expires_ms > now_ms);
    }

    fn prune_failures(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(PAIR_WINDOW_MS);
        while self.failed_pair_attempts_ms.front().is_some_and(|&t| t < cutoff) {
            self.failed_pair_attempts_ms.pop_front();
        }
    }
}

pub fn normalize_pair_code(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

fn generate_pair_code() -> String {
    let hex = crate::platform::random_hex();
    let bytes = hex.as_bytes();
    let mut out = String::with_capacity(9);
    for i in 0..8 {
        let b0 = bytes.get(i * 2).copied().unwrap_or(b'0');
        let b1 = bytes.get(i * 2 + 1).copied().unwrap_or(b'0');
        let v = ((b0 as usize).wrapping_mul(31).wrapping_add(b1 as usize)) % PAIR_ALPHABET.len();
        if i == 4 {
            out.push('-');
        }
        out.push(PAIR_ALPHABET[v] as char);
    }
    out
}

pub fn build_pair_qr_payload(url: Option<&str>, code: &str, core_id: &str, core_name: &str) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    if let Some(u) = url.map(str::trim).filter(|s| !s.is_empty()) {
        serializer.append_pair("url", u);
    }
    serializer.append_pair("code", code);
    serializer.append_pair("id", core_id);
    serializer.append_pair("name", core_name);
    format!("herdr2://pair?{}", serializer.finish())
}

pub fn render_qr_terminal(payload: &str) -> String {
    let Ok(code) = QrCode::new(payload.as_bytes()) else {
        return String::new();
    };
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let is_dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= quiet + width || y >= quiet + width {
            false
        } else {
            code[(x - quiet, y - quiet)] == qrcode::Color::Dark
        }
    };
    let mut out = String::new();
    let mut y = 0;
    while y < total {
        for x in 0..total {
            let top = is_dark(x, y);
            let bottom = if y + 1 < total { is_dark(x, y + 1) } else { false };
            let ch = match (top, bottom) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                (false, false) => '█',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_code_exchanges_once_authenticates_and_revokes() {
        let dir = crate::test_tmp().join(format!("h2-gw-auth-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = AuthStore::open(&dir).unwrap();
        let pair = store.create_pair(1_000, Some(300));
        assert_eq!(pair.code.len(), 9);
        assert_eq!(pair.code.as_bytes()[4], b'-');

        // Case-insensitive and dash-insensitive code input works.
        let lower_no_dash = pair.code.replace('-', "").to_ascii_lowercase();
        let paired = store.exchange_pair(&lower_no_dash, "Pixel Tablet", "android", 2_000).unwrap();
        assert!(paired.token.starts_with("h2g_"));
        assert!(paired.device.id.starts_with("dev_"));

        // Single-use: second exchange fails.
        assert_eq!(
            store.exchange_pair(&pair.code, "Another", "android", 2_500).unwrap_err(),
            PairExchangeError::InvalidOrExpired
        );

        // Raw token is never stored on disk.
        let disk = std::fs::read_to_string(dir.join("gateway.json")).unwrap();
        assert!(!disk.contains(&paired.token));
        assert!(disk.contains(&paired.device.token_hash));

        // Reload from disk and authenticate.
        let mut reloaded = AuthStore::open(&dir).unwrap();
        let authed = reloaded.authenticate_bearer(&paired.token, 3_000).unwrap();
        assert_eq!(authed.id, paired.device.id);
        assert!(reloaded.authenticate_bearer("h2g_wrong", 3_100).is_none());

        // Revoke removes access.
        assert!(reloaded.revoke(&paired.device.id).unwrap());
        assert!(reloaded.authenticate_bearer(&paired.token, 3_200).is_none());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pair_rate_limit_blocks_brute_force() {
        let dir = crate::test_tmp().join(format!("h2-gw-rate-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = AuthStore::open(&dir).unwrap();
        let pair = store.create_pair(10_000, Some(300));
        for i in 0..MAX_PAIR_FAILURES_PER_MINUTE {
            assert_eq!(
                store.exchange_pair("AAAA-BBBB", "Phone", "android", 10_000 + i as u64).unwrap_err(),
                PairExchangeError::InvalidOrExpired
            );
        }
        assert_eq!(
            store.exchange_pair(&pair.code, "Phone", "android", 11_000).unwrap_err(),
            PairExchangeError::RateLimited
        );
        // After window passes, valid code works again.
        assert!(store.exchange_pair(&pair.code, "Phone", "android", 80_000).is_ok());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn qr_payload_and_terminal_render() {
        let payload = build_pair_qr_payload(Some("https://h2.example.com"), "ABCD-EFGH", "cid1", "ubuntu-home");
        assert!(payload.starts_with("herdr2://pair?"));
        assert!(payload.contains("code=ABCD-EFGH"));
        assert!(payload.contains("url=https%3A%2F%2Fh2.example.com"));
        let art = render_qr_terminal(&payload);
        assert!(!art.is_empty() && art.contains('█'));
    }
}
