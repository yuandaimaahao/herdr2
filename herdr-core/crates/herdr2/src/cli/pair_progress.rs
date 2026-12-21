//! Pair dispatch progress formatting.
use serde_json::Value;

pub(super) fn format_compact_ctx(used: u64, size: u64) -> String {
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

pub(super) fn format_dispatch_progress_line(binding: &Value, elapsed_secs: u64) -> String {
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
