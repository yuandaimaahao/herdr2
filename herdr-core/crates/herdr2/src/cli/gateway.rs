//! `h2 gateway`: manage the remote HTTP/WebSocket gateway and pair Android phone/tablet clients.

use super::Out;
use crate::client;
use crate::paths::Paths;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};

fn rpc_call(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    let stream = client::connect_or_start(paths)?;
    client::call(&stream, method, params).map_err(|e| client::explain_closed(paths, e))
}

#[derive(Args)]
pub struct GatewayCli {
    #[command(subcommand)]
    pub action: GatewayCmd,
}

#[derive(Subcommand)]
pub enum GatewayCmd {
    /// Show remote gateway listen status, bind address, public URL, and active connections.
    Status,
    /// Enable and start the remote WebSocket gateway (persisted across restarts).
    Enable {
        /// Listen address (`HOST:PORT`, default `127.0.0.1:7798`).
        #[arg(long, value_name = "HOST:PORT")]
        bind: Option<String>,
        /// Public base URL (e.g. `https://h2.example.com`) embedded in pairing QR codes.
        #[arg(long, value_name = "URL")]
        public_url: Option<String>,
    },
    /// Stop and disable the remote WebSocket gateway.
    Disable,
    /// Generate a one-time pairing code and terminal QR code for an Android phone or tablet.
    Pair {
        /// Override public URL in the pairing QR code (e.g. `https://h2.example.com`).
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// Pairing code validity in seconds (default 300, range 30..=900).
        #[arg(long, value_name = "SECONDS")]
        ttl: Option<u64>,
    },
    /// List authorized mobile/tablet devices.
    Devices,
    /// Revoke a paired device token and immediately disconnect its live WebSocket sessions.
    Revoke {
        /// Device ID from `h2 gateway devices` (e.g. `dev_...`).
        device_id: String,
    },
}

pub fn execute(paths: &Paths, cli: GatewayCli) -> Result<Out, RpcError> {
    match cli.action {
        GatewayCmd::Status => {
            let r = rpc_call(paths, "gateway.status", json!({}))?;
            let human = format_status(&r);
            Ok(Out { json: r, human })
        }
        GatewayCmd::Enable { bind, public_url } => {
            let mut params = json!({ "enabled": true });
            if let Some(b) = bind {
                params["bind"] = json!(b);
            }
            if let Some(u) = public_url {
                params["public_url"] = json!(u);
            }
            let r = rpc_call(paths, "gateway.config", params)?;
            let human = format_status(&r);
            Ok(Out { json: r, human })
        }
        GatewayCmd::Disable => {
            let r = rpc_call(paths, "gateway.config", json!({ "enabled": false }))?;
            let human = format_status(&r);
            Ok(Out { json: r, human })
        }
        GatewayCmd::Pair { url, ttl } => {
            let mut params = json!({});
            if let Some(u) = url {
                params["url"] = json!(u);
            }
            if let Some(t) = ttl {
                params["ttl_secs"] = json!(t);
            }
            let r = rpc_call(paths, "gateway.pair", params)?;
            let code = r["code"].as_str().unwrap_or("");
            let ttl_secs = r["ttl_secs"].as_u64().unwrap_or(300);
            let running = r["running"].as_bool().unwrap_or(false);
            let qr = r["qr_terminal"].as_str().unwrap_or("");
            let url_str = r["url"].as_str().unwrap_or("(not set — enter server URL in app)");
            let mut lines = Vec::new();
            if !qr.is_empty() {
                lines.push(qr.trim_end_matches('\n').to_string());
            }
            lines.push(format!("Pairing code: {code}  (expires in {ttl_secs}s, single-use)"));
            lines.push(format!("Server URL:   {url_str}"));
            if !running {
                lines.push("Note: gateway is not running yet. Run `h2 gateway enable` to start listening.".into());
            }
            Ok(Out { json: r, human: lines.join("\n") })
        }
        GatewayCmd::Devices => {
            let r = rpc_call(paths, "gateway.devices", json!({}))?;
            let devs = r["devices"].as_array().cloned().unwrap_or_default();
            let human = if devs.is_empty() {
                "No paired devices. Run `h2 gateway pair` to authorize a phone or tablet.".into()
            } else {
                let mut rows = vec!["ID               NAME                 PLATFORM   ONLINE".to_string()];
                for d in &devs {
                    let id = d["id"].as_str().unwrap_or("");
                    let name = d["name"].as_str().unwrap_or("");
                    let plat = d["platform"].as_str().unwrap_or("");
                    let online = if d["connected"].as_bool().unwrap_or(false) { "yes" } else { "no" };
                    rows.push(format!("{id:<16} {name:<20} {plat:<10} {online}"));
                }
                rows.join("\n")
            };
            Ok(Out { json: r, human })
        }
        GatewayCmd::Revoke { device_id } => {
            let r = rpc_call(paths, "gateway.revoke", json!({ "device_id": device_id }))?;
            let revoked = r["revoked"].as_bool().unwrap_or(false);
            let disconnected = r["disconnected"].as_u64().unwrap_or(0);
            let human = if revoked {
                format!("Revoked {device_id} (disconnected {disconnected} active session(s)).")
            } else {
                format!("Device {device_id} not found.")
            };
            Ok(Out { json: r, human })
        }
    }
}

fn format_status(r: &Value) -> String {
    let enabled = r["enabled"].as_bool().unwrap_or(false);
    let running = r["running"].as_bool().unwrap_or(false);
    let bind = r["bound_addr"].as_str().or_else(|| r["bind"].as_str()).unwrap_or("");
    let url = r["public_url"].as_str().unwrap_or("(none)");
    let devices = r["device_count"].as_u64().unwrap_or(0);
    let active = r["active_connections"].as_u64().unwrap_or(0);
    let state = if running {
        "running"
    } else if enabled {
        "enabled (stopped)"
    } else {
        "disabled"
    };
    let mut out =
        format!("Gateway: {state}\nBind:    {bind}\nURL:     {url}\nDevices: {devices} paired, {active} connected");
    if let Some(err) = r["last_error"].as_str() {
        out.push_str(&format!("\nError:   {err}"));
    }
    out
}
