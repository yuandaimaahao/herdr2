//! Shared HTTP & WebSocket connection utilities for IM gateways (Feishu/Lark, QQ Bot, etc.):
//! - Explicit per-account proxy (`cfg.proxy`) + ambient env proxy (`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`)
//!   with proper `NO_PROXY` matching
//! - HTTP `CONNECT` tunnel for `wss://` WebSockets (which `tokio_tungstenite::connect_async` does not do natively)
//! - Connect timeout protection and rich HTTP handshake error extraction (including Feishu `Handshake-*` headers)

use base64::Engine as _;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type ImWsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Builds a `reqwest::Client` honoring an optional explicit proxy URL (falling back to reqwest's
/// default environment proxy handling when `explicit_proxy` is empty).
pub fn build_http_client(
    explicit_proxy: Option<&str>,
    connect_timeout: Duration,
    timeout: Option<Duration>,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().connect_timeout(connect_timeout);
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    if let Some(raw) = explicit_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = normalize_proxy_url(raw);
        let proxy = reqwest::Proxy::all(&normalized).map_err(|e| format!("无效代理地址 {raw:?}: {e}"))?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|e| format!("HTTP 客户端初始化失败: {e}"))
}

/// Builds a `reqwest::Client` that bypasses ambient environment proxies.
/// Used as a fallback when no explicit per-account proxy is configured and a
/// stale ambient proxy (e.g. a local proxy app not yet launched after reboot)
/// rejects connections.
pub fn build_direct_http_client(
    connect_timeout: Duration,
    timeout: Option<Duration>,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder().connect_timeout(connect_timeout).no_proxy();
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    builder.build().map_err(|e| format!("直连 HTTP 客户端初始化失败: {e}"))
}

/// Returns true when ambient proxy env vars would route `target` through a proxy.
pub fn has_ambient_proxy(target: &url::Url) -> bool {
    resolve_ws_proxy(target, None).is_some()
}

fn normalize_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("://") { trimmed.to_string() } else { format!("http://{trimmed}") }
}

/// Checks whether `host` matches a comma-separated `NO_PROXY` / `no_proxy` list.
pub fn host_matches_no_proxy(host: &str, no_proxy: &str) -> bool {
    let host_clean = host.trim().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if host_clean.is_empty() {
        return false;
    }
    for raw_entry in no_proxy.split(',') {
        let entry = raw_entry.trim();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        // Strip optional `:port` (preserving bracketed IPv6 like `[::1]` or `[::1]:8080`).
        let pattern_host = if let Some(rest) = entry.strip_prefix('[') {
            rest.split(']').next().unwrap_or("")
        } else if entry.matches(':').count() == 1 {
            entry.split(':').next().unwrap_or("")
        } else {
            entry
        };
        let pat = pattern_host.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if let Some(suffix) = pat.strip_prefix('.') {
            if host_clean == suffix || host_clean.ends_with(&format!(".{suffix}")) {
                return true;
            }
        } else if host_clean == pat || host_clean.ends_with(&format!(".{pat}")) {
            return true;
        }
    }
    false
}

/// Resolves the effective proxy URL for a WebSocket target URL.
/// Returns `Some((proxy_url, is_explicit))` when a proxy should be used.
pub fn resolve_ws_proxy(target: &url::Url, explicit_proxy: Option<&str>) -> Option<(String, bool)> {
    if let Some(raw) = explicit_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        return Some((normalize_proxy_url(raw), true));
    }
    let host = target.host_str().unwrap_or("");
    let no_proxy = std::env::var("NO_PROXY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("no_proxy").ok().filter(|s| !s.trim().is_empty()));
    if let Some(np) = no_proxy.as_deref()
        && host_matches_no_proxy(host, np)
    {
        return None;
    }

    let is_tls = matches!(target.scheme(), "wss" | "https");
    let keys: &[&str] = if is_tls {
        &["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for key in keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some((normalize_proxy_url(trimmed), false));
            }
        }
    }
    None
}

async fn open_http_connect_tunnel(proxy_url: &str, target_host: &str, target_port: u16) -> Result<TcpStream, String> {
    let parsed = url::Url::parse(proxy_url).map_err(|e| format!("无效代理 URL {proxy_url:?}: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!("WebSocket 代理暂不支持 {other}:// 协议，请改用 http:// 代理地址"));
        }
    }
    let proxy_host =
        parsed.host_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("代理地址缺少主机名: {proxy_url}"))?;
    let proxy_port = parsed.port_or_known_default().unwrap_or(8080);

    let mut stream = TcpStream::connect((proxy_host, proxy_port))
        .await
        .map_err(|e| format!("连接代理 {proxy_host}:{proxy_port} 失败: {e}"))?;
    let _ = stream.set_nodelay(true);

    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };

    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: Keep-Alive\r\n");
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let user = url::form_urlencoded::parse(parsed.username().as_bytes())
            .next()
            .map(|(k, _)| k.into_owned())
            .unwrap_or_else(|| parsed.username().to_string());
        let pass = parsed.password().unwrap_or("");
        let creds = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {creds}\r\n"));
    }
    req.push_str("\r\n");

    stream.write_all(req.as_bytes()).await.map_err(|e| format!("发送代理 CONNECT 请求失败: {e}"))?;

    // Read strictly byte-by-byte until `\r\n\r\n` so we never consume TLS handshake bytes.
    let mut header_buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await.map_err(|e| format!("读取代理 CONNECT 响应失败: {e}"))?;
        if n == 0 {
            return Err("代理在完成 CONNECT 握手前关闭了连接".into());
        }
        header_buf.push(byte[0]);
        if header_buf.ends_with(b"\r\n\r\n") {
            break;
        }
        if header_buf.len() > 16 * 1024 {
            return Err("代理 CONNECT 响应头过长".into());
        }
    }

    let head = String::from_utf8_lossy(&header_buf);
    let status_line = head.lines().next().unwrap_or("").trim();
    let status_code = status_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    if !(200..300).contains(&status_code) {
        return Err(format!("代理 CONNECT 隧道被拒绝: {status_line}"));
    }
    Ok(stream)
}

/// Formats a `tungstenite` error with extra Feishu/HTTP handshake header diagnostics when available.
pub fn format_ws_error(err: &WsError) -> String {
    match err {
        WsError::Http(resp) => {
            let status = resp.status();
            let hdr = |name: &str| {
                resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty())
            };
            let mut details = Vec::new();
            if let Some(hs) = hdr("Handshake-Status") {
                details.push(format!("Handshake-Status={hs}"));
            }
            if let Some(code) = hdr("Handshake-Autherrcode") {
                details.push(format!("AuthErrCode={code}"));
            }
            if let Some(msg) = hdr("Handshake-Msg") {
                details.push(format!("Handshake-Msg={msg}"));
            }
            if let Some(body) = resp.body().as_ref().filter(|b| !b.is_empty()) {
                let text = String::from_utf8_lossy(body);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let snippet: String = trimmed.chars().take(160).collect();
                    details.push(snippet);
                }
            }
            if details.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status} ({})", details.join(", "))
            }
        }
        other => other.to_string(),
    }
}

/// Connects a WebSocket (`ws://` or `wss://`) with timeout and HTTP `CONNECT` proxy support.
/// When an ambient environment proxy fails (and no explicit account proxy was configured),
/// automatically falls back to a direct TCP connection.
pub async fn connect_ws(ws_url: &str, explicit_proxy: Option<&str>, timeout: Duration) -> Result<ImWsStream, String> {
    let parsed = url::Url::parse(ws_url).map_err(|e| format!("无效 WebSocket URL: {e}"))?;
    let host = parsed.host_str().filter(|s| !s.is_empty()).ok_or("WebSocket URL 缺少主机名")?.to_string();
    let port = parsed.port_or_known_default().unwrap_or_else(|| if parsed.scheme() == "wss" { 443 } else { 80 });
    let proxy = resolve_ws_proxy(&parsed, explicit_proxy);

    let connect_fut = async move {
        let tcp = match proxy {
            Some((proxy_url, is_explicit)) => match open_http_connect_tunnel(&proxy_url, &host, port).await {
                Ok(stream) => stream,
                Err(proxy_err) => {
                    if is_explicit {
                        return Err(proxy_err);
                    }
                    // Ambient env proxy (e.g. stale HTTPS_PROXY) failed — try direct connection before giving up.
                    TcpStream::connect((host.as_str(), port))
                        .await
                        .map_err(|direct_err| format!("{proxy_err}；直连亦失败: {direct_err}"))?
                }
            },
            None => {
                TcpStream::connect((host.as_str(), port)).await.map_err(|e| format!("连接 {host}:{port} 失败: {e}"))?
            }
        };
        let _ = tcp.set_nodelay(true);
        crate::platform::configure_tcp_keepalive(&tcp);
        let (ws_stream, _) = tokio_tungstenite::client_async_tls_with_config(ws_url, tcp, None, None)
            .await
            .map_err(|e| format_ws_error(&e))?;
        Ok(ws_stream)
    };

    tokio::time::timeout(timeout, connect_fut)
        .await
        .map_err(|_| format!("WebSocket 连接超时（{}s）", timeout.as_secs()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::TcpListener;

    #[test]
    fn no_proxy_matching_handles_domains_wildcards_and_ipv6() {
        assert!(host_matches_no_proxy("localhost", "localhost,127.0.0.1,::1"));
        assert!(host_matches_no_proxy("127.0.0.1", "localhost,127.0.0.1,::1"));
        assert!(host_matches_no_proxy("[::1]", "localhost,[::1]"));
        assert!(host_matches_no_proxy("msg-frontier.feishu.cn", ".feishu.cn"));
        assert!(host_matches_no_proxy("feishu.cn", ".feishu.cn"));
        assert!(host_matches_no_proxy("open.feishu.cn", "feishu.cn:443"));
        assert!(!host_matches_no_proxy("notfeishu.cn", "feishu.cn"));
        assert!(host_matches_no_proxy("anything.example", "*"));
    }

    #[test]
    fn explicit_proxy_overrides_env_and_normalizes_scheme() {
        let u = url::Url::parse("wss://msg-frontier.feishu.cn/ws/v2").unwrap();
        assert_eq!(resolve_ws_proxy(&u, Some("127.0.0.1:7890")), Some(("http://127.0.0.1:7890".into(), true)));
        assert_eq!(
            resolve_ws_proxy(&u, Some("http://user:pass@127.0.0.1:7890")),
            Some(("http://user:pass@127.0.0.1:7890".into(), true))
        );
    }

    #[test]
    fn format_ws_error_extracts_feishu_handshake_headers() {
        let resp = tokio_tungstenite::tungstenite::http::Response::builder()
            .status(403)
            .header("Handshake-Status", "403")
            .header("Handshake-Autherrcode", "1000040343")
            .header("Handshake-Msg", "app has not enabled long connection")
            .body(None)
            .unwrap();
        let msg = format_ws_error(&WsError::Http(resp));
        assert!(msg.contains("403"), "{msg}");
        assert!(msg.contains("1000040343"), "{msg}");
        assert!(msg.contains("app has not enabled long connection"), "{msg}");
    }

    #[tokio::test]
    async fn http_connect_tunnel_establishes_and_preserves_following_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut sock);
            let mut first_line = String::new();
            reader.read_line(&mut first_line).await.unwrap();
            assert!(first_line.starts_with("CONNECT example.com:443 HTTP/1.1"), "{first_line}");
            let mut saw_auth = false;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                if line.to_ascii_lowercase().starts_with("proxy-authorization: basic ") {
                    saw_auth = true;
                }
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            assert!(saw_auth, "expected Proxy-Authorization header");
            // Send 200 response AND immediately follow with tunneled payload bytes in one write!
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nHELLO_TUNNEL").await.unwrap();
        });

        let proxy_url = format!("http://alice:secret@{addr}");
        let mut tun = open_http_connect_tunnel(&proxy_url, "example.com", 443).await.unwrap();
        let mut payload = [0u8; 12];
        tun.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"HELLO_TUNNEL");
        server.await.unwrap();
    }
}
