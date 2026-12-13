use super::*;

impl AiRuntime {
    pub(super) fn record_local_cache_hit(&self, op: &str) {
        let mut u = self.usage.lock().unwrap_or_else(|p| p.into_inner());
        u.local_cache_hits += 1;
        *u.by_op.entry(op.to_string()).or_default() += 1;
        u.op_metrics.entry(op.to_string()).or_default().local_cache_hits += 1;
    }

    pub(super) fn record_network_usage(&self, op: &str, usage: &AiUsage, session_reused: bool, latency_ms: u64) {
        let mut u = self.usage.lock().unwrap_or_else(|p| p.into_inner());
        crate::pair::meter::observe(usage, latency_ms);
        u.total_calls += 1;
        if session_reused {
            u.sessions_reused += 1;
        }
        u.input_tokens += usage.input_tokens;
        u.cached_input_tokens += usage.cached_input_tokens;
        u.output_tokens += usage.output_tokens;
        *u.by_op.entry(op.to_string()).or_default() += 1;
        let m = u.op_metrics.entry(op.to_string()).or_default();
        m.calls += 1;
        m.total_latency_ms = m.total_latency_ms.saturating_add(latency_ms);
    }
}
