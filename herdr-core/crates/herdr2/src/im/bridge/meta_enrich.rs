//! First-party `agent_type`/`model`/`effort` enrichment of public agent and
//! terminal JSON, so `agent.list`, `terminal.list`, and the `events.subscribe`
//! snapshot all carry the same resolved session metadata the IM bridge speaks.
//! Also hosts `ConversationBridge::resolve_target_meta` plus the RPC-backed
//! metadata recording/warming helpers for the in-process backend.

use super::session_meta::{
    ResolvedSessionMeta, is_cli_agent_terminal, json_str_vec, merge_cached_session_meta, merge_rpc_session_meta,
    resolve_acp_session_meta, resolve_mirror_acp_session_meta, resolve_mirror_pty_session_meta,
    resolve_pty_session_meta,
};
use crate::agents::Agent;
use crate::runtime::{Core, State};
use crate::terminals::Terminal;
use serde_json::Value;
use std::collections::BTreeMap;

/// Inserts resolved `agent_type`/`model`/`effort` into a record's public JSON.
/// Resolved values only ever fill missing (or null) keys: an explicitly set
/// record wins.
fn insert_session_meta_fields(val: &mut Value, meta: &ResolvedSessionMeta) {
    let Some(obj) = val.as_object_mut() else { return };
    let missing = |obj: &serde_json::Map<String, Value>, key: &str| obj.get(key).is_none_or(Value::is_null);
    if let Some(t) = meta.agent_type.as_deref()
        && missing(obj, "agent_type")
    {
        obj.insert("agent_type".into(), Value::String(t.to_string()));
    }
    if let Some(m) = meta.model.as_deref()
        && missing(obj, "model")
    {
        obj.insert("model".into(), Value::String(m.to_string()));
    }
    if let Some(e) = meta.effort.as_deref()
        && missing(obj, "effort")
    {
        obj.insert("effort".into(), Value::String(e.to_string()));
    }
}

/// Enriches one local agent's public JSON with `agent_type`/`model`/`effort`,
/// resolved from session state, CLI argv, env, and provider configs.
pub(crate) fn enrich_agent_public_json(
    core: &Core,
    st: &State,
    a: &Agent,
    custom_agents: &BTreeMap<String, Vec<String>>,
    val: &mut Value,
) {
    let meta = resolve_acp_session_meta(core, st, a, custom_agents);
    insert_session_meta_fields(val, &meta);
}

/// Enriches one local terminal's public JSON with `agent_type`/`model`/`effort`.
/// Plain interactive shells are skipped without touching the disk, keeping
/// `terminal.list` sub-millisecond even on crowded workspaces.
pub(crate) fn enrich_terminal_public_json(
    core: &Core,
    st: &State,
    t: &Terminal,
    custom_agents: &BTreeMap<String, Vec<String>>,
    val: &mut Value,
) {
    if !t.is_live() || !is_cli_agent_terminal(t) {
        return;
    }
    let meta = resolve_pty_session_meta(core, st, t, custom_agents);
    insert_session_meta_fields(val, &meta);
}

impl super::ConversationBridge {
    /// Resolves `(agent_type, model, effort)` for any local or mirrored remote target (`a*` / `t*`)
    /// strictly from live session state, transcripts, provider configs, and cached RPC `session_meta`.
    pub(super) fn resolve_target_meta(&self, addr: &str) -> ResolvedSessionMeta {
        if self.inproc_core().is_none() {
            return super::mux_backend::futures_block_on(self.resolve_target_meta_mux(addr));
        }
        let core = self.inproc_core().unwrap();
        let cached = self.state.lock().unwrap_or_else(|p| p.into_inner()).meta_cache.get(addr).cloned();
        match super::parse_target_kind(addr) {
            Some((None, crate::runtime::TargetKey::Agent(aid))) => {
                let custom_agents = core.settings().agents;
                let st = core.lock();
                let mut meta = st
                    .reg
                    .agents
                    .get(&aid)
                    .map(|a| resolve_acp_session_meta(core, &st, a, &custom_agents))
                    .unwrap_or_default();
                merge_cached_session_meta(&mut meta, cached.as_ref());
                meta
            }
            Some((None, crate::runtime::TargetKey::Terminal(tid))) => {
                let custom_agents = core.settings().agents;
                let st = core.lock();
                let mut meta = st
                    .pty_reg
                    .terminals
                    .get(&tid)
                    .map(|t| resolve_pty_session_meta(core, &st, t, &custom_agents))
                    .unwrap_or_default();
                merge_cached_session_meta(&mut meta, cached.as_ref());
                meta
            }
            Some((Some(_), crate::runtime::TargetKey::Agent(_))) => {
                let mut meta =
                    self.lookup_mirror_agent(addr).map(|rec| resolve_mirror_acp_session_meta(&rec)).unwrap_or_default();
                merge_cached_session_meta(&mut meta, cached.as_ref());
                meta
            }
            Some((Some(_), crate::runtime::TargetKey::Terminal(_))) => {
                let mut meta = self
                    .lookup_mirror_terminal(addr)
                    .map(|rec| {
                        let raw_argv = json_str_vec(rec.get("argv")).unwrap_or_default();
                        resolve_mirror_pty_session_meta(&rec, &raw_argv)
                    })
                    .unwrap_or_default();
                merge_cached_session_meta(&mut meta, cached.as_ref());
                meta
            }
            None => cached.unwrap_or_default(),
        }
    }

    pub(super) fn record_rpc_session_meta(&self, addr: &str, rpc_val: &Value) {
        let mut meta = self.resolve_target_meta(addr);
        merge_rpc_session_meta(&mut meta, rpc_val);
        if meta.agent_type.is_some() || meta.model.is_some() || meta.effort.is_some() {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).meta_cache.insert(addr.to_string(), meta);
        }
    }

    /// Best-effort async refresh for mirrored remote sessions (`machine/a*` or `machine/t*`) whose
    /// `model` or `effort` is not yet known in local mirror state. Uses `from_turn: u64::MAX` so
    /// the remote `agent.read` executes `extract_transcript` and returns `session_meta` with zero
    /// entry/text payload overhead.
    pub(super) async fn warm_remote_target_meta(&self, addr: &str) {
        if !addr.contains('/') {
            return;
        }
        let cur = self.resolve_target_meta(addr);
        if cur.agent_type.is_some() && cur.model.is_some() && cur.effort.is_some() {
            return;
        }
        if let Ok(v) = self.call_rpc("agent.read", serde_json::json!({ "agent": addr, "from_turn": u64::MAX })).await {
            self.record_rpc_session_meta(addr, &v);
        }
    }

    /// Concurrently warms missing `(model, effort)` metadata for all live mirrored remote sessions
    /// before rendering `/agents`, bounded by a short timeout so unreachable hosts never stall IM.
    pub(super) async fn warm_all_remote_sessions_meta(self: &std::sync::Arc<Self>) {
        let pending: Vec<String> = self
            .collect_sessions()
            .into_iter()
            .filter(|s| s.is_live && s.address.contains('/') && (s.model.is_none() || s.effort.is_none()))
            .map(|s| s.address)
            .collect();
        if pending.is_empty() {
            return;
        }
        let tasks: Vec<_> = pending
            .into_iter()
            .map(|addr| {
                let this = std::sync::Arc::clone(self);
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(2500),
                        this.warm_remote_target_meta(&addr),
                    )
                    .await;
                })
            })
            .collect();
        for t in tasks {
            let _ = t.await;
        }
    }
}
