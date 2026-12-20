use clap::{Args, Subcommand};
use serde_json::json;

use crate::api::{WorkspaceCommitParams, WorkspaceReposParams, WorkspaceWorktreePlanParams};
use crate::paths::Paths;

use super::{Out, call};

#[derive(Args)]
pub struct WorkspaceCli {
    #[command(subcommand)]
    pub sub: WorkspaceSub,
}

#[derive(Subcommand)]
pub enum WorkspaceSub {
    /// Discover independent Git repositories below a project directory.
    Repos(WorkspaceReposParams),
    /// Plan read-only multi-repository session worktrees without creating them.
    WorktreePlan(WorkspaceWorktreePlanParams),
    /// Stage and commit selected repository-relative paths in independent Git repositories.
    Commit(WorkspaceCommitParams),
}

fn worktree_plan_human(value: &serde_json::Value) -> String {
    let count = value["repository_count"].as_u64().unwrap_or(0);
    let workspace = value["workspace_root"].as_str().unwrap_or("workspace");
    let tag = value["session_tag"].as_str().unwrap_or("session");
    let session_root = value["session_root"].as_str().unwrap_or("");
    if count == 0 {
        return format!("No Git repositories to plan under {workspace} for session {tag}");
    }
    let mut lines = vec![format!("{count} planned worktrees for session {tag} under {session_root}")];
    if let Some(repos) = value["repositories"].as_array() {
        for repo in repos {
            let name = repo["logical_name"].as_str().unwrap_or("?");
            let branch = repo["branch"].as_str().unwrap_or("?");
            let head: String = repo["base_head"].as_str().unwrap_or("HEAD").chars().take(12).collect();
            let path = repo["worktree_path"].as_str().unwrap_or("?");
            lines.push(format!("  {name:<24} {branch:<48} {head:<12}  {path}"));
        }
    }
    lines.join("\n")
}

fn commit_human(value: &serde_json::Value) -> String {
    let count = value["repository_count"].as_u64().unwrap_or(0);
    let dry_run = value["dry_run"].as_bool().unwrap_or(false);
    let message = value["message"].as_str().unwrap_or("");
    let succeeded = value["succeeded_count"].as_u64().unwrap_or(0);
    let failed = value["failed_count"].as_u64().unwrap_or(0);
    let mode = if dry_run { "dry-run" } else { "commit" };
    let mut lines =
        vec![format!("workspace {mode}: {count} repository selection(s), {succeeded} succeeded, {failed} failed")];
    if let Some(repos) = value["repositories"].as_array() {
        for repo in repos {
            let name = repo["logical_name"].as_str().unwrap_or("?");
            let phase = repo["phase"].as_str().unwrap_or("?");
            let paths = repo["paths"]
                .as_array()
                .map(|items| items.iter().filter_map(|p| p.as_str()).collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            if dry_run {
                lines.push(format!("  {name} [{phase}] would commit: {paths}"));
            } else if repo["failed"].as_bool().unwrap_or(false) {
                let error = repo["error"].as_str().unwrap_or("git failed");
                lines.push(format!("  {name} failed at {phase}: {error} ({paths})"));
            } else if repo["succeeded"].as_bool().unwrap_or(false) {
                lines.push(format!("  {name} succeeded [{phase}]: {paths}"));
            } else {
                lines.push(format!("  {name} [{phase}]: {paths}"));
            }
        }
    }
    if !message.is_empty() {
        lines.push(format!("  message: {message}"));
    }
    lines.join("\n")
}

pub fn execute(paths: &Paths, cli: WorkspaceCli) -> Result<Out, crate::rpc::RpcError> {
    match cli.sub {
        WorkspaceSub::Repos(params) => {
            let value = call(paths, "workspace.repos", json!(params))?;
            let count = value["repository_count"].as_u64().unwrap_or(0);
            let human = if count == 0 {
                format!("No Git repositories found under {}", value["workspace_root"].as_str().unwrap_or("workspace"))
            } else {
                let mut lines = vec![format!(
                    "{} Git repositories under {}",
                    count,
                    value["workspace_root"].as_str().unwrap_or("workspace")
                )];
                if let Some(repos) = value["repositories"].as_array() {
                    for repo in repos {
                        let name = repo["logical_name"].as_str().unwrap_or("?");
                        let branch = repo["branch"].as_str().unwrap_or("HEAD");
                        let changed = repo["changed_files"].as_u64().unwrap_or(0);
                        lines.push(format!("  {name:<24} {branch:<20} {changed} changed"));
                    }
                }
                lines.join("\n")
            };
            Ok(Out { json: value, human })
        }
        WorkspaceSub::WorktreePlan(params) => {
            let value = call(paths, "workspace.worktree_plan", json!(params))?;
            let human = worktree_plan_human(&value);
            Ok(Out { json: value, human })
        }
        WorkspaceSub::Commit(params) => {
            let value = call(paths, "workspace.commit", json!(params))?;
            let human = commit_human(&value);
            Ok(Out { json: value, human })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Cmd};
    use clap::Parser;

    fn parsed_repos(args: &[&str]) -> WorkspaceReposParams {
        let cli = Cli::try_parse_from([&["h2", "workspace", "repos"], args].concat()).unwrap();
        match cli.cmd.unwrap() {
            Cmd::Workspace(WorkspaceCli { sub: WorkspaceSub::Repos(params) }) => params,
            _ => panic!("expected workspace repos command"),
        }
    }

    fn parsed_worktree_plan(args: &[&str]) -> WorkspaceWorktreePlanParams {
        let cli = Cli::try_parse_from([&["h2", "workspace", "worktree-plan"], args].concat()).unwrap();
        match cli.cmd.unwrap() {
            Cmd::Workspace(WorkspaceCli { sub: WorkspaceSub::WorktreePlan(params) }) => params,
            _ => panic!("expected workspace worktree-plan command"),
        }
    }

    #[test]
    fn workspace_repos_cli_parses_max_depth_and_repeated_excludes() {
        let params = parsed_repos(&[
            "--cwd",
            "/work/project",
            "--max-depth",
            "2",
            "--exclude",
            "vendor",
            "--exclude",
            "node_modules",
        ]);
        assert_eq!(params.cwd.as_deref(), Some("/work/project"));
        assert_eq!(params.max_depth, Some(2));
        assert_eq!(params.exclude, vec!["vendor", "node_modules"]);

        let defaults = parsed_repos(&[]);
        assert_eq!(defaults.cwd, None);
        assert_eq!(defaults.max_depth, None);
        assert!(defaults.exclude.is_empty());
        assert!(Cli::try_parse_from(["h2", "workspace", "repos", "--max-depth", "-1"]).is_err());
    }

    #[test]
    fn workspace_repos_json_accepts_scan_options_and_keeps_old_payloads_valid() {
        let params: WorkspaceReposParams =
            serde_json::from_str(r#"{"cwd":"/work/project","max_depth":2,"exclude":["vendor","node_modules"]}"#)
                .unwrap();
        assert_eq!(params.cwd.as_deref(), Some("/work/project"));
        assert_eq!(params.max_depth, Some(2));
        assert_eq!(params.exclude, vec!["vendor", "node_modules"]);
        let encoded = serde_json::to_value(&params).unwrap();
        assert_eq!(encoded["max_depth"], 2);
        assert_eq!(encoded["exclude"], json!(["vendor", "node_modules"]));

        let legacy: WorkspaceReposParams = serde_json::from_str(r#"{"cwd":"/work/project"}"#).unwrap();
        assert_eq!(legacy.cwd.as_deref(), Some("/work/project"));
        assert_eq!(legacy.max_depth, None);
        assert!(legacy.exclude.is_empty());
        let legacy_encoded = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_encoded.get("max_depth").is_none());
        assert!(legacy_encoded.get("exclude").is_none());
    }

    #[test]
    fn workspace_worktree_plan_cli_parses_tag_and_scan_options() {
        let params = parsed_worktree_plan(&[
            "--cwd",
            "/work/project",
            "--session-tag",
            "sess-1",
            "--max-depth",
            "2",
            "--exclude",
            "vendor",
            "--exclude",
            "node_modules",
        ]);
        assert_eq!(params.cwd.as_deref(), Some("/work/project"));
        assert_eq!(params.session_tag, "sess-1");
        assert_eq!(params.max_depth, Some(2));
        assert_eq!(params.exclude, vec!["vendor", "node_modules"]);

        let defaults = parsed_worktree_plan(&["--session-tag", "sess-1"]);
        assert_eq!(defaults.cwd, None);
        assert_eq!(defaults.max_depth, None);
        assert!(defaults.exclude.is_empty());
        assert!(Cli::try_parse_from(["h2", "workspace", "worktree-plan"]).is_err());
    }

    #[test]
    fn workspace_worktree_plan_json_and_human_output_are_stable() {
        let params: WorkspaceWorktreePlanParams =
            serde_json::from_str(r#"{"cwd":"/work/project","session_tag":"sess-1"}"#).unwrap();
        assert_eq!(params.cwd.as_deref(), Some("/work/project"));
        assert_eq!(params.session_tag, "sess-1");
        assert_eq!(params.max_depth, None);
        assert!(params.exclude.is_empty());
        let encoded = serde_json::to_value(&params).unwrap();
        assert_eq!(encoded["session_tag"], "sess-1");
        assert!(encoded.get("max_depth").is_none());
        assert!(encoded.get("exclude").is_none());

        let with_options: WorkspaceWorktreePlanParams = serde_json::from_str(
            r#"{"cwd":"/work/project","session_tag":"sess-1","max_depth":2,"exclude":["vendor"]}"#,
        )
        .unwrap();
        assert_eq!(with_options.max_depth, Some(2));
        assert_eq!(with_options.exclude, vec!["vendor"]);

        let human = worktree_plan_human(&json!({
            "workspace_root": "/work/project",
            "session_tag": "sess-1",
            "session_root": "/state/worktrees/sessions/sess-1",
            "repository_count": 1,
            "repositories": [{
                "logical_name": "A1",
                "branch": "herdr2/session/sess-1/A1-0123456789abcdef",
                "base_head": "0123456789abcdef0123456789abcdef01234567",
                "worktree_path": "/state/worktrees/sessions/sess-1/A1"
            }]
        }));
        assert!(human.contains("1 planned worktrees for session sess-1"), "{human}");
        assert!(human.contains("A1"), "{human}");
        assert!(human.contains("herdr2/session/sess-1/A1-0123456789abcdef"), "{human}");
        assert!(human.contains("/state/worktrees/sessions/sess-1/A1"), "{human}");
        let empty = worktree_plan_human(&json!({
            "workspace_root": "/work/project",
            "session_tag": "sess-1",
            "session_root": "/state/worktrees/sessions/sess-1",
            "repository_count": 0,
            "repositories": []
        }));
        assert!(empty.contains("No Git repositories to plan"), "{empty}");
    }

    fn parsed_commit(args: &[&str]) -> WorkspaceCommitParams {
        let cli = Cli::try_parse_from([&["h2", "workspace", "commit"], args].concat()).unwrap();
        match cli.cmd.unwrap() {
            Cmd::Workspace(WorkspaceCli { sub: WorkspaceSub::Commit(params) }) => params,
            _ => panic!("expected workspace commit command"),
        }
    }

    #[test]
    fn workspace_commit_cli_and_json_parse_repeated_selections_and_dry_run() {
        let params = parsed_commit(&[
            "--cwd",
            "/work/project",
            "--selection",
            "A1:src/a.js",
            "--selection",
            "A2:README.md",
            "--message",
            "fix scoped commit",
            "--dry-run",
        ]);
        assert_eq!(params.cwd.as_deref(), Some("/work/project"));
        assert_eq!(params.message, "fix scoped commit");
        assert!(params.dry_run);
        assert_eq!(params.selections.len(), 2);
        assert_eq!(params.selections[0].repo, "A1");
        assert_eq!(params.selections[0].path, "src/a.js");
        assert_eq!(params.selections[1].repo, "A2");
        assert_eq!(params.selections[1].path, "README.md");
        assert!(Cli::try_parse_from(["h2", "workspace", "commit", "--selection", "bad", "--message", "x"]).is_err());
        assert!(Cli::try_parse_from(["h2", "workspace", "commit", "--message", "x"]).is_err());

        let json_params: WorkspaceCommitParams = serde_json::from_str(
            r#"{"cwd":"/work/project","message":"fix","selections":[{"repo":"A1","path":"a.txt"},{"repo":"A2","path":"b.txt"}]}"#,
        )
        .unwrap();
        assert!(!json_params.dry_run);
        assert_eq!(json_params.selections.len(), 2);
        assert_eq!(json_params.selections[1].repo, "A2");
        let encoded = serde_json::to_value(&json_params).unwrap();
        assert_eq!(encoded["selections"][0]["path"], "a.txt");
        assert!(encoded.get("dry_run").is_none());

        let human = commit_human(&json!({
            "workspace_root": "/work/project",
            "dry_run": false,
            "message": "fix",
            "repository_count": 2,
            "attempted_count": 2,
            "succeeded_count": 1,
            "failed_count": 1,
            "repositories": [
                {"logical_name":"A1","root":"/work/A1","paths":["a.txt"],"attempted":true,"succeeded":true,"failed":false,"phase":"done","multi_repo":null},
                {"logical_name":"A2","root":"/work/A2","paths":["b.txt"],"attempted":true,"succeeded":false,"failed":true,"phase":"commit","error":"nothing to commit"}
            ]
        }));
        assert!(human.contains("workspace commit: 2 repository selection(s), 1 succeeded, 1 failed"), "{human}");
        assert!(human.contains("A1 succeeded [done]: a.txt"), "{human}");
        assert!(human.contains("A2 failed at commit: nothing to commit (b.txt)"), "{human}");
    }
}
