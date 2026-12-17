//! A recognized foreground process is not proof that Herdr2 prepared its launch.
use super::{Core, RpcError, TargetKey};
use crate::pty_adapters::detect_terminal_pair_cli_kind;
use crate::terminals::LaunchSource;

pub(crate) const MANUAL_CLI_MESSAGE: &str = "This agent was started manually in a shell. Click + (New agent or terminal) in Herdr2 and select an agent, then add a paired worker in the new session.";

pub(super) fn manual_cli(st: &crate::runtime::State, id: u32) -> bool {
    let Some(t) = st.pty_reg.terminals.get(&id) else { return false };
    // Foreground discovery also populates saved_cli for a manually typed 'codex resume'.
    // The recovery wrapper itself says nothing about the original launch.
    t.origin() == LaunchSource::Shell && detect_terminal_pair_cli_kind(st, id).supports_pair()
}

pub(super) fn is_manual_main(core: &Core, main: &str) -> bool {
    matches!(TargetKey::parse(main), Some(TargetKey::Terminal(id)) if manual_cli(&core.lock(), id))
}

pub(super) fn manual_cli_error() -> RpcError {
    RpcError::new(
        "manual_cli_main",
        MANUAL_CLI_MESSAGE,
        "Launch the main agent through Herdr2 so it can load the Pair hooks.",
    )
}

// Legacy bindings stay readable and can still be settled or unbound. Check before
// preparing a checkout as well as when acquiring a worker after an async wait.
pub(super) fn check_worker_access(core: &Core, main: &str) -> Result<(), RpcError> {
    let Some(TargetKey::Terminal(id)) = TargetKey::parse(main) else { return Ok(()) };
    let st = core.lock();
    if manual_cli(&st, id) {
        return Err(manual_cli_error());
    }
    if let Some(t) = st.pty_reg.terminals.get(&id) {
        if matches!(t.origin(), LaunchSource::FreshFallback | LaunchSource::Shell) {
            return Err(RpcError::new(
                "resume_failed",
                "The original CLI conversation is unavailable.",
                "Review the old task before using a new managed conversation.",
            ));
        }
        t.check_program()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::pair::{Core, rebase::PairRebaseParams, report, types::*};
    use crate::pty_adapters::extract_saved_cli_from_argv;

    #[tokio::test]
    async fn foreground_discovery_does_not_authorize_a_shell_to_start_workers() {
        let root = crate::test_tmp().join(format!("h2-pair-launch-{}", crate::platform::random_hex()));
        let paths = crate::paths::Paths {
            socket: root.join("core.sock"),
            holder_socket: root.join("holder.sock"),
            state: root.clone(),
            config: root.join("config.toml"),
        };
        paths.create_dirs().unwrap();
        let core = Core::start(paths, crate::api::CoreInfo { id: "here".into(), name: "here".into() }).unwrap();
        let cwd = root.to_string_lossy().into_owned();
        let id = core
            .lock()
            .pty_reg
            .create(
                crate::terminals::NewTerminal {
                    argv: vec!["/bin/zsh".into()],
                    cwd: cwd.clone(),
                    cols: 80,
                    rows: 24,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let main = Some(crate::terminals::address(id));
        let get = || core.pair.get(&core, PairGetParams { main: main.clone(), ..Default::default() }).unwrap();
        let bind =
            |lazy| PairBindParams { main: main.clone(), agent: Some("codex".into()), lazy, ..Default::default() };
        assert!(!get().manual_cli_main);
        assert_eq!(core.pair.bind(&core, bind(true)).await.unwrap_err().kind, "unsupported");
        {
            let mut st = core.lock();
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            let argv = vec!["codex".into(), "resume".into(), "sid".into()];
            t.saved_cli = Some(extract_saved_cli_from_argv(&argv, Some("/bin/zsh"), None, None).unwrap());
            t.foreground =
                Some(crate::foreground::Foreground { pid: 222, name: "codex".into(), argv, cwd: cwd.clone() });
        }
        let set_launch = |args: &[&str]| {
            core.lock().pty_reg.terminals.get_mut(&id).unwrap().argv = args.iter().map(|s| s.to_string()).collect();
        };
        for lazy in [true, false] {
            let err = core.pair.bind(&core, bind(lazy)).await.unwrap_err();
            assert_eq!(err.kind, "manual_cli_main");
            assert!(err.message.contains("New agent or terminal"));
        }
        {
            let mut inner = core.pair.inner.lock().unwrap();
            inner.config.auto_bind_new_sessions = true;
            inner.config.default_sub = Some(PairSubSpec::with_agent("codex"));
        }
        let auto_bind = || core.pair.maybe_auto_bind_new_session(&core, main.as_deref().unwrap(), &cwd);
        auto_bind();
        assert!(!get().bound);
        assert_eq!(report::status(&serde_json::to_value(get()).unwrap())["manualCliMain"], true);

        // Parking/recovery rewrites even a manual CLI's argv into a shell wrapper.
        // Its original shell provenance has to survive persistence and another reboot.
        {
            let mut st = core.lock();
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.remember_origin();
            t.argv = crate::pty_adapters::parked_cli_argv(&t.argv, t.saved_cli.as_ref().unwrap()).unwrap();
            *t = serde_json::from_value(serde_json::to_value(&*t).unwrap()).unwrap();
            assert_eq!(t.origin(), crate::terminals::LaunchSource::Shell);
        }
        assert!(get().manual_cli_main);
        auto_bind();
        assert!(!get().bound);
        core.lock().pty_reg.terminals.get_mut(&id).unwrap().launch_source = None;

        // An app-launched resume, including its login-shell wrapper, remains eligible.
        set_launch(&["codex", "resume", "sid"]);
        assert!(serde_json::to_value(get()).unwrap().get("manualCliMain").is_none());
        set_launch(&["/bin/zsh", "-lic", r#""$@"; exec "$0" -li"#, "zsh", "codex", "resume", "sid"]);
        auto_bind();
        assert!(get().bound);

        // A fallback to a fresh conversation never acquires the previous worker.
        {
            let mut st = core.lock();
            let t = st.pty_reg.terminals.get_mut(&id).unwrap();
            t.launch_source = Some(crate::terminals::LaunchSource::FreshFallback);
        }
        assert_eq!(get().binding.unwrap().awareness.unwrap().launch_source, "fresh_fallback");
        assert!(core.pair.pre_tool_edit_reminder(&core, main.as_deref().unwrap()).is_none());
        assert_eq!(core.pair.bind(&core, bind(true)).await.unwrap_err().kind, "resume_failed");
        let dispatch = PairDispatchParams { main: main.clone(), task: "test".into(), ..Default::default() };
        assert_eq!(core.pair.dispatch(&core, dispatch).await.unwrap_err().kind, "resume_failed");
        core.lock().pty_reg.terminals.get_mut(&id).unwrap().launch_source = None;

        // A previous binding cannot bypass the check after returning to a plain shell.
        set_launch(&["env", "TERM=xterm", "/bin/bash", "--norc", "-i"]);
        assert!(get().manual_cli_main);
        let dispatch = PairDispatchParams { main: main.clone(), task: "change".into(), ..Default::default() };
        assert_eq!(core.pair.dispatch(&core, dispatch).await.unwrap_err().kind, "manual_cli_main");
        for mode in [PairExploreMode::Worker, PairExploreMode::Restricted] {
            let explore =
                PairExploreParams { main: main.clone(), caller: None, mode, task: "inspect".into(), on: None };
            assert_eq!(core.pair.explore(&core, explore).await.unwrap_err().kind, "manual_cli_main");
        }
        let rebase = PairRebaseParams { main: main.clone(), delegate_conflicts: true, ..Default::default() };
        assert_eq!(core.pair.rebase(&core, rebase).await.unwrap_err().kind, "manual_cli_main");
        assert!(get().binding.unwrap().binding.sub_addr.is_none());
        core.pair
            .unbind(&core, PairUnbindParams { main: main.clone(), kill_sub: true, ..Default::default() })
            .await
            .unwrap();
        assert!(!get().bound);
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
