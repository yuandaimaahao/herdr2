mod common;

use common::*;
use serde_json::Value;

fn state_json(s: &Session, a: &str) -> Value {
    s.json(&["send", "--wait", a, "STATE"]);
    let last = s.json(&["read", "--last", a])["text"].as_str().unwrap().to_owned();
    let line = last.lines().find(|l| l.starts_with('{')).unwrap_or_else(|| panic!("no STATE json in {last:?}"));
    serde_json::from_str(line).unwrap()
}

#[test]
fn runtime_never_injects_mcp_servers_by_default_or_with_no_mcp_flag() {
    let s = Session::new();
    for args in [&[][..], &["--no-mcp"][..]] {
        let a = run_fake(&s, args);
        let st = state_json(&s, &a);
        assert_eq!(
            st["mcp_servers"].as_array().unwrap().len(),
            0,
            "runtime must not inject MCP servers (args={args:?}): {st}"
        );
    }
}

#[test]
fn h2_mcp_returns_the_stable_removed_error() {
    let s = Session::new();
    for args in [
        &["--json", "mcp"][..],
        &["--json", "mcp", "--profile", "default"][..],
        &["--json", "mcp", "--profile", "pair-main"][..],
        &["--json", "mcp", "--profile", "pair-worker"][..],
    ] {
        let (_, err) = s.err(args);
        assert_eq!(err["error"]["kind"], "removed", "{args:?}: {err}");
        assert!(err["error"]["message"].as_str().unwrap().contains("removed"), "{args:?}: {err}");
    }
}
