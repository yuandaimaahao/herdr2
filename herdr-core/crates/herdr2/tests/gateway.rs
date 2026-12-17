#![cfg(unix)]

mod common;

use common::*;
use futures_util::{SinkExt, StreamExt};
use herdr2::wire;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::Message;

async fn http_request(addr: &str, raw: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
    (status, body.to_string())
}

#[test]
fn gateway_pair_ws_rpc_events_and_revoke_flow() {
    let s = Session::new();
    let enabled = s.json(&["gateway", "enable", "--bind", "127.0.0.1:0", "--public-url", "https://h2.example.com"]);
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["running"], true);
    let addr = enabled["bound_addr"].as_str().unwrap().to_string();

    let pair = s.json(&["gateway", "pair"]);
    let code = pair["code"].as_str().unwrap().to_string();
    assert!(pair["qr_payload"].as_str().unwrap().starts_with("herdr2://pair?"));
    assert!(!pair["qr_terminal"].as_str().unwrap().is_empty());

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        // 1. /health returns 200 without auth
        let (st, body) = http_request(&addr, "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
        assert_eq!(st, 200, "{body}");
        let health: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(health["ok"], true);
        assert_eq!(health["protocol"], 1);

        // 2. /ws without bearer token returns 401
        let unauth_req = format!("ws://{addr}/ws").into_client_request().unwrap();
        let err = tokio_tungstenite::connect_async(unauth_req).await.unwrap_err();
        let err_str = err.to_string();
        assert!(err_str.contains("401"), "expected 401 unauthorized, got: {err_str}");

        // 3. Exchange pairing code via POST /api/v1/pair
        let payload = json!({ "code": code, "name": "OnePlus Pad", "platform": "android" }).to_string();
        let req = format!(
            "POST /api/v1/pair HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            payload.len(),
            payload
        );
        let (st, body) = http_request(&addr, &req).await;
        assert_eq!(st, 200, "{body}");
        let paired: Value = serde_json::from_str(&body).unwrap();
        let device_id = paired["device_id"].as_str().unwrap().to_string();
        let token = paired["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("h2g_"));

        // Replaying the same pairing code fails with 401
        let (st_replay, _) = http_request(&addr, &req).await;
        assert_eq!(st_replay, 401);

        // 4. Connect to /ws with Bearer token and speak 9-byte framed wire protocol
        let mut ws_req = format!("ws://{addr}/ws").into_client_request().unwrap();
        ws_req.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();

        // Call `hello` on channel 0
        let hello_call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "hello",
            "params": { "framed": true }
        });
        ws.send(Message::Binary(wire::encode(0, wire::DATA, hello_call.to_string().as_bytes()).into()))
            .await
            .unwrap();

        let reply_msg = ws.next().await.unwrap().unwrap();
        let Message::Binary(reply_bytes) = reply_msg else { panic!("expected binary frame") };
        let (ch, kind, len) = wire::decode_header(reply_bytes[..wire::HEADER].try_into().unwrap()).unwrap();
        assert_eq!((ch, kind), (0, wire::DATA));
        let hello_resp: Value = serde_json::from_slice(&reply_bytes[wire::HEADER..wire::HEADER + len]).unwrap();
        assert_eq!(hello_resp["id"], 1);
        assert!(hello_resp["result"]["features"].as_array().unwrap().iter().any(|f| f == "gateway"));

        // Subscribe to events over the same multiplexed WebSocket
        let sub_call = json!({ "jsonrpc": "2.0", "id": 2, "method": "events.subscribe", "params": {} });
        ws.send(Message::Binary(wire::encode(0, wire::DATA, sub_call.to_string().as_bytes()).into())).await.unwrap();
        let sub_msg = ws.next().await.unwrap().unwrap();
        let Message::Binary(sub_bytes) = sub_msg else { panic!("expected binary frame") };
        let (ch, kind, len) = wire::decode_header(sub_bytes[..wire::HEADER].try_into().unwrap()).unwrap();
        assert_eq!((ch, kind), (0, wire::DATA));
        let sub_resp: Value = serde_json::from_slice(&sub_bytes[wire::HEADER..wire::HEADER + len]).unwrap();
        assert!(sub_resp["result"]["channel"].as_u64().unwrap() >= 1);

        // Device appears connected in `h2 gateway devices`
        let devs = s.json(&["gateway", "devices"]);
        let dev = devs["devices"].as_array().unwrap().iter().find(|d| d["id"] == device_id.as_str()).unwrap();
        assert_eq!(dev["name"], "OnePlus Pad");
        assert_eq!(dev["connected"], true);

        // 5. Revoke device -> active WebSocket is closed immediately
        let rev = s.json(&["gateway", "revoke", &device_id]);
        assert_eq!(rev["revoked"], true);
        assert_eq!(rev["disconnected"], 1);

        let closed = tokio::time::timeout(std::time::Duration::from_secs(3), ws.next()).await.unwrap();
        assert!(matches!(closed, None | Some(Ok(Message::Close(_))) | Some(Err(_))), "got {closed:?}");

        // Reconnecting with the revoked token is rejected with 401
        let mut retry_req = format!("ws://{addr}/ws").into_client_request().unwrap();
        retry_req.headers_mut().insert("Authorization", format!("Bearer {token}").parse().unwrap());
        let retry_err = tokio_tungstenite::connect_async(retry_req).await.unwrap_err();
        assert!(retry_err.to_string().contains("401"), "expected 401 after revoke, got: {retry_err}");
    });

    // 6. Disable stops the listener cleanly
    let disabled = s.json(&["gateway", "disable"]);
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["running"], false);
}
