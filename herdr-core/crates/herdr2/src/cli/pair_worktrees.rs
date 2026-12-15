//! CLI handlers for `h2 pair worktrees`, `h2 pair gc`, `h2 pair recovery ...`, and `h2 pair refs`.

use super::{Out, PairRecoverySub, rpc_call};
use crate::paths::Paths;
use crate::rpc::RpcError;
use serde_json::json;

pub(super) fn run_worktrees(paths: &Paths, on: Option<String>) -> Result<Out, RpcError> {
    let mut params = json!({});
    if let Some(m) = on {
        params["on"] = json!(m);
    }
    let r = rpc_call(paths, "pair.worktrees", params)?;
    let mut lines = Vec::new();
    if r["protectionMode"].as_bool() == Some(true) {
        lines.push(format!(
            "WARNING: state.json load status is `{}`; automatic GC is in read-only protection mode.",
            r["stateLoadStatus"].as_str().unwrap_or("unknown")
        ));
    }
    let entries = r["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if entries.is_empty() {
        lines.push("No Pair worktrees found.".into());
    } else {
        lines.push(format!("{:<16} {:<6} {:<6} {:<16} {}", "CHECKOUT", "MAIN", "SUB", "STATE", "DETAIL"));
        for e in entries {
            let cid = e["checkoutId"].as_str().unwrap_or("-");
            let main = e["mainAddr"].as_str().unwrap_or("-");
            let sub = e["subAddr"].as_str().unwrap_or("-");
            let state = e["state"].as_str().unwrap_or("?");
            let detail =
                e["lastError"].as_str().or_else(|| e["reason"].as_str()).unwrap_or(e["path"].as_str().unwrap_or(""));
            let fp_note = e["fingerprint"].as_str().map(|fp| format!(" [digest:{fp}]")).unwrap_or_default();
            lines.push(format!(
                "{:<16} {:<6} {:<6} {:<16} {} ({}){}",
                cid,
                main,
                sub,
                state,
                detail,
                e["path"].as_str().unwrap_or(""),
                fp_note,
            ));
        }
    }
    Ok(Out { json: r, human: lines.join("\n") })
}

pub(super) fn run_gc(
    paths: &Paths,
    apply: bool,
    checkout: Option<String>,
    retry: bool,
    include_clean_orphans: bool,
    discard_digest: Option<String>,
    on: Option<String>,
) -> Result<Out, RpcError> {
    let mut params = json!({
        "apply": apply,
        "retry": retry,
        "includeCleanOrphans": include_clean_orphans,
    });
    if let Some(c) = checkout {
        params["checkout"] = json!(c);
    }
    if let Some(d) = discard_digest {
        params["discardDigest"] = json!(d);
    }
    if let Some(m) = on {
        params["on"] = json!(m);
    }
    let r = rpc_call(paths, "pair.gc", params)?;
    let mode = if r["applied"].as_bool() == Some(true) { "applied" } else { "dry-run" };
    let eligible = r["eligible"].as_u64().unwrap_or(0);
    let released = r["released"].as_u64().unwrap_or(0);
    let orphans = r["orphansReleased"].as_u64().unwrap_or(0);
    let remaining = r["remaining"].as_array().map_or(0, Vec::len);
    let mut human = format!(
        "Pair GC ({mode}): eligible={eligible}, released={released}, orphans_released={orphans}, remaining={remaining}"
    );
    if r["protectionMode"].as_bool() == Some(true) {
        human.push_str("\n  protection mode active (state.json corrupt/unreadable); no automatic cleanup performed");
    }
    Ok(Out { json: r, human })
}

pub(super) fn run_recovery(paths: &Paths, action: PairRecoverySub) -> Result<Out, RpcError> {
    match action {
        PairRecoverySub::List { repo, on } => {
            let mut params = json!({});
            if let Some(d) = repo {
                params["repo"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.recovery.list", params)?;
            let entries = r["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let human = if entries.is_empty() {
                format!("No recovery points in {}.", r["repoRoot"].as_str().unwrap_or("repository"))
            } else {
                let mut lines = vec![format!("{:<24} {:<12} {:<6} {}", "ID", "OID", "FILES", "CREATED / LINKED")];
                for e in entries {
                    let id = e["id"].as_str().unwrap_or("-");
                    let oid = e["oid"].as_str().unwrap_or("-");
                    let short_oid = &oid[..oid.len().min(10)];
                    let files = e["changedFiles"].as_u64().unwrap_or(0);
                    let created = e["createdIso"].as_str().unwrap_or("-");
                    let linked = e["linkedCheckout"].as_str().map(|c| format!(" (checkout {c})")).unwrap_or_default();
                    lines.push(format!("{id:<24} {short_oid:<12} {files:<6} {created}{linked}"));
                }
                lines.join("\n")
            };
            Ok(Out { json: r, human })
        }
        PairRecoverySub::Inspect { target, repo, on } => {
            let mut params = json!({ "target": target });
            if let Some(d) = repo {
                params["repo"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.recovery.inspect", params)?;
            let mut lines = vec![
                format!("Ref:  {}", r["reference"].as_str().unwrap_or("-")),
                format!("OID:  {}", r["oid"].as_str().unwrap_or("-")),
                format!("Base: {}", r["baseCommit"].as_str().unwrap_or("-")),
            ];
            if let Some(stat) = r["stat"].as_str().filter(|s| !s.is_empty()) {
                lines.push(String::new());
                lines.push(stat.to_string());
            }
            if let Some(patch) = r["patch"].as_str().filter(|s| !s.is_empty()) {
                lines.push(String::new());
                lines.push(patch.to_string());
                if r["truncated"].as_bool() == Some(true) {
                    lines.push("... (patch truncated)".into());
                }
            }
            Ok(Out { json: r, human: lines.join("\n") })
        }
        PairRecoverySub::Restore { target, to, repo, on } => {
            let mut params = json!({ "target": target, "to": to });
            if let Some(d) = repo {
                params["repo"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.recovery.restore", params)?;
            let human = format!(
                "Restored {} ({} files) to {}",
                r["reference"].as_str().unwrap_or("-"),
                r["files"].as_u64().unwrap_or(0),
                r["restoredTo"].as_str().unwrap_or("-"),
            );
            Ok(Out { json: r, human })
        }
        PairRecoverySub::Delete { target, expected_oid, repo, on } => {
            let mut params = json!({ "target": target, "expectedOid": expected_oid });
            if let Some(d) = repo {
                params["repo"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.recovery.delete", params)?;
            let human = format!(
                "Deleted {} (oid {})",
                r["reference"].as_str().unwrap_or("-"),
                r["deletedOid"].as_str().unwrap_or("-"),
            );
            Ok(Out { json: r, human })
        }
    }
}

pub(super) fn run_refs(paths: &Paths, repo: Option<String>, on: Option<String>) -> Result<Out, RpcError> {
    let mut params = json!({});
    if let Some(d) = repo {
        params["repo"] = json!(d);
    }
    if let Some(m) = on {
        params["on"] = json!(m);
    }
    let r = rpc_call(paths, "pair.refs", params)?;
    let entries = r["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let human = if entries.is_empty() {
        format!("No hidden refs under refs/herdr2/ in {}.", r["repoRoot"].as_str().unwrap_or("repository"))
    } else {
        let mut lines = vec![format!("{:<10} {:<24} {:<12} {}", "CATEGORY", "OWNERSHIP", "OID", "REF / DETAIL")];
        for e in entries {
            let cat = e["category"].as_str().unwrap_or("-");
            let own = e["ownership"].as_str().unwrap_or("-");
            let oid = e["oid"].as_str().unwrap_or("-");
            let short_oid = &oid[..oid.len().min(10)];
            let rname = e["reference"].as_str().unwrap_or("-");
            let det = e["detail"].as_str().map(|d| format!(" — {d}")).unwrap_or_default();
            lines.push(format!("{cat:<10} {own:<24} {short_oid:<12} {rname}{det}"));
        }
        lines.join("\n")
    };
    Ok(Out { json: r, human })
}
