//! The method table: every method's description, errors and handler. Its
//! params and results are in `api/types.rs`; `run` and the waits have their
//! own files.

use crate::agents::{Agent, NewAgent, Public};
use crate::rpc::{RpcError, methods};
use crate::runtime::{Core, Exit, TargetKey, now_ms};
use crate::wait::{WaitResult, WaitSpec};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

pub const GENERATION: u32 = 1;
pub const FEATURES: &[&str] = &[
    "framed",
    "events",
    "status",
    "acp",
    "mcp",
    "attach",
    "shell",
    "resize_notifications",
    "automatic_input",
    "restart_environment",
    "drove",
    "ai",
    "multimodal",
    "cron",
    "im",
    "pair",
    "gateway",
];
pub const FINISHED_LINES: usize = 1000;
/// Agent and terminal identity variables stripped unless explicitly passed by a caller.
pub const IDENTITY_VARS: &[&str] = &[
    "H2_AGENT_ID",
    "H2_AGENT_SOCKET",
    "H2_TERMINAL_ID",
    "H2_TERMINAL_SOCKET",
    "ANTIGRAVITY_SOURCE_METADATA",
    "AGY_LLM_GATEWAY_PROXY_URL",
];

mod config;
pub(crate) use config::agent_config;
mod cron;
mod doc;
pub(crate) mod fs;
mod gateway;
pub(crate) mod handoff;
pub(crate) mod im;
mod pair;
mod pty;
mod review;
pub(crate) mod run;
mod types;
use cron::*;
use doc::*;
pub use fs::*;
use gateway::*;
use im::*;
use pair::*;
use pty::*;
pub(crate) use pty::{codex_wayland_display_quirk, prepare_windows_pty_env, pty_child_env, terminal_env};
mod waiting;
mod worktree;
pub(crate) use run::{agent_env, child_env, not_stopping, tail_address};
pub use types::*;
use waiting::*;

/// The whole API as an OpenRPC document, generated from the method table.
pub fn openrpc() -> serde_json::Value {
    let (methods, defs) = discover();
    crate::rpc::openrpc(methods, defs, &version(), GENERATION)
}

/// One call: the core plus the connection it came on.
pub struct Call<'a> {
    pub core: &'a Arc<Core>,
    /// The framed connection, if any.
    pub conn: Option<&'a Arc<crate::wire::Conn>>,
    /// Where a plain connection receives its subscription.
    pub plain: Option<&'a std::sync::Mutex<Option<PlainSub>>>,
}

impl std::ops::Deref for Call<'_> {
    type Target = Arc<Core>;
    fn deref(&self) -> &Arc<Core> {
        self.core
    }
}

type Ctx<'a> = &'a Call<'a>;

methods! { 'a => Ctx<'a>;
    "hello" => hello, HelloParams => HelloResult,
        "Handshake: protocol generation, core identity, methods and features. `framed: true` switches the connection to framed mode.",
        errors ["unsupported_generation"];
    "server.status" => server_status, Empty => StatusResult,
        "This core's identity, version, pid, uptime and agent counts.",
        errors [];
    "workspace.repos" => workspace_repos, WorkspaceReposParams => WorkspaceReposResult,
        "Discover local Git repositories below a workspace directory and return read-only per-repository status.",
        errors ["invalid_params"];
    "workspace.worktree_plan" => workspace_worktree_plan, WorkspaceWorktreePlanParams => WorkspaceWorktreePlanResult,
        "Plan deterministic per-repository session worktrees for a non-Git multi-repository workspace without creating them.",
        errors ["invalid_params"];
    "server.stop" => server_stop, Empty => StopResult,
        "Stop the core and its ACP agents. Kept agents recover when the core next starts.",
        errors [];
    "server.restart" => server_restart, RestartParams => StopResult,
        "Planned restart (e.g. after an update): live ACP sessions stop cleanly and kept agents resume on startup.",
        errors ["invalid_params"];
    "agent.run" => worktree::agent_run_prepared, RunParams => RunResult,
        "Start an ACP agent (preset, command, or template) with no PTY or terminal info, optionally queue its initial prompt, and return once the ACP session is ready.",
        errors ["invalid_params", "name_taken", "spawn_failed", "unavailable", "invalid_template", "not_found", "machine_unknown", "config"];
    "templates.list" => templates_list, Empty => TemplatesResult,
        "Templates by name and description, so you can pick a role without knowing its command.",
        errors [];
    "agent.list" => agent_list, ListParams => ListResult,
        "Live agents (all with `all`), optionally filtered by labels.",
        errors [];
    "agent.get" => agent_get, AgentParams => Public,
        "One agent's facts, live or finished.",
        errors ["not_found", "machine_unknown"];
    "agent.kill" => agent_kill, AgentParams => Public,
        "Terminate an ACP agent (HUP, then TERM, then KILL). Returns the observed record.",
        errors ["not_found", "machine_unknown"];
    "agent.rm" => agent_rm, AgentParams => RemoveResult,
        "Remove a finished agent.",
        errors ["not_found", "machine_unknown", "live"];
    "agent.keep" => agent_keep, KeepParams => Public,
        "Set whether a live agent resumes cleanly via `session/load` after crash or planned restart.",
        errors ["not_found", "invalid_params"];
    "agent.label" => agent_label, LabelParams => Public,
        "Set or remove labels (free-form `key=value`, never interpreted).",
        errors ["not_found", "machine_unknown", "invalid_params"];
    "agent.read" => agent_read, ReadParams => ReadResult,
        "Rendered JSONL transcript (`transcript`), `--last` final assistant message (`last`), or trailing history lines.",
        errors ["not_found", "machine_unknown", "invalid_params", "config"];
    "agent.send" => agent_send, SendParams => SendResult,
        "Enqueue a prompt into the agent's serial ACP inbox, or cancel the active turn and steer immediately with `steer`.",
        errors ["not_found", "machine_unknown", "finished", "unavailable", "blocked", "status_mismatch", "invalid_params", "config"];
    "agent.inbox_edit" => agent_inbox_edit, InboxEditParams => Public,
        "Edit a queued prompt in an ACP agent's serial inbox before its turn starts.",
        errors ["not_found", "machine_unknown", "finished", "invalid_params"];
    "agent.inbox_remove" => agent_inbox_remove, InboxRemoveParams => Public,
        "Remove a queued prompt from an ACP agent's serial inbox before its turn starts.",
        errors ["not_found", "machine_unknown", "finished"];
    "agent.inbox_send" => agent_inbox_send, InboxSendParams => Public,
        "Interrupt the active turn if needed and immediately send a queued prompt from an ACP agent's serial inbox.",
        errors ["not_found", "machine_unknown", "finished", "unavailable"];
    "agent.inbox_resume" => agent_inbox_resume, AgentParams => Public,
        "Re-enqueue paused inbox prompts preserved across a restart or reboot and resume delivery.",
        errors ["not_found", "machine_unknown", "finished", "unavailable"];
    "agent.inbox_clear_paused" => agent_inbox_clear_paused, AgentParams => Public,
        "Discard paused inbox prompts preserved across a restart or reboot.",
        errors ["not_found", "machine_unknown", "finished"];
    "agent.wait" => agent_wait, WaitParams => crate::wait::WaitResult,
        "Wait until an agent leaves `working` (idle, blocked, error, or exited). Already not working returns immediately. With `children`, wait on subordinate agents.",
        errors ["not_found", "machine_unknown", "invalid_params", "needs_target", "config"];
    "agent.interrupt" => agent_interrupt, InterruptParams => InterruptResult,
        "Send ACP `session/cancel` to abort the current turn cleanly without killing the agent process.",
        errors ["not_found", "machine_unknown", "finished", "unavailable", "invalid_params"];
    "agent.approve" => agent_approve, ApproveParams => ApproveResult,
        "Approve a blocked agent's pending ACP `session/request_permission` prompt.",
        errors ["not_found", "machine_unknown", "finished", "invalid_state", "invalid_params"];
    "agent.deny" => agent_deny, ApproveParams => ApproveResult,
        "Deny or cancel a blocked agent's pending ACP `session/request_permission` prompt.",
        errors ["not_found", "machine_unknown", "finished", "invalid_state", "invalid_params"];
    "agent.answer" => agent_answer, AnswerParams => AnswerResult,
        "Answer or cancel a blocked agent's pending ACP `elicitation/create` question prompt.",
        errors ["not_found", "machine_unknown", "finished", "invalid_state", "invalid_params"];
    "agent.config" => agent_config, ConfigParams => Public,
        "Set a live ACP session configuration option (model, reasoning effort, fast mode, session mode) and return the updated agent record.",
        errors ["not_found", "machine_unknown", "finished", "unavailable", "invalid_params", "spawn_failed"];
    "agent.put" => fs::agent_put, PutParams => PutResult,
        "Write bytes to a file beside a live agent, on its machine, for it to read. Lands in an isolated directory removed with the agent.",
        errors ["not_found", "machine_unknown", "finished", "invalid_params"];
    "agent.handoff" => handoff::agent_handoff, HandoffParams => HandoffResult,
        "Hand off, fork, open a side chat, or merge back session context across ACP agents and PTY terminals.",
        errors ["not_found", "machine_unknown", "invalid_params", "name_taken", "config", "spawn_failed", "unavailable", "stopping"];
    "agent.review" => review::agent_review, ReviewParams => ReviewResult,
        "Deliver structured line-level diff review comments to a live ACP agent or PTY terminal.",
        errors ["not_found", "machine_unknown", "finished", "invalid_params", "blocked", "stopping"];
    "terminal.run" => worktree::terminal_run_prepared, TerminalRunParams => TerminalRunResult,
        "Start a program in a pseudo-terminal (`shell`, command, or template). With `wait`, wait for it to finish and return its screen.",
        errors ["invalid_params", "name_taken", "spawn_failed", "unavailable", "invalid_template", "not_found", "machine_unknown", "config"];
    "terminal.list" => terminal_list, ListParams => TerminalListResult,
        "Live interactive PTY terminals (all with `all`), optionally filtered by labels.",
        errors [];
    "terminal.get" => terminal_get, TerminalParams => crate::terminals::Public,
        "One terminal's facts, live or finished.",
        errors ["not_found", "machine_unknown"];
    "terminal.kill" => terminal_kill, TerminalParams => crate::terminals::Public,
        "End a terminal's program (HUP, then TERM, then KILL). Returns the observed record.",
        errors ["not_found", "machine_unknown"];
    "terminal.rm" => terminal_rm, TerminalParams => RemoveResult,
        "Remove a finished terminal.",
        errors ["not_found", "machine_unknown", "live"];
    "terminal.keep" => terminal_keep, TerminalKeepParams => crate::terminals::Public,
        "Keep a live terminal recoverable after crash or restart by launching a replacement shell.",
        errors ["not_found", "invalid_params"];
    "terminal.label" => terminal_label, TerminalLabelParams => crate::terminals::Public,
        "Set or remove labels (free-form `key=value`, never interpreted).",
        errors ["not_found", "machine_unknown", "invalid_params"];
    "terminal.read" => terminal_read, TerminalReadParams => TerminalReadResult,
        "A terminal's screen, or scrollback history lines.",
        errors ["not_found", "machine_unknown"];
    "terminal.attach" => terminal_attach, AttachParams => AttachResult,
        "Open a live terminal viewer stream on this framed connection.",
        errors ["not_found", "machine_unknown", "finished", "needs_framed", "refused"];
    "terminal.send" => terminal_send, TerminalSendParams => TerminalSendResult,
        "Paste text into a live terminal and submit with Enter.",
        errors ["not_found", "machine_unknown", "finished", "unavailable", "blocked", "status_mismatch", "invalid_params", "config"];
    "terminal.wait" => terminal_wait, TerminalWaitParams => crate::wait::WaitResult,
        "Wait until a terminal leaves `working` (done, idle, blocked, error, exited) or matches `output`.",
        errors ["not_found", "machine_unknown", "invalid_params", "needs_target", "config"];
    "terminal.keys" => terminal_keys, KeysParams => KeysResult,
        "Send named keys (enter, esc, tab, ctrl+c, ...) to a live terminal.",
        errors ["not_found", "machine_unknown", "finished", "unavailable", "invalid_params", "config"];
    "terminal.interrupt" => terminal_interrupt, TerminalInterruptParams => TerminalInterruptResult,
        "Send interrupt key (Esc or Ctrl-C) to a live terminal and watch for an effect.",
        errors ["not_found", "machine_unknown", "finished", "unavailable", "invalid_params"];
    "terminal.put" => terminal_put, TerminalPutParams => PutResult,
        "Write bytes to a file beside a live terminal for its program to read.",
        errors ["not_found", "machine_unknown", "finished", "invalid_params"];
    "machine.exec" => machine_exec, ExecParams => ExecResult,
        "Run one non-agent command here or on a machine (`on`); returns exit code and stdout/stderr (base64). `argv` runs directly, `line` in that machine's shell.",
        errors ["invalid_params", "spawn_failed", "machine_unknown", "unavailable", "needs_update"];
    "file.read" => fs::file_read, FileReadParams => FileReadResult,
        "Read a text file here or on a machine (`on`): lines from `offset`, at most `limit` and 8 MB, and how many it has.",
        errors ["invalid_params", "not_found", "not_text", "io", "machine_unknown", "unavailable", "needs_update"];
    "file.write" => fs::file_write, FileWriteParams => FileResult,
        "Write a file here or on a machine (`on`), making missing folders. Swapped atomically.",
        errors ["invalid_params", "io", "machine_unknown", "unavailable", "needs_update"];
    "file.edit" => fs::file_edit, FileEditParams => FileResult,
        "Edit a text file here or on a machine (`on`): each `old` must match once; all or none.",
        errors ["invalid_params", "edit_failed", "not_found", "not_text", "io", "machine_unknown", "unavailable", "needs_update"];
    "fs.stat" => fs::fs_stat, FsStatParams => FsStatResult,
        "Stat a file or folder on this core: existence, kind (file, dir, symlink, other, missing), size, mtime, and readonly.",
        errors ["invalid_params"];
    "fs.list" => fs::fs_list, FsListParams => FsListResult,
        "List a folder's immediate children on this core, directories first, with per-entry kind, size and mtime.",
        errors ["invalid_params", "not_found", "io"];
    "fs.read_bytes" => fs::fs_read_bytes, FsReadBytesParams => FsReadBytesResult,
        "Read raw file bytes (base64) on this core from `offset`, at most `max_bytes` (default 8 MB, cap 16 MB), with paging hints.",
        errors ["invalid_params", "not_found", "io"];
    "fs.write_bytes" => fs::fs_write_bytes, FsWriteBytesParams => FileResult,
        "Write raw bytes (standard base64, at most 16 MB) to a file on this core, optionally atomic, creating folders, with Unix mode.",
        errors ["invalid_params", "io"];
    "fs.watch_next" => fs::fs_watch_next, FsWatchParams => FsWatchResult,
        "Long-poll one batch of folder changes on this core: absolute paths created, changed or removed under `path` (recursive), or `timed_out`.",
        errors ["invalid_params", "not_found", "too_many_watchers"];
    "doc.get" => doc_get, DocGetParams => DocGetResult,
        "Read an opaque JSON document and its version (zero when never written). Optional `on` selects another machine.",
        errors ["invalid_params", "machine_unknown", "unavailable", "needs_update"];
    "doc.set" => doc_set, DocSetParams => DocSetResult,
        "Write an opaque JSON document (at most 1 MiB) if its version still matches. Null deletes the value while retaining version.",
        errors ["invalid_params", "conflict", "internal", "machine_unknown", "unavailable", "needs_update"];
    "events.subscribe" => fs::events_subscribe, SubscribeParams => SubscribeResult,
        "Snapshot of matching agents, then ordered fact changes (created, lost, restarted, keep, finished, removed, status, turn, title, labels, transcript, doc) as `event` notifications, `heartbeat` every 15 s, and `missed` + snapshot when behind.",
        errors ["not_found", "machine_unknown"];
    "machine.add" => machine_add, MachineAddParams => crate::machines::Machine,
        "Add another machine: dial it over ssh, check that h2 answers there, and keep it under a name.",
        errors ["invalid_params", "name_taken", "already_added", "unreachable", "h2_missing", "incompatible"];
    "machine.list" => machine_list, Empty => MachineListResult,
        "The machines this core has added.",
        errors [];
    "machine.connect" => machine_connect, MachineParams => crate::remote::MachineView,
        "Dial a machine now instead of at its next retry (after a login), and report its line.",
        errors ["machine_unknown"];
    "machine.rename" => machine_rename, MachineRenameParams => crate::machines::Machine,
        "Give a machine a new name here. Only this core's name for it changes.",
        errors ["invalid_params", "name_taken", "machine_unknown"];
    "machine.rm" => machine_rm, MachineParams => RemoveResult,
        "Forget a machine. Its agents keep running there.",
        errors ["machine_unknown"];
    "drove.settings.get" => drove_settings_get, DroveOnParams => crate::drove::types::DroveSettingsResult,
        "Read Drove roles, AI configuration, optional Magpie settings, and known ACP agents.",
        errors ["machine_unknown", "unavailable"];
    "drove.settings.set" => drove_settings_set, crate::drove::types::DroveSettingsSetParams => crate::drove::types::DroveSettingsResult,
        "Update Drove configuration and secrets (0600).",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "drove.probe" => drove_probe, DroveProbeParams => crate::drove::types::ProbeSnapshot,
        "Probe installed ACP agents and discover their model and effort options.",
        errors ["machine_unknown", "unavailable"];
    "drove.ai.test" => drove_ai_test, DroveAiTestParams => crate::drove::probe::AiTestResult,
        "Test generic OpenAI-compatible AI endpoint URL and API key.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "drove.roles.ai_configure" => drove_roles_ai_configure, crate::drove::types::DroveRolesAiConfigureParams => crate::drove::types::DroveRolesAiConfigureResult,
        "Use the configured AI assistant model to automatically configure Drove roles, models, candidate strengths, and routing notes.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "drove.magpie.test" => drove_magpie_test, DroveMagpieTestParams => crate::drove::magpie::MagpieTestResult,
        "Test optional Magpie quota gateway connectivity.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "drove.web.open" => drove_web_open, DroveWebOpenParams => crate::drove::types::DroveWebOpenResult,
        "Return or open the Drove Web UI URL (proxying open requests back to desktop peers over SSH).",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "drove.http_proxy" => drove_http_proxy, crate::drove::http::HttpProxyRequest => crate::drove::http::HttpProxyResponse,
        "Internal HTTP federation proxy for Drove Web across connected SSH machines.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "drove.subscribe" => drove_subscribe, Empty => DroveSubscribeResult,
        "Subscribe to Drove change and item events on a framed connection.",
        errors ["needs_framed"];
    "ai.status" => ai_status, crate::ai::AiOnParams => crate::ai::AiStatus,
        "Read global Core AI Assistant configuration, masked secret status, available models, circuit breaker state, and KV-cache / token usage metrics.",
        errors ["machine_unknown", "unavailable"];
    "ai.settings.set" => ai_settings_set, crate::ai::AiSettingsSetParams => crate::ai::AiStatus,
        "Update global Core AI Assistant settings, Core-level switches, and 0600 API key secret.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "ai.models" => ai_models, crate::ai::AiModelsParams => crate::ai::AiModelsResult,
        "Fetch available model IDs from an OpenAI-compatible AI endpoint (/models) without running a chat completion.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "ai.test" => ai_test, crate::ai::AiTestParams => crate::ai::AiTestResult,
        "Test OpenAI-compatible AI endpoint connectivity and refresh discovered models.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "ai.probe_prompt_mode" => ai_probe_prompt_mode, crate::ai::AiOnParams => crate::ai::AiProbePromptModeResult,
        "Clear prior prompt-prefix KV-cache detection records, set prompt mode to auto, and actively re-detect whether shared prefix or compact prompt mode should be used.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "ai.complete" => ai_complete, crate::ai::AiCompleteParams => crate::ai::AiCompleteResult,
        "Run a bounded pure-text completion through the shared Core AI runtime with KV-cache prefix reuse.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "ai.classify_terminal_state" => ai_classify_terminal_state, crate::ai::ClassifyTerminalStateParams => crate::ai::ClassifyTerminalStateResult,
        "Arbitrate a non-OSC-7501 interactive PTY CLI agent's execution state from its quiet screen tail.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "ai.handoff_recommend" => handoff::ai_handoff_recommend, crate::ai::HandoffRecommendParams => crate::ai::HandoffRecommendResult,
        "Recommend a complementary target agent preset, handoff mode, and pre-filled note from an upstream session's recent turns.",
        errors ["not_found", "machine_unknown", "invalid_params", "stopping"];
    "ai.briefing" => ai_briefing, crate::ai::BriefingParams => crate::ai::BriefingSnapshot,
        "Aggregate local and remote agents, terminals, and Drove DAG runs into a priority catch-up briefing with permission clustering and downstream impact ranking.",
        errors ["machine_unknown", "invalid_params", "unavailable"];
    "ai.summarize_agent" => ai_summarize_agent, crate::ai::SummarizeAgentParams => crate::ai::AgentDigestResult,
        "Generate or refresh an adaptive semantic title and one-sentence progress micro-summary for an agent or terminal.",
        errors ["not_found", "machine_unknown", "invalid_params", "unavailable"];
    "ai.commit_message" => ai_commit_message, crate::ai::CommitMessageParams => crate::ai::CommitMessageResult,
        "Generate a concise Git commit message for uncommitted changes in a repository using Core AI.",
        errors ["machine_unknown", "invalid_params", "unavailable"];
    "ai.polish_prompt" => ai_polish_prompt, crate::ai::PolishPromptParams => crate::ai::PolishPromptResult,
        "Rewrite a rough draft prompt into a clearer, well-structured prompt for an ACP or CLI coding agent using Core AI.",
        errors ["machine_unknown", "invalid_params", "unavailable"];
    "ai.predict_prompt" => ai_predict_prompt, crate::ai::PredictPromptParams => crate::ai::PredictPromptResult,
        "Predict contextual follow-up prompts or inline draft completions for an ACP or CLI coding agent using Core AI.",
        errors ["machine_unknown", "invalid_params", "unavailable"];
    "checkpoint.list" => checkpoint_list, CheckpointListParams => CheckpointListResult,
        "List hidden Git ref checkpoints and workspace isolation status for an agent or terminal.",
        errors ["not_found", "machine_unknown", "invalid_params"];
    "checkpoint.capture" => checkpoint_capture, CheckpointCaptureParams => CheckpointCaptureResult,
        "Capture a manual hidden Git ref checkpoint for an agent or terminal without modifying the user's index.",
        errors ["not_found", "machine_unknown", "needs_target", "invalid_params"];
    "checkpoint.diff" => checkpoint_diff, CheckpointDiffParams => crate::checkpoint::CheckpointDiff,
        "Compute the pure authored unified diff and file stats between two checkpoints, excluding upstream pull/merge noise.",
        errors ["not_found", "machine_unknown", "invalid_params"];
    "checkpoint.rollback" => checkpoint_rollback, CheckpointRollbackParams => crate::checkpoint::CheckpointRollbackResult,
        "Roll back an agent or terminal session (and optionally workspace files) to an earlier checkpoint turn.",
        errors ["not_found", "machine_unknown", "invalid_params", "busy", "unavailable", "confirm_required", "shared_workspace", "spawn_failed"];
    "checkpoint.bisect" => checkpoint_bisect, crate::ai::CheckpointBisectParams => crate::ai::CheckpointBisectResult,
        "Locate which checkpoint turn most likely introduced a reported bug or regression and recommend a safe rollback anchor.",
        errors ["not_found", "machine_unknown", "invalid_params", "unavailable"];
    "checkpoint.hook" => checkpoint_hook, CheckpointHookParams => CheckpointHookResult,
        "Internal lifecycle hook callback invoked by instrumented terminal CLIs (Claude, Codex, Agy).",
        errors ["not_found", "invalid_params"];
    "session.list" => session_list, SessionListParams => crate::cli_sessions::CliSessionListResult,
        "List historical CLI agent sessions for a workspace and CLI agent, including full-access resume commands.",
        errors ["not_found", "machine_unknown", "invalid_params"];
    "session.read" => session_read, SessionReadParams => crate::cli_sessions::CliSessionReadResult,
        "Read structured conversation entries of a historical CLI agent session.",
        errors ["not_found", "machine_unknown", "invalid_params"];
    "adapter.status" => adapter_status, AdapterStatusParams => crate::acp::adapters::AdapterStatusResult,
        "Inspect managed ACP adapter availability, installation source, version, and background install state.",
        errors ["machine_unknown", "unavailable"];
    "adapter.install" => adapter_install, AdapterInstallParams => crate::acp::adapters::AdapterInstallResult,
        "Download and install missing managed ACP adapters from the official ACP Registry (standalone binary or isolated npm prefix).",
        errors ["invalid_params", "machine_unknown", "unavailable", "config"];
    "adapter.update" => adapter_update, AdapterUpdateParams => crate::acp::adapters::AdapterInstallResult,
        "Refresh the official ACP Registry index and update managed ACP adapters to the latest version.",
        errors ["invalid_params", "machine_unknown", "unavailable", "config"];
    "adapter.config.set" => adapter_config_set, AdapterConfigSetParams => crate::acp::adapters::AdapterStatusResult,
        "Update ACP adapter and runtime defaults (auto_install_adapters, acp_registry_url, default_permissions, inject_mcp) in config.toml.",
        errors ["invalid_params", "machine_unknown", "unavailable", "config"];
    "cron.list" => cron_list, crate::cron::types::CronListParams => crate::cron::types::CronListResult,
        "List scheduled jobs (include paused/completed with `all`).",
        errors ["machine_unknown", "unavailable"];
    "cron.get" => cron_get, crate::cron::types::CronGetParams => crate::cron::types::CronJob,
        "Show one scheduled job's full definition and live status.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.create" => cron_create, crate::cron::types::CronCreateParams => crate::cron::types::CronJob,
        "Create a scheduled job targeting an ACP agent (`acp`) or PTY CLI agent (`cli`).",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "cron.edit" => cron_edit, crate::cron::types::CronEditParams => crate::cron::types::CronJob,
        "Edit an existing scheduled job's schedule, prompt, agent, or lifecycle options.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.pause" => cron_pause, crate::cron::types::CronPauseParams => crate::cron::types::CronJob,
        "Pause a scheduled job without deleting it.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.resume" => cron_resume, crate::cron::types::CronResumeParams => crate::cron::types::CronJob,
        "Resume a paused or completed scheduled job (`at` or `run_now` optional).",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.run" => cron_run, crate::cron::types::CronRunParams => crate::cron::types::CronRunResult,
        "Trigger a scheduled job immediately (optionally `wait: true` for completion and output).",
        errors ["not_found", "busy", "invalid_params", "machine_unknown", "unavailable"];
    "cron.cancel" => cron_cancel, crate::cron::types::CronCancelParams => crate::cron::types::CronCancelResult,
        "Stop a scheduled job's active in-flight run without modifying its schedule.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.rm" => cron_rm, crate::cron::types::CronRemoveParams => crate::cron::types::CronRemoveResult,
        "Remove a scheduled job and its archived outputs.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.runs" => cron_runs, crate::cron::types::CronRunsParams => crate::cron::types::CronRunsResult,
        "List durable execution history (or recycle bin with `trash: true`) across all jobs or filtered by one job.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.run_trash" => cron_run_trash, crate::cron::types::CronRunTrashParams => crate::cron::types::CronRunMutationResult,
        "Move one finished run, all finished runs of a job, or all finished runs into the recycle bin.",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "cron.run_restore" => cron_run_restore, crate::cron::types::CronRunRestoreParams => crate::cron::types::CronRunMutationResult,
        "Restore one trashed run, all trashed runs of a job, or all trashed runs from the recycle bin.",
        errors ["not_found", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "cron.run_purge" => cron_run_purge, crate::cron::types::CronRunPurgeParams => crate::cron::types::CronRunMutationResult,
        "Permanently delete a trashed run record (or any finished run with `force: true`) and its archived Markdown output file.",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "cron.runs_empty_trash" => cron_runs_empty_trash, crate::cron::types::CronRunsEmptyTrashParams => crate::cron::types::CronRunMutationResult,
        "Permanently delete all trashed run records (optionally scoped to one job) and their archived Markdown output files.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.output" => cron_output, crate::cron::types::CronOutputParams => crate::cron::types::CronOutputResult,
        "Read the full archived Markdown output of a scheduled run or a job's latest run.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "cron.status" => cron_status, crate::cron::types::CronStatusParams => crate::cron::types::CronStatusResult,
        "Inspect background cron scheduler liveness, active runs, and next due job.",
        errors ["machine_unknown", "unavailable"];
    "cron.tick" => cron_tick, crate::cron::types::CronTickParams => crate::cron::types::CronTickResult,
        "Evaluate due scheduled jobs immediately (optionally waiting for dispatched runs to finish).",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "cron.optimize_schedule" => cron_optimize_schedule, crate::cron::types::CronOptimizeScheduleParams => crate::cron::types::CronOptimizeScheduleResult,
        "Parse and optimize a natural-language or cron schedule description using Core AI, validating the resulting schedule.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "im.status" => im_status, ImOnParams => crate::im::ImStatusResult,
        "Inspect native IM Bot accounts (Feishu/Lark, WeChat ClawBot, QQ Bot, Telegram), connection status, and bound sessions.",
        errors ["machine_unknown", "unavailable"];
    "im.account.add" => im_account_add, ImAccountAddParams => crate::im::platform::ImAccountStatus,
        "Create a new IM Bot account with 0600 secret storage and optionally connect immediately.",
        errors ["invalid_params", "config", "machine_unknown", "unavailable"];
    "im.account.update" => im_account_update, ImAccountUpdateParams => crate::im::platform::ImAccountStatus,
        "Update an IM Bot account's configuration, allowlist, or secrets and optionally reconnect.",
        errors ["not_found", "invalid_params", "config", "machine_unknown", "unavailable"];
    "im.account.remove" => im_account_remove, ImAccountIdParams => ImAccountRemoveResult,
        "Stop and delete an IM Bot account and its stored credentials.",
        errors ["not_found", "machine_unknown", "unavailable"];
    "im.account.start" => im_account_start, ImAccountIdParams => crate::im::platform::ImAccountStatus,
        "Connect an IM Bot account to its platform gateway.",
        errors ["not_found", "config", "machine_unknown", "unavailable"];
    "im.account.stop" => im_account_stop, ImAccountIdParams => crate::im::platform::ImAccountStatus,
        "Disconnect an IM Bot account from its platform gateway.",
        errors ["not_found", "machine_unknown", "unavailable"];
    "im.account.login" => im_account_login, ImAccountIdParams => crate::im::platform::LoginState,
        "Start QR login (WeChat ClawBot) or one-click QR app registration (Feishu/Lark).",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "im.account.login.status" => im_account_login_status, ImAccountIdParams => crate::im::platform::LoginState,
        "Poll current QR login or app registration progress for an IM Bot account.",
        errors ["not_found", "machine_unknown", "unavailable"];
    "im.account.login.cancel" => im_account_login_cancel, ImAccountIdParams => crate::im::platform::LoginState,
        "Cancel an in-progress QR login flow.",
        errors ["not_found", "machine_unknown", "unavailable"];
    "im.account.allowlist" => im_account_allowlist, ImAllowlistParams => crate::im::platform::ImAccountStatus,
        "Add, remove, or clear authorized sender IDs in an IM Bot account's allowlist.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "im.account.test" => im_account_test, ImTestParams => ImTestResult,
        "Send a test message to the last active peer of an online IM Bot account.",
        errors ["not_found", "invalid_state", "unavailable", "machine_unknown"];
    "im.send" => im_send, ImSendParams => crate::im::ImSendResult,
        "Send a message through an online Herdr2 IM Bot (Feishu/Lark, etc.) to a specific chat/user or last active peer.",
        errors ["invalid_params", "not_found", "invalid_state", "unavailable", "machine_unknown"];
    "im.logs" => im_logs, ImLogsParams => ImLogsResult,
        "Read recent IM diagnostics log lines.",
        errors ["machine_unknown", "unavailable"];
    "pair.config.get" => pair_config_get, crate::pair::types::PairConfigGetParams => crate::pair::types::PairConfig,
        "Read global and per-workspace default Pair Mode ACP sub-agent configuration.",
        errors ["machine_unknown", "unavailable"];
    "pair.config.set" => pair_config_set, crate::pair::types::PairConfigSetParams => crate::pair::types::PairConfig,
        "Update global and per-workspace default Pair Mode ACP sub-agent configuration.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "pair.bind.restricted" => pair_bind_restricted, crate::pair::types::PairBindParams => crate::pair::types::PairBindingView,
        "Bind a restricted ACP reviewer. Older daemons reject this method instead of dropping the access policy.",
        errors ["not_found", "finished", "invalid_params", "machine_unknown", "unavailable"];
    "pair.config.set.restricted" => pair_config_set_restricted, crate::pair::types::PairConfigSetParams => crate::pair::types::PairConfig,
        "Persist defaults requiring restricted ACP review.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "pair.bind" => pair_bind, crate::pair::types::PairBindParams => crate::pair::types::PairBindingView,
        "Bind a headless ACP sub-agent configuration 1-to-1 to a main CLI or ACP session (lazy-spawned on first dispatch).",
        errors ["not_found", "finished", "invalid_params", "machine_unknown", "unavailable"];
    "pair.unbind.keep" => pair_unbind_keep, crate::pair::types::PairUnbindParams => crate::pair::types::PairUnbindResult,
        "Detach the live worker and retain its checkout until exit. Stops the reviewer.",
        errors ["not_found", "busy", "invalid_params", "unavailable", "conflict", "machine_unknown"];
    "pair.unbind" => pair_unbind, crate::pair::types::PairUnbindParams => crate::pair::types::PairUnbindResult,
        "Unbind the paired sub-agent from a main session and optionally terminate it.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.acknowledge" => pair_acknowledge, crate::pair::types::PairAcknowledgeParams => crate::pair::types::PairAcknowledgement,
        "Record a confirmation for the current main binding without starting a worker.",
        errors ["not_found", "invalid_params", "stale_notice", "manual_cli_main"];
    "pair.bypass" => pair_bypass, crate::pair::types::PairBypassParams => crate::pair::types::PairBypassResult,
        "Allow the bound main session to directly edit the paired repository for the current turn only.",
        errors ["not_found", "invalid_params", "manual_cli_main", "machine_unknown", "unavailable"];
    "pair.get" => pair_get, crate::pair::types::PairGetParams => crate::pair::types::PairGetResult,
        "Inspect the paired ACP sub-agent binding, live status, and recent dispatch history for a main session.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.list" => pair_list, crate::pair::types::PairListParams => crate::pair::types::PairListResult,
        "List all active 1-to-1 pair bindings and current Pair Mode configuration.",
        errors ["machine_unknown", "unavailable"];
    "pair.explore" => pair_explore, crate::pair::types::PairExploreParams => crate::pair::types::PairExploreResult,
        "Investigate the owner baseline with a fresh restricted ACP agent. Never creates a candidate.",
        errors ["not_found", "invalid_params", "busy", "invalid_state", "unavailable", "spawn_failed", "machine_unknown"];
    "pair.dispatch" => pair_dispatch, crate::pair::types::PairDispatchParams => crate::pair::types::PairDispatchResult,
        "Dispatch to an isolated ACP or CLI worker. Changed candidates await owner approval after independent verification and optional review.",
        errors ["not_found", "finished", "busy", "invalid_params", "spawn_failed", "review_handoff", "pending_candidate", "machine_unknown", "unavailable"];
    "pair.resume" => pair_resume, crate::pair::dialogue::PairResumeParams => crate::pair::types::PairDispatchResult,
        "Continue the latest answered decision pause in the same checkout asynchronously.",
        errors ["invalid_params","invalid_state","busy","unavailable","not_found","spawn_failed","review_handoff"];
    "pair.worker" => pair_worker, crate::pair::mailbox::PairWorkerParams => crate::pair::mailbox::PairMailboxResult,
        "Read the assigned task or exchange messages as its active local worker.",
        errors ["invalid_params","invalid_state","unavailable"];
    "pair.mailbox" => pair_mailbox, crate::pair::mailbox::PairMailboxParams => crate::pair::mailbox::PairMailboxResult,
        "Read, wait for or answer messages for the calling local main session.",
        errors ["invalid_params","invalid_state","unavailable"];
    "pair.receipt" => pair_receipt, crate::pair::types::PairReceiptParams => crate::pair::types::PairReceiptAck,
        "Record a versioned worker receipt for the active local dispatch. Identical retries return the same acknowledgement.",
        errors ["invalid_params","invalid_state","busy","unavailable"];
    "pair.steer.active" => pair_steer_active, crate::pair::types::PairSteerParams => crate::pair::types::PairSteerResult,
        "Match the observed dispatch before running pair.steer.",
        errors ["not_found","invalid_params","invalid_state","busy","machine_unknown","unavailable"];
    "pair.steer" => pair_steer, crate::pair::types::PairSteerParams => crate::pair::types::PairSteerResult,
        "Send mid-turn steering guidance to a live paired ACP sub-agent.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.inspect" => pair_inspect, crate::pair::types::PairInspectParams => crate::pair::types::PairInspectResult,
        "Review changes since an earlier read or acknowledge the current candidate without granting approval.",
        errors ["not_found", "invalid_params", "busy", "invalid_state", "unavailable", "machine_unknown"];
    "pair.diff" => pair_diff, crate::pair::types::PairDiffParams => crate::pair::types::PairDiffResult,
        "Read the pinned unified diff produced by a paired dispatch (optionally filtered by file path).",
        errors ["not_found", "invalid_params", "unavailable", "machine_unknown"];
    "pair.takeover" => pair_takeover, crate::pair::types::PairTakeoverParams => crate::pair::types::PairTakeoverResult,
        "Main takes over a retained worker checkout after a failed or rejected dispatch.",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "pair.finish" => pair_finish, crate::pair::types::PairFinishParams => crate::pair::types::PairMergeResult,
        "Finish a Main takeover by directly integrating the retained checkout.",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "pair.merge" => pair_merge, crate::pair::types::PairMergeParams => crate::pair::types::PairMergeResult,
        "Owner-only: fast-forward a pinned pending candidate into the owner branch (drift-checked, preserving unrelated owner work).",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "pair.merged" => pair_merged, crate::pair::types::PairMergedParams => crate::pair::types::PairMergedResult,
        "Owner-only: register the real commit a manual integration of a pending candidate produced.",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "pair.reject" => pair_reject, crate::pair::types::PairRejectParams => crate::pair::types::PairRejectResult,
        "Owner-only: return a pending candidate to the worker for edits (keeps the isolated worktree, invalidates approval).",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "pair.rebase" => pair_rebase, crate::pair::types::PairRebaseParams => crate::pair::types::PairRebaseResult,
        "Owner-only: rebase a pinned task-branch candidate onto the current target tip inside its isolated worktree (optional worker conflict delegation).",
        errors ["not_found", "busy", "invalid_state", "invalid_params", "machine_unknown", "unavailable"];
    "pair.rollback.confirmed" => pair_rollback_confirmed, crate::pair::types::PairRollbackParams => crate::pair::types::PairRollbackResult,
        "Discard the previewed checkout only after matching its dispatch ID and fingerprint.",
        errors ["not_found", "busy", "invalid_params", "unavailable", "conflict", "machine_unknown"];
    "pair.rollback" => pair_rollback, crate::pair::types::PairRollbackParams => crate::pair::types::PairRollbackResult,
        "Discard isolated edits or revert a safe landed commit. Legacy rollback reverses a verified patch and requires explicit force to restore a snapshot.",
        errors ["not_found", "busy", "invalid_params", "unavailable", "conflict", "machine_unknown"];
    "pair.rollback.preview" => pair_rollback_preview, crate::pair::types::PairRollbackParams => crate::pair::types::PairRollbackResult,
        "Preview a pair rollback (mode, affectedFiles, conflicts, warnings) with zero side effects; forces dry-run.",
        errors ["not_found", "busy", "invalid_params", "unavailable", "conflict", "machine_unknown"];
    "pair.reset" => pair_reset, crate::pair::types::PairResetParams => crate::pair::types::PairResetResult,
        "Terminate the current paired sub-agent process and clear its context while keeping the binding.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.clear" => pair_clear, crate::pair::context_ops::PairClearParams => crate::pair::context_ops::PairClearResult,
        "Ask the paired sub-agent to clear its context. Restarts only that worker when in-place clear is unsupported.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.compact" => pair_compact, crate::pair::context_ops::PairCompactParams => crate::pair::context_ops::PairCompactResult,
        "Ask the paired sub-agent to compact its context in place when that agent supports it.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.worktrees" => pair_worktrees, crate::pair::types::PairWorktreesParams => crate::pair::types::PairWorktreesResult,
        "Read-only inventory of active, hibernated, retired, quarantined, and on-disk orphan Pair worktrees.",
        errors ["machine_unknown", "unavailable"];
    "pair.gc" => pair_gc, crate::pair::types::PairGcParams => crate::pair::types::PairGcResult,
        "Preview or safely clean up eligible retired Pair worktrees without touching active bindings or unverified data.",
        errors ["not_found", "busy", "invalid_params", "invalid_state", "stale_digest", "machine_unknown", "unavailable"];
    "worktree.preflight" => worktree::worktree_preflight, crate::api::worktree::WorktreePreflightParams => crate::api::worktree::WorktreePreflightResult,
        "Diagnose a session worktree merge-back: dirty files, origin ahead commits, fast-forward eligibility and trial-merge conflicts.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "worktree.merge" => worktree::worktree_merge, crate::api::worktree::WorktreeMergeParams => crate::api::worktree::WorktreeMergeResult,
        "Merge a session worktree back into its origin checkout: fast-forward or in-worktree auto-rebase, live-session conflict delegation, and safe cleanup that never deletes unmerged work.",
        errors ["not_found", "busy", "invalid_params", "internal", "machine_unknown", "unavailable"];
    "pair.recovery.list" => pair_recovery_list, crate::pair::types::PairRecoveryListParams => crate::pair::types::PairRecoveryListResult,
        "List immutable Pair recovery snapshot refs (`refs/herdr2/recovery/*`) in a repository (read-only).",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "pair.recovery.inspect" => pair_recovery_inspect, crate::pair::types::PairRecoveryInspectParams => crate::pair::types::PairRecoveryInspectResult,
        "Inspect metadata, diff stat, and bounded patch of an immutable Pair recovery ref (read-only).",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.recovery.restore" => pair_recovery_restore, crate::pair::types::PairRecoveryRestoreParams => crate::pair::types::PairRecoveryRestoreResult,
        "Materialize an immutable Pair recovery snapshot into a new or empty directory outside the owner repository.",
        errors ["not_found", "invalid_params", "machine_unknown", "unavailable"];
    "pair.recovery.delete" => pair_recovery_delete, crate::pair::types::PairRecoveryDeleteParams => crate::pair::types::PairRecoveryDeleteResult,
        "Delete a Pair recovery ref only when its current OID atomically matches `--expected-oid`.",
        errors ["not_found", "invalid_params", "stale_oid", "machine_unknown", "unavailable"];
    "pair.refs" => pair_refs, crate::pair::types::PairRefsParams => crate::pair::types::PairRefsResult,
        "Read-only cross-session aware inventory of hidden `refs/herdr2/*` refs in a repository.",
        errors ["invalid_params", "machine_unknown", "unavailable"];
    "gateway.status" => gateway_status, Empty => crate::gateway::types::GatewayStatus,
        "Show the remote HTTP/WebSocket gateway status, bind address, public URL, paired device count, and active connections.",
        errors [];
    "gateway.config" => gateway_config, crate::gateway::types::GatewayConfigParams => crate::gateway::types::GatewayStatus,
        "Enable, disable, or reconfigure the remote HTTP/WebSocket gateway live without restarting core.",
        errors ["invalid_params", "unavailable"];
    "gateway.pair" => gateway_pair, crate::gateway::types::GatewayPairParams => crate::gateway::types::GatewayPairResult,
        "Generate a single-use pairing code and QR code payload for authorizing a mobile or tablet client.",
        errors ["invalid_params"];
    "gateway.devices" => gateway_devices, Empty => crate::gateway::types::GatewayDevicesResult,
        "List authorized remote gateway devices and whether each is currently connected.",
        errors [];
    "gateway.revoke" => gateway_revoke, crate::gateway::types::GatewayRevokeParams => crate::gateway::types::GatewayRevokeResult,
        "Revoke a paired remote gateway device token and immediately disconnect its active sessions.",
        errors ["invalid_params"];
    "rpc.discover" => rpc_discover, Empty => serde_json::Value,
        "The whole API as an OpenRPC document: every method with its params, result and errors in JSON Schema.",
        errors [];
}

fn version() -> String {
    env!("CARGO_PKG_VERSION").into()
}

fn build_sha() -> Option<String> {
    option_env!("H2_BUILD_GIT_SHA").filter(|s| !s.is_empty()).map(String::from)
}

fn build_time() -> Option<String> {
    option_env!("H2_BUILD_TIME").filter(|s| !s.is_empty()).map(String::from)
}

pub(super) fn resolve(core: &Core, address: &str) -> Result<u32, RpcError> {
    let local = crate::addr::local(address, &core.info.id, &core.info.name)?;
    core.lock().reg.resolve(local)
}

pub(crate) fn resolve_any(core: &Core, address: &str) -> Result<TargetKey, RpcError> {
    let local = crate::addr::local(address, &core.info.id, &core.info.name)?;
    let st = core.lock();
    match st.reg.resolve(local) {
        Ok(id) => Ok(TargetKey::Agent(id)),
        Err(agent_err) => match st.pty_reg.resolve(local) {
            Ok(id) => Ok(TargetKey::Terminal(id)),
            Err(_) => Err(agent_err),
        },
    }
}

fn record(core: &Core, id: u32) -> Result<Agent, RpcError> {
    core.lock().reg.agents.get(&id).cloned().ok_or_else(|| {
        RpcError::new("not_found", format!("{} was removed", crate::agents::address(id)), "see `h2 ls --all`")
    })
}

async fn hello(core: Ctx<'_>, p: HelloParams) -> Result<HelloResult, RpcError> {
    if let Some(g) = p.generation.filter(|g| *g != GENERATION) {
        return Err(RpcError::new(
            "unsupported_generation",
            format!("protocol generation {g} not supported"),
            format!("this core speaks generation {GENERATION}"),
        ));
    }
    let (keeps_running_after_logout, logout_linger_user) = crate::platform::logout_linger();
    Ok(HelloResult {
        generation: GENERATION,
        version: version(),
        build_sha: build_sha(),
        build_time: build_time(),
        core: core.info.clone(),
        framed: p.framed,
        methods: METHOD_NAMES.iter().map(|m| m.to_string()).collect(),
        features: FEATURES.iter().map(|f| f.to_string()).collect(),
        login_session: core.login_session,
        keeps_running_after_logout,
        logout_linger_user,
    })
}

async fn server_status(core: Ctx<'_>, _: Empty) -> Result<StatusResult, RpcError> {
    let (keeps_running_after_logout, logout_linger_user) = crate::platform::logout_linger();
    let st = core.lock();
    let live_agents = st.reg.agents.values().filter(|a| a.is_live()).count();
    let live_terminals = st.pty_reg.terminals.values().filter(|t| t.is_live()).count();
    let total = st.reg.agents.len() + st.pty_reg.terminals.len();
    let live = live_agents + live_terminals;
    Ok(StatusResult {
        core: core.info.clone(),
        version: version(),
        build_sha: build_sha(),
        build_time: build_time(),
        pid: std::process::id(),
        uptime_ms: core.started.elapsed().as_millis() as u64,
        live,
        finished: total - live,
        installed_by: crate::client::installed_by().map(String::from),
        keeps_running_after_logout,
        logout_linger_user,
    })
}

async fn workspace_repos(_: Ctx<'_>, p: WorkspaceReposParams) -> Result<WorkspaceReposResult, RpcError> {
    let cwd = p
        .cwd
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| RpcError::invalid_params("workspace directory is unavailable"))?;
    let root = cwd
        .canonicalize()
        .map_err(|e| RpcError::invalid_params(format!("invalid workspace directory {}: {e}", cwd.display())))?;
    if !root.is_dir() {
        return Err(RpcError::invalid_params(format!("workspace directory is not a directory: {}", root.display())));
    }
    let options = crate::workspace_repos::LocalRepoScanOptions { max_depth: p.max_depth, exclude: p.exclude };
    let repositories = crate::workspace_repos::inspect_local_git_workspace_with_options(&root, &options);
    let repository_count = repositories.len();
    Ok(WorkspaceReposResult { workspace_root: root.to_string_lossy().into_owned(), repositories, repository_count })
}

async fn workspace_worktree_plan(
    core: Ctx<'_>,
    p: WorkspaceWorktreePlanParams,
) -> Result<WorkspaceWorktreePlanResult, RpcError> {
    let cwd = p
        .cwd
        .filter(|value| !value.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| RpcError::invalid_params("workspace directory is unavailable"))?;
    let root = cwd
        .canonicalize()
        .map_err(|e| RpcError::invalid_params(format!("invalid workspace directory {}: {e}", cwd.display())))?;
    if !root.is_dir() {
        return Err(RpcError::invalid_params(format!("workspace directory is not a directory: {}", root.display())));
    }
    let state_dir = core.paths.state.clone();
    let options = crate::workspace_repos::LocalRepoScanOptions { max_depth: p.max_depth, exclude: p.exclude };
    let session_tag = p.session_tag;
    tokio::task::spawn_blocking(move || plan_workspace_worktree(&root, &state_dir, &session_tag, &options))
        .await
        .map_err(|e| RpcError::internal(format!("multi-repository worktree plan task panicked: {e}")))?
}

fn plan_workspace_worktree(
    root: &std::path::Path,
    state_dir: &std::path::Path,
    session_tag: &str,
    options: &crate::workspace_repos::LocalRepoScanOptions,
) -> Result<WorkspaceWorktreePlanResult, RpcError> {
    let manifest = crate::worktree::multi_repo::plan_multi_repo_session_worktrees_with_options(
        root, state_dir, session_tag, options,
    )
    .map_err(|e| {
        RpcError::invalid_params(format!("multi-repository worktree plan failed: {e}")).with_hint(
            "check the workspace directory, session tag, daemon state directory, and that every repository has a valid HEAD commit",
        )
    })?;
    let repositories = manifest.repos;
    let repository_count = repositories.len();
    Ok(WorkspaceWorktreePlanResult {
        workspace_root: manifest.workspace_root.to_string_lossy().into_owned(),
        session_tag: manifest.session_tag,
        session_root: manifest.session_root.to_string_lossy().into_owned(),
        repositories,
        repository_count,
    })
}

async fn server_stop(core: Ctx<'_>, _: Empty) -> Result<StopResult, RpcError> {
    if core.restart.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(RpcError::new("unavailable", "the core is restarting", "run it again once it has restarted"));
    }
    crate::restart::discard(&core.paths);
    if let Err(e) = core.shutdown().await {
        let _ = writeln!(io::stderr(), "core: shutdown registry flush failed: {}", e.message);
    }
    Ok(StopResult { stopped: true })
}

async fn server_restart(core: Ctx<'_>, p: RestartParams) -> Result<StopResult, RpcError> {
    crate::restart::prepare(core, p.environment).map_err(|e| {
        if e.kind() == std::io::ErrorKind::InvalidInput {
            RpcError::invalid_params(e.to_string())
        } else {
            RpcError::internal(e.to_string())
        }
    })?;
    Ok(StopResult { stopped: true })
}

async fn templates_list(core: Ctx<'_>, _: Empty) -> Result<TemplatesResult, RpcError> {
    Ok(TemplatesResult { templates: crate::templates::list(&core.paths) })
}

fn compact_list_entry(mut v: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = v.as_object_mut() {
        obj.remove("config_options");
        obj.remove("available_commands");
    }
    v
}

async fn agent_list(core: Ctx<'_>, p: ListParams) -> Result<ListResult, RpcError> {
    let afar = from_afar(core);
    let custom_agents = core.settings().agents;
    let (mut agents, mut hidden_finished, machines) = {
        let mut st = core.lock();
        core.prune(&mut st);
        let matching: Vec<&Agent> =
            st.reg.agents.values().filter(|a| p.labels.iter().all(|Label(k, v)| a.labels.get(k) == Some(v))).collect();
        let hidden = if p.all { 0 } else { matching.iter().filter(|a| !a.is_live()).count() };
        let agents: Vec<serde_json::Value> = matching
            .into_iter()
            .filter(|a| p.all || a.is_live())
            .map(|a| {
                let mut v = json!(Public(a.clone()));
                crate::im::bridge::enrich_agent_public_json(core, &st, a, &custom_agents, &mut v);
                compact_list_entry(v)
            })
            .collect();
        let machines = if afar || p.here_only { Vec::new() } else { st.machines.clone() };
        (agents, hidden, machines)
    };
    let asks: Vec<_> = machines
        .iter()
        .map(|m| {
            let (core, m, params) = (core.core.clone(), m.clone(), serde_json::to_value(&p).unwrap_or_default());
            tokio::spawn(async move {
                let ask = crate::remote::forward(&core, &m, "agent.list", params);
                tokio::time::timeout(Duration::from_secs(3), ask).await.ok().and_then(Result::ok)
            })
        })
        .collect();
    for ask in asks {
        if let Ok(Some(r)) = ask.await {
            agents.extend(r["agents"].as_array().cloned().unwrap_or_default().into_iter().map(compact_list_entry));
            hidden_finished += r["hidden_finished"].as_u64().unwrap_or(0) as usize;
        }
    }
    let machines = {
        let st = core.lock();
        machines.iter().map(|m| crate::remote::view(&st, m)).collect()
    };
    core.flush_saved().await?;
    Ok(ListResult { agents, hidden_finished, machines })
}

async fn agent_get(core: Ctx<'_>, p: AgentParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    core.saw(p.caller.as_deref(), id);
    let result = record(core, id).map(Public);
    core.flush_saved().await?;
    result
}

async fn agent_kill(core: Ctx<'_>, p: AgentParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let addr = crate::agents::address(id);
    // Unbind/clean up Pair state BEFORE killing so `Job::Orphaned` (`explicit_user_close = false`)
    // cannot race ahead and preserve the binding with `sub_addr = None` (flashing `pair-pending`).
    let (mut kill_acp, kill_pty) = core.pair.on_session_closed_collect(core.core, &addr, true);
    if core.lock().reg.agents.get(&id).is_some_and(|a| a.is_live()) {
        core.lock().killing.insert(id);
        if !kill_acp.contains(&id) {
            kill_acp.push(id);
        }
    }
    if !kill_acp.is_empty() {
        core.kill(&kill_acp).await;
    }
    if !kill_pty.is_empty() {
        core.pty_kill(&kill_pty).await;
    }
    core.saw(p.caller.as_deref(), id);
    let result = record(core, id).map(Public);
    core.flush_saved().await?;
    result
}

async fn agent_rm(core: Ctx<'_>, p: AgentParams) -> Result<RemoveResult, RpcError> {
    match resolve_any(core, &p.agent)? {
        TargetKey::Terminal(id) => {
            terminal_rm(core, TerminalParams { terminal: crate::terminals::address(id), caller: p.caller }).await
        }
        TargetKey::Agent(id) => {
            {
                let st = core.lock();
                if st.reg.agents.get(&id).is_some_and(|a| a.is_live()) {
                    return Err(RpcError::new(
                        "live",
                        format!("{} is still running", crate::agents::address(id)),
                        format!("kill it first: h2 kill {}", crate::agents::address(id)),
                    ));
                }
            }
            let addr = crate::agents::address(id);
            // Notify Pair runtime BEFORE removing the record so `pair.role` / `pair.main` / `created_ms`
            // are still readable when unbinding an already-finished sub-agent or reviewer.
            core.pair.on_session_closed(core.core, &addr);
            let cleanup_wt: Option<(String, String, Option<String>, bool, bool)> = {
                let mut st = core.lock();
                let wt = st.reg.agents.get(&id).and_then(|a| {
                    let lin = a.lineage.as_ref()?;
                    Some((
                        lin.worktree_origin.clone()?,
                        lin.worktree_path.clone()?,
                        lin.worktree_branch.clone(),
                        lin.kind == crate::handoff::LineageKind::Session,
                        lin.worktree_merged,
                    ))
                });
                core.remove(&mut st, id);
                wt
            };
            if let Some((origin, wt_path, wt_branch, is_session, merged)) = cleanup_wt {
                let _ = tokio::task::spawn_blocking(move || {
                    if is_session {
                        crate::worktree::session::cleanup_session_worktree_safe(
                            &origin,
                            std::path::Path::new(&wt_path),
                            wt_branch.as_deref(),
                            merged,
                        );
                    } else {
                        crate::drove::integrate::cleanup_fork_worktree(
                            &origin,
                            std::path::Path::new(&wt_path),
                            wt_branch.as_deref(),
                        );
                    }
                })
                .await;
            }
            core.flush_saved().await?;
            Ok(RemoveResult { removed: addr })
        }
    }
}

fn notify_agent_trashed(core: Ctx<'_>, id: u32, worker_id: Option<String>) {
    core.park_trashed_if_unused(id);
    let addr = crate::agents::address(id);
    core.pair.on_session_closed(core.core, &addr);
    let target = TargetKey::Agent(id);
    let _ = core.jobs.send(crate::notes::Job::Orphaned(target));
    {
        let mut st = core.lock();
        crate::remote::orphaned_afar(core, &mut st, target);
    }
    let sig = match worker_id {
        Some(wid) => crate::drove::pool::PoolSignal::WorkerTrashed { worker_id: wid },
        None => crate::drove::pool::PoolSignal::SessionClosed { address: addr },
    };
    let _ = core.drove.pool_tx.send(sig);
}

async fn agent_keep(core: Ctx<'_>, p: KeepParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let (mut wake_parked, trashed_transition, worker_id) = {
        let mut st = core.lock();
        let is_recovering = st.recovering.contains(&id);
        let has_session = st.sessions.contains_key(&id);
        if !st.reg.agents.get(&id).is_some_and(Agent::is_live) {
            return Err(RpcError::invalid_params("only live agents can be kept"));
        }
        let was = (!p.labels.is_empty()).then(|| st.reg.agents.get(&id).cloned()).flatten();
        let was_trashed = st.reg.agents[&id].labels.get("herdr.trashed").is_some_and(|s| !s.is_empty());
        if !p.labels.is_empty() {
            st.reg.label(id, &labels(&p.labels))?;
            let lbl_val = serde_json::to_value(&st.reg.agents[&id].labels).unwrap_or_default();
            core.emit_from(&mut st, "labels", id, json!({"labels": lbl_val}), was.as_ref());
        }
        let a = st.reg.agents.get_mut(&id).expect("resolved");
        a.keep = p.keep;
        let is_trashed = a.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty());
        let is_parked = a.reason.as_deref() == Some("parked");
        let worker_id = a.labels.get("drove.worker").cloned();
        let lost = (!p.keep && a.pid.is_none() && !is_trashed && !is_parked && !is_recovering)
            .then(|| a.reason.clone().unwrap_or_else(|| "crashed".into()));
        let mut wake = p.keep && !is_trashed && !has_session && !is_recovering && is_parked;
        if was_trashed && !is_trashed && (a.keep || is_parked) && !has_session && !is_recovering {
            wake = true;
        }
        core.emit(&mut st, "keep", id, json!({"keep": p.keep}));
        if let Some(reason) = lost {
            core.record_finish(&mut st, id, Exit::default(), &reason);
            core.changed.notify_waiters();
        }
        core.save(&st);
        (wake, !was_trashed && is_trashed, worker_id)
    };
    if trashed_transition {
        wake_parked = false;
        notify_agent_trashed(core, id, worker_id);
    }
    if wake_parked {
        core.core.clone().spawn_parked_session(id);
    }
    let result = record(core, id).map(Public);
    core.flush_saved().await?;
    result
}

async fn agent_label(core: Ctx<'_>, p: LabelParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let (trashed, wake_restored, worker_id) = {
        let mut st = core.lock();
        let was = st.reg.agents.get(&id).cloned();
        let was_trashed = was.as_ref().is_some_and(|w| w.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty()));
        st.reg.label(id, &labels(&p.labels))?;
        core.save(&st);
        let labels = serde_json::to_value(&st.reg.agents[&id].labels).unwrap_or_default();
        core.emit_from(&mut st, "labels", id, json!({"labels": labels}), was.as_ref());
        let has_session = st.sessions.contains_key(&id);
        let is_recovering = st.recovering.contains(&id);
        let a = &st.reg.agents[&id];
        let now_trashed = a.labels.get("herdr.trashed").is_some_and(|s| !s.is_empty());
        let wake_restored = was_trashed
            && !now_trashed
            && a.is_live()
            && (a.keep || a.reason.as_deref() == Some("parked"))
            && !has_session
            && !is_recovering;
        (now_trashed, wake_restored, a.labels.get("drove.worker").cloned())
    };
    if trashed {
        notify_agent_trashed(core, id, worker_id);
    } else if wake_restored {
        core.core.clone().spawn_parked_session(id);
    }
    let result = record(core, id).map(Public);
    core.flush_saved().await?;
    result
}

async fn agent_read(core: Ctx<'_>, p: ReadParams) -> Result<ReadResult, RpcError> {
    let range_requested = p.from_turn.is_some() || p.to_turn.is_some();
    match resolve_any(core, &p.agent)? {
        TargetKey::Terminal(id) => {
            let term_addr = crate::terminals::address(id);
            if p.wait {
                let timeout = wait_timeout(core, p.timeout)?;
                let spec = WaitSpec { output: None, timeout: Some(timeout), after_turn: None };
                let _ = watched(core, p.caller.clone(), TargetKey::Terminal(id), spec).await;
            }
            let (snap, term_cmd_ctx, old_pinned_sid) = if (!p.last && p.lines.is_none()) || range_requested {
                let mut st = core.lock();
                let term_cmd_ctx = (!range_requested)
                    .then(|| {
                        st.pty_reg.terminals.get(&id).map(|t| {
                            let cwd = t.last_cwd.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| t.cwd.clone());
                            let app_hint = t.status.as_ref().map(|s| s.app.clone()).filter(|s| !s.is_empty());
                            (t.argv.clone(), cwd, app_hint)
                        })
                    })
                    .flatten();
                let mut snap = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .map(|t| crate::pty_transcript::snapshot_from_terminal(t, st.pty_prompts.get(&id)));
                if let Some(ref mut s) = snap {
                    let addr = crate::terminals::address(id);
                    crate::pty_transcript::populate_session_affinity(s, &addr, core, &mut st);
                }
                let old_pinned_sid = snap.as_ref().and_then(|s| s.pinned_session_id.clone());
                (snap, term_cmd_ctx, old_pinned_sid)
            } else {
                (None, None, None)
            };
            let (entries, session_meta, available_commands) = if snap.is_some() || term_cmd_ctx.is_some() {
                blocking(move || {
                    let (entries, session_meta) = snap
                        .map(|s| crate::pty_transcript::extract_transcript(&s))
                        .unwrap_or_else(|| (Vec::new(), None));
                    let cmds = term_cmd_ctx
                        .map(|(argv, cwd, app_hint)| {
                            let kind = crate::acp::commands::detect_agent_kind(None, &argv, app_hint.as_deref());
                            crate::acp::commands::discover_commands(&kind, &cwd)
                        })
                        .unwrap_or_default();
                    Ok((entries, session_meta, cmds))
                })
                .await?
            } else {
                (Vec::new(), None, Vec::new())
            };
            if let Some(sid) =
                session_meta.as_ref().and_then(|m| m.session_id.as_deref()).map(str::trim).filter(|s| !s.is_empty())
            {
                let mut st = core.lock();
                crate::pty_transcript::record_healed_session(
                    core,
                    &mut st,
                    id,
                    &term_addr,
                    old_pinned_sid.as_deref(),
                    sid,
                );
                let still_valid = st.pty_session_resets.get(&id).is_none_or(|r| !r.excluded_sids.contains(sid));
                if still_valid {
                    st.pty_last_session_id.insert(id, sid.to_string());
                }
            }
            if range_requested {
                let sliced = crate::transcript::slice_turn_range(&entries, p.from_turn, p.to_turn);
                let text = crate::transcript::render_entries(&sliced);
                return Ok(ReadResult {
                    text,
                    complete: true,
                    how: "transcript".into(),
                    why: None,
                    entries: sliced,
                    session_meta,
                    available_commands: Vec::new(),
                });
            }
            let lines = match p.lines {
                Some(n) => n,
                None if !entries.is_empty() => 0,
                // After an in-process `/clear` there is no post-clear transcript yet: reading
                // scrollback history would resurface the pre-clear conversation as the fallback
                // snapshot, so limit the read to the current screen only.
                None => {
                    let after_clear = {
                        let st = core.lock();
                        crate::pty_input::pty_session_reset_active(&st, id)
                            || st.screens.get(&id).is_some_and(|s| s.alt_screen())
                    };
                    if after_clear { 0 } else { 160 }
                }
            };
            let r = terminal_read(core, TerminalReadParams { terminal: term_addr, caller: p.caller, lines }).await?;
            let how = if !entries.is_empty() { "transcript".into() } else { r.how };
            Ok(ReadResult {
                text: r.text,
                complete: r.complete,
                how,
                why: r.why,
                entries,
                session_meta,
                available_commands,
            })
        }
        TargetKey::Agent(id) => {
            let timeout = if p.wait { Some(wait_timeout(core, p.timeout)?) } else { None };
            if let Some(timeout) = timeout {
                let spec = WaitSpec { output: None, timeout: Some(timeout), after_turn: None };
                let _ = watched(core, p.caller.clone(), TargetKey::Agent(id), spec).await;
            } else {
                core.saw(p.caller.as_deref(), id);
            }
            if range_requested {
                let all_entries = core.read_transcript_entries(id)?;
                let sliced = crate::transcript::slice_turn_range(&all_entries, p.from_turn, p.to_turn);
                let text = crate::transcript::render_entries(&sliced);
                core.flush_saved().await?;
                return Ok(ReadResult {
                    text,
                    complete: true,
                    how: "transcript".into(),
                    why: None,
                    entries: sliced,
                    session_meta: None,
                    available_commands: Vec::new(),
                });
            }
            let (text, complete, how) = core.read_transcript(id, p.lines, p.last)?;
            let entries = if !p.last && p.lines.is_none() { core.read_transcript_entries(id)? } else { Vec::new() };
            let available_commands = if !p.last && p.lines.is_none() {
                let cmd_ctx = core
                    .lock()
                    .reg
                    .agents
                    .get(&id)
                    .map(|a| (a.available_commands.clone(), a.agent.clone(), a.argv.clone(), a.cwd.clone()));
                match cmd_ctx {
                    Some((live, _, _, _)) if !live.is_empty() => crate::acp::commands::normalize_command_sources(&live),
                    Some((live, preset, argv, cwd)) => {
                        blocking(move || {
                            Ok(crate::acp::commands::resolve_acp_commands(&live, preset.as_deref(), &argv, &cwd))
                        })
                        .await?
                    }
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };
            core.flush_saved().await?;
            Ok(ReadResult {
                text,
                complete,
                how: how.into(),
                why: None,
                entries,
                session_meta: None,
                available_commands,
            })
        }
    }
}

pub(crate) fn is_synthetic_caller(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let local = trimmed.rsplit_once('/').map_or(trimmed, |(_, tail)| tail);
    local.strip_prefix("ppid:").is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
}

pub(crate) fn attributed_sender<'a>(explicit_from: Option<&'a str>, caller: Option<&'a str>) -> Option<&'a str> {
    explicit_from
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| caller.map(str::trim).filter(|s| !s.is_empty() && !is_synthetic_caller(s)))
}

pub(super) async fn agent_send(core: Ctx<'_>, p: SendParams) -> Result<SendResult, RpcError> {
    if p.text.trim().is_empty() && p.content.is_empty() {
        return Err(RpcError::invalid_params("give non-empty text or at least one content block"));
    }
    match resolve_any(core, &p.agent)? {
        TargetKey::Terminal(id) => {
            let mut text = p.text;
            if !p.content.is_empty() {
                let mut staged_paths = Vec::new();
                for blk in &p.content {
                    match blk {
                        crate::acp::proto::ContentBlock::Text { text: t } if !t.is_empty() => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                        crate::acp::proto::ContentBlock::Image { data, mime_type, uri } => {
                            let clean: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                            let bytes = crate::put::decode(&clean)
                                .ok_or_else(|| RpcError::invalid_params("image data is not valid base64"))?;
                            if bytes.len() > crate::put::MAX_BYTES {
                                return Err(RpcError::invalid_params("image exceeds 8 MB limit"));
                            }
                            let name = uri
                                .as_deref()
                                .and_then(crate::acp::proto::name_from_uri)
                                .unwrap_or_else(|| format!("image.{}", crate::acp::proto::ext_for_mime(mime_type)));
                            let path = crate::put::stage_terminal(&core.paths.state, id, &name, &bytes)
                                .map_err(|e| RpcError::internal(format!("cannot stage image: {e}")))?;
                            staged_paths.push(path.display().to_string());
                        }
                        crate::acp::proto::ContentBlock::Audio { data, mime_type } => {
                            let clean: String = data.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                            let bytes = crate::put::decode(&clean)
                                .ok_or_else(|| RpcError::invalid_params("audio data is not valid base64"))?;
                            if bytes.len() > crate::put::MAX_BYTES {
                                return Err(RpcError::invalid_params("audio exceeds 8 MB limit"));
                            }
                            let name = format!("audio.{}", crate::acp::proto::ext_for_mime(mime_type));
                            let path = crate::put::stage_terminal(&core.paths.state, id, &name, &bytes)
                                .map_err(|e| RpcError::internal(format!("cannot stage audio: {e}")))?;
                            staged_paths.push(path.display().to_string());
                        }
                        crate::acp::proto::ContentBlock::Resource { resource } => {
                            let (uri, bytes) = match resource {
                                crate::acp::proto::EmbeddedResourceContent::Text { uri, text: t, .. } => {
                                    (uri.as_str(), t.as_bytes().to_vec())
                                }
                                crate::acp::proto::EmbeddedResourceContent::Blob { uri, blob, .. } => {
                                    let clean: String = blob.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                                    let b = crate::put::decode(&clean)
                                        .ok_or_else(|| RpcError::invalid_params("resource blob is not valid base64"))?;
                                    (uri.as_str(), b)
                                }
                            };
                            if bytes.len() > crate::put::MAX_BYTES {
                                return Err(RpcError::invalid_params("resource exceeds 8 MB limit"));
                            }
                            let name = crate::acp::proto::name_from_uri(uri).unwrap_or_else(|| "resource.bin".into());
                            let path = crate::put::stage_terminal(&core.paths.state, id, &name, &bytes)
                                .map_err(|e| RpcError::internal(format!("cannot stage resource: {e}")))?;
                            staged_paths.push(path.display().to_string());
                        }
                        crate::acp::proto::ContentBlock::ResourceLink { uri, .. } => {
                            staged_paths
                                .push(crate::acp::proto::path_from_file_uri(uri).unwrap_or_else(|| uri.clone()));
                        }
                        _ => {}
                    }
                }
                if !staged_paths.is_empty() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(&staged_paths.join(" "));
                }
            }
            let r = terminal_send(
                core,
                TerminalSendParams {
                    terminal: crate::terminals::address(id),
                    text,
                    force: p.steer,
                    only_if: p.only_if,
                    wait: p.wait,
                    timeout: p.timeout,
                    caller: p.from.or(p.caller),
                },
            )
            .await?;
            Ok(SendResult { status: r.status, turn: r.turn, started: r.started, inbox_len: 0, wait: r.wait })
        }
        TargetKey::Agent(id) => {
            let timeout = wait_timeout(core, p.timeout)?;
            let sender = attributed_sender(p.from.as_deref(), p.caller.as_deref());
            let (extra_texts, attachments) = if p.content.is_empty() {
                (Vec::new(), Vec::new())
            } else {
                crate::acp::media::stage_prompt_content(&core.paths.state, id, &p.content)?
            };
            let mut combined_raw = p.text;
            for extra in extra_texts {
                if !combined_raw.is_empty() {
                    combined_raw.push('\n');
                }
                combined_raw.push_str(&extra);
            }
            let text = if combined_raw.is_empty() || combined_raw.trim_start().starts_with("<h2") {
                combined_raw
            } else {
                core.tagged(sender, id, &combined_raw, false)
            };
            let sent = core
                .send_with_attachments(id, &text, attachments, p.steer, p.only_if.map(|w| word(&w)).as_deref(), sender)
                .await?;
            let target_addr = crate::agents::address(id);
            if let Some(caller_key) = sender.and_then(TargetKey::parse) {
                let mut st = core.lock();
                match caller_key {
                    TargetKey::Agent(child) => {
                        if let Some(c) =
                            st.reg.agents.get_mut(&child).filter(|c| c.parent.as_deref() == Some(target_addr.as_str()))
                        {
                            c.told_parent = true;
                        }
                    }
                    TargetKey::Terminal(child) => {
                        if let Some(c) = st
                            .pty_reg
                            .terminals
                            .get_mut(&child)
                            .filter(|c| c.parent.as_deref() == Some(target_addr.as_str()))
                        {
                            c.told_parent = true;
                        }
                    }
                }
            }
            if sent.status.as_deref() == Some("working") {
                let mut st = core.lock();
                let from = sender
                    .and_then(TargetKey::parse)
                    .and_then(|k| match k {
                        TargetKey::Agent(c) => st.reg.agents.get(&c).map(|a| a.address.clone()),
                        TargetKey::Terminal(c) => st.pty_reg.terminals.get(&c).map(|t| t.address.clone()),
                    })
                    .or_else(|| sender.filter(|c| c.contains('/')).map(str::to_string));
                st.messages.insert(TargetKey::Agent(id), from);
                drop(st);
                core.changed.notify_waiters();
            }
            core.saw(p.caller.as_deref(), id);
            if let Some(caller) = &p.caller {
                core.lock().last_send.insert((caller.clone(), TargetKey::Agent(id)), sent.after_turn);
            }
            let target = TargetKey::Agent(id);
            let wait = if p.wait && sent.started == Some(false) {
                Some(core.wait_result(target, false, "not_started", None))
            } else if p.wait {
                let spec = WaitSpec { output: None, timeout: Some(timeout), after_turn: Some(sent.after_turn) };
                Some(watched(core, p.caller.clone(), target, spec).await)
            } else {
                None
            };
            core.flush_saved().await?;
            Ok(SendResult {
                status: sent.status,
                turn: sent.turn,
                started: sent.started,
                inbox_len: sent.inbox_len,
                wait,
            })
        }
    }
}

async fn agent_inbox_edit(core: Ctx<'_>, p: InboxEditParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let updated = core.edit_inbox(id, p.id, &p.text)?;
    core.flush_saved().await?;
    Ok(Public(updated))
}

async fn agent_inbox_remove(core: Ctx<'_>, p: InboxRemoveParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let updated = core.remove_inbox(id, p.id)?;
    core.flush_saved().await?;
    Ok(Public(updated))
}

async fn agent_inbox_send(core: Ctx<'_>, p: InboxSendParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let updated = core.send_inbox_now(id, p.id)?;
    core.flush_saved().await?;
    Ok(Public(updated))
}

async fn agent_inbox_resume(core: Ctx<'_>, p: AgentParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let updated = core.resume_paused_inbox(id)?;
    core.flush_saved().await?;
    Ok(Public(updated))
}

async fn agent_inbox_clear_paused(core: Ctx<'_>, p: AgentParams) -> Result<Public, RpcError> {
    let id = resolve(core, &p.agent)?;
    let updated = core.clear_paused_inbox(id)?;
    core.flush_saved().await?;
    Ok(Public(updated))
}

async fn agent_approve(core: Ctx<'_>, p: ApproveParams) -> Result<ApproveResult, RpcError> {
    resolve_perm(core, p, true).await
}

async fn agent_deny(core: Ctx<'_>, p: ApproveParams) -> Result<ApproveResult, RpcError> {
    resolve_perm(core, p, false).await
}

async fn resolve_perm(core: Ctx<'_>, p: ApproveParams, approve: bool) -> Result<ApproveResult, RpcError> {
    if let Ok(id) = resolve(core, &p.agent) {
        let (request_id, option_id) = core.resolve_permission(id, approve, p.option.as_deref())?;
        core.saw(p.caller.as_deref(), id);
        core.flush_saved().await?;
        let outcome = if approve { "approved" } else { "denied" }.into();
        return Ok(ApproveResult { agent: crate::agents::address(id), request_id, option_id, outcome });
    }
    if let Ok(tid) = pty::resolve_pty(core, &p.agent) {
        let addr = crate::terminals::address(tid);
        let (req_id, key_to_send, startup) = {
            let mut st = core.lock();
            let t = st
                .pty_reg
                .terminals
                .get_mut(&tid)
                .ok_or_else(|| RpcError::new("not_found", format!("{addr} was removed"), "see `h2 ls --all`"))?;
            let perm = t
                .pending_permission
                .take()
                .ok_or_else(|| RpcError::new("not_blocked", format!("{addr} has no pending permission prompt"), ""))?;
            let keys = t.pending_perm_keys.take().unwrap_or((None, None));
            let chosen =
                p.option.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).or(if approve {
                    keys.0
                } else {
                    keys.1
                });
            let startup = (perm.kind.as_deref() == Some("startup_dialog")).then(|| {
                approve && perm.options.iter().any(|o| o.kind == "allow_once" && Some(&o.option_id) == chosen.as_ref())
            });
            (perm.request_id, chosen, startup)
        };
        let sent = async {
            let Some(key_tok) = key_to_send else {
                return Err(RpcError::new(
                    "unavailable",
                    format!("{addr} requires interactive confirmation in its terminal view"),
                    format!("open terminal {addr} in Herdr2 or run `h2 send --force {addr} <choice>`"),
                ));
            };
            match key_tok.as_str() {
                "enter" => {
                    let _ = core.pty_send(tid, "", true, None).await?;
                }
                "esc" => {
                    let _ = core.pty_interrupt(tid, Duration::from_millis(400)).await?;
                }
                seq if seq.contains(',') => {
                    let keys: Vec<String> =
                        seq.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
                    if !keys.is_empty() {
                        let _ = core.keys(tid, &keys).await?;
                    }
                }
                other => {
                    let _ = core.pty_send(tid, other, true, None).await?;
                }
            }
            Ok::<_, RpcError>(key_tok)
        }
        .await;
        if let Some(approved) = startup {
            core.pair.resolve_startup(&req_id, approved && sent.is_ok());
        }
        let key_tok = sent?;
        core.pty_saw(p.caller.as_deref(), tid);
        core.flush_saved().await?;
        let outcome = if approve { "approved" } else { "denied" }.into();
        return Ok(ApproveResult { agent: addr, request_id: req_id, option_id: Some(key_tok), outcome });
    }
    let id = resolve(core, &p.agent)?;
    let (request_id, option_id) = core.resolve_permission(id, approve, p.option.as_deref())?;
    core.saw(p.caller.as_deref(), id);
    core.flush_saved().await?;
    let outcome = if approve { "approved" } else { "denied" }.into();
    Ok(ApproveResult { agent: crate::agents::address(id), request_id, option_id, outcome })
}

async fn agent_answer(core: Ctx<'_>, p: AnswerParams) -> Result<AnswerResult, RpcError> {
    if let Ok(id) = resolve(core, &p.agent) {
        let (request_id, outcome) = core.resolve_question(id, p.content, p.answer.as_deref(), p.cancel)?;
        core.saw(p.caller.as_deref(), id);
        core.flush_saved().await?;
        return Ok(AnswerResult { agent: crate::agents::address(id), request_id, outcome });
    }
    if let Ok(tid) = pty::resolve_pty(core, &p.agent) {
        let addr = crate::terminals::address(tid);
        let req_id = {
            let mut st = core.lock();
            let t = st
                .pty_reg
                .terminals
                .get_mut(&tid)
                .ok_or_else(|| RpcError::new("not_found", format!("{addr} was removed"), "see `h2 ls --all`"))?;
            t.pending_question.take().map_or_else(|| "pty-question".into(), |q| q.request_id)
        };
        let outcome = if p.cancel {
            let _ = core.pty_interrupt(tid, Duration::from_millis(400)).await?;
            "cancelled".into()
        } else {
            let text = p
                .answer
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    p.content
                        .as_ref()
                        .and_then(serde_json::Value::as_object)
                        .map(|obj| {
                            obj.values()
                                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .filter(|s| !s.is_empty())
                })
                .ok_or_else(|| RpcError::invalid_params("give --answer <TEXT> or --cancel"))?;
            let _ = core.pty_send(tid, &text, true, None).await?;
            "answered".into()
        };
        core.pty_saw(p.caller.as_deref(), tid);
        core.flush_saved().await?;
        return Ok(AnswerResult { agent: addr, request_id: req_id, outcome });
    }
    let id = resolve(core, &p.agent)?;
    let (request_id, outcome) = core.resolve_question(id, p.content, p.answer.as_deref(), p.cancel)?;
    core.saw(p.caller.as_deref(), id);
    core.flush_saved().await?;
    Ok(AnswerResult { agent: crate::agents::address(id), request_id, outcome })
}

async fn machine_exec(core: Ctx<'_>, p: ExecParams) -> Result<ExecResult, RpcError> {
    crate::exec::run(core, p, from_afar(core)).await
}

fn from_afar(core: Ctx<'_>) -> bool {
    core.conn.is_some_and(|conn| crate::remote::is_peer(core, conn))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, RpcError> + Send + 'static) -> Result<T, RpcError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| RpcError::internal(e.to_string()))?
}

pub(crate) async fn agent_interrupt(core: Ctx<'_>, p: InterruptParams) -> Result<InterruptResult, RpcError> {
    match resolve_any(core, &p.agent)? {
        TargetKey::Terminal(id) => {
            let r = terminal_interrupt(
                core,
                TerminalInterruptParams { terminal: crate::terminals::address(id), timeout: p.timeout },
            )
            .await?;
            Ok(InterruptResult { outcome: r.outcome, method: r.key })
        }
        TargetKey::Agent(id) => {
            use crate::input::Interrupted;
            let timeout = seconds(p.timeout)?.unwrap_or(Duration::from_secs(10));
            let (outcome, method) = core.interrupt(id, timeout).await?;
            let outcome = match outcome {
                Interrupted::Stopped => "stopped",
                Interrupted::Exited => "exited",
                Interrupted::StillWorking => "still_working",
                Interrupted::Unknown => "unknown",
            };
            core.flush_saved().await?;
            Ok(InterruptResult { outcome: outcome.into(), method })
        }
    }
}

/// A machine name that is free: valid, not another machine's, not this core's own.
fn free_name(core: &Core, st: &crate::runtime::State, name: &str) -> Result<(), RpcError> {
    crate::addr::check_name(name)?;
    if name == core.info.name || name == core.info.id || st.machines.iter().any(|m| m.name == name) {
        return Err(RpcError::new(
            "name_taken",
            format!("{name:?} is already a machine here"),
            "pick another with --name",
        ));
    }
    Ok(())
}

async fn machine_add(core: Ctx<'_>, p: MachineAddParams) -> Result<crate::machines::Machine, RpcError> {
    let (target, via) = match (p.target, p.via) {
        (Some(target), None) => (crate::machines::compose_ssh_target(target, p.user.as_deref(), p.port)?, false),
        (None, Some(command)) => {
            if p.port.is_some() || p.user.is_some() {
                return Err(RpcError::invalid_params("--port and --user cannot be combined with --via"));
            }
            (command, true)
        }
        _ => return Err(RpcError::invalid_params("give either target or via")),
    };
    let to = crate::machines::Reach { target: &target, via };
    crate::machines::check_target(to)?;
    if let Some(session) = &p.session {
        crate::addr::check_name(session)?;
    }
    let name = |st: &crate::runtime::State| match &p.name {
        Some(name) => free_name(core, st, name).map(|_| name.clone()),
        None => (!via)
            .then(|| crate::machines::default_name(&target, |name| free_name(core, st, name).is_err()))
            .flatten()
            .ok_or_else(|| {
                RpcError::invalid_params(format!("can't make a name from {target:?}")).with_hint("give one with --name")
            }),
    };
    name(&core.lock())?;
    let hello = crate::machines::hello(&core.paths, to, p.session.as_deref()).await?;
    let text = |k: &str| hello["core"][k].as_str().unwrap_or_default().to_string();
    let mut st = core.lock();
    let machine = crate::machines::Machine {
        name: name(&st)?,
        target,
        via,
        temporary: p.temporary,
        session: p.session,
        id: text("id"),
        host: text("name"),
        version: hello["version"].as_str().unwrap_or_default().into(),
        keeps_running_after_logout: hello["keeps_running_after_logout"].as_bool(),
        logout_linger_user: hello["logout_linger_user"].as_str().map(String::from),
    };
    if machine.id == core.info.id {
        return Err(RpcError::invalid_params(format!("{} is this core", machine.target))
            .with_hint("add another machine, or another --session"));
    }
    if let Some(m) = st.machines.iter().find(|m| m.id == machine.id) {
        if (m.target.as_str(), m.via) != (machine.target.as_str(), machine.via) {
            return Err(RpcError::new(
                "already_added",
                format!("{} answers as {}'s core: it looks like a copy of {}", machine.target, m.name, m.name),
                "on the copy, stop h2 and delete its core.json in h2's state folder, then add it again",
            ));
        }
        return Err(RpcError::new(
            "already_added",
            format!("that core is already added as {}", m.name),
            format!("rename it: h2 machine rename {} <name>", m.name),
        ));
    }
    st.machines.push(machine.clone());
    crate::machines::save(&core.paths.state, &st.machines);
    crate::machines::sync_endpoints(&core.paths, &st.machines);
    drop(st);
    crate::remote::keep_up(core.core, machine.id.clone());
    Ok(machine)
}

async fn machine_list(core: Ctx<'_>, _: Empty) -> Result<MachineListResult, RpcError> {
    let st = core.lock();
    Ok(MachineListResult { machines: st.machines.iter().map(|m| crate::remote::view(&st, m)).collect() })
}

async fn machine_connect(core: Ctx<'_>, p: MachineParams) -> Result<crate::remote::MachineView, RpcError> {
    let m = {
        let st = core.lock();
        st.machines
            .iter()
            .find(|m| m.name == p.machine)
            .cloned()
            .ok_or_else(|| crate::machines::unknown(&st.machines, &p.machine))?
    };
    let connected = matches!(core.lock().lines.get(&m.id), Some(crate::remote::LineState::Connected(_)));
    if !connected {
        crate::remote::keep_up(core.core, m.id.clone());
        crate::remote::dialed(core, &m.id).await;
    }
    Ok(crate::remote::view(&core.lock(), &m))
}

async fn machine_rename(core: Ctx<'_>, p: MachineRenameParams) -> Result<crate::machines::Machine, RpcError> {
    let mut st = core.lock();
    let i = st
        .machines
        .iter()
        .position(|m| m.name == p.machine)
        .ok_or_else(|| crate::machines::unknown(&st.machines, &p.machine))?;
    if p.new_name != p.machine {
        free_name(core, &st, &p.new_name)?;
    }
    let id = st.machines[i].id.clone();
    st.machines[i].name = p.new_name.clone();
    if p.new_name != p.machine {
        crate::remote::rename_mirror(core, &mut st, &id, &p.machine, &p.new_name);
    }
    crate::machines::save(&core.paths.state, &st.machines);
    crate::machines::sync_endpoints(&core.paths, &st.machines);
    Ok(st.machines[i].clone())
}

async fn machine_rm(core: Ctx<'_>, p: MachineParams) -> Result<RemoveResult, RpcError> {
    let mut st = core.lock();
    let i = st
        .machines
        .iter()
        .position(|m| m.name == p.machine)
        .ok_or_else(|| crate::machines::unknown(&st.machines, &p.machine))?;
    let gone = st.machines.remove(i);
    crate::remote::forget(core, &mut st, &gone.id);
    crate::machines::save(&core.paths.state, &st.machines);
    crate::machines::sync_endpoints(&core.paths, &st.machines);
    let last_on_target = !st.machines.iter().any(|m| m.target == gone.target);
    drop(st);
    if last_on_target {
        crate::machines::logout(&core.paths, gone.reach());
    }
    Ok(RemoveResult { removed: gone.name })
}

async fn rpc_discover(_: Ctx<'_>, _: Empty) -> Result<serde_json::Value, RpcError> {
    Ok(openrpc())
}

async fn drove_settings_get(
    core: Ctx<'_>,
    _: DroveOnParams,
) -> Result<crate::drove::types::DroveSettingsResult, RpcError> {
    Ok(core.drove.rpc_settings_get().await)
}

async fn drove_settings_set(
    core: Ctx<'_>,
    p: crate::drove::types::DroveSettingsSetParams,
) -> Result<crate::drove::types::DroveSettingsResult, RpcError> {
    let touched_core_ai = p.api_key.is_some()
        || p.clear_ai_key == Some(true)
        || p.ai.as_ref().is_some_and(|a| {
            a.enabled.is_some()
                || a.base_url.is_some()
                || a.model.is_some()
                || a.effort.is_some()
                || a.context_window.is_some()
                || a.max_tokens.is_some()
                || a.language.is_some()
                || a.api_key.is_some()
                || a.clear_key == Some(true)
        });
    let res = core.drove.rpc_settings_set(p).await?;
    if touched_core_ai && !from_afar(core) {
        let repl = core.ai.sync_params_after_update(&crate::ai::AiSettingsSetParams {
            enabled: Some(res.ai_status.enabled),
            ..Default::default()
        });
        crate::remote::broadcast_ai_settings(core, repl).await;
    }
    Ok(res)
}

async fn drove_probe(core: Ctx<'_>, p: DroveProbeParams) -> Result<crate::drove::types::ProbeSnapshot, RpcError> {
    core.drove.rpc_probe(p.refresh).await
}

async fn drove_ai_test(core: Ctx<'_>, p: DroveAiTestParams) -> Result<crate::drove::probe::AiTestResult, RpcError> {
    core.drove.rpc_ai_test(p.base_url, p.api_key, p.model).await
}

async fn drove_roles_ai_configure(
    core: Ctx<'_>,
    p: crate::drove::types::DroveRolesAiConfigureParams,
) -> Result<crate::drove::types::DroveRolesAiConfigureResult, RpcError> {
    core.drove.rpc_roles_ai_configure(p).await
}

async fn drove_magpie_test(
    core: Ctx<'_>,
    p: DroveMagpieTestParams,
) -> Result<crate::drove::magpie::MagpieTestResult, RpcError> {
    core.drove.rpc_magpie_test(p.gateway_url).await
}

async fn drove_web_open(
    core: Ctx<'_>,
    p: DroveWebOpenParams,
) -> Result<crate::drove::types::DroveWebOpenResult, RpcError> {
    core.drove.open_web(p.run_id.as_deref(), p.no_open)
}

async fn drove_http_proxy(
    core: Ctx<'_>,
    p: crate::drove::http::HttpProxyRequest,
) -> Result<crate::drove::http::HttpProxyResponse, RpcError> {
    core.drove.rpc_http_proxy(p).await
}

async fn drove_subscribe(core: Ctx<'_>, _: Empty) -> Result<DroveSubscribeResult, RpcError> {
    let Some(conn) = core.conn else {
        return Err(RpcError::new(
            "needs_framed",
            "drove.subscribe needs a framed connection",
            "send hello with framed: true",
        ));
    };
    let val = core.drove.rpc_subscribe(conn)?;
    let ch = val["channel"].as_u64().unwrap_or(0) as u32;
    Ok(DroveSubscribeResult { channel: ch })
}

async fn ai_status(core: Ctx<'_>, _: crate::ai::AiOnParams) -> Result<crate::ai::AiStatus, RpcError> {
    Ok(core.ai.status_refresh_models().await)
}

async fn ai_settings_set(core: Ctx<'_>, p: crate::ai::AiSettingsSetParams) -> Result<crate::ai::AiStatus, RpcError> {
    let sync_patch = p.clone();
    let st = core.ai.update_settings(p).await?;
    core.drove.sync_ai_from_core();
    if !from_afar(core) {
        let repl = core.ai.sync_params_after_update(&sync_patch);
        crate::remote::broadcast_ai_settings(core, repl).await;
    }
    Ok(st)
}

async fn ai_models(core: Ctx<'_>, p: crate::ai::AiModelsParams) -> Result<crate::ai::AiModelsResult, RpcError> {
    core.ai.list_models(p.base_url, p.api_key).await
}

async fn ai_test(core: Ctx<'_>, p: crate::ai::AiTestParams) -> Result<crate::ai::AiTestResult, RpcError> {
    core.ai.test_connection(p.base_url, p.api_key, p.model).await
}

async fn ai_probe_prompt_mode(
    core: Ctx<'_>,
    _: crate::ai::AiOnParams,
) -> Result<crate::ai::AiProbePromptModeResult, RpcError> {
    let res = core.ai.probe_prompt_mode().await?;
    core.drove.sync_ai_from_core();
    if !from_afar(core) {
        let patch = crate::ai::AiSettingsSetParams {
            prompt_mode: Some("auto".into()),
            reset_prompt_cache_detection: Some(true),
            ..Default::default()
        };
        let repl = core.ai.sync_params_after_update(&patch);
        crate::remote::broadcast_ai_settings(core, repl).await;
    }
    Ok(res)
}

async fn ai_complete(core: Ctx<'_>, p: crate::ai::AiCompleteParams) -> Result<crate::ai::AiCompleteResult, RpcError> {
    core.ai.rpc_complete(p).await
}

async fn ai_classify_terminal_state(
    core: Ctx<'_>,
    p: crate::ai::ClassifyTerminalStateParams,
) -> Result<crate::ai::ClassifyTerminalStateResult, RpcError> {
    Ok(crate::ai::classify_terminal_state(&core.ai, p).await)
}

async fn ai_briefing(core: Ctx<'_>, p: crate::ai::BriefingParams) -> Result<crate::ai::BriefingSnapshot, RpcError> {
    let is_zh = p.language.as_deref().is_some_and(|l| l.to_ascii_lowercase().starts_with("zh"));
    let (agent_inputs, core_terminals) = {
        let st = core.lock();
        crate::ai::collect_briefing_inputs(&st, &p.terminals)
    };

    let mut drove_inputs: Vec<crate::ai::BriefingDroveInput> = Vec::new();
    for run in core.drove.store.list_runs() {
        if run.trashed_at.is_some() {
            continue;
        }
        let tasks = core.drove.store.list_tasks(&run.id);
        let unread_messages = core.drove.store.list_messages(&run.id, Some(true), true, Some(50));
        drove_inputs.push(crate::ai::BriefingDroveInput { run, tasks, unread_messages });
    }

    let mut snap = crate::ai::build_deterministic_briefing(
        &agent_inputs,
        &core_terminals,
        &drove_inputs,
        p.away_minutes,
        is_zh,
        crate::runtime::now_ms(),
    );
    if p.include_ai {
        crate::ai::enhance_briefing_headline(&core.ai, &mut snap, p.away_minutes, p.language.as_deref()).await;
    }
    Ok(snap)
}

async fn ai_summarize_agent(
    core: Ctx<'_>,
    p: crate::ai::SummarizeAgentParams,
) -> Result<crate::ai::AgentDigestResult, RpcError> {
    let resolved_lang = {
        let mut st = core.lock();
        core.remember_digest_language(&mut st, p.language.as_deref());
        core.resolve_digest_language(&st, p.language.as_deref())
    };
    let is_zh = resolved_lang.as_deref().is_some_and(|l| crate::ai::prompt_lang_code(l) == "zh");
    match resolve_any(core, &p.target)? {
        TargetKey::Agent(id) => {
            let (addr, program, status, turn, pending, existing, entries) = {
                let st = core.lock();
                let a = st.reg.agents.get(&id).ok_or_else(|| RpcError::new("not_found", "agent not found", ""))?;
                let entries = st.transcripts.get(&id).map(|t| t.entries().to_vec()).unwrap_or_else(|| {
                    crate::transcript::load(&core.paths.state, &a.address)
                        .map(|t| t.entries().to_vec())
                        .unwrap_or_default()
                });
                (
                    a.address.clone(),
                    a.agent.clone().unwrap_or_else(|| "acp".into()),
                    a.status.as_ref().map(|s| s.state.clone()).unwrap_or_else(|| "idle".into()),
                    a.turn,
                    a.pending_permission.clone(),
                    a.semantic_title.clone(),
                    entries,
                )
            };
            let eff_zh = if resolved_lang.is_some() { is_zh } else { crate::ai::digest::entries_prefer_zh(&entries) };
            let det = crate::ai::build_deterministic_acp_digest(
                &status,
                turn,
                pending.as_ref(),
                &entries,
                existing.as_deref(),
                eff_zh,
            );
            let lock_title = {
                let mut st = core.lock();
                Core::should_lock_title_mut(&mut st, TargetKey::Agent(id), existing.as_deref(), &det)
            };
            let result = if p.include_ai {
                crate::ai::refine_agent_digest_with_lock(
                    &core.ai,
                    &addr,
                    &program,
                    &status,
                    &det,
                    existing.as_deref(),
                    resolved_lang.as_deref(),
                    lock_title,
                )
                .await
            } else {
                crate::ai::AgentDigestResult {
                    address: addr,
                    semantic_title: if lock_title { existing.clone() } else { det.semantic_title.clone() },
                    micro_summary: det.micro_summary.clone(),
                    used_ai: false,
                    from_cache: false,
                }
            };
            {
                let mut st = core.lock();
                let stale_turn = st.reg.agents.get(&id).is_some_and(|a| a.turn != turn);
                let had_title = st.reg.agents.get(&id).is_some_and(|a| a.semantic_title.is_some());
                let preserve_title = lock_title || stale_turn || (p.include_ai && !result.used_ai && had_title);
                core.apply_digest(
                    &mut st,
                    id,
                    result.semantic_title.clone(),
                    result.micro_summary.clone(),
                    preserve_title,
                );
                if !stale_turn {
                    let has_title = st.reg.agents.get(&id).is_some_and(|a| a.semantic_title.is_some());
                    Core::record_title_anchor(&mut st, TargetKey::Agent(id), &det, result.used_ai, has_title);
                }
            }
            Ok(result)
        }
        TargetKey::Terminal(id) => {
            let (
                addr,
                program,
                status,
                raw_turn,
                turn,
                existing,
                orig_started_ms,
                live_title,
                has_sent_prompts,
                snap,
                screen_fallback,
            ) = {
                let mut st = core.lock();
                let t = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| RpcError::new("not_found", "terminal not found", ""))?;
                if crate::foreground::is_at_shell_root(&t) {
                    return Ok(crate::ai::AgentDigestResult {
                        address: t.address,
                        semantic_title: None,
                        micro_summary: None,
                        used_ai: false,
                        from_cache: false,
                    });
                }
                let orig_started_ms = t.program_started_ms;
                let live_title = t.title.clone();
                let screen_fallback = core.screen_text(&st, id);
                let mut snap = crate::pty_transcript::snapshot_from_terminal(&t, st.pty_prompts.get(&id));
                let addr = t.address.clone();
                crate::pty_transcript::populate_session_affinity(&mut snap, &addr, core, &mut st);
                let program = t
                    .foreground
                    .as_ref()
                    .map(|f| f.name.clone())
                    .filter(|s| !s.is_empty())
                    .or_else(|| t.argv.first().cloned())
                    .unwrap_or_else(|| "terminal".into());
                let status = t
                    .status
                    .as_ref()
                    .map(|s| s.state.clone())
                    .or_else(|| p.status.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                    .unwrap_or_else(|| "idle".into());
                let raw_turn = t.turn;
                let turn = raw_turn.max(1);
                let existing = t.semantic_title;
                let has_sent_prompts = !snap.sent_prompts.is_empty();
                (
                    addr,
                    program,
                    status,
                    raw_turn,
                    turn,
                    existing,
                    orig_started_ms,
                    live_title,
                    has_sent_prompts,
                    snap,
                    screen_fallback,
                )
            };
            let (entries, _) = blocking(move || Ok(crate::pty_transcript::extract_transcript(&snap))).await?;
            let det = if !entries.is_empty() {
                let eff_zh = resolved_lang
                    .as_deref()
                    .map(|l| crate::ai::prompt_lang_code(l) == "zh")
                    .unwrap_or_else(|| crate::ai::digest::entries_prefer_zh(&entries));
                crate::ai::build_deterministic_acp_digest(&status, turn, None, &entries, existing.as_deref(), eff_zh)
            } else if let Some(ref screen) = screen_fallback {
                crate::ai::digest::build_deterministic_screen_digest_with_title(
                    screen,
                    existing.as_deref(),
                    Some(&live_title),
                    Some(&program),
                )
            } else {
                crate::ai::digest::build_deterministic_screen_digest_with_title(
                    "",
                    existing.as_deref(),
                    Some(&live_title),
                    Some(&program),
                )
            };
            if entries.is_empty()
                && raw_turn == 0
                && !has_sent_prompts
                && status == "idle"
                && det.semantic_title.is_none()
            {
                return Ok(crate::ai::AgentDigestResult {
                    address: addr,
                    semantic_title: None,
                    micro_summary: None,
                    used_ai: false,
                    from_cache: false,
                });
            }
            let (cur_existing, lock_title) = {
                let mut st = core.lock();
                let cur_title = st.pty_reg.terminals.get(&id).and_then(|cur| cur.semantic_title.clone()).or(existing);
                let locked = Core::should_lock_title_mut(&mut st, TargetKey::Terminal(id), cur_title.as_deref(), &det);
                (cur_title, locked)
            };
            let result = if p.include_ai {
                crate::ai::refine_agent_digest_with_lock(
                    &core.ai,
                    &addr,
                    &program,
                    &status,
                    &det,
                    cur_existing.as_deref(),
                    resolved_lang.as_deref(),
                    lock_title,
                )
                .await
            } else {
                crate::ai::AgentDigestResult {
                    address: addr,
                    semantic_title: if lock_title { cur_existing.clone() } else { det.semantic_title.clone() },
                    micro_summary: det.micro_summary.clone(),
                    used_ai: false,
                    from_cache: false,
                }
            };
            if result.semantic_title.is_some() || result.micro_summary.is_some() {
                let mut st = core.lock();
                let still_same_cli = st.pty_reg.terminals.get(&id).is_some_and(|cur| {
                    cur.is_live()
                        && !crate::foreground::is_at_shell_root(cur)
                        && cur.program_started_ms == orig_started_ms
                });
                if still_same_cli {
                    let had_title = st.pty_reg.terminals.get(&id).is_some_and(|cur| cur.semantic_title.is_some());
                    let preserve_title = lock_title || (p.include_ai && !result.used_ai && had_title);
                    core.apply_pty_digest(
                        &mut st,
                        id,
                        result.semantic_title.clone(),
                        result.micro_summary.clone(),
                        preserve_title,
                    );
                    let has_title = st.pty_reg.terminals.get(&id).is_some_and(|cur| cur.semantic_title.is_some());
                    Core::record_title_anchor(&mut st, TargetKey::Terminal(id), &det, result.used_ai, has_title);
                } else {
                    return Ok(crate::ai::AgentDigestResult {
                        address: result.address,
                        semantic_title: None,
                        micro_summary: None,
                        used_ai: false,
                        from_cache: false,
                    });
                }
            }
            Ok(result)
        }
    }
}

async fn ai_commit_message(
    core: Ctx<'_>,
    p: crate::ai::CommitMessageParams,
) -> Result<crate::ai::CommitMessageResult, RpcError> {
    let cwd = crate::exec::folder(p.cwd.as_deref(), false);
    crate::ai::generate_commit_message(&core.ai, &cwd, p.language.as_deref(), p.include_ai)
        .await
        .map_err(RpcError::invalid_params)
}

async fn resolve_prompt_session_context(
    core: Ctx<'_>,
    target: Option<&str>,
    agent_kind: Option<String>,
    caller_context: Option<&str>,
    draft_prompt: &str,
) -> (Option<String>, crate::ai::PolishSessionContext, Option<String>) {
    let mut inferred_kind = agent_kind;
    let mut resolved_cwd: Option<String> = None;

    let session_ctx = if let Some(tgt) = target.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(tk) = resolve_any(core, tgt)
    {
        match tk {
            TargetKey::Agent(id) => {
                if inferred_kind.is_none() {
                    inferred_kind = Some("acp".into());
                }
                let snap = {
                    let st = core.lock();
                    st.reg.agents.get(&id).map(|a| {
                        let entries = st.transcripts.get(&id).map(|t| t.entries().to_vec()).unwrap_or_else(|| {
                            crate::transcript::load(&core.paths.state, &a.address)
                                .map(|t| t.entries().to_vec())
                                .unwrap_or_default()
                        });
                        (
                            a.agent.as_deref().filter(|s| !s.is_empty()).map(|s| format!("agent={s}")),
                            a.semantic_title.clone(),
                            a.micro_summary.clone(),
                            a.cwd.clone(),
                            a.pending_permission.clone(),
                            entries,
                        )
                    })
                };
                if let Some((program_tag, semantic_title, micro_summary, cwd, pending_permission, entries)) = snap {
                    if !cwd.trim().is_empty() {
                        resolved_cwd = Some(cwd.clone());
                    }
                    crate::ai::build_polish_session_context(crate::ai::PolishContextInput {
                        caller_context,
                        program_tag,
                        semantic_title: semantic_title.as_deref(),
                        progress_summary: micro_summary.as_deref(),
                        cwd: Some(&cwd),
                        pending_permission: pending_permission.as_ref(),
                        entries: &entries,
                        screen_text: None,
                        draft_prompt,
                    })
                } else {
                    crate::ai::build_polish_session_context(crate::ai::PolishContextInput {
                        caller_context,
                        draft_prompt,
                        ..Default::default()
                    })
                }
            }
            TargetKey::Terminal(id) => {
                if inferred_kind.is_none() {
                    inferred_kind = Some("cli".into());
                }
                let term_info = {
                    let mut st = core.lock();
                    st.pty_reg.terminals.get(&id).cloned().map(|t| {
                        let at_shell_root = crate::foreground::is_at_shell_root(&t);
                        let screen_text = core.screen_text(&st, id);
                        let snap = if at_shell_root {
                            None
                        } else {
                            let mut s = crate::pty_transcript::snapshot_from_terminal(&t, st.pty_prompts.get(&id));
                            let addr = t.address;
                            crate::pty_transcript::populate_session_affinity(&mut s, &addr, core, &mut st);
                            Some(s)
                        };
                        let program_tag = t
                            .foreground
                            .as_ref()
                            .map(|f| f.name.as_str())
                            .filter(|s| !s.is_empty())
                            .map(|s| format!("cli={s}"));
                        let progress = t.micro_summary.clone();
                        (program_tag, t.semantic_title.clone(), progress, t.cwd, screen_text, snap)
                    })
                };
                if let Some((program_tag, semantic_title, progress, cwd, screen_text, snap)) = term_info {
                    if !cwd.trim().is_empty() {
                        resolved_cwd = Some(cwd.clone());
                    }
                    let entries = if let Some(s) = snap {
                        blocking(move || Ok(crate::pty_transcript::extract_transcript(&s)))
                            .await
                            .map(|(entries, _)| entries)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    crate::ai::build_polish_session_context(crate::ai::PolishContextInput {
                        caller_context,
                        program_tag,
                        semantic_title: semantic_title.as_deref(),
                        progress_summary: progress.as_deref(),
                        cwd: Some(&cwd),
                        pending_permission: None,
                        entries: &entries,
                        screen_text: screen_text.as_deref(),
                        draft_prompt,
                    })
                } else {
                    crate::ai::build_polish_session_context(crate::ai::PolishContextInput {
                        caller_context,
                        draft_prompt,
                        ..Default::default()
                    })
                }
            }
        }
    } else {
        crate::ai::build_polish_session_context(crate::ai::PolishContextInput {
            caller_context,
            draft_prompt,
            ..Default::default()
        })
    };

    (inferred_kind, session_ctx, resolved_cwd)
}

async fn collect_git_dirty_summary(cwd: &str) -> Option<String> {
    let dir = cwd.trim();
    if dir.is_empty() || !std::path::Path::new(dir).is_dir() {
        return None;
    }
    let mut cmd = crate::platform::bg_tokio_command("git");
    cmd.args(["status", "--porcelain=v1", "--untracked-files=normal"])
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let out = tokio::time::timeout(std::time::Duration::from_millis(120), cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).take(8).collect();
    if lines.is_empty() { None } else { Some(lines.join("\n")) }
}

async fn ai_polish_prompt(
    core: Ctx<'_>,
    p: crate::ai::PolishPromptParams,
) -> Result<crate::ai::PolishPromptResult, RpcError> {
    let caller_context = p.context.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (inferred_kind, session_ctx, _) =
        resolve_prompt_session_context(core, p.target.as_deref(), p.agent_kind.clone(), caller_context, &p.prompt)
            .await;

    crate::ai::polish_prompt(&core.ai, &p.prompt, inferred_kind.as_deref(), &session_ctx, p.language.as_deref())
        .await
        .map_err(RpcError::invalid_params)
}

async fn ai_predict_prompt(
    core: Ctx<'_>,
    p: crate::ai::PredictPromptParams,
) -> Result<crate::ai::PredictPromptResult, RpcError> {
    let caller_context = p.context.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let draft = p.draft.as_deref().unwrap_or("");
    let (inferred_kind, session_ctx, resolved_cwd) =
        resolve_prompt_session_context(core, p.target.as_deref(), p.agent_kind.clone(), caller_context, draft).await;
    let git_status = match resolved_cwd.as_deref() {
        Some(cwd) => collect_git_dirty_summary(cwd).await,
        None => None,
    };

    crate::ai::predict_prompt(
        &core.ai,
        p.draft.as_deref(),
        inferred_kind.as_deref(),
        &session_ctx,
        git_status.as_deref(),
        p.language.as_deref(),
        p.max_suggestions,
        p.bypass_cache.unwrap_or(false),
    )
    .await
    .map_err(RpcError::invalid_params)
}

async fn checkpoint_list(core: Ctx<'_>, p: CheckpointListParams) -> Result<CheckpointListResult, RpcError> {
    let tk = resolve_any(core, &p.target)?;
    if let TargetKey::Terminal(id) = tk {
        let try_reattach = {
            let mut st = core.lock();
            if let Some(t) = st.pty_reg.terminals.get(&id).cloned()
                && t.is_live()
            {
                let tc = core.target_checkpoints(&mut st, &t.address);
                let fg_pid = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
                let resumed = crate::pty_adapters::terminal_active_resume_argv(&t).is_some();
                resumed && crate::pty_adapters::needs_resumed_reattach(&tc, fg_pid)
            } else {
                false
            }
        };
        if try_reattach {
            let _ = crate::pty_adapters::reattach_resumed_cli_checkpoints(core, id).await;
        }
    }
    let (addr, cwd, tc, live_snapshot) = {
        let mut st = core.lock();
        let (addr, cwd) = match tk {
            TargetKey::Agent(id) => {
                let a = st.reg.agents.get(&id).ok_or_else(|| RpcError::new("not_found", "agent not found", ""))?;
                (a.address.clone(), a.cwd.clone())
            }
            TargetKey::Terminal(id) => {
                let t = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .ok_or_else(|| RpcError::new("not_found", "terminal not found", ""))?;
                let cwd = t
                    .foreground
                    .as_ref()
                    .map(|f| f.cwd.as_str())
                    .filter(|s| !s.is_empty())
                    .or(t.last_cwd.as_deref())
                    .unwrap_or(&t.cwd)
                    .to_string();
                (t.address.clone(), cwd)
            }
        };
        let tc = core.target_checkpoints(&mut st, &addr);
        let live_snapshot = crate::checkpoint_safety::snapshot_live_targets(&st);
        (addr, cwd, tc, live_snapshot)
    };
    let cwd_probe = cwd.clone();
    let (repo, isolation) = tokio::task::spawn_blocking(move || {
        let repo = crate::checkpoint::probe_repo(std::path::Path::new(&cwd_probe));
        let isolation = repo.as_ref().map(|r| crate::checkpoint_safety::evaluate_isolation(&addr, r, &live_snapshot));
        (repo, isolation)
    })
    .await
    .map_err(|e| RpcError::internal(format!("checkpoint probe panicked: {e}")))?;
    Ok(CheckpointListResult {
        target: tk.address(),
        cwd: (!cwd.is_empty()).then_some(cwd),
        repo_root: tc.repo_root.or_else(|| repo.map(|r| r.toplevel.to_string_lossy().to_string())),
        cli_kind: tc.cli_kind,
        isolation,
        checkpoints: tc.checkpoints,
    })
}

async fn checkpoint_capture(core: Ctx<'_>, p: CheckpointCaptureParams) -> Result<CheckpointCaptureResult, RpcError> {
    let Some(target_str) = p.target else {
        return Err(RpcError::new(
            "needs_target",
            "missing target address",
            "pass target (<a*|t*>) or run inside an h2 terminal/agent",
        ));
    };
    let tk = resolve_any(core, &target_str)?;
    let record_entry = matches!(tk, TargetKey::Agent(_));
    let meta = crate::checkpoint::capture_target_checkpoint(core, tk, None, None, p.label, false, record_entry)
        .await
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::invalid_params("target directory is not inside a Git repository"))?;
    let addr = match tk {
        TargetKey::Agent(id) => crate::agents::address(id),
        TargetKey::Terminal(id) => crate::terminals::address(id),
    };
    Ok(CheckpointCaptureResult { target: addr, checkpoint: meta })
}

async fn checkpoint_diff(
    core: Ctx<'_>,
    p: CheckpointDiffParams,
) -> Result<crate::checkpoint::CheckpointDiff, RpcError> {
    let tk = resolve_any(core, &p.target)?;
    let (addr, cwd, tc) = {
        let mut st = core.lock();
        let (addr, cwd) = match tk {
            TargetKey::Agent(id) => {
                let a = st.reg.agents.get(&id).ok_or_else(|| RpcError::new("not_found", "agent not found", ""))?;
                (a.address.clone(), a.cwd.clone())
            }
            TargetKey::Terminal(id) => {
                let t = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .ok_or_else(|| RpcError::new("not_found", "terminal not found", ""))?;
                let cwd = t
                    .foreground
                    .as_ref()
                    .map(|f| f.cwd.as_str())
                    .filter(|s| !s.is_empty())
                    .or(t.last_cwd.as_deref())
                    .unwrap_or(&t.cwd)
                    .to_string();
                (t.address.clone(), cwd)
            }
        };
        let tc = core.target_checkpoints(&mut st, &addr);
        (addr, cwd, tc)
    };
    if tc.checkpoints.is_empty() {
        return Err(RpcError::invalid_params(format!("no checkpoints recorded for {addr}")));
    }
    let to_turn =
        p.to.or_else(|| tc.checkpoints.iter().map(|c| c.turn).max())
            .ok_or_else(|| RpcError::invalid_params(format!("no target checkpoint for {addr}")))?;
    let from_turn =
        p.from.or_else(|| tc.checkpoints.iter().filter(|c| c.turn < to_turn).map(|c| c.turn).max()).unwrap_or(0);
    let from_meta = tc
        .checkpoints
        .iter()
        .find(|c| c.turn == from_turn)
        .ok_or_else(|| RpcError::invalid_params(format!("no checkpoint at turn {from_turn} for {addr}")))?
        .clone();
    let to_meta = tc
        .checkpoints
        .iter()
        .find(|c| c.turn == to_turn)
        .ok_or_else(|| RpcError::invalid_params(format!("no checkpoint at turn {to_turn} for {addr}")))?
        .clone();
    if let (Some(from_multi), Some(to_multi)) = (from_meta.multi_repo.clone(), to_meta.multi_repo.clone()) {
        let result = tokio::task::spawn_blocking(move || -> Result<crate::checkpoint::CheckpointDiff, String> {
            let mut files = Vec::new();
            let mut patches = Vec::new();
            for to_repo in &to_multi.repos {
                let Some(from_repo) = from_multi.repos.iter().find(|repo| repo.logical_name == to_repo.logical_name)
                else {
                    continue;
                };
                let Some(repo) = crate::checkpoint::probe_repo(std::path::Path::new(&to_repo.root)) else {
                    continue;
                };
                let diff = crate::checkpoint::diff_checkpoints(
                    &repo,
                    from_turn,
                    to_turn,
                    &from_repo.ref_name,
                    &to_repo.ref_name,
                )?;
                files.extend(diff.files.into_iter().map(|mut file| {
                    file.path = format!("{}/{}", to_repo.logical_name, file.path);
                    file
                }));
                if !diff.patch.trim().is_empty() {
                    patches.push(prefix_multi_repo_patch(&diff.patch, &to_repo.logical_name));
                }
            }
            Ok(crate::checkpoint::CheckpointDiff {
                from_turn,
                to_turn,
                from_ref: "multi-repository".into(),
                to_ref: "multi-repository".into(),
                files,
                patch: patches.join("\n"),
                truncated: false,
            })
        })
        .await
        .map_err(|e| RpcError::internal(format!("multi-repository diff task panicked: {e}")))?
        .map_err(RpcError::internal)?;
        return Ok(result);
    }
    let pre_ref = if p.from.is_none() { tc.pre_turn_refs.get(&to_turn).cloned() } else { None };
    let repo_dir = tc.repo_root.clone().unwrap_or_else(|| cwd.clone());
    let repo = {
        let probe_dir = repo_dir.clone();
        tokio::task::spawn_blocking(move || crate::checkpoint::probe_repo(std::path::Path::new(&probe_dir)))
            .await
            .map_err(|e| RpcError::internal(format!("probe task panicked: {e}")))?
            .ok_or_else(|| RpcError::invalid_params(format!("workspace `{repo_dir}` is not a Git repository")))?
    };
    let _guard = core.repo_ckpt_lock(&repo.toplevel).lock_owned().await;
    tokio::task::spawn_blocking(move || {
        let effective_from =
            pre_ref.as_deref().filter(|r| crate::checkpoint::ref_exists(&repo, r)).unwrap_or(&from_meta.ref_name);
        crate::checkpoint::diff_checkpoints(&repo, from_turn, to_turn, effective_from, &to_meta.ref_name)
    })
    .await
    .map_err(|e| RpcError::internal(format!("diff task panicked: {e}")))?
    .map_err(RpcError::internal)
}

fn prefix_multi_repo_patch(patch: &str, logical_name: &str) -> String {
    patch
        .lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("diff --git a/") {
                if let Some((left, right)) = rest.split_once(" b/") {
                    return format!("diff --git a/{logical_name}/{left} b/{logical_name}/{right}");
                }
            }
            if let Some(rest) = line.strip_prefix("--- a/") {
                return format!("--- a/{logical_name}/{rest}");
            }
            if let Some(rest) = line.strip_prefix("+++ b/") {
                return format!("+++ b/{logical_name}/{rest}");
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn checkpoint_rollback(
    core: Ctx<'_>,
    p: CheckpointRollbackParams,
) -> Result<crate::checkpoint::CheckpointRollbackResult, RpcError> {
    let tk = resolve_any(core, &p.target)?;
    let multi = {
        let mut st = core.lock();
        let addr = match tk {
            TargetKey::Agent(id) => st.reg.agents.get(&id).map(|agent| agent.address.clone()),
            TargetKey::Terminal(id) => st.pty_reg.terminals.get(&id).map(|terminal| terminal.address.clone()),
        };
        addr.and_then(|addr| {
            let tc = core.target_checkpoints(&mut st, &addr);
            tc.checkpoints
                .iter()
                .find(|checkpoint| checkpoint.turn == p.to)
                .and_then(|checkpoint| checkpoint.multi_repo.clone())
        })
    };
    if let Some(multi) = multi {
        if !p.restore_files {
            return match tk {
                TargetKey::Agent(id) => crate::acp::rollback_acp_agent(core, id, p.to, false, p.confirm).await,
                TargetKey::Terminal(id) => {
                    crate::pty_adapters::rollback_pty_terminal(core, id, p.to, false, p.confirm).await
                }
            };
        }
        let live_snapshot = {
            let st = core.lock();
            crate::checkpoint_safety::snapshot_live_targets(&st)
        };
        for repo_meta in &multi.repos {
            let repo = crate::checkpoint::probe_repo(std::path::Path::new(&repo_meta.root)).ok_or_else(|| {
                RpcError::invalid_params(format!("repository `{}` is no longer a Git worktree", repo_meta.root))
            })?;
            crate::checkpoint_safety::enforce_restore_safety(&p.target, &repo, &live_snapshot, p.confirm)?;
        }
        let restore = multi.clone();
        tokio::task::spawn_blocking(move || crate::checkpoint::restore_multi_repo_checkpoint(&restore))
            .await
            .map_err(|e| RpcError::internal(format!("multi-repository restore task panicked: {e}")))?
            .map_err(RpcError::internal)?;
        let mut result = match tk {
            TargetKey::Agent(id) => crate::acp::rollback_acp_agent(core, id, p.to, false, p.confirm).await?,
            TargetKey::Terminal(id) => {
                crate::pty_adapters::rollback_pty_terminal(core, id, p.to, false, p.confirm).await?
            }
        };
        result.restored_files = true;
        return Ok(result);
    }
    match tk {
        TargetKey::Agent(id) => crate::acp::rollback_acp_agent(core, id, p.to, p.restore_files, p.confirm).await,
        TargetKey::Terminal(id) => {
            crate::pty_adapters::rollback_pty_terminal(core, id, p.to, p.restore_files, p.confirm).await
        }
    }
}

async fn checkpoint_bisect(
    core: Ctx<'_>,
    p: crate::ai::CheckpointBisectParams,
) -> Result<crate::ai::CheckpointBisectResult, RpcError> {
    let tk = resolve_any(core, &p.target)?;
    let (addr, cwd, tc) = {
        let mut st = core.lock();
        let (addr, cwd) = match tk {
            TargetKey::Agent(id) => {
                let a = st.reg.agents.get(&id).ok_or_else(|| RpcError::new("not_found", "agent not found", ""))?;
                (a.address.clone(), a.cwd.clone())
            }
            TargetKey::Terminal(id) => {
                let t = st
                    .pty_reg
                    .terminals
                    .get(&id)
                    .ok_or_else(|| RpcError::new("not_found", "terminal not found", ""))?;
                let cwd = t
                    .foreground
                    .as_ref()
                    .map(|f| f.cwd.as_str())
                    .filter(|s| !s.is_empty())
                    .or(t.last_cwd.as_deref())
                    .unwrap_or(&t.cwd)
                    .to_string();
                (t.address.clone(), cwd)
            }
        };
        let tc = core.target_checkpoints(&mut st, &addr);
        (addr, cwd, tc)
    };
    let repo_dir = tc.repo_root.clone().unwrap_or_else(|| cwd.clone());
    let repo = {
        let probe_dir = repo_dir.clone();
        tokio::task::spawn_blocking(move || crate::checkpoint::probe_repo(std::path::Path::new(&probe_dir)))
            .await
            .map_err(|e| RpcError::internal(format!("probe task panicked: {e}")))?
            .ok_or_else(|| RpcError::invalid_params(format!("workspace `{repo_dir}` is not a Git repository")))?
    };
    let _guard = core.repo_ckpt_lock(&repo.toplevel).lock_owned().await;
    crate::ai::bisect::bisect_checkpoints(&core.ai, repo, &addr, &tc.checkpoints, &p.query, p.language.as_deref()).await
}

async fn checkpoint_hook(core: Ctx<'_>, p: CheckpointHookParams) -> Result<CheckpointHookResult, RpcError> {
    let tk = resolve_any(core, &p.terminal)?;
    let TargetKey::Terminal(id) = tk else {
        return Err(RpcError::invalid_params(format!("{} is not a terminal", p.terminal)));
    };
    if let Some(launch_id) = p.launch_id {
        let st = core.lock();
        let active = st
            .pty_reg
            .terminals
            .get(&id)
            .filter(|t| t.is_live() && t.holder.is_some())
            .and_then(|t| t.scope.as_deref())
            .map(|s| crate::drove::crypto::sha256_hex(s.as_bytes()));
        if active.as_deref() != Some(&launch_id) {
            return Ok(CheckpointHookResult::default());
        }
    }
    let val = crate::pty_adapters::handle_checkpoint_hook(
        core,
        id,
        &p.source,
        p.phase.as_deref(),
        p.event.as_deref(),
        &p.payload,
    )
    .await;
    let inject_steps = val.get("injectSteps").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    Ok(CheckpointHookResult { inject_steps })
}

async fn adapter_status(
    core: Ctx<'_>,
    p: AdapterStatusParams,
) -> Result<crate::acp::adapters::AdapterStatusResult, RpcError> {
    Ok(core.adapters.status_with_refresh(core, p.refresh).await)
}

async fn adapter_install(
    core: Ctx<'_>,
    p: AdapterInstallParams,
) -> Result<crate::acp::adapters::AdapterInstallResult, RpcError> {
    core.adapters.install_many(core, &p.presets, p.all, p.detected, p.force, false).await
}

async fn adapter_update(
    core: Ctx<'_>,
    p: AdapterUpdateParams,
) -> Result<crate::acp::adapters::AdapterInstallResult, RpcError> {
    core.adapters.install_many(core, &p.presets, p.all, false, false, true).await
}

async fn adapter_config_set(
    core: Ctx<'_>,
    p: AdapterConfigSetParams,
) -> Result<crate::acp::adapters::AdapterStatusResult, RpcError> {
    let patch = crate::config::AcpConfigPatch {
        auto_install_adapters: p.auto_install_adapters,
        acp_registry_url: p.acp_registry_url.map(|u| {
            let trimmed = u.trim().to_string();
            if trimmed.is_empty() { None } else { Some(trimmed) }
        }),
        default_permissions: p.default_permissions,
        inject_mcp: p.inject_mcp,
    };
    let _ = crate::config::update_acp_config(&core.paths.config, &patch)?;
    Ok(core.adapters.status(core).await)
}

type TerminalSessionContext = (Option<String>, Option<String>, Option<String>, Option<String>);

fn resolve_terminal_session_context(core: &Core, target: Option<&str>) -> Result<TerminalSessionContext, RpcError> {
    let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((None, None, None, None));
    };
    let tk = resolve_any(core, raw)?;
    let mut st = core.lock();
    match tk {
        TargetKey::Terminal(id) => {
            let t = st
                .pty_reg
                .terminals
                .get(&id)
                .cloned()
                .ok_or_else(|| RpcError::new("not_found", "terminal not found", ""))?;
            let cwd = t
                .foreground
                .as_ref()
                .map(|f| f.cwd.as_str())
                .filter(|s| !s.is_empty())
                .or(t.last_cwd.as_deref())
                .unwrap_or(&t.cwd)
                .to_string();
            let tc = core.target_checkpoints(&mut st, &t.address);
            let (agent, active_sid) = crate::cli_sessions::detect_terminal_cli_agent(&t, Some(&tc));
            Ok((Some(cwd), agent, active_sid, tc.cli_transcript_path))
        }
        TargetKey::Agent(id) => {
            let a = st.reg.agents.get(&id).ok_or_else(|| RpcError::new("not_found", "agent not found", ""))?;
            Ok((
                Some(a.cwd.clone()),
                a.agent.as_deref().and_then(crate::cli_sessions::canonical_cli_agent).map(str::to_string),
                a.acp_session_id.clone(),
                None,
            ))
        }
    }
}

async fn session_list(
    core: Ctx<'_>,
    p: SessionListParams,
) -> Result<crate::cli_sessions::CliSessionListResult, RpcError> {
    let (target_cwd, target_agent, active_sid, active_tpath) =
        resolve_terminal_session_context(core, p.target.as_deref())?;
    let cwd = p
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(target_cwd)
        .unwrap_or_default();
    let agent = p
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| target_agent.clone())
        .unwrap_or_else(|| "all".to_string());
    if cwd.is_empty() {
        return Err(RpcError::invalid_params("session.list requires `cwd` or a valid `target`"));
    }
    let state_dir = core.paths.state.clone();
    let limit = p.limit;
    tokio::task::spawn_blocking(move || {
        crate::cli_sessions::list_cli_sessions(
            &state_dir,
            &cwd,
            &agent,
            target_agent.as_deref(),
            active_sid.as_deref(),
            active_tpath.as_deref(),
            limit,
        )
    })
    .await
    .map_err(|e| RpcError::internal(format!("session.list task panicked: {e}")))
}

async fn session_read(
    core: Ctx<'_>,
    p: SessionReadParams,
) -> Result<crate::cli_sessions::CliSessionReadResult, RpcError> {
    let (target_cwd, target_agent, _, _) = resolve_terminal_session_context(core, p.target.as_deref())?;
    let cwd = p.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).or(target_cwd);
    let agent = p
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(target_agent)
        .unwrap_or_default();
    if agent.is_empty() {
        return Err(RpcError::invalid_params("session.read requires `agent` or a CLI agent `target`"));
    }
    let sid = p.session_id;
    let state_dir = core.paths.state.clone();
    let limit = p.limit;
    tokio::task::spawn_blocking(move || {
        crate::cli_sessions::read_cli_session(&state_dir, cwd.as_deref(), &agent, &sid, limit)
    })
    .await
    .map_err(|e| RpcError::internal(format!("session.read task panicked: {e}")))?
    .map_err(|msg| RpcError::new("not_found", msg, ""))
}
