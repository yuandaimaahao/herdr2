use clap::{Args, Subcommand};
use serde_json::json;

use crate::api::WorkspaceReposParams;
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
    Repos {
        /// Project directory. Defaults to the current directory of h2.
        #[arg(long)]
        cwd: Option<String>,
    },
}

pub fn execute(paths: &Paths, cli: WorkspaceCli) -> Result<Out, crate::rpc::RpcError> {
    match cli.sub {
        WorkspaceSub::Repos { cwd } => {
            let params = WorkspaceReposParams { cwd };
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
    }
}
