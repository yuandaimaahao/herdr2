pub mod acp;
pub mod addr;
pub mod agents;
pub mod ai;
pub mod api;
pub mod attach;
pub mod checkpoint;
pub mod checkpoint_safety;
pub mod cli;
pub mod cli_sessions;
pub(crate) mod cli_sessions_worktree;
pub mod client;
pub mod communication;
pub mod config;
pub mod cron;
pub mod crypto;
pub mod events;
pub mod exec;
pub mod files;
pub mod foreground;
pub mod fs_watch;
pub mod gateway;
pub mod handoff;
pub mod holder;
pub mod holder_proto;
pub mod im;
pub mod input;
mod kept;
pub mod keys;
pub mod locale;
pub mod machines;
pub mod mcp;
pub mod migration;
pub mod notes;
pub mod pair;
mod pair_worker_mcp;
pub mod paths;
pub mod permissions;
pub mod picker;
pub mod platform;
pub mod probe;
pub mod providers;
pub mod pty_adapters;
pub mod pty_input;
pub mod pty_prompt;
pub mod pty_transcript;
pub mod put;
pub mod relay;
pub mod releases;
pub mod remote;
mod restart;
pub mod resume;
pub mod review;
pub mod rpc;
pub mod runtime;
pub mod runtime_digest;
pub mod sandbox;
pub mod server;
pub mod ssh_auth;
pub mod status;
pub mod stitch;
pub mod sweep;
pub mod templates;
pub mod terminals;
pub mod transcript;
pub mod verify_quality;
pub mod viewers;
pub mod wait;
pub mod wire;
pub mod workspace_repos;
pub mod worktree;
mod zcode;

/// The folder tests put their scratch data in: `H2_TEST_TMPDIR` if set, else
/// /var/tmp, whose short path keeps socket paths under the macOS limit.
#[cfg(test)]
pub(crate) fn test_tmp() -> std::path::PathBuf {
    std::env::var_os("H2_TEST_TMPDIR").map_or_else(|| "/var/tmp".into(), Into::into)
}
