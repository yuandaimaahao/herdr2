//! `h2 worktree`: preflight, merge-back, and workspace provider authorization
//! for session worktrees (see `api/worktree.rs`, `api/worktree_providers.rs`).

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
pub struct WorktreeCli {
    #[command(subcommand)]
    pub action: WorktreeCmd,
}

#[derive(Subcommand)]
pub enum WorktreeCmd {
    /// Diagnose a session worktree merge-back: dirty files, origin ahead commits, trial-merge conflicts.
    Preflight {
        /// Session address or name (`a7`, `t3`, or a label name).
        target: String,
        /// Diagnose a session on another machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Merge a session worktree back into its origin checkout (fast-forward or in-worktree
    /// auto-rebase; never deletes unmerged work).
    Merge {
        /// Session address or name whose worktree merges back.
        target: String,
        /// Keep the worktree even after a successful merge.
        #[arg(long = "no-cleanup")]
        no_cleanup: bool,
        /// Never hand conflict resolution to the live session.
        #[arg(long = "no-auto-resolve")]
        no_auto_resolve: bool,
        /// Merge a session on another machine.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Inspect or manage the external workspace provider allowlist (`workspace-providers.json`).
    Providers {
        #[command(subcommand)]
        action: ProvidersCmd,
    },
}

#[derive(Subcommand)]
pub enum ProvidersCmd {
    /// List authorized workspace provider owner paths and hook status.
    List {
        /// Read another machine's allowlist.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Authorize an existing workspace provider owner directory.
    Add {
        /// Existing owner directory to add.
        path: String,
        /// Update another machine's allowlist.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
    /// Remove a workspace provider owner from the allowlist.
    Remove {
        /// Owner path to remove.
        path: String,
        /// Update another machine's allowlist.
        #[arg(long, value_name = "MACHINE")]
        on: Option<String>,
    },
}

pub fn execute(paths: &Paths, cli: WorktreeCli) -> Result<Out, RpcError> {
    match cli.action {
        WorktreeCmd::Preflight { target, on } => {
            let mut params = json!({ "target": target });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "worktree.preflight", params)?;
            let human = human_preflight(&r);
            Ok(Out { json: r, human })
        }
        WorktreeCmd::Merge { target, no_cleanup, no_auto_resolve, on } => {
            let mut params = json!({ "target": target, "cleanup": !no_cleanup, "autoResolve": !no_auto_resolve });
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "worktree.merge", params)?;
            let human = human_merge(&r);
            Ok(Out { json: r, human })
        }
        WorktreeCmd::Providers { action } => match action {
            ProvidersCmd::List { on } => {
                let mut params = json!({});
                if let Some(m) = on {
                    params["on"] = json!(m);
                }
                let r = rpc_call(paths, "worktree.providers.list", params)?;
                let human = human_providers_list(&r);
                Ok(Out { json: r, human })
            }
            ProvidersCmd::Add { path, on } => {
                let mut params = json!({ "path": path });
                if let Some(m) = on {
                    params["on"] = json!(m);
                }
                let r = rpc_call(paths, "worktree.providers.add", params)?;
                let human = human_providers_add(&r);
                Ok(Out { json: r, human })
            }
            ProvidersCmd::Remove { path, on } => {
                let mut params = json!({ "path": path });
                if let Some(m) = on {
                    params["on"] = json!(m);
                }
                let r = rpc_call(paths, "worktree.providers.remove", params)?;
                let human = human_providers_remove(&r);
                Ok(Out { json: r, human })
            }
        },
    }
}

fn human_providers_list(r: &Value) -> String {
    let config = r["configPath"].as_str().unwrap_or("?");
    let entries = r["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut out = format!("Workspace provider allowlist: {config}");
    if entries.is_empty() {
        out.push_str("\n  (empty)");
        return out;
    }
    for entry in entries {
        let path = entry["path"].as_str().unwrap_or("?");
        let mut tags = Vec::new();
        tags.push(if entry["exists"].as_bool() == Some(true) { "exists" } else { "missing" });
        tags.push(if entry["hasHook"].as_bool() == Some(true) { "has hook" } else { "no hook" });
        tags.push(if entry["isCanonical"].as_bool() == Some(true) { "canonical" } else { "not canonical" });
        out.push_str(&format!("\n  {path} [{}]", tags.join(", ")));
        if let Some(canonical) = entry["canonicalPath"].as_str()
            && canonical != path
        {
            out.push_str(&format!(" -> {canonical}"));
        }
    }
    out
}

fn human_providers_add(r: &Value) -> String {
    let config = r["configPath"].as_str().unwrap_or("?");
    let path = r["addedPath"].as_str().unwrap_or("?");
    let status = if r["alreadyPresent"].as_bool() == Some(true) { "Already authorized" } else { "Authorized" };
    let hook = if r["hasHook"].as_bool() == Some(true) {
        "has .herdr2/workspace-provider"
    } else {
        "no .herdr2/workspace-provider hook"
    };
    format!("{status}: {path} ({hook})\nAllowlist: {config}")
}

fn human_providers_remove(r: &Value) -> String {
    let config = r["configPath"].as_str().unwrap_or("?");
    let path = r["removedPath"].as_str().unwrap_or("?");
    if r["removed"].as_bool() == Some(true) {
        format!("Removed: {path}\nAllowlist: {config}")
    } else {
        format!("Not in allowlist: {path}\nAllowlist: {config}")
    }
}

fn human_preflight(r: &Value) -> String {
    let mut out = format!(
        "Worktree {} (branch {}) → origin {} ({}):",
        r["worktreePath"].as_str().unwrap_or("?"),
        r["worktreeBranch"].as_str().unwrap_or("?"),
        r["originPath"].as_str().unwrap_or("?"),
        r["targetBranch"].as_str().unwrap_or("?"),
    );
    if !r["dirtyFiles"].as_array().map(Vec::as_slice).unwrap_or(&[]).is_empty() {
        let files = r["dirtyFiles"].as_array().unwrap().iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        out.push_str(&format!("\n  dirty worktree files: {files}"));
    }
    let ahead = r["aheadCommits"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if !ahead.is_empty() {
        out.push_str(&format!("\n  origin is {} commit(s) ahead:", ahead.len()));
        for c in ahead {
            out.push_str(&format!(
                "\n    {} {}",
                c["sha"].as_str().unwrap_or("?"),
                c["subject"].as_str().unwrap_or("?")
            ));
        }
    }
    if let Some(pf) = r["preflight"].as_object() {
        let conflicts = pf["conflictFiles"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        let overlaps = pf["overlappingFiles"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        if r["canFastForward"].as_bool() == Some(true) {
            out.push_str("\n  fast-forward: ready");
        } else if !conflicts.is_empty() {
            out.push_str(&format!("\n  conflicts: {conflicts}"));
        } else {
            out.push_str("\n  mergeable: clean (origin moved; the session branch will be rebased first)");
        }
        if !overlaps.is_empty() {
            out.push_str(&format!("\n  overlapping files: {overlaps}"));
        }
    }
    out
}

fn human_merge(r: &Value) -> String {
    let id = r["target"].as_str().unwrap_or("?");
    let branch = r["targetBranch"].as_str().unwrap_or("?");
    let mut out = match r["status"].as_str().unwrap_or("?") {
        "merged" => format!(
            "Merged the session worktree into {branch} (landed {}{}).",
            r["landedCommit"].as_str().unwrap_or("?"),
            if r["rebased"].as_bool() == Some(true) { ", after an in-worktree rebase" } else { "" }
        ),
        "up_to_date" => format!("The session worktree is already contained in {branch}; nothing to merge."),
        "dirty_worktree" => format!(
            "The session worktree has uncommitted changes; commit them first ({}).",
            r["files"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        ),
        "manual_required" => format!(
            "Manual integration required: {} ({})",
            r["reason"].as_str().unwrap_or("origin checkout is not ready"),
            r["files"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        ),
        "conflict_delegated" => format!(
            "Conflicts handed to the live session (prompt sent: {}; conflicted: {}); merge again once it finishes.",
            r["promptSent"].as_bool().unwrap_or(false),
            r["files"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        ),
        "conflict" => format!(
            "Merge conflicts: {} (worktree untouched)",
            r["files"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        ),
        other => format!("Session worktree merge status for {id}: {other}"),
    };
    if r["worktreeCleaned"].as_bool() == Some(true) {
        out.push_str("\n  worktree removed (branch deleted).");
    } else if r["cleanupDeferred"].as_bool() == Some(true) {
        out.push_str("\n  worktree kept while the session is live; closing it cleans up automatically.");
    }
    if let Some(rec) = r["recoveryRef"].as_str() {
        out.push_str(&format!("\n  recovery ref: {rec}"));
    }
    if let Some(h) = r["hint"].as_str() {
        out.push_str(&format!("\n  hint: {h}"));
    }
    out
}
