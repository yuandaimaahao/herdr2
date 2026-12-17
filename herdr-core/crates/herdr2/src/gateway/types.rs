//! Serializable configuration and OpenRPC parameter/result types for the Remote Gateway.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const DEFAULT_BIND: &str = "127.0.0.1:7798";
pub const GATEWAY_PROTOCOL_VERSION: u32 = 1;

/// `[gateway]` section in `~/.config/herdr2/config.toml`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GatewayConfig {
    /// Start the remote HTTP/WebSocket gateway when the core daemon starts (default: false).
    #[serde(default)]
    pub enabled: bool,
    /// Listen address (`host:port`), default `127.0.0.1:7798` (ideal for frp/reverse proxy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<String>,
    /// Public base URL (e.g. `https://h2.example.com`) embedded in pairing QR codes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GatewayStatus {
    pub protocol: u32,
    pub enabled: bool,
    pub running: bool,
    pub bind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    pub device_count: usize,
    pub active_connections: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct GatewayConfigParams {
    /// Enable or disable the remote WebSocket gateway live.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Override listen address (e.g. `127.0.0.1:7798` or `0.0.0.0:7798`).
    #[serde(default)]
    pub bind: Option<String>,
    /// Public URL embedded in pairing QR codes (empty string clears it).
    #[serde(default)]
    pub public_url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
pub struct GatewayPairParams {
    /// Override public URL for this pairing QR code (e.g. `https://h2.example.com`).
    #[serde(default)]
    pub url: Option<String>,
    /// Pairing code validity in seconds (default 300, clamped to 30..=900).
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GatewayPairResult {
    pub code: String,
    pub expires_ms: u64,
    pub ttl_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub qr_payload: String,
    pub qr_terminal: String,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_addr: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GatewayDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub created_ms: u64,
    pub last_seen_ms: u64,
    pub connected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GatewayDevicesResult {
    pub devices: Vec<GatewayDevice>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct GatewayRevokeParams {
    /// Device ID returned by `gateway.devices` (e.g. `dev_...`).
    pub device_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GatewayRevokeResult {
    pub revoked: bool,
    pub device_id: String,
    pub disconnected: usize,
}
