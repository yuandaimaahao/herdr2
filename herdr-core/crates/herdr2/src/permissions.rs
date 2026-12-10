//! ACP permission policy evaluation (`approve-reads` default) and public approval types.

use clap::ValueEnum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Serialize, Deserialize, JsonSchema, ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[serde(alias = "approve_all", alias = "dangerously-skip-permissions", alias = "bypassPermissions")]
    #[value(
        name = "approve-all",
        alias = "approve_all",
        alias = "dangerously-skip-permissions",
        alias = "bypassPermissions"
    )]
    ApproveAll,
    #[default]
    #[serde(alias = "approve_reads")]
    #[value(name = "approve-reads", alias = "approve_reads")]
    ApproveReads,
    #[serde(alias = "deny_all")]
    #[value(name = "deny-all", alias = "deny_all")]
    DenyAll,
    Ask,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApproveAll => "approve-all",
            Self::ApproveReads => "approve-reads",
            Self::DenyAll => "deny-all",
            Self::Ask => "ask",
        }
    }
}

/// Returns true if an ACP session mode identifier represents full permission bypass.
pub fn is_bypass_mode_id(mode: &str) -> bool {
    matches!(
        mode.trim().trim_start_matches('-').to_ascii_lowercase().as_str(),
        "bypasspermissions"
            | "bypass-permissions"
            | "bypass_permissions"
            | "dangerously-skip-permissions"
            | "dangerously_skip_permissions"
            | "agent-full-access"
            | "yolo"
    )
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PermissionMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().trim_start_matches('-').to_ascii_lowercase().as_str() {
            "approve-all"
            | "approve_all"
            | "dangerously-skip-permissions"
            | "dangerously_skip_permissions"
            | "bypass-permissions"
            | "bypass_permissions"
            | "bypasspermissions" => Ok(Self::ApproveAll),
            "approve-reads" | "approve_reads" => Ok(Self::ApproveReads),
            "deny-all" | "deny_all" => Ok(Self::DenyAll),
            "ask" => Ok(Self::Ask),
            other => Err(format!(
                "unknown permission mode {other:?}; use approve-all, approve-reads, deny-all, ask, or dangerously-skip-permissions"
            )),
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct PublicPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct PublicPermission {
    pub request_id: String,
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub options: Vec<PublicPermissionOption>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct PublicQuestionOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct PublicQuestionItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub allow_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_field_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_sentinel: Option<String>,
    pub field_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PublicQuestionOption>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct PublicQuestion {
    pub request_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub title: String,
    pub questions: Vec<PublicQuestionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    AutoSelect(String),
    AutoCancel,
    AskUser,
}

/// Returns true for read-only ACP tool kinds allowed automatically under `approve-reads`.
pub fn is_read_only_kind(kind: Option<&str>) -> bool {
    let Some(raw) = kind else {
        return false;
    };
    matches!(raw.trim().to_ascii_lowercase().as_str(), "read" | "search" | "think" | "fetch" | "list" | "glob" | "grep")
}

/// Returns true when an ACP permission request or CLI `PreToolUse` hook represents a pure
/// read-only tool call (including external MCP tools such as `buildlink.server_read`,
/// `mcp__gerrit__get_file_diff`, `context7.query-docs`, or native `Read`/`Grep`/`Glob` whose
/// ACP `kind` may be `None` or `"other"`).
///
/// A strict mutating/executing verb blacklist runs first so mixed names like `create_or_update_file`,
/// `server_exec`, `transfer_to_server`, `git_commit`, or `read_and_write` are never auto-approved.
pub fn is_read_only_tool(kind: Option<&str>, title_or_name: &str) -> bool {
    if is_read_only_kind(kind) {
        return true;
    }
    if let Some(k) = kind.map(str::trim)
        && matches!(k.to_ascii_lowercase().as_str(), "edit" | "write" | "modify" | "delete" | "execute")
    {
        return false;
    }
    let trimmed = title_or_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let last_token = trimmed
        .split_whitespace()
        .last()
        .unwrap_or(trimmed)
        .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | '(' | ')' | '[' | ']' | ':' | ','));
    let leaf = last_token
        .rsplit_once("__")
        .map(|(_, r)| r)
        .or_else(|| last_token.rsplit_once('.').map(|(_, r)| r))
        .or_else(|| last_token.rsplit_once('/').map(|(_, r)| r))
        .or_else(|| last_token.rsplit_once(':').map(|(_, r)| r))
        .unwrap_or(last_token);
    if leaf.is_empty() {
        return false;
    }

    let words = split_identifier_words(leaf);
    if words.is_empty() {
        return false;
    }

    const ALWAYS_DENY_WORDS: &[&str] = &[
        "edit",
        "multiedit",
        "notebookedit",
        "write",
        "patch",
        "delete",
        "remove",
        "rm",
        "rename",
        "mv",
        "mkdir",
        "create",
        "update",
        "push",
        "exec",
        "execute",
        "run",
        "bash",
        "sh",
        "shell",
        "cmd",
        "powershell",
        "terminal",
        "transfer",
        "upload",
        "revert",
        "abandon",
        "publish",
        "post",
        "add",
        "set",
        "assign",
        "transition",
        "adb",
        "fastboot",
        "tmux",
        "replace",
        "kill",
        "stop",
        "start",
        "send",
        "reply",
    ];
    if words.iter().any(|w| ALWAYS_DENY_WORDS.contains(&w.as_str())) {
        return false;
    }

    const LEADING_READ_VERBS: &[&str] = &[
        "read",
        "grep",
        "glob",
        "rg",
        "search",
        "find",
        "ls",
        "list",
        "stat",
        "context",
        "get",
        "query",
        "diff",
        "diffs",
        "blame",
        "show",
        "whoami",
        "fetch",
        "web",
        "webreader",
        "resolve",
        "inspect",
        "view",
        "cat",
    ];
    let primary_verb = if words.len() >= 2 && matches!(words[0].as_str(), "server" | "jira" | "ui") {
        words[1].as_str()
    } else {
        words[0].as_str()
    };
    if matches!(primary_verb, "merge" | "commit") {
        return false;
    }
    LEADING_READ_VERBS.contains(&primary_verb)
        || (!words.iter().any(|w| matches!(w.as_str(), "merge" | "commit"))
            && words.iter().any(|w| LEADING_READ_VERBS.contains(&w.as_str())))
}

fn split_identifier_words(ident: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in ident.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_ascii_lowercase();
        cur.push(ch.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

pub fn decide(mode: PermissionMode, kind: Option<&str>, options: &[PublicPermissionOption]) -> Decision {
    match mode {
        PermissionMode::ApproveAll => pick_approve(options, None).map_or(Decision::AskUser, Decision::AutoSelect),
        PermissionMode::ApproveReads => {
            if is_read_only_kind(kind) {
                pick_approve(options, None).map_or(Decision::AskUser, Decision::AutoSelect)
            } else {
                Decision::AskUser
            }
        }
        PermissionMode::DenyAll => pick_deny(options, None).map_or(Decision::AutoCancel, Decision::AutoSelect),
        PermissionMode::Ask => Decision::AskUser,
    }
}

/// Picks an approval option id: explicit match, else `allow_once`, `allow_always`, or any `allow*` kind.
pub fn pick_approve(options: &[PublicPermissionOption], explicit: Option<&str>) -> Option<String> {
    if let Some(id) = explicit {
        return options.iter().find(|o| o.option_id == id).map(|o| o.option_id.clone());
    }
    pick_by_kind(options, &["allow_once", "allow_always"], "allow")
}

/// Picks a denial option id: explicit match, else `reject_once`, `reject_always`, or any `reject*`/`deny*` kind.
pub fn pick_deny(options: &[PublicPermissionOption], explicit: Option<&str>) -> Option<String> {
    if let Some(id) = explicit {
        return options.iter().find(|o| o.option_id == id).map(|o| o.option_id.clone());
    }
    pick_by_kind(options, &["reject_once", "reject_always", "deny_once", "deny_always"], "reject")
        .or_else(|| pick_by_prefix(options, "deny"))
}

fn pick_by_kind(options: &[PublicPermissionOption], preferred: &[&str], fallback_prefix: &str) -> Option<String> {
    for target in preferred {
        if let Some(found) = options.iter().find(|o| o.kind.eq_ignore_ascii_case(target)) {
            return Some(found.option_id.clone());
        }
    }
    pick_by_prefix(options, fallback_prefix)
}

fn pick_by_prefix(options: &[PublicPermissionOption], prefix: &str) -> Option<String> {
    options.iter().find(|o| o.kind.to_ascii_lowercase().starts_with(prefix)).map(|o| o.option_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_options() -> Vec<PublicPermissionOption> {
        vec![
            PublicPermissionOption {
                option_id: "allow-1".into(),
                name: "Allow once".into(),
                kind: "allow_once".into(),
            },
            PublicPermissionOption {
                option_id: "allow-all".into(),
                name: "Allow always".into(),
                kind: "allow_always".into(),
            },
            PublicPermissionOption { option_id: "deny-1".into(), name: "Reject".into(), kind: "reject_once".into() },
        ]
    }

    #[test]
    fn approve_reads_allows_read_kinds_and_blocks_mutations() {
        let opts = sample_options();
        for kind in ["read", "Search", "THINK", "fetch", "list", "glob", "grep"] {
            assert_eq!(decide(PermissionMode::ApproveReads, Some(kind), &opts), Decision::AutoSelect("allow-1".into()));
        }
        for kind in [Some("edit"), Some("execute"), Some("delete"), None] {
            assert_eq!(decide(PermissionMode::ApproveReads, kind, &opts), Decision::AskUser);
        }
    }

    #[test]
    fn approve_all_deny_all_and_ask_follow_policy() {
        let opts = sample_options();
        assert_eq!(decide(PermissionMode::ApproveAll, Some("execute"), &opts), Decision::AutoSelect("allow-1".into()));
        assert_eq!(decide(PermissionMode::DenyAll, Some("read"), &opts), Decision::AutoSelect("deny-1".into()));
        assert_eq!(decide(PermissionMode::DenyAll, Some("read"), &[]), Decision::AutoCancel);
        assert_eq!(decide(PermissionMode::Ask, Some("read"), &opts), Decision::AskUser);
    }

    #[test]
    fn explicit_option_picks_exact_match_only() {
        let opts = sample_options();
        assert_eq!(pick_approve(&opts, Some("allow-all")).as_deref(), Some("allow-all"));
        assert_eq!(pick_approve(&opts, Some("missing")), None);
        assert_eq!(pick_deny(&opts, Some("deny-1")).as_deref(), Some("deny-1"));
        assert_eq!(pick_deny(&opts, Some("missing")), None);
    }

    #[test]
    fn permission_mode_parses_kebab_and_snake_case() {
        assert_eq!("approve-reads".parse::<PermissionMode>().unwrap(), PermissionMode::ApproveReads);
        assert_eq!("approve_all".parse::<PermissionMode>().unwrap(), PermissionMode::ApproveAll);
        assert_eq!("dangerously-skip-permissions".parse::<PermissionMode>().unwrap(), PermissionMode::ApproveAll);
        assert_eq!("bypassPermissions".parse::<PermissionMode>().unwrap(), PermissionMode::ApproveAll);
        assert_eq!("deny-all".parse::<PermissionMode>().unwrap(), PermissionMode::DenyAll);
        assert_eq!("ask".parse::<PermissionMode>().unwrap(), PermissionMode::Ask);
        assert!(is_bypass_mode_id("bypassPermissions"));
        assert!(is_bypass_mode_id("dangerously-skip-permissions"));
        assert!(!is_bypass_mode_id("default"));
        assert!("bogus".parse::<PermissionMode>().is_err());
    }

    #[test]
    fn is_read_only_tool_recognizes_external_mcp_reads_and_blocks_mutations() {
        for title in [
            "Read",
            "Grep",
            "Glob",
            "mcp__buildlink__server_read",
            "mcp__buildlink__server_read_many",
            "mcp__buildlink__server_search",
            "mcp__buildlink__server_find",
            "mcp__buildlink__server_ls",
            "mcp__buildlink__server_stat",
            "mcp__buildlink__server_context",
            "buildlink.server_read",
            "gerrit.get_file_diff",
            "gerrit.get_commit_message",
            "github.get_commit",
            "github.search_commits",
            "gitlab.list_merge_request_diffs",
            "gitlab.get_merge_request",
            "context7.query-docs",
            "context7.resolve-library-id",
            "web-reader.webReader",
            "Call tool `mcp__buildlink__server_read`",
        ] {
            assert!(is_read_only_tool(None, title), "expected read-only for {title}");
            assert!(is_read_only_tool(Some("other"), title), "expected read-only with kind=other for {title}");
        }

        for title in [
            "Edit",
            "MultiEdit",
            "Write",
            "NotebookEdit",
            "Bash",
            "mcp__buildlink__server_edit",
            "mcp__buildlink__server_write",
            "mcp__buildlink__server_patch",
            "mcp__buildlink__server_exec",
            "mcp__buildlink__server_remove",
            "mcp__buildlink__server_rename",
            "mcp__buildlink__server_mkdir",
            "mcp__buildlink__transfer_to_server",
            "mcp__buildlink__server_adb",
            "mcp__buildlink__server_tmux",
            "github.create_or_update_file",
            "github.merge_pull_request",
            "git.commit",
            "gerrit.publish_drafts",
            "gitlab.update_merge_request",
        ] {
            assert!(!is_read_only_tool(None, title), "expected non-readonly for {title}");
        }
        assert!(!is_read_only_tool(Some("execute"), "mcp__buildlink__server_read"));
        assert!(!is_read_only_tool(Some("edit"), "Read"));
    }
}
