//! Memory-aware progressive idle session reclamation for CLI PTYs and ACP sessions.
//!
//! When host/container available RAM meets or exceeds the configured/adaptive reserve,
//! `sweep_idle_sessions` skips reclamation completely so warm agent processes and their
//! prompt/repo context remain ready. Under memory pressure, eligible idle sessions past
//! their TTL are parked in strict LRU order (unmounted background sessions first, then
//! oldest `last_ms`), stopping as soon as available memory recovers above the reserve.

use crate::platform::{SystemMemory, memory::ESTIMATED_RECLAIMED_PER_AGENT_BYTES, system_memory, trim_process_heap};
use crate::runtime::{Core, now_ms};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdleTarget {
    Pty(u32),
    Acp(u32),
}

#[derive(Clone, Copy, Debug)]
struct IdleCandidate {
    /// True when the agent is not currently mounted in any workspace tab (`herdr.space` empty).
    unmounted: bool,
    last_ms: u64,
    target: IdleTarget,
}

fn is_unmounted_labels(labels: &BTreeMap<String, String>) -> bool {
    labels.get("herdr.space").is_none_or(|s| s.is_empty()) || labels.get("herdr.parked").is_some_and(|s| s == "1")
}

impl Core {
    /// Periodically parks idle background CLI PTYs and idle ACP sessions past their configured TTL
    /// ONLY when system memory drops below the comfortable reserve.
    pub(crate) fn sweep_idle_sessions(&self) {
        let _ = self.sweep_idle_sessions_with_memory(system_memory);
    }

    pub(crate) fn sweep_idle_sessions_with_memory(&self, mem_probe: impl Fn() -> Option<SystemMemory>) -> usize {
        let settings = self.settings();
        let pty_ttl = settings.pty_idle_park_duration();
        let acp_ttl = settings.acp_idle_park_duration();
        if pty_ttl.is_none() && acp_ttl.is_none() {
            return 0;
        }
        let min_mb = settings.idle_park_below_available_mb;
        if mem_probe().is_some_and(|m| m.is_abundant(min_mb)) {
            return 0;
        }

        let now = now_ms();
        let now_inst = Instant::now();
        let mut candidates: Vec<IdleCandidate> = {
            let st = self.lock();
            if st.stopping || self.restart.load(Ordering::SeqCst) {
                return 0;
            }
            let mut list = Vec::new();
            if let Some(ttl) = pty_ttl {
                let ttl_ms = ttl.as_millis() as u64;
                for (&id, t) in &st.pty_reg.terminals {
                    if crate::pair::is_pair_child_label(&t.labels) {
                        continue;
                    }
                    if !t.is_live()
                        || t.holder.is_none()
                        || t.saved_cli.is_none()
                        || st.pty_respawning.contains(&id)
                        || t.status
                            .as_ref()
                            .is_some_and(|s| matches!(s.state.as_str(), "working" | "blocked" | "starting"))
                    {
                        continue;
                    }
                    let has_active_viewer = st.viewers.get(&id).is_some_and(|vs| vs.iter().any(|v| !v.observe));
                    if has_active_viewer {
                        continue;
                    }
                    let recent_output =
                        st.last_output.get(&id).is_some_and(|at| now_inst.saturating_duration_since(*at) < ttl);
                    if recent_output {
                        continue;
                    }
                    let last_ms = t
                        .status_ms
                        .into_iter()
                        .chain(t.program_started_ms)
                        .chain(t.seen_ms)
                        .max()
                        .unwrap_or(t.created_ms);
                    if now.saturating_sub(last_ms) >= ttl_ms {
                        list.push(IdleCandidate {
                            unmounted: is_unmounted_labels(&t.labels),
                            last_ms,
                            target: IdleTarget::Pty(id),
                        });
                    }
                }
            }
            if let Some(ttl) = acp_ttl {
                let ttl_ms = ttl.as_millis() as u64;
                for (&id, a) in &st.reg.agents {
                    if crate::pair::is_pair_child_label(&a.labels) {
                        continue;
                    }
                    if !a.is_live()
                        || !st.sessions.contains_key(&id)
                        || st.recovering.contains(&id)
                        || a.pending_permission.is_some()
                        || a.pending_question.is_some()
                        || a.inbox_len > 0
                        || st.inboxes.get(&id).is_some_and(|q| !q.is_empty())
                        || a.status
                            .as_ref()
                            .is_some_and(|s| matches!(s.state.as_str(), "working" | "blocked" | "starting"))
                    {
                        continue;
                    }
                    // ACP agents may stream background `session/update`s (status stays "idle") while the
                    // transcript keeps moving; the latest transcript entry timestamp counts as activity.
                    let transcript_last_ms =
                        st.transcripts.get(&id).and_then(|tr| tr.entries().last()).map(crate::transcript::Entry::ts_ms);
                    let last_ms = a
                        .status_ms
                        .into_iter()
                        .chain(a.program_started_ms)
                        .chain(a.seen_ms)
                        .chain(transcript_last_ms)
                        .max()
                        .unwrap_or(a.created_ms);
                    if now.saturating_sub(last_ms) >= ttl_ms {
                        list.push(IdleCandidate {
                            unmounted: is_unmounted_labels(&a.labels),
                            last_ms,
                            target: IdleTarget::Acp(id),
                        });
                    }
                }
            }
            list
        };

        if candidates.is_empty() {
            return 0;
        }

        // Evict unmounted background sessions first, then oldest-idle (`last_ms` ascending).
        candidates.sort_by_key(|c| (!c.unmounted, c.last_ms));

        let mut parked_count = 0usize;
        for cand in candidates {
            if parked_count > 0
                && let Some(cur_mem) = mem_probe()
            {
                let credit = (parked_count as u64).saturating_mul(ESTIMATED_RECLAIMED_PER_AGENT_BYTES);
                let adjusted = SystemMemory {
                    total_bytes: cur_mem.total_bytes,
                    available_bytes: cur_mem.available_bytes.saturating_add(credit).min(cur_mem.total_bytes),
                };
                if adjusted.is_abundant(min_mb) {
                    break;
                }
            }
            let parked = match cand.target {
                IdleTarget::Pty(id) => self.park_pty(id),
                IdleTarget::Acp(id) => self.park_acp_session(id),
            };
            if parked {
                parked_count += 1;
            }
        }

        if parked_count > 0 {
            trim_process_heap();
        }
        parked_count
    }
}
