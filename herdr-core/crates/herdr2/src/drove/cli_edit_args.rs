//! Clap arguments for `h2 drove edit`.
use clap::Args;
use std::path::PathBuf;

#[derive(clap::Args, Debug)]
pub struct DroveEditArgs {
    pub task: String,
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    #[arg(long)]
    pub stdin: bool,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub target: Option<String>,
    #[arg(long)]
    pub change: Option<String>,
    #[arg(long)]
    pub acceptance: Option<String>,
    #[arg(long)]
    pub constraints: Option<String>,
    #[arg(long)]
    pub ownership: Option<String>,
    #[arg(long)]
    pub verify: Option<String>,
    #[arg(long, value_delimiter = ',')]
    pub deps: Option<Vec<String>>,
    #[arg(long, conflicts_with = "deps")]
    pub clear_deps: bool,
    #[arg(long)]
    pub role: Option<String>,
    #[arg(long, conflicts_with = "no_worktree")]
    pub worktree: bool,
    #[arg(long, conflicts_with = "worktree")]
    pub no_worktree: bool,
    #[arg(long)]
    pub timeout: Option<u64>,
    #[arg(long)]
    pub no_review: bool,
    #[arg(long)]
    pub run: Option<String>,
    #[arg(long, value_name = "MACHINE")]
    pub on: Option<String>,
}
