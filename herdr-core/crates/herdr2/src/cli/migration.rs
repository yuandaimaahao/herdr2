//! `h2 migration`: inspect/export legacy ACP sessions and clean Herdr2-generated MCP entries.

use super::{Out, call};
use crate::paths::Paths;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};

const COMPACT_MAX: usize = 240;

#[derive(Args)]
pub(crate) struct MigrationCli {
    #[command(subcommand)]
    pub action: MigrationAction,
}

#[derive(Subcommand)]
pub(crate) enum MigrationAction {
    /// Scan archived ACP sessions, legacy config keys, and Herdr2-generated MCP entries.
    Status {
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Export one archived ACP session as markdown or JSON.
    Export {
        /// ACP session id, agent address (`a1`), or agent name.
        #[arg(long)]
        id: String,
        /// Export format: `md` (default) or `json`.
        #[arg(long, default_value = "md")]
        format: String,
        /// Write the export to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        out: Option<std::path::PathBuf>,
    },
    /// Preview or remove Herdr2-generated legacy MCP configuration entries.
    CleanMcp {
        /// Apply the cleanup (writes backups and removes only Herdr2-generated entries).
        #[arg(long)]
        confirm: bool,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Dismiss the one-time Herdr2 2.1.0 ACP/MCP migration notice.
    Dismiss,
}

fn bounded(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn status_human(r: &Value, compact: bool) -> String {
    let summary = &r["session_summary"];
    let total = summary["total"].as_u64().unwrap_or(0);
    let archived = summary["archived"].as_u64().unwrap_or(0);
    let read_only = summary["read_only"].as_u64().unwrap_or(0);
    let entries = summary["transcript_entries"].as_u64().unwrap_or(0);
    let legacy = r["legacy_config_keys"].as_array().map_or(0, Vec::len);
    let mcp = r["mcp_candidates"].as_array().map_or(0, Vec::len);
    let third_party = r["third_party_mcp_count"].as_u64().unwrap_or(0);
    if compact {
        return bounded(
            &format!(
                "acp_sessions={total} archived={archived} read_only={read_only} entries={entries} legacy_keys={legacy} mcp_candidates={mcp} third_party_mcp={third_party} notice={}",
                if r["notice"].is_null() { "none" } else { "shown" }
            ),
            COMPACT_MAX,
        );
    }
    let mut lines = vec![format!(
        "ACP sessions: {total} archived ({archived} archived, {read_only} read-only, {entries} transcript entries)"
    )];
    if let Some(sessions) = r["acp_sessions"].as_array() {
        for session in sessions.iter().take(20) {
            lines.push(format!(
                "  {} [{}] {} — {}",
                session["session_id"].as_str().unwrap_or("?"),
                session["address"].as_str().unwrap_or("?"),
                session["agent"].as_str().unwrap_or("unknown"),
                session["summary"].as_str().unwrap_or("")
            ));
        }
        if sessions.len() > 20 {
            lines.push(format!("  … {} more sessions", sessions.len() - 20));
        }
    }
    let keys: Vec<&str> = r["legacy_config_keys"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !keys.is_empty() {
        lines.push(format!("Legacy config keys: {}", keys.join(", ")));
    }
    if let Some(candidates) = r["mcp_candidates"].as_array() {
        lines
            .push(format!("Herdr2-generated MCP entries: {} (third-party preserved: {third_party})", candidates.len()));
        for entry in candidates.iter().take(20) {
            lines.push(format!(
                "  {}:{} {} ({})",
                entry["file"].as_str().unwrap_or("?"),
                entry["server_name"].as_str().unwrap_or("?"),
                entry["format"].as_str().unwrap_or("?"),
                entry["reason"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(notice) = r["notice"].as_object() {
        lines.push(format!("Notice: {}", notice.get("message").and_then(Value::as_str).unwrap_or("")));
        if let Some(actions) = notice.get("actions").and_then(Value::as_array) {
            let actions: Vec<&str> = actions.iter().filter_map(Value::as_str).collect();
            if !actions.is_empty() {
                lines.push(format!("Next: {}", actions.join(" | ")));
            }
        }
    } else if r["dismissed"].as_bool() == Some(true) {
        lines.push("Migration notice dismissed.".into());
    }
    lines.join("\n")
}

pub(crate) fn execute(paths: &Paths, action: MigrationAction) -> Result<Out, RpcError> {
    let call = |method: &str, params: Value| call(paths, method, params);
    match action {
        MigrationAction::Status { compact } => {
            let r = call("migration.status", json!({}))?;
            Ok(Out { human: status_human(&r, compact), json: r })
        }
        MigrationAction::Export { id, format, out } => {
            let out = out.map(|path| {
                if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir().map(|cwd| cwd.join(&path)).unwrap_or(path)
                }
            });
            let mut params = json!({"session_id": id, "format": format});
            if let Some(path) = &out {
                params["out"] = json!(path.display().to_string());
            }
            let r = call("migration.export", params)?;
            let human = if let Some(path) = r["out"].as_str() {
                format!(
                    "exported {} as {} to {}",
                    r["session_id"].as_str().unwrap_or("?"),
                    r["format"].as_str().unwrap_or("?"),
                    path
                )
            } else {
                r["content"].as_str().unwrap_or("").to_string()
            };
            Ok(Out { human, json: r })
        }
        MigrationAction::CleanMcp { confirm, compact } => {
            let r = call("migration.clean_mcp", json!({"confirm": confirm}))?;
            let message = r["message"].as_str().unwrap_or("").to_string();
            let human = if compact { bounded(&message, COMPACT_MAX) } else { message };
            Ok(Out { human, json: r })
        }
        MigrationAction::Dismiss => {
            let r = call("migration.dismiss", json!({}))?;
            Ok(Out { human: "migration notice dismissed".into(), json: r })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_status_is_bounded_and_summarizes_counts() {
        let r = json!({
            "session_summary": {"total": 2, "archived": 2, "read_only": 2, "transcript_entries": 5},
            "legacy_config_keys": ["inject_mcp"],
            "mcp_candidates": [{"file": "x", "server_name": "herdr2_pair", "format": "json", "reason": "name"}],
            "third_party_mcp_count": 1,
            "notice": {"message": "m", "actions": []},
            "dismissed": false
        });
        let compact = status_human(&r, true);
        assert!(compact.chars().count() <= COMPACT_MAX);
        assert!(compact.contains("acp_sessions=2"));
        assert!(compact.contains("mcp_candidates=1"));
        assert!(compact.contains("notice=shown"));
        let full = status_human(&r, false);
        assert!(full.contains("ACP sessions: 2"));
        assert!(full.contains("Legacy config keys: inject_mcp"));
        assert!(full.contains("Notice: m"));
    }
}
