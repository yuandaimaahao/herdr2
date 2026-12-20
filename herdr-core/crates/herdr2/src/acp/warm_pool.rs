//! Warm standby process pool for slow-booting ACP adapters (`agy`, `cursor-agent`, or any
//! adapter whose observed cold handshake exceeds `SLOW_ADAPTER_THRESHOLD`).
//!
//! Pre-warms at most 1 idle standby session per `(argv, cwd, inject_mcp, dangerously_skip_permissions)`
//! key (bounded globally by `MAX_WARM_SESSIONS` with LRU eviction and idle TTL). Standby sessions
//! use `H2_AGENT_ID_FILE` so `herdr2 mcp` and `h2` CLI pick up the real claimed agent address (`aX`)
//! without burning agent IDs if a standby is never claimed.

use crate::acp::proto::{ParsedUpdate, parse_session_update};
use crate::acp::transport::Inbound;
use crate::acp::{SpawnSpec, StartedSession, adapter_quirk_key, apply_session_overrides, presets, spawn_session};
use crate::rpc::RpcError;
use crate::runtime::Core;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_WARM_SESSIONS_TIGHT: usize = 1;
const MAX_WARM_SESSIONS_ABUNDANT: usize = 3;
const WARM_IDLE_TTL_TIGHT: Duration = Duration::from_secs(3 * 60);
const WARM_IDLE_TTL_ABUNDANT: Duration = Duration::from_secs(30 * 60);
const SLOW_ADAPTER_THRESHOLD: Duration = Duration::from_secs(3);

fn effective_warm_limits(min_available_mb: Option<u64>) -> (usize, Duration) {
    if crate::platform::is_memory_abundant(min_available_mb) {
        (MAX_WARM_SESSIONS_ABUNDANT, WARM_IDLE_TTL_ABUNDANT)
    } else {
        (MAX_WARM_SESSIONS_TIGHT, WARM_IDLE_TTL_TIGHT)
    }
}

/// Key uniquely identifying an interchangeable pre-warmed ACP session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WarmKey {
    pub argv: Vec<String>,
    pub cwd: String,
    pub inject_mcp: bool,
    pub mcp_profile: Option<String>,
    pub dangerously_skip_permissions: bool,
}

impl WarmKey {
    pub fn from_spec(spec: &SpawnSpec, has_custom_env: bool) -> Option<Self> {
        if has_custom_env
            || spec.resume_session_id.is_some()
            || spec.system_prompt.as_deref().is_some_and(|s| !s.trim().is_empty())
            || spec.mcp_profile.as_deref() == Some("drove-worker")
            || spec.argv.is_empty()
            || spec.cwd.is_empty()
        {
            return None;
        }
        Some(Self {
            argv: spec.argv.clone(),
            cwd: spec.cwd.clone(),
            inject_mcp: spec.inject_mcp,
            mcp_profile: spec.mcp_profile.clone(),
            dangerously_skip_permissions: spec.dangerously_skip_permissions,
        })
    }
}

struct WarmEntry {
    key: WarmKey,
    started: StartedSession,
    scope: String,
    id_file: PathBuf,
    created_at: Instant,
}

impl WarmEntry {
    fn terminate(self) {
        self.started.transport.kill();
        let _ = std::fs::remove_file(&self.id_file);
    }

    /// Drains any non-fatal queued notifications (config/commands) and returns `false` if the
    /// standby child has already closed stdio.
    fn check_alive(&mut self) -> bool {
        while let Ok(msg) = self.started.inbound_rx.try_recv() {
            match msg {
                Inbound::Closed => return false,
                Inbound::Update(params) => {
                    if let Some((_, parsed)) = parse_session_update(&params) {
                        match parsed {
                            ParsedUpdate::AvailableCommands(fresh) => self.started.available_commands = fresh,
                            ParsedUpdate::ConfigOptions(fresh) => self.started.config_options = fresh,
                            ParsedUpdate::Usage(u) => {
                                self.started.context_usage =
                                    Some(crate::acp::proto::AcpContextUsage::merge(self.started.context_usage, u));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        true
    }
}

#[derive(Default)]
struct PoolState {
    entries: VecDeque<WarmEntry>,
    in_flight: HashSet<WarmKey>,
    observed_slow: HashSet<String>,
    shutdown: bool,
}

/// Manages warm standby ACP sessions for a `Core`.
pub struct WarmPool {
    enabled: bool,
    state_dir: PathBuf,
    inner: Mutex<PoolState>,
}

fn env_disables_warm_pool() -> bool {
    std::env::var("HERDR2_WARM_POOL")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
}

/// Returns `true` for adapters known to have multi-second cold `session/new` handshakes.
pub fn is_known_slow_adapter(preset: Option<&str>, argv: &[String]) -> bool {
    presets::is_agy_agent(preset, argv) || presets::is_cursor_agent(preset, argv)
}

impl WarmPool {
    pub fn new(state_dir: PathBuf) -> Self {
        let enabled = !cfg!(test) && !env_disables_warm_pool();
        if enabled {
            let _ = std::fs::remove_dir_all(state_dir.join("warm"));
        }
        Self { enabled, state_dir, inner: Mutex::new(PoolState::default()) }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(state_dir: PathBuf) -> Self {
        Self { enabled: true, state_dir, inner: Mutex::new(PoolState::default()) }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Records an observed cold-spawn duration so dynamically slow adapters opt into warming.
    pub fn record_cold_spawn(&self, argv: &[String], elapsed: Duration) {
        if !self.enabled || elapsed < SLOW_ADAPTER_THRESHOLD {
            return;
        }
        if let Some(key) = adapter_quirk_key(argv) {
            self.inner.lock().unwrap_or_else(|p| p.into_inner()).observed_slow.insert(key);
        }
    }

    pub fn should_warm(&self, preset: Option<&str>, argv: &[String]) -> bool {
        if !self.enabled {
            return false;
        }
        if is_known_slow_adapter(preset, argv) {
            return true;
        }
        adapter_quirk_key(argv)
            .is_some_and(|k| self.inner.lock().unwrap_or_else(|p| p.into_inner()).observed_slow.contains(&k))
    }

    fn take_live_entry(&self, key: &WarmKey, min_available_mb: Option<u64>) -> Option<WarmEntry> {
        let (_, idle_ttl) = effective_warm_limits(min_available_mb);
        let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if st.shutdown {
            return None;
        }
        // Evict expired entries first.
        let mut kept = VecDeque::with_capacity(st.entries.len());
        while let Some(entry) = st.entries.pop_front() {
            if entry.created_at.elapsed() >= idle_ttl {
                entry.terminate();
            } else {
                kept.push_back(entry);
            }
        }
        st.entries = kept;

        while let Some(pos) = st.entries.iter().position(|e| e.key == *key) {
            let mut entry = st.entries.remove(pos)?;
            if entry.check_alive() {
                return Some(entry);
            }
            entry.terminate();
        }
        None
    }

    /// Attempts to claim a live pre-warmed session matching `key`, bind its `H2_AGENT_ID_FILE`
    /// to `spec.address`, and apply any requested `mode`/`model`/`config_overrides`.
    /// Returns `Some((StartedSession, scope))` on hit, or `None` on miss/failure.
    pub async fn claim(
        &self,
        key: &WarmKey,
        spec: &SpawnSpec,
        min_available_mb: Option<u64>,
    ) -> Option<(StartedSession, String)> {
        if !self.enabled {
            return None;
        }
        let mut entry = self.take_live_entry(key, min_available_mb)?;
        let t0 = Instant::now();
        if let Err(e) = write_id_file(&entry.id_file, &spec.address) {
            eprintln!("core: warm pool cannot bind id file {}: {e}", entry.id_file.display());
            entry.terminate();
            return None;
        }
        let adapter_key = adapter_quirk_key(&spec.argv);
        match apply_session_overrides(
            &entry.started.transport,
            &entry.started.session_id,
            spec,
            adapter_key.as_deref(),
            &mut entry.started.config_options,
        )
        .await
        {
            Ok(rpcs) => {
                if crate::acp::trace_spawn_enabled() || t0.elapsed().as_millis() >= 250 {
                    eprintln!(
                        "core: acp warm-hit {} ({}) claimed in {}ms ({rpcs} config rpcs)",
                        spec.address,
                        spec.argv.first().map_or("", String::as_str),
                        t0.elapsed().as_millis()
                    );
                }
                Some((entry.started, entry.scope))
            }
            Err(_) => {
                entry.terminate();
                None
            }
        }
    }

    /// Schedules background pre-warming of one standby session for `key` if not already warm or in-flight.
    pub fn schedule_warm(
        self: &Arc<Self>,
        core: &Arc<Core>,
        preset: Option<String>,
        key: WarmKey,
        socket: String,
        mcp_exe: String,
    ) {
        if !self.should_warm(preset.as_deref(), &key.argv) {
            return;
        }
        if !Path::new(&key.cwd).is_dir() {
            return;
        }
        {
            let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if st.shutdown || st.in_flight.contains(&key) || st.entries.iter().any(|e| e.key == key) {
                return;
            }
            st.in_flight.insert(key.clone());
        }

        let pool = Arc::clone(self);
        let core = Arc::clone(core);
        tokio::spawn(async move {
            let res = pool.warm_one(&core, &key, &socket, &mcp_exe).await;
            let mut st = pool.inner.lock().unwrap_or_else(|p| p.into_inner());
            st.in_flight.remove(&key);
            match res {
                Ok(entry) => {
                    if st.shutdown || core.lock().stopping {
                        entry.terminate();
                        return;
                    }
                    // Evict any stale duplicate for the same key, then enforce global cap (LRU).
                    if let Some(pos) = st.entries.iter().position(|e| e.key == key)
                        && let Some(old) = st.entries.remove(pos)
                    {
                        old.terminate();
                    }
                    let (max_warm, _) = effective_warm_limits(core.settings().idle_park_below_available_mb);
                    while st.entries.len() >= max_warm {
                        if let Some(oldest) = st.entries.pop_front() {
                            oldest.terminate();
                        }
                    }
                    st.entries.push_back(entry);
                }
                Err(e) => {
                    if crate::acp::trace_spawn_enabled() {
                        eprintln!("core: acp warm-pool prewarm failed for {:?}: {}", key.argv, e.message);
                    }
                }
            }
        });
    }

    async fn warm_one(&self, core: &Core, key: &WarmKey, socket: &str, mcp_exe: &str) -> Result<WarmEntry, RpcError> {
        let base_env = crate::platform::program_env_fast().await;
        let mut env = crate::api::child_env(base_env, BTreeMap::new());
        let scope = crate::sweep::token();
        let warm_dir = self.state_dir.join("warm");
        let _ = crate::platform::private_dir(&warm_dir);
        let id_file = warm_dir.join(format!("{}.id", crate::platform::random_hex()));
        let _ = std::fs::write(&id_file, "");

        env.insert("H2_AGENT_SOCKET".into(), socket.to_string());
        env.insert("H2_AGENT_ID_FILE".into(), id_file.display().to_string());
        env.insert(crate::sweep::VAR.into(), scope.clone());
        env.insert("PWD".into(), key.cwd.clone());

        let spec = SpawnSpec {
            address: format!("warm-{}", &scope[..8.min(scope.len())]),
            argv: key.argv.clone(),
            env,
            cwd: key.cwd.clone(),
            resume_session_id: None,
            can_load_session: false,
            system_prompt: None,
            fallback_handoff_context: None,
            model: None,
            mode: None,
            dangerously_skip_permissions: key.dangerously_skip_permissions,
            config_overrides: BTreeMap::new(),
            inject_mcp: key.inject_mcp,
            mcp_profile: key.mcp_profile.clone(),
            mcp_exe: mcp_exe.to_string(),
            socket: socket.to_string(),
            handshake_timeout: Some(Duration::from_secs(60)),
        };

        if core.lock().stopping {
            let _ = std::fs::remove_file(&id_file);
            return Err(RpcError::new("unavailable", "core is stopping", ""));
        }

        match spawn_session(spec).await {
            Ok(started) => Ok(WarmEntry { key: key.clone(), started, scope, id_file, created_at: Instant::now() }),
            Err(e) => {
                let _ = std::fs::remove_file(&id_file);
                Err(e)
            }
        }
    }

    /// Periodically reaps expired standby processes so idle warm sessions never linger indefinitely.
    pub fn start_reaper(self: &Arc<Self>, core: &Arc<Core>) {
        if !self.enabled {
            return;
        }
        let pool = Arc::clone(self);
        let weak = Arc::downgrade(core);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(core) = weak.upgrade() else {
                    break;
                };
                let min_available_mb = core.settings().idle_park_below_available_mb;
                let (max_warm, idle_ttl) = effective_warm_limits(min_available_mb);
                let mut st = pool.inner.lock().unwrap_or_else(|p| p.into_inner());
                if st.shutdown {
                    break;
                }
                let mut kept = VecDeque::with_capacity(st.entries.len());
                while let Some(mut entry) = st.entries.pop_front() {
                    if entry.created_at.elapsed() >= idle_ttl || !entry.check_alive() {
                        entry.terminate();
                    } else {
                        kept.push_back(entry);
                    }
                }
                while kept.len() > max_warm {
                    if let Some(oldest) = kept.pop_front() {
                        oldest.terminate();
                    }
                }
                st.entries = kept;
            }
        });
    }

    /// Terminates all standby processes and removes their identity files on core shutdown/handover.
    pub fn shutdown(&self) {
        let drained: Vec<WarmEntry> = {
            let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            st.shutdown = true;
            st.entries.drain(..).collect()
        };
        for entry in drained {
            entry.terminate();
        }
    }
}

impl Drop for WarmPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn write_id_file(path: &Path, address: &str) -> std::io::Result<()> {
    crate::paths::write_atomic(path, address.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_key_rejects_custom_env_resume_system_prompt_and_drove_profile() {
        let base = SpawnSpec {
            address: "a1".into(),
            argv: vec!["agy".into(), "acp".into()],
            env: BTreeMap::new(),
            cwd: "/tmp".into(),
            resume_session_id: None,
            can_load_session: false,
            system_prompt: None,
            fallback_handoff_context: None,
            model: Some("gemini-4".into()),
            mode: None,
            dangerously_skip_permissions: true,
            config_overrides: BTreeMap::new(),
            inject_mcp: true,
            mcp_profile: None,
            mcp_exe: "herdr2".into(),
            socket: "/tmp/h2.sock".into(),
            handshake_timeout: None,
        };
        assert!(WarmKey::from_spec(&base, false).is_some());
        assert!(WarmKey::from_spec(&base, true).is_none());

        let mut with_resume = SpawnSpec { resume_session_id: Some("s1".into()), ..base };
        assert!(WarmKey::from_spec(&with_resume, false).is_none());
        with_resume.resume_session_id = None;
        with_resume.system_prompt = Some("be concise".into());
        assert!(WarmKey::from_spec(&with_resume, false).is_none());
        with_resume.system_prompt = None;
        with_resume.mcp_profile = Some("drove-worker".into());
        assert!(WarmKey::from_spec(&with_resume, false).is_none());
    }

    #[test]
    fn detects_known_and_dynamically_observed_slow_adapters() {
        let pool = WarmPool::new_for_test(std::env::temp_dir());
        assert!(pool.should_warm(Some("agy"), &["agy".into(), "acp".into()]));
        assert!(pool.should_warm(Some("cursor"), &["cursor-agent".into(), "acp".into()]));
        assert!(!pool.should_warm(Some("grok"), &["grok".into(), "agent".into(), "stdio".into()]));
        assert!(!pool.should_warm(Some("claude"), &["claude-agent-acp".into()]));

        // Fast spawn does not mark adapter slow; >= 3s spawn does.
        pool.record_cold_spawn(&["custom-acp".into()], Duration::from_millis(500));
        assert!(!pool.should_warm(None, &["custom-acp".into()]));
        pool.record_cold_spawn(&["custom-acp".into()], Duration::from_secs(4));
        assert!(pool.should_warm(None, &["custom-acp".into()]));
    }
}
