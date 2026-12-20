use clap::{Args, Subcommand};
use serde_json::json;

use crate::api::{WorkspaceReposParams, WorkspaceWorktreePlanParams};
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
}
