//! Single-port HTTP/1.1 + WebSocket transport bridge for the Remote Gateway.
//!
//! Routes:
//! - `GET /health`       -> unauthenticated minimal liveness check
//! - `POST /api/v1/pair` -> exchange a one-time pairing code for a device bearer token
//! - `GET /ws`           -> Bearer-authenticated WebSocket bridged directly to Core's 9-byte framed wire protocol

use super::auth::{AuthenticatedDevice, PairExchangeError};
use super::types::GATEWAY_PROTOCOL_VERSION;
use crate::runtime::{Core, now_ms};
use crate::server::{FrameSession, cleanup_conn};
use crate::wire::{self, Conn};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::{Message, WebSocketConfig};

const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HTTP_BODY: usize = 64 * 1024;
const WS_PING_INTERVAL: Duration = Duration::from_secs(20);
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(65);

pub async fn handle_tcp(core: Arc<Core>, stream: TcpStream, stop: Arc<Notify>) {
    let mut peek_buf = [0u8; 512];
    let n = match tokio::time::timeout(HTTP_READ_TIMEOUT, stream.peek(&mut peek_buf)).await {
        Ok(Ok(n)) if n > 0 => n,
        _ => return,
    };
    let head = String::from_utf8_lossy(&peek_buf[..n]);
    let first_line = head.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or(target);

    if method.eq_ignore_ascii_case("GET") && path == "/ws" {
        handle_ws(core, stream, stop).await;
    } else {
        let _ = handle_http(core, stream).await;
    }
}

async fn handle_http(core: Arc<Core>, mut stream: TcpStream) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.split();
    let mut reader = BufReader::new(read_half);

    let mut request_line = String::new();
    match tokio::time::timeout(HTTP_READ_TIMEOUT, reader.read_line(&mut request_line)).await {
        Ok(Ok(0)) | Err(_) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Ok(Ok(_)) => {}
    }

    let parts: Vec<&str> = request_line.trim_end_matches(['\r', '\n']).split_whitespace().collect();
    if parts.len() < 2 {
        return write_json(&mut write_half, 400, &json!({"error": "bad_request"})).await;
    }
    let method = parts[0].to_ascii_uppercase();
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut headers = BTreeMap::new();
    for _ in 0..64 {
        let mut line = String::new();
        match tokio::time::timeout(HTTP_READ_TIMEOUT, reader.read_line(&mut line)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Err(e)) => return Err(e),
            Ok(Ok(_)) => {}
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    match (method.as_str(), path) {
        ("GET", "/health") => {
            write_json(&mut write_half, 200, &json!({ "ok": true, "protocol": GATEWAY_PROTOCOL_VERSION })).await
        }
        ("POST", "/api/v1/pair") => {
            let content_len = match headers.get("content-length").and_then(|v| v.parse::<usize>().ok()) {
                Some(len) if len <= MAX_HTTP_BODY => len,
                Some(_) => {
                    return write_json(
                        &mut write_half,
                        413,
                        &json!({"error": "body_too_large", "message": "request body exceeds 64 KiB"}),
                    )
                    .await;
                }
                None => 0,
            };
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                match tokio::time::timeout(HTTP_READ_TIMEOUT, reader.read_exact(&mut body)).await {
                    Ok(Ok(_)) => {}
                    _ => return write_json(&mut write_half, 400, &json!({"error": "bad_request"})).await,
                }
            }
            let parsed: Value = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(_) => {
                    return write_json(
                        &mut write_half,
                        400,
                        &json!({"error": "invalid_json", "message": "expected JSON body with code and name"}),
                    )
                    .await;
                }
            };
            let code = parsed["code"].as_str().unwrap_or("");
            let name = parsed["name"].as_str().unwrap_or("");
            let platform = parsed["platform"].as_str().unwrap_or("android");
            match core.gateway.exchange_pair(code, name, platform, now_ms()) {
                Ok(paired) => {
                    write_json(
                        &mut write_half,
                        200,
                        &json!({
                            "protocol": GATEWAY_PROTOCOL_VERSION,
                            "device_id": paired.device.id,
                            "token": paired.token,
                            "core": {
                                "id": core.info.id,
                                "name": core.info.name,
                            },
                        }),
                    )
                    .await
                }
                Err(PairExchangeError::RateLimited) => {
                    write_json(
                        &mut write_half,
                        429,
                        &json!({"error": "rate_limited", "message": "too many failed pairing attempts; wait 1 minute"}),
                    )
                    .await
                }
                Err(PairExchangeError::InvalidOrExpired) => {
                    write_json(
                        &mut write_half,
                        401,
                        &json!({"error": "invalid_pair_code", "message": "pairing code is invalid or expired"}),
                    )
                    .await
                }
                Err(PairExchangeError::BadRequest(msg)) => {
                    write_json(&mut write_half, 400, &json!({"error": "bad_request", "message": msg})).await
                }
            }
        }
        _ => write_json(&mut write_half, 404, &json!({"error": "not_found"})).await,
    }
}

async fn write_json(
    write: &mut (impl tokio::io::AsyncWrite + Unpin),
    status: u16,
    body: &Value,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    write.write_all(header.as_bytes()).await?;
    write.write_all(&bytes).await?;
    write.flush().await
}

fn extract_bearer(req: &Request) -> Option<&str> {
    let raw = req.headers().get("authorization")?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

async fn handle_ws(core: Arc<Core>, stream: TcpStream, stop: Arc<Notify>) {
    let mut authed: Option<AuthenticatedDevice> = None;
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(wire::MAX_PAYLOAD + wire::HEADER);
    cfg.max_frame_size = Some(wire::MAX_PAYLOAD + wire::HEADER);

    #[allow(clippy::result_large_err)]
    let auth_cb = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let Some(token) = extract_bearer(req) else {
            let mut err = ErrorResponse::new(Some("missing bearer token".into()));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(err);
        };
        let Some(dev) = core.gateway.authenticate_bearer(token, now_ms()) else {
            let mut err = ErrorResponse::new(Some("invalid bearer token".into()));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(err);
        };
        authed = Some(dev);
        Ok(resp)
    };
    let ws = match tokio_tungstenite::accept_hdr_async_with_config(stream, auth_cb, Some(cfg)).await {
        Ok(ws) => ws,
        Err(_) => return,
    };

    let Some(device) = authed else { return };
    let (conn_id, revoke_notify) = core.gateway.register_connection(&device.id);
    let conn = Arc::new(Conn::default());
    let mut session = FrameSession::default();
    let (mut sink, mut source) = ws.split();
    let mut ping_tick = tokio::time::interval(WS_PING_INTERVAL);
    ping_tick.tick().await;
    let mut last_activity = Instant::now();

    loop {
        tokio::select! {
            biased;
            _ = stop.notified() => {
                let _ = sink.send(Message::Close(None)).await;
                break;
            }
            _ = revoke_notify.notified() => {
                let _ = sink.send(Message::Close(None)).await;
                break;
            }
            _ = conn.overflowed.notified() => {
                let _ = sink.send(Message::Close(None)).await;
                break;
            }
            _ = conn.wake.notified() => {
                core.prepare_repaints(&conn);
                let mut send_failed = false;
                loop {
                    let next = conn.outbox().next_frame();
                    match next {
                        Some(frame) => {
                            if sink.send(Message::Binary(frame.into())).await.is_err() {
                                send_failed = true;
                                break;
                            }
                        }
                        None => break,
                    }
                }
                if send_failed {
                    break;
                }
            }
            incoming = source.next() => {
                match incoming {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_activity = Instant::now();
                        if !dispatch_ws_binary(&core, &conn, &mut session, &bytes) {
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        last_activity = Instant::now();
                        if sink.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_activity = Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {
                        last_activity = Instant::now();
                    }
                }
            }
            _ = ping_tick.tick() => {
                if last_activity.elapsed() > WS_IDLE_TIMEOUT {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
                if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }

    cleanup_conn(&core, &conn);
    core.gateway.unregister_connection(&device.id, conn_id);
}

/// Decodes one or more concatenated 9-byte wire frames from a WebSocket Binary payload.
fn dispatch_ws_binary(core: &Arc<Core>, conn: &Arc<Conn>, session: &mut FrameSession, mut bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    while !bytes.is_empty() {
        if bytes.len() < wire::HEADER {
            return false;
        }
        let header: [u8; wire::HEADER] = bytes[..wire::HEADER].try_into().unwrap();
        let Ok((channel, kind, len)) = wire::decode_header(&header) else {
            return false;
        };
        if bytes.len() < wire::HEADER + len {
            return false;
        }
        let payload = bytes[wire::HEADER..wire::HEADER + len].to_vec();
        bytes = &bytes[wire::HEADER + len..];
        session.dispatch_frame(core, conn, channel, kind, payload);
    }
    true
}
