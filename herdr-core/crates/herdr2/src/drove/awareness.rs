//! Read-only coordinator launch and hook diagnostics for a Drove run snapshot.
//!
//! Reuses Pair's terminal origin, CLI kind, and hook-failure signals. Nothing here writes
//! the store, the context tracker, or terminal records.

use super::types::Run;
use crate::pair::{custom_hook_settings, hook_failure_newer};
use crate::pty_adapters::detect_terminal_pair_cli_kind;
use crate::runtime::{Core, State, TargetKey};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CoordinatorAwareness {
    pub host_session: String,
    /// `managed`, `managed_resume`, `shell`, `fresh_fallback`, `acp`, or `unknown`.
    pub launch_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_context_event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_delivery_ms: Option<u64>,
    pub recovery_pending: bool,
    pub pending_mid_turn_notice: bool,
    pub generation: u32,
}

struct HostFacts {
    addr: String,
    cli_kind: Option<String>,
    custom: bool,
    scope: Option<String>,
    last_hook: Option<String>,
    last_hook_ms: Option<u64>,
}

fn project_host(st: &State, host: &str) -> (String, Option<HostFacts>) {
    let local = host.rsplit_once('/').map_or(host, |(_, tail)| tail);
    match TargetKey::parse(local) {
        Some(TargetKey::Agent(_)) => ("acp".into(), None),
        Some(TargetKey::Terminal(id)) => {
            let Some(t) = st.pty_reg.terminals.get(&id) else {
                return ("unknown".into(), None);
            };
            let kind = detect_terminal_pair_cli_kind(st, id);
            let args = t.saved_cli.as_ref().map_or(&t.argv, |c| &c.cli_argv);
            let facts = HostFacts {
                addr: t.address.clone(),
                cli_kind: Some(kind.as_str().to_string()),
                custom: custom_hook_settings(kind, args),
                scope: t.scope.clone(),
                last_hook: t.last_pair_hook.map(|(name, _)| name.to_string()),
                last_hook_ms: t.last_pair_hook.map(|(_, ms)| ms),
            };
            (t.origin().label().to_string(), Some(facts))
        }
        None => ("unknown".into(), None),
    }
}

/// Projects coordinator awareness for `run` without mutating Core or Drove state.
pub(crate) fn snapshot(core: &Core, run: &Run) -> CoordinatorAwareness {
    let host_session = run.coordinator.host_session.clone();
    let (launch_source, facts) = {
        let st = core.lock();
        project_host(&st, &host_session)
    };
    let status = core.drove.session_delivery_status(run);
    let mut hook_issue = None;
    let (cli_kind, last_hook, last_hook_ms) = match facts {
        Some(facts) => {
            if facts.custom && status.last_delivery_ms.is_none() {
                hook_issue = Some("custom_settings".into());
            }
            // Scope already limits the marker to this launch, so there is no Pair binding floor.
            if hook_failure_newer(
                &core.paths,
                &facts.addr,
                facts.scope.as_deref(),
                0,
                facts.last_hook_ms,
                status.last_delivery_ms,
            )
            .is_some()
            {
                hook_issue = Some("core_unreachable".into());
            }
            (facts.cli_kind, facts.last_hook, facts.last_hook_ms)
        }
        None => (None, None, None),
    };
    CoordinatorAwareness {
        host_session,
        launch_source,
        cli_kind,
        hook_issue,
        last_hook,
        last_hook_ms,
        last_context_event: status.last_context_event.map(str::to_string),
        last_delivery_ms: status.last_delivery_ms,
        recovery_pending: status.recovery_pending,
        pending_mid_turn_notice: status.pending_mid_turn_notice,
        generation: run.coordinator.generation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::NewAgent;
    use crate::drove::store::{CreateRunInput, CreateTaskInput};
    use crate::drove::types::{Isolation, Run, Spec, TaskStatus};
    use crate::runtime::Core;
    use crate::terminals::{LaunchSource, NewTerminal};
    use std::sync::Arc;

    fn boot() -> (std::path::PathBuf, Arc<Core>) {
        let root = crate::test_tmp().join(format!("h2-drove-aware-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.join("state"),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        (root, core)
    }

    fn terminal(core: &Core, argv: Vec<String>, source: LaunchSource) -> String {
        let mut st = core.lock();
        let id = st
            .pty_reg
            .create(NewTerminal { argv, cwd: "/tmp".into(), cols: 80, rows: 24, ..Default::default() }, 1)
            .unwrap();
        let term = st.pty_reg.terminals.get_mut(&id).unwrap();
        term.launch_source = Some(source);
        term.pid = Some(1);
        term.address.clone()
    }

    fn run_for(core: &Core, host: &str) -> Run {
        core.drove.store.create_run(CreateRunInput {
            objective: format!("owned by {host}"),
            cwd: "/tmp".into(),
            host: "local".into(),
            host_session: host.into(),
            agent: None,
            model: None,
            host_pid: None,
            session_bound: None,
            max_concurrency: 1,
            budget: None,
            verify: None,
            verify_policy: None,
            goal: None,
        })
    }

    #[test]
    fn snapshot_reports_launch_source_and_does_not_mutate() {
        let (root, core) = boot();
        let managed = terminal(&core, vec!["codex".into()], LaunchSource::Managed);
        let shell = terminal(&core, vec!["zsh".into()], LaunchSource::Shell);
        let fresh = terminal(&core, vec!["claude".into()], LaunchSource::FreshFallback);
        let unknown = terminal(&core, vec!["bash".into()], LaunchSource::Unknown);
        let custom_argv = vec![
            "codex".into(),
            "-c".into(),
            "hooks.UserPromptSubmit=[{hooks=[{command='echo secret-prompt'}]}]".into(),
        ];
        let custom = terminal(&core, custom_argv, LaunchSource::Managed);
        let broken = terminal(&core, vec!["codex".into()], LaunchSource::Managed);
        {
            let mut st = core.lock();
            let id = crate::terminals::parse_id(&broken).unwrap();
            let term = st.pty_reg.terminals.get_mut(&id).unwrap();
            term.scope = Some("launch-a".into());
            term.last_pair_hook = Some(("PreToolUse", 1));
        }
        core.paths.note_hook_failure(&broken, &crate::drove::crypto::sha256_hex(b"launch-a"));
        let agent = {
            let mut st = core.lock();
            let id = st
                .reg
                .create(NewAgent { argv: vec!["agy".into()], cwd: "/tmp".into(), ..Default::default() }, 1)
                .unwrap();
            crate::agents::address(id)
        };

        let cases = [
            (managed.as_str(), "managed", Some("codex")),
            (shell.as_str(), "shell", Some("generic")),
            (fresh.as_str(), "fresh_fallback", Some("claude")),
            (unknown.as_str(), "unknown", Some("generic")),
            ("not-a-session", "unknown", None),
            (agent.as_str(), "acp", None),
        ];
        for (host, source, kind) in cases {
            let run = run_for(&core, host);
            let before = core.drove.store.get_run(&run.id).unwrap();
            let view = snapshot(&core, &before);
            let after = core.drove.store.get_run(&run.id).unwrap();
            assert_eq!(before, after, "awareness snapshot must not write the run");
            assert_eq!(view.host_session, host);
            assert_eq!(view.launch_source, source, "{host}");
            assert_eq!(view.cli_kind.as_deref(), kind, "{host}");
            assert_eq!(view.generation, before.coordinator.generation);
            assert!(view.recovery_pending, "{host} {view:?}");
            assert!(!view.pending_mid_turn_notice, "{host}");
            assert!(view.hook_issue.is_none(), "{host} {view:?}");
        }

        let custom_run = run_for(&core, &custom);
        let custom_view = snapshot(&core, &custom_run);
        assert_eq!(custom_view.hook_issue.as_deref(), Some("custom_settings"));
        let rendered = serde_json::to_string(&custom_view).unwrap();
        assert!(!rendered.contains("secret-prompt"), "{rendered}");
        assert!(!rendered.contains("echo"), "{rendered}");

        let broken_run = run_for(&core, &broken);
        let broken_view = snapshot(&core, &broken_run);
        assert_eq!(broken_view.launch_source, "managed");
        assert_eq!(broken_view.hook_issue.as_deref(), Some("core_unreachable"));
        assert_eq!(broken_view.last_hook.as_deref(), Some("PreToolUse"));
        assert_eq!(broken_view.last_hook_ms, Some(1));

        let run = run_for(&core, &managed);
        let task = core.drove.store.create_task(CreateTaskInput {
            run_id: run.id.clone(),
            key: "impl".into(),
            title: "Implement".into(),
            phase: None,
            spec: Spec {
                target: "src".into(),
                change: "update".into(),
                constraints: None,
                ownership: None,
                acceptance: "works".into(),
                verify: None,
                verify_mode: None,
            },
            tags: vec![],
            files: vec![],
            strict_files: None,
            deps: vec![],
            output_schema: None,
            isolation: Isolation::None,
            timeout_sec: None,
            stall_warn_sec: None,
            stall_kill_sec: None,
            when: None,
            assign: None,
            status: TaskStatus::Running,
            result: None,
            kind: None,
            trigger_rule: None,
            context: None,
            exec: None,
            foreach_from: None,
            template: None,
            expanded_from: None,
            review: None,
            cache: None,
            cached_from: None,
            retry_on_worker_reported: None,
            fork_from: None,
            fork_mode: None,
            channels: vec![],
            research_refs: vec![],
        });
        let before = snapshot(&core, &run);
        assert_eq!(before.last_context_event.as_deref(), None);
        assert!(before.recovery_pending);
        let recovery = core.drove.take_coordinator_context(&managed, Some("sid-1"), Some("continue")).unwrap();
        assert!(recovery.contains("event=\"recovery\""), "{recovery}");
        let recovered = snapshot(&core, &core.drove.store.get_run(&run.id).unwrap());
        assert_eq!(recovered.last_context_event.as_deref(), Some("recovery"));
        assert!(recovered.last_delivery_ms.is_some());
        assert!(!recovered.recovery_pending);
        core.drove.store.update_task(&task.id, |t| t.status = TaskStatus::AwaitingApproval);
        let pending = snapshot(&core, &core.drove.store.get_run(&run.id).unwrap());
        assert!(pending.pending_mid_turn_notice, "{pending:?}");
        let notice = core.drove.take_mid_turn_notice(&managed, Some("sid-1")).unwrap();
        assert!(notice.contains("<h2-drove event=\"changed\">"), "{notice}");
        let done = snapshot(&core, &core.drove.store.get_run(&run.id).unwrap());
        assert_eq!(done.last_context_event.as_deref(), Some("mid_turn"));
        assert!(!done.pending_mid_turn_notice, "{done:?}");
        assert!(core.drove.current_fingerprint_delivered(&core.drove.store.get_run(&run.id).unwrap()));
        let _ = std::fs::remove_dir_all(root);
    }
}
