//! `h2 pair`: 1-to-1 Master (`t*` / `a*`) <-> Sub-Agent (headless ACP `a*` by default, or
//! background PTY CLI `t*` via `--kind cli`) collaboration CLI.

use super::Out;
use super::pair_fmt::{format_config, format_dispatch, format_list, format_rebase, format_status, spec_display};
use crate::client;
use crate::pair::report;
use crate::pair::types::{PairExploreMode, PairReviewMode, PairSubKind, PairSubSpec};
use crate::paths::Paths;
use crate::permissions::PermissionMode;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[path = "pair_args.rs"]
mod pair_args;
pub use pair_args::*;
#[path = "pair_context.rs"]
mod pair_context;
#[path = "pair_worktrees.rs"]
mod pair_worktrees;

fn report_output(json: Value) -> Out {
    Out { human: serde_json::to_string_pretty(&json).unwrap_or_else(|_| json.to_string()), json }
}

fn integration_output(r: Value) -> Out {
    let human = if r["status"] == "done" {
        "Finished takeover with no changes.".into()
    } else if r["status"] == "applied" {
        format!(
            "Applied dispatch {} to the working tree. HEAD and index unchanged.",
            r["dispatchId"].as_str().unwrap_or("?")
        )
    } else if r["merged"].as_bool() == Some(true) {
        format!(
            "Merged dispatch {} into {} (landed {})",
            r["dispatchId"].as_str().unwrap_or("?"),
            r["targetBranch"].as_str().unwrap_or("?"),
            r["landedCommit"].as_str().unwrap_or("?"),
        )
    } else {
        let mut out = format!(
            "Manual integration required for dispatch {} ({}): {}",
            r["dispatchId"].as_str().unwrap_or("?"),
            r["status"].as_str().unwrap_or("?"),
            r["reason"].as_str().unwrap_or("owner branch diverged"),
        );
        if let Some(h) = r["hint"].as_str() {
            out.push_str(&format!("\n  hint: {h}"));
        }
        out
    };
    let human = external_reminder(&r, human);
    Out { json: r, human }
}

fn external_reminder(r: &Value, mut text: String) -> String {
    if let Some(repos) = r["externalRepos"].as_array().filter(|rs| !rs.is_empty()) {
        let names = repos.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        text.push_str(&format!("\nLocal checkout only. Check external repositories separately: {names}"));
    }
    text
}

fn current_caller() -> Option<String> {
    client::agent_id().or_else(client::terminal_id)
}

/// Resolves `--cli` shorthand against `--kind`: the two conflict when `--cli` is combined with `--kind acp`.
fn effective_sub_kind(cli: bool, kind: Option<PairSubKind>) -> Result<Option<PairSubKind>, RpcError> {
    if cli && kind == Some(PairSubKind::Acp) {
        return Err(RpcError::invalid_params(
            "`--cli` conflicts with `--kind acp`; pass only one of `--cli` / `--kind <acp|cli>`",
        ));
    }
    Ok(if cli { Some(PairSubKind::Cli) } else { kind })
}

/// Reviewer CLI flags shared by `pair bind` and `pair config-set`.
struct ReviewerFlags {
    access: Option<crate::pair::types::PairReviewerAccess>,
    agent: Option<String>,
    enabled: Option<bool>,
    kind: Option<PairSubKind>,
    argv: Vec<String>,
    clear_args: bool,
    model: Option<String>,
    effort: Option<String>,
    fast: Option<bool>,
    max_rounds: Option<u32>,
}

impl ReviewerFlags {
    fn is_empty(&self) -> bool {
        self.access.is_none()
            && self.agent.is_none()
            && self.enabled.is_none()
            && self.kind.is_none()
            && self.argv.is_empty()
            && !self.clear_args
            && self.model.is_none()
            && self.effort.is_none()
            && self.fast.is_none()
            && self.max_rounds.is_none()
    }

    /// Applies the flags onto a local `PairSubSpec` (`config-set` path: spec is then serialized).
    fn apply_to_spec(&self, spec: &mut PairSubSpec) {
        if self.is_empty() {
            return;
        }
        let mut bp = crate::pair::types::PairBindParams {
            reviewer_access: self.access,
            reviewer_agent: self.agent.clone(),
            reviewer_enabled: self.enabled,
            reviewer_kind: self.kind,
            reviewer_argv: (!self.argv.is_empty() || self.clear_args).then(|| self.argv.clone()),
            reviewer_model: self.model.clone(),
            reviewer_effort: self.effort.clone(),
            reviewer_fast: self.fast,
            reviewer_max_rounds: self.max_rounds,
            ..Default::default()
        };
        if self.clear_args && self.argv.is_empty() {
            bp.reviewer_argv = Some(Vec::new());
        }
        crate::pair::apply_bind_reviewer_params(&bp, spec);
    }

    /// Pushes the flags as camelCase RPC params (`pair.bind` path: server merges them).
    fn push_rpc(&self, params: &mut Value) {
        if let Some(a) = self.access {
            params["reviewerAccess"] = json!(a);
        }
        if let Some(a) = &self.agent {
            params["reviewerAgent"] = json!(a);
        }
        if let Some(e) = self.enabled {
            params["reviewerEnabled"] = json!(e);
        }
        if let Some(k) = self.kind {
            params["reviewerKind"] = json!(k);
        }
        if self.clear_args {
            params["reviewerArgv"] = json!([]);
        } else if !self.argv.is_empty() {
            params["reviewerArgv"] = json!(self.argv);
        }
        if let Some(m) = &self.model {
            params["reviewerModel"] = json!(m);
        }
        if let Some(e) = &self.effort {
            params["reviewerEffort"] = json!(e);
        }
        if let Some(f) = self.fast {
            params["reviewerFast"] = json!(f);
        }
        if let Some(r) = self.max_rounds {
            params["reviewerMaxRounds"] = json!(r);
        }
    }
}

fn rpc_call(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError> {
    let stream = client::connect_or_start(paths)?;
    client::call(&stream, method, params).map_err(|e| client::explain_closed(paths, e))
}

pub fn execute(paths: &Paths, cli: PairCli) -> Result<Out, RpcError> {
    let caller = current_caller();
    match cli.sub {
        PairSub::Acknowledge { notice_id } => {
            if crate::pair::is_pair_child_role(std::env::var("H2_PAIR_ROLE").ok().as_deref()) {
                return Err(RpcError::invalid_params("only the main can acknowledge a Pair notice"));
            }
            let caller = caller.ok_or_else(|| RpcError::invalid_params("run inside the bound main session"))?;
            Ok(report_output(rpc_call(paths, "pair.acknowledge", json!({"caller":caller, "noticeId":notice_id}))?))
        }
        PairSub::Bypass { main, reason, on } => {
            if crate::pair::is_pair_child_role(std::env::var("H2_PAIR_ROLE").ok().as_deref()) {
                return Err(RpcError::invalid_params("only the main session can request a Pair turn bypass"));
            }
            let mut params = json!({});
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(r) = reason {
                params["reason"] = json!(r);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.bypass", params)?;
            let target = r["mainAddr"].as_str().unwrap_or("main");
            let why = r["reason"].as_str().map(|s| format!(" ({s})")).unwrap_or_default();
            Ok(Out { human: format!("bypassed Pair local-edit guard for {target} until next turn{why}"), json: r })
        }
        PairSub::Receipt => {
            use std::io::{IsTerminal, Read};
            if std::io::stdin().is_terminal() {
                return Err(RpcError::invalid_params("pipe receipt JSON on stdin"));
            }
            let env = |name| {
                std::env::var(name)
                    .ok()
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| RpcError::invalid_params("receipt requires the assigned Pair worker environment"))
            };
            let caller = caller.ok_or_else(|| RpcError::invalid_params("missing Pair worker address"))?;
            let main = env("H2_PAIR_MAIN")?;
            let key = env("H2_PAIR_RECEIPT_KEY")?;
            let mut bytes = Vec::new();
            std::io::stdin()
                .take(16385)
                .read_to_end(&mut bytes)
                .map_err(|_| RpcError::invalid_params("cannot read receipt JSON"))?;
            if bytes.len() > 16384 {
                return Err(RpcError::invalid_params("receipt exceeds 16 KiB"));
            }
            let report: crate::pair::types::PairReceiptBody =
                serde_json::from_slice(&bytes).map_err(|_| RpcError::invalid_params("invalid Pair receipt JSON"))?;
            let stream = client::connect_existing(paths)
                .ok_or_else(|| RpcError::new("unavailable", "Pair Core unavailable", ""))?;
            let r = client::call(
                &stream,
                "pair.receipt",
                json!({"main":main, "caller":caller, "key":key, "report":report}),
            )?;
            Ok(Out { human: r.to_string(), json: r })
        }
        PairSub::Config { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.config.get", params)?;
            let human = format_config(&r);
            Ok(Out { json: r, human })
        }
        PairSub::ConfigSet {
            agent,
            kind,
            cli,
            argv,
            clear_args,
            model,
            effort,
            fast,
            permissions,
            sandbox,
            auto_checkpoint,
            auto_sync_context,
            timeout,
            idle_ttl,
            auto_bind,
            guard_mode,
            reviewer,
            reviewer_enabled,
            no_reviewer,
            reviewer_kind,
            reviewer_cli,
            reviewer_argv,
            clear_reviewer_args,
            reviewer_model,
            reviewer_effort,
            reviewer_fast,
            reviewer_access,
            review_rounds,
            workspace,
            clear_workspace,
            clear_default,
            on,
        } => {
            let effective_kind = effective_sub_kind(cli, kind)?;
            let rev_flags = ReviewerFlags {
                agent: reviewer,
                enabled: if no_reviewer { Some(false) } else { reviewer_enabled },
                kind: effective_sub_kind(reviewer_cli, reviewer_kind)?,
                argv: reviewer_argv,
                clear_args: clear_reviewer_args,
                model: reviewer_model,
                effort: reviewer_effort,
                fast: reviewer_fast,
                access: reviewer_access,
                max_rounds: review_rounds,
            };
            let mut params = json!({ "clearDefault": clear_default });
            if let Some(m) = on.clone() {
                params["on"] = json!(m);
            }
            if let Some(ab) = auto_bind {
                params["autoBindNewSessions"] = json!(ab);
            }
            if let Some(gm) = guard_mode {
                params["guardMode"] = json!(gm);
            }
            if let Some(cw) = clear_workspace {
                params["clearWorkspace"] = json!(cw);
            }
            let has_sub_fields = agent.is_some()
                || effective_kind.is_some()
                || !argv.is_empty()
                || clear_args
                || model.is_some()
                || effort.is_some()
                || fast.is_some()
                || permissions.is_some()
                || sandbox.is_some()
                || auto_checkpoint.is_some()
                || auto_sync_context.is_some()
                || timeout.is_some()
                || idle_ttl.is_some()
                || !rev_flags.is_empty();
            if has_sub_fields {
                let mut cur_params = json!({});
                if let Some(m) = on {
                    cur_params["on"] = json!(m);
                }
                let cur = rpc_call(paths, "pair.config.get", cur_params)?;
                let norm_ws = workspace.as_deref().map(crate::pair::store::normalize_workspace_key);
                let base_val = if let Some(ref wk) = norm_ws {
                    cur.get("workspaces").and_then(|w| w.get(wk)).or_else(|| cur.get("defaultSub"))
                } else {
                    cur.get("defaultSub")
                };
                let mut spec: PairSubSpec = base_val
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_else(|| PairSubSpec::with_agent(agent.clone().unwrap_or_default()));
                if let Some(a) = agent
                    && spec.agent != a
                {
                    spec.agent = a;
                    if model.is_none() {
                        spec.model = None;
                    }
                    if effort.is_none() {
                        spec.effort = None;
                    }
                    if fast.is_none() {
                        spec.fast = None;
                    }
                }
                if let Some(k) = effective_kind {
                    spec.kind = k;
                }
                if clear_args {
                    spec.argv.clear();
                }
                if !argv.is_empty() {
                    spec.argv = argv;
                }
                if let Some(m) = model {
                    spec.model = (!m.trim().is_empty()).then_some(m);
                }
                if let Some(e) = effort {
                    spec.effort = (!e.trim().is_empty()).then_some(e);
                }
                if let Some(f) = fast {
                    spec.fast = Some(f);
                }
                if let Some(p) = permissions {
                    spec.permissions = p;
                }
                if let Some(sb) = sandbox {
                    spec.sandbox = sb;
                }
                if let Some(cp) = auto_checkpoint {
                    spec.auto_checkpoint = cp;
                }
                if let Some(sc) = auto_sync_context {
                    spec.auto_sync_context = sc;
                }
                if let Some(t) = timeout {
                    spec.dispatch_timeout_sec = t;
                }
                if let Some(ttl) = idle_ttl {
                    spec.idle_ttl_sec = ttl;
                }
                rev_flags.apply_to_spec(&mut spec);
                let spec_val = serde_json::to_value(spec).map_err(|e| RpcError::internal(e.to_string()))?;
                if let Some(ws) = workspace {
                    params["workspace"] = json!(ws);
                    params["workspaceSub"] = spec_val;
                } else {
                    params["defaultSub"] = spec_val;
                }
            }
            let restricted =
                ["defaultSub", "workspaceSub"].iter().any(|&key| params[key]["reviewer"]["access"] == "restricted");
            let r = rpc_call(paths, if restricted { "pair.config.set.restricted" } else { "pair.config.set" }, params)?;
            let human = format_config(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Bind {
            main,
            agent,
            kind,
            cli,
            argv,
            clear_args,
            model,
            effort,
            fast,
            permissions,
            sandbox,
            auto_checkpoint,
            auto_sync_context,
            timeout,
            idle_ttl,
            system_prompt,
            reviewer,
            reviewer_enabled,
            no_reviewer,
            reviewer_kind,
            reviewer_cli,
            reviewer_argv,
            clear_reviewer_args,
            reviewer_model,
            reviewer_effort,
            reviewer_fast,
            reviewer_access,
            review_rounds,
            cwd,
            lazy,
            spawn_reviewer,
            on,
        } => {
            let effective_kind = effective_sub_kind(cli, kind)?;
            let rev_flags = ReviewerFlags {
                agent: reviewer,
                enabled: if no_reviewer { Some(false) } else { reviewer_enabled },
                kind: effective_sub_kind(reviewer_cli, reviewer_kind)?,
                argv: reviewer_argv,
                clear_args: clear_reviewer_args,
                model: reviewer_model,
                effort: reviewer_effort,
                fast: reviewer_fast,
                access: reviewer_access,
                max_rounds: review_rounds,
            };
            let mut params = json!({ "lazy": lazy });
            if spawn_reviewer {
                params["spawnReviewer"] = json!(true);
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(a) = agent {
                params["agent"] = json!(a);
            }
            if let Some(k) = effective_kind {
                params["kind"] = json!(k);
            }
            if clear_args {
                params["argv"] = json!([]);
            } else if !argv.is_empty() {
                params["argv"] = json!(argv);
            }
            if let Some(m) = model {
                params["model"] = json!(m);
            }
            if let Some(e) = effort {
                params["effort"] = json!(e);
            }
            if let Some(f) = fast {
                params["fast"] = json!(f);
            }
            if let Some(p) = permissions {
                params["permissions"] = json!(p);
            }
            if let Some(sb) = sandbox {
                params["sandbox"] = json!(sb);
            }
            if let Some(cp) = auto_checkpoint {
                params["autoCheckpoint"] = json!(cp);
            }
            if let Some(sc) = auto_sync_context {
                params["autoSyncContext"] = json!(sc);
            }
            if let Some(t) = timeout {
                params["dispatchTimeoutSec"] = json!(t);
            }
            if let Some(ttl) = idle_ttl {
                params["idleTtlSec"] = json!(ttl);
            }
            if let Some(sp) = system_prompt {
                params["systemPrompt"] = json!(sp);
            }
            rev_flags.push_rpc(&mut params);
            if let Some(d) = cwd {
                params["cwd"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let method = if params["reviewerAccess"] == "restricted" { "pair.bind.restricted" } else { "pair.bind" };
            let r = rpc_call(paths, method, params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let sub_agent = spec_display(&r["spec"]);
            let kind_upper = match r["spec"]["kind"].as_str() {
                Some("cli") => "CLI",
                _ => "ACP",
            };
            let model_str = r["spec"]["model"].as_str().map(|m| format!(" ({m})")).unwrap_or_default();
            let sub_tag = match r["subAddr"].as_str() {
                Some(sub) => format!(" [{sub}]"),
                None => " (lazy)".into(),
            };
            let mut human = format!("Bound {main_a} -> {kind_upper} sub-agent {sub_agent}{model_str}{sub_tag}");
            if let Some(rev) = r["spec"].get("reviewer").filter(|v| v.is_object()) {
                let rev_kind = rev["kind"].as_str().unwrap_or("acp");
                human.push_str(&format!(
                    " + reviewer {} [{rev_kind}, {} access, max {} rounds]",
                    spec_display(rev),
                    rev["access"].as_str().unwrap_or("prompt"),
                    rev["maxRounds"]
                ));
            }
            if let Some(hint) = super::pair_fmt::first_turn_hint(&r) {
                human.push('\n');
                human.push_str(hint);
            }
            Ok(Out { json: r, human })
        }
        PairSub::Unbind { main, keep_sub, force, on } => {
            let mut params = json!({ "killSub": !keep_sub });
            if force {
                params["force"] = json!(true);
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, if keep_sub { "pair.unbind.keep" } else { "pair.unbind" }, params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let human = if r["unbound"].as_bool() == Some(true) {
                match r["killedSub"].as_str() {
                    Some(sub) => format!("Unbound {main_a} and stopped sub-agent {sub}"),
                    None => match r["keptSub"].as_str() {
                        Some(sub) => format!(
                            "Unbound {main_a}. Kept {sub} in {} until it exits.",
                            r["retainedWorktree"].as_str().unwrap_or("?")
                        ),
                        None => format!("Unbound {main_a}"),
                    },
                }
            } else {
                format!("{main_a} had no paired sub-agent")
            };
            Ok(Out { json: r, human })
        }
        PairSub::Plan { main, on, .. } | PairSub::Status { main, on, compact: true } => {
            let r = rpc_call(paths, "pair.get", json!({"main":main,"caller":caller,"on":on}))?;
            Ok(report_output(report::status(&r)))
        }
        PairSub::Stats { main, on, task_id } => {
            let r = rpc_call(paths, "pair.get", json!({"main":main,"caller":caller,"on":on}))?;
            Ok(report_output(crate::pair::insights::stats(&r, task_id.as_deref()).map_err(RpcError::invalid_params)?))
        }
        PairSub::Result { main, on, dispatch_id, section } => {
            let r = rpc_call(paths, "pair.get", json!({"main":main,"caller":caller,"on":on}))?;
            Ok(report_output(report::result(&r, &dispatch_id, section).map_err(RpcError::invalid_params)?))
        }
        PairSub::Status { main, on, compact: false } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.get", params)?;
            let human = format_status(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Ls { on } => {
            let mut params = json!({});
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.list", params)?;
            let human = format_list(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Worktrees { on } => pair_worktrees::run_worktrees(paths, on),
        PairSub::Gc { apply, checkout, retry, include_clean_orphans, discard_digest, on } => {
            pair_worktrees::run_gc(paths, apply, checkout, retry, include_clean_orphans, discard_digest, on)
        }
        PairSub::Recovery { action } => pair_worktrees::run_recovery(paths, action),
        PairSub::Refs { repo, on } => pair_worktrees::run_refs(paths, repo, on),
        PairSub::Explore { main, on, task, mode } => {
            let r = rpc_call(
                paths,
                "pair.explore",
                json!({"main":main,"caller":caller,"on":on,"task":task,"mode":mode.unwrap_or_default().as_str()}),
            )?;
            Ok(report_output(r))
        }
        PairSub::Dispatch {
            compact,
            task,
            stdin,
            main,
            title,
            files,
            acceptance,
            constraints,
            check,
            verify,
            sync_context,
            strict_files,
            no_wait,
            wake_main,
            new_task,
            from_dirty,
            review,
            timeout,
            on,
        } => {
            let resolved_task = if stdin || task.as_deref() == Some("-") {
                use std::io::Read as _;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::invalid_params(format!("failed reading dispatch task from stdin: {e}")))?;
                buf
            } else if let Some(t) = task {
                t
            } else if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                use std::io::Read as _;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| RpcError::invalid_params(format!("failed reading dispatch task from stdin: {e}")))?;
                buf
            } else {
                return Err(RpcError::invalid_params(
                    "give `<TASK>` or pass `--stdin` (`<<'EOF' ... EOF`) to provide a task specification",
                ));
            };
            if resolved_task.trim().is_empty() {
                return Err(RpcError::invalid_params("dispatch task cannot be empty"));
            }
            let mut params = json!({
                "task": resolved_task,
                "wait": !no_wait,
            });
            if wake_main {
                params["wakeMain"] = json!(true);
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(t) = title {
                params["title"] = json!(t);
            }
            if !files.is_empty() {
                params["filesHint"] = json!(files);
            }
            if let Some(a) = acceptance {
                params["acceptance"] = json!(a);
            }
            if let Some(c) = constraints {
                params["constraints"] = json!(c);
            }
            if let Some(c) = check {
                params["checkCmd"] = json!(c);
            }
            if let Some(v) = verify {
                params["verifyCmd"] = json!(v);
            }
            if let Some(sc) = sync_context {
                params["syncContext"] = json!(sc);
            }
            if strict_files {
                params["strictFiles"] = json!(true);
            }
            if new_task {
                params["newTask"] = json!(true);
            }
            if from_dirty {
                params["fromDirty"] = json!(true);
            }
            if let Some(rm) = review {
                params["reviewMode"] = json!(rm);
            }
            if let Some(t) = timeout {
                params["timeout"] = json!(t);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            // Progress ticker: while the dispatch RPC is in flight, a lightweight thread pings
            // `pair.get` every 30s and prints wait status to stderr (stdout carries only the result).
            let done = Arc::new((Mutex::new(false), Condvar::new()));
            let ticker = (!no_wait).then(|| {
                let done = Arc::clone(&done);
                let paths2 = Paths {
                    socket: paths.socket.clone(),
                    holder_socket: paths.holder_socket.clone(),
                    state: paths.state.clone(),
                    config: paths.config.clone(),
                };
                let mut get_params = json!({});
                for k in ["main", "caller", "on"] {
                    if let Some(v) = params.get(k) {
                        get_params[k] = v.clone();
                    }
                }
                std::thread::spawn(move || {
                    let started = std::time::Instant::now();
                    let (lock, cvar) = &*done;
                    let mut finished = lock.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        let (guard, _timed_out) = cvar
                            .wait_timeout_while(finished, Duration::from_secs(30), |f| !*f)
                            .unwrap_or_else(|p| p.into_inner());
                        finished = guard;
                        if *finished {
                            break;
                        }
                        if let Ok(get_r) = rpc_call(&paths2, "pair.get", get_params.clone())
                            && get_r["bound"].as_bool() == Some(true)
                            && get_r["binding"]["activeDispatchId"].is_string()
                        {
                            eprintln!(
                                "{}",
                                format_dispatch_progress_line(&get_r["binding"], started.elapsed().as_secs())
                            );
                        }
                    }
                })
            });
            let result = rpc_call(paths, "pair.dispatch", params);
            {
                let (lock, cvar) = &*done;
                *lock.lock().unwrap_or_else(|p| p.into_inner()) = true;
                cvar.notify_all();
            }
            if let Some(t) = ticker {
                let _ = t.join();
            }
            let r = result?;
            if compact {
                return Ok(report_output(report::summary(&r)));
            }
            let human = format_dispatch(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Steer { dispatch_id, text, main, no_interrupt, rev_kind, target_version, rev_task_id, on } => {
            let mut params = json!({ "text": text, "interrupt": !no_interrupt });
            if rev_kind.is_some() || target_version.is_some() || rev_task_id.is_some() {
                // Structured task-record revision: omitted entirely for legacy plain steers.
                let mut rev = json!({});
                if let Some(k) = rev_kind {
                    rev["kind"] = json!(k);
                }
                if let Some(v) = target_version {
                    rev["targetVersion"] = json!(v);
                }
                if let Some(tid) = rev_task_id {
                    rev["taskId"] = json!(tid);
                }
                params["revision"] = rev;
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let method = if let Some(id) = dispatch_id {
                params["dispatchId"] = json!(id);
                "pair.steer.active"
            } else {
                "pair.steer"
            };
            let r = rpc_call(paths, method, params)?;
            let sub = r["subAddr"].as_str().unwrap_or("?");
            let human = match r["taskVersion"].as_u64() {
                Some(v) => {
                    format!("Steered paired sub-agent {sub} ({}, task v{v})", r["status"].as_str().unwrap_or("working"))
                }
                None => format!("Steered paired sub-agent {sub} ({})", r["status"].as_str().unwrap_or("working")),
            };
            Ok(Out { json: r, human })
        }
        PairSub::Inspect { main, on, dispatch_id, candidate, evidence_digest } => Ok(report_output(rpc_call(
            paths,
            "pair.inspect",
            json!({"main":main,"caller":caller,"on":on,"dispatchId":dispatch_id,"candidate":candidate,"evidenceDigest":evidence_digest}),
        )?)),
        PairSub::Diff { attempt, main, dispatch_id, live, path, on, external_repo } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if live {
                params["live"] = json!(true);
            }
            if let Some(p) = path {
                params["path"] = json!(p);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            if let Some(repo) = &external_repo {
                params["externalRepo"] = json!(repo);
            }
            if attempt {
                params["attempt"] = json!(true);
            }
            let r = rpc_call(paths, "pair.diff", params)?;
            if attempt && r["attempt"] != true {
                return Err(RpcError::invalid_params("target daemon lacks attempt diffs"));
            }
            if let Some(repo) = external_repo
                && r["postRef"] != format!("external:{repo}")
            {
                return Err(RpcError::invalid_params("target daemon does not support external diffs"));
            }
            let patch = r["patch"].as_str().unwrap_or("");
            if live && r["live"] != true {
                return Err(RpcError::new(
                    "unavailable",
                    "The daemon did not return a live diff",
                    "upgrade the target daemon",
                ));
            }
            let mut human = if patch.is_empty() {
                format!("No diff changes for dispatch {}", r["dispatchId"].as_str().unwrap_or("?"))
            } else {
                patch.to_string()
            };
            if live {
                human = format!("LIVE (unverified)  {}\n{human}", r["worktree"].as_str().unwrap_or(""));
                if r["truncated"] == true {
                    human.push_str("\n[patch truncated — use --path to narrow the diff]");
                }
            }
            Ok(Out { json: r, human })
        }
        PairSub::Takeover { main, dispatch_id, on } => {
            let r = rpc_call(
                paths,
                "pair.takeover",
                json!({"main":main,"caller":caller,"dispatchId":dispatch_id,"on":on}),
            )?;
            let human = format!(
                "Main owns task {}. Edit in {}. When ready, run h2 pair finish --task-id {} --id {}",
                r["taskId"].as_str().unwrap_or("?"),
                r["execCwd"].as_str().unwrap_or("?"),
                r["taskId"].as_str().unwrap_or("?"),
                r["dispatchId"].as_str().unwrap_or("?")
            );
            Ok(Out { json: r, human })
        }
        PairSub::Finish { dispatch_id, main, task_id, on } => {
            let r = rpc_call(
                paths,
                "pair.finish",
                json!({"dispatchId":dispatch_id,"main":main,"caller":caller,"taskId":task_id,"on":on}),
            )?;
            Ok(integration_output(r))
        }
        PairSub::Merge { main, dispatch_id, candidate, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(c) = candidate {
                params["candidate"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.merge", params)?;
            Ok(integration_output(r))
        }
        PairSub::Merged { main, dispatch_id, commit, on } => {
            let mut params = json!({ "commit": commit });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.merged", params)?;
            let exact_tag = if r["exact"].as_bool() == Some(true) { "exact" } else { "manual/mixed" };
            let human = format!(
                "Recorded manual merge for dispatch {} on {} ({}; landed {})",
                r["dispatchId"].as_str().unwrap_or("?"),
                r["targetBranch"].as_str().unwrap_or("?"),
                exact_tag,
                r["landedCommit"].as_str().unwrap_or("?"),
            );
            let human = external_reminder(&r, human);
            Ok(Out { json: r, human })
        }
        PairSub::Reject { main, dispatch_id, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.reject", params)?;
            let human = format!(
                "Returned dispatch {} to the worker for edits (worktree kept; re-dispatch to rework)",
                r["dispatchId"].as_str().unwrap_or("?"),
            );
            Ok(Out { json: r, human })
        }
        PairSub::Rebase { main, dispatch_id, delegate, on } => {
            let mut params = json!({ "delegateConflicts": delegate });
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.rebase", params)?;
            let human = format_rebase(&r);
            Ok(Out { json: r, human })
        }
        PairSub::Rollback { main, dispatch_id, force, dry_run, expected_tree, on } => {
            let mut params = json!({ "force": force, "dryRun": dry_run });
            if let Some(tree) = expected_tree {
                params["expectedTree"] = json!(tree);
            }
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(d) = dispatch_id {
                params["dispatchId"] = json!(d);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            // Previews go through the dedicated RPC method so a legacy remote core can never
            // misread `--dry-run` as a real rollback.
            let r = rpc_call(
                paths,
                if dry_run {
                    "pair.rollback.preview"
                } else if params["expectedTree"].is_string() {
                    "pair.rollback.confirmed"
                } else {
                    "pair.rollback"
                },
                params,
            )?;
            let human = if r["status"].as_str() == Some("dry_run") {
                let affected: Vec<&str> = r["affectedFiles"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let conflicts: Vec<&str> =
                    r["conflicts"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                let warnings: Vec<&str> =
                    r["warnings"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                let mut out = format!(
                    "Dry-run rollback ({}) for dispatch {} — would touch {} file(s)",
                    r["mode"].as_str().unwrap_or("?"),
                    r["dispatchId"].as_str().unwrap_or("?"),
                    affected.len(),
                );
                if !affected.is_empty() {
                    out.push_str(&format!(": {}", affected.join(", ")));
                }
                if let Some(tree) = r["expectedTree"].as_str() {
                    out.push_str(&format!(
                        "\nConfirm discard with --id {} --expected-tree {tree}",
                        r["dispatchId"].as_str().unwrap_or("?")
                    ));
                }
                for c in conflicts {
                    out.push_str(&format!("\n  CONFLICT: {c}"));
                }
                for w in warnings {
                    out.push_str(&format!("\n  warning: {w}"));
                }
                out
            } else {
                let mode_tag = match r["mode"].as_str() {
                    Some("v2-revert") => "git revert",
                    Some("v2-discard") => "discard isolated edits",
                    Some("v2-worktree-revert") => "undo unstaged changes",
                    Some("already_rolled_back") => "already rolled back",
                    _ if r["surgical"].as_bool() == Some(true) => "sub-authored patch reverse",
                    _ => "full snapshot",
                };
                let mut out = format!(
                    "Rolled back {} ({mode_tag}) for dispatch {} ({})",
                    r["mainAddr"].as_str().unwrap_or("?"),
                    r["dispatchId"].as_str().unwrap_or("?"),
                    r["restoredRef"].as_str().unwrap_or("?"),
                );
                for w in r["warnings"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                    .unwrap_or_default()
                {
                    out.push_str(&format!("\n  warning: {w}"));
                }
                out
            };
            Ok(Out { json: r, human })
        }
        PairSub::Clear { main, on, timeout } => pair_context::clear(paths, caller, main, on, timeout),
        PairSub::Compact { focus, main, on, timeout } => pair_context::compact(paths, caller, focus, main, on, timeout),
        PairSub::Reset { main, on } => {
            let mut params = json!({});
            if let Some(m) = main {
                params["main"] = json!(m);
            }
            if let Some(c) = caller {
                params["caller"] = json!(c);
            }
            if let Some(m) = on {
                params["on"] = json!(m);
            }
            let r = rpc_call(paths, "pair.reset", params)?;
            let main_a = r["mainAddr"].as_str().unwrap_or("?");
            let human = match r["killedSub"].as_str() {
                Some(sub) => format!("Reset paired sub-agent for {main_a} (stopped {sub}; next dispatch spawns fresh)"),
                None => format!("Reset paired sub-agent state for {main_a}"),
            };
            Ok(Out { json: r, human })
        }
        PairSub::Patch { action } => execute_patch_sub(action),
    }
}

fn resolve_patch_dispatch_id(id: Option<String>) -> Result<String, RpcError> {
    id.or_else(|| std::env::var("H2_PAIR_DISPATCH_ID").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("missing `--id <dispatch_id>` (or `$H2_PAIR_DISPATCH_ID`)"))
}

fn execute_patch_sub(action: PairPatchSub) -> Result<Out, RpcError> {
    match action {
        PairPatchSub::Record { id, repos } => {
            let did = resolve_patch_dispatch_id(id)?;
            let r = crate::pair::patch_file::cli_patch_record(&did, &repos).map_err(RpcError::invalid_params)?;
            let rec_n = r["recorded"].as_array().map_or(0, Vec::len);
            let skip_n = r["skippedExisting"].as_array().map_or(0, Vec::len);
            let human = format!("Recorded {rec_n} repo baseline(s) ({skip_n} already recorded) for {did}");
            Ok(Out { json: r, human })
        }
        PairPatchSub::Export { id, repos, files, append, stdin, from_file, keep_ledger, source } => {
            let did = resolve_patch_dispatch_id(id)?;
            if source.is_some() && !stdin && from_file.is_none() {
                return Err(RpcError::invalid_params("--source requires --stdin or --from-file"));
            }
            let r = if stdin {
                crate::pair::patch_file::cli_patch_export_stdin(&did, append, source.as_deref())
                    .map_err(RpcError::invalid_params)?
            } else if let Some(path) = from_file.as_deref() {
                crate::pair::patch_file::cli_patch_export_from_file(&did, path, append, source.as_deref())
                    .map_err(RpcError::invalid_params)?
            } else {
                crate::pair::patch_file::cli_patch_export(&did, &repos, &files, append, keep_ledger)
                    .map_err(RpcError::invalid_params)?
            };
            let trunc_note = if r["truncated"].as_bool() == Some(true) { " (TRUNCATED at 2 MiB)" } else { "" };
            let human = match r["patchFile"].as_str() {
                Some(pf) => format!(
                    "Exported {} byte(s) across {} file(s) -> {pf}{trunc_note}",
                    r["bytes"].as_u64().unwrap_or(0),
                    r["files"].as_array().map_or(0, Vec::len),
                ),
                None => match r["warning"].as_str() {
                    Some(w) => format!("No diff changes exported for {did} ({w})"),
                    None => format!("No diff changes exported for {did}"),
                },
            };
            Ok(Out { json: r, human })
        }
    }
}

fn format_compact_ctx(used: u64, size: u64) -> String {
    fn compact(n: u64) -> String {
        if n >= 1_000_000 && n.is_multiple_of(100_000) {
            if n.is_multiple_of(1_000_000) {
                format!("{}m", n / 1_000_000)
            } else {
                format!("{:.1}m", n as f64 / 1_000_000.0)
            }
        } else if n >= 1_000 {
            if n.is_multiple_of(1_000) { format!("{}k", n / 1_000) } else { format!("{:.1}k", n as f64 / 1_000.0) }
        } else {
            n.to_string()
        }
    }
    if size > 0 { format!(", ctx={}/{}", compact(used), compact(size)) } else { format!(", ctx={used}") }
}

fn format_dispatch_progress_line(binding: &Value, elapsed_secs: u64) -> String {
    let is_rev = binding["status"].as_str() == Some("reviewing");
    let (verb, addr, state, ctx_used, ctx_size, activity) = if is_rev {
        let used = binding["reviewerContextUsed"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["reviewerTotalUsage"]["contextUsed"].as_u64().unwrap_or(0));
        let size = binding["reviewerContextSize"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["reviewerTotalUsage"]["contextSize"].as_u64().unwrap_or(0));
        (
            "reviewing on",
            binding["reviewerAddr"].as_str().unwrap_or("?"),
            binding["reviewerState"].as_str().unwrap_or("working"),
            used,
            size,
            binding["reviewerActivity"].as_str().map(str::trim).filter(|s| !s.is_empty()),
        )
    } else {
        let used = binding["subContextUsed"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["totalUsage"]["contextUsed"].as_u64().unwrap_or(0));
        let size = binding["subContextSize"]
            .as_u64()
            .filter(|&v| v > 0)
            .unwrap_or_else(|| binding["totalUsage"]["contextSize"].as_u64().unwrap_or(0));
        (
            "waiting on",
            binding["subAddr"].as_str().unwrap_or("?"),
            binding["subState"].as_str().unwrap_or("working"),
            used,
            size,
            binding["subActivity"].as_str().map(str::trim).filter(|s| !s.is_empty()),
        )
    };
    let ctx_part = if ctx_used > 0 { format_compact_ctx(ctx_used, ctx_size) } else { String::new() };
    match activity {
        Some(act) => format!("[h2 pair] {verb} {addr} ({elapsed_secs}s, state={state}{ctx_part})... — {act}"),
        None => format!("[h2 pair] {verb} {addr} ({elapsed_secs}s, state={state}{ctx_part})..."),
    }
}

#[cfg(test)]
#[path = "pair_tests.rs"]
mod tests;
