//! ACP per-turn extraction: eviction-safe transcript slicing (`Transcript::cursor`), per-turn
//! outcome spans, and the per-protocol-turn usage ledger shared by dispatch finalize, the verify
//! follow-up merge and the reviewer (review findings 4, 5 & 7).
use super::*;

/// Monotonic ACP transcript cursor for `sub_id` — stable across `evict_old` history truncation.
pub(crate) fn acp_transcript_cursor(core: &Core, sub_id: u32) -> usize {
    core.lock().transcripts.get(&sub_id).map(|t| t.cursor()).unwrap_or(0)
}

/// Renders the assistant reply and collects per-dispatch entries strictly from ACP transcript
/// entries appended after `start_cursor` (`Transcript::entries_since`, eviction-safe): prior-task
/// `Entry::Assistant` blocks and edit tool calls can never leak into this dispatch's reply,
/// `turn_entries`, or `mutation_detected` (N9). When front eviction already pushed past
/// `start_cursor`, the slice is additionally cut at `turn_floor` so only this dispatch's turns
/// remain (finding 4).
pub(crate) fn extract_acp_turn_slice(
    core: &Core,
    sub_id: u32,
    start_cursor: usize,
    turn_floor: u64,
) -> (String, Vec<crate::transcript::Entry>) {
    let st = core.lock();
    let Some(tr) = st.transcripts.get(&sub_id) else { return (String::new(), Vec::new()) };
    let since = tr.entries_since(start_cursor);
    let clamped = start_cursor < tr.evicted_count();
    let slice: Vec<crate::transcript::Entry> = if clamped {
        since.iter().filter(|e| e.turn().is_some_and(|t| t > turn_floor)).cloned().collect()
    } else {
        since.to_vec()
    };
    if slice.is_empty() {
        return (String::new(), Vec::new());
    }
    let latest_turn = slice.iter().filter_map(crate::transcript::Entry::turn).max();
    let in_latest = |e: &crate::transcript::Entry| latest_turn.is_none_or(|t| e.turn() == Some(t));
    let assistant = |e: &crate::transcript::Entry| -> Option<String> {
        match e {
            crate::transcript::Entry::Assistant { text, attachments, .. } => {
                if text.trim().is_empty() && attachments.is_empty() {
                    None
                } else if attachments.is_empty() {
                    Some(text.clone())
                } else {
                    let mut lines = vec![text.clone()];
                    lines.extend(attachments.iter().map(|a| a.summary_line()));
                    Some(lines.join("\n"))
                }
            }
            _ => None,
        }
    };
    let reply = slice
        .iter()
        .rev()
        .filter(|e| in_latest(e))
        .find_map(|e| {
            assistant(e).or_else(|| match e {
                crate::transcript::Entry::Error { message, .. } => Some(format!("[error] {message}")),
                _ => None,
            })
        })
        .or_else(|| slice.iter().rev().find_map(assistant))
        .unwrap_or_default();
    (reply, slice)
}

/// Removes the ACP per-turn outcomes recorded for `sub_id` across
/// `(turn_floor + 1)..=after_turn + 1` (falling back to `turn_floor` alone when the span is
/// empty), in ascending turn order (finding 7: callers merge per-protocol-turn, never
/// blindly summing).
pub(crate) fn take_acp_turn_span_outcomes(
    core: &Core,
    sub_id: u32,
    turn_floor: u64,
    after_turn: u64,
) -> Vec<(u64, SubTurnOutcome)> {
    let mut map = core.pair.sub_usage_turns.lock().unwrap_or_else(|p| p.into_inner());
    let mut span: Vec<(u64, SubTurnOutcome)> = ((turn_floor + 1)..=after_turn.saturating_add(1))
        .filter_map(|t| map.remove(&(sub_id, t)).map(|o| (t, o)))
        .collect();
    if span.is_empty()
        && let Some(o) = map.remove(&(sub_id, turn_floor))
    {
        span.push((turn_floor, o));
    }
    span.sort_by_key(|(t, _)| *t);
    span
}

/// Merged single view over one span: usage accumulated, `cancelled` strictly from the FINAL
/// (highest) turn, newest non-empty concise reply — an interrupt-steer that cancelled turn `k`
/// followed by a completed turn `k+1` reports both turns' usage with `cancelled == false` (#2).
pub(crate) fn span_outcome_view(span: &[(u64, SubTurnOutcome)]) -> SubTurnOutcome {
    let mut out = SubTurnOutcome::default();
    for (idx, (_, o)) in span.iter().enumerate() {
        out.usage.accumulate(&o.usage);
        // Newest non-empty concise reply wins; cancellation strictly from the final turn.
        if o.summary_reply.is_some() {
            out.summary_reply = o.summary_reply.clone();
        }
        if idx + 1 == span.len() {
            out.cancelled = o.cancelled;
        }
    }
    out
}

pub(crate) fn take_acp_turn_span_outcome(core: &Core, sub_id: u32, turn_floor: u64, after_turn: u64) -> SubTurnOutcome {
    span_outcome_view(&take_acp_turn_span_outcomes(core, sub_id, turn_floor, after_turn))
}

/// Per-protocol-turn ACP usage ledger (finding 7): an auto-answer resumes the SAME protocol
/// `turn_num`, and `finish_turn` reports that turn's usage again — merging those repeated
/// reports per-field max (cumulative turn totals) never double-counts, while distinct turns
/// still sum at `total()`.
#[derive(Default)]
pub(crate) struct AcpTurnLedger(std::collections::BTreeMap<u64, PairTokenUsage>);

impl AcpTurnLedger {
    pub(crate) fn merge_span(&mut self, span: Vec<(u64, PairTokenUsage)>) {
        for (turn, u) in span {
            let dst = self.0.entry(turn).or_default();
            dst.input_tokens = dst.input_tokens.max(u.input_tokens);
            dst.output_tokens = dst.output_tokens.max(u.output_tokens);
            dst.cached_read_tokens = dst.cached_read_tokens.max(u.cached_read_tokens);
            dst.cache_write_tokens = dst.cache_write_tokens.max(u.cache_write_tokens);
            dst.delta_context_tokens = dst.delta_context_tokens.max(u.delta_context_tokens);
            if u.context_used > 0 || u.context_size > 0 {
                dst.context_used = u.context_used;
                dst.context_size = u.context_size;
            }
            if let Some(c) = u.cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
                dst.cost_usd = Some(dst.cost_usd.map_or(c, |p| p.max(c)));
            }
            if let Some(ec) = u.estimated_cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
                dst.estimated_cost_usd = Some(dst.estimated_cost_usd.map_or(ec, |p| p.max(ec)));
            }
            if let Some(m) = u.model.filter(|s| !s.trim().is_empty()) {
                dst.model = Some(m);
            }
        }
    }

    pub(crate) fn total(&self) -> PairTokenUsage {
        let mut sum = PairTokenUsage::default();
        for u in self.0.values() {
            sum.accumulate(u);
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resumed protocol turn (ACP auto-answer) reports its usage again: the ledger merges
    /// those repeated reports per-field max instead of summing, while distinct turns still
    /// sum — never double-counting tokens, context or cost (review finding 7).
    #[test]
    fn acp_turn_ledger_merges_same_turn_and_sums_distinct_turns() {
        let mut ledger = AcpTurnLedger::default();
        // Turn 3 partial report (usage_update observed before the question blocked the turn).
        ledger
            .merge_span(vec![(3, PairTokenUsage { context_used: 5000, context_size: 100_000, ..Default::default() })]);
        // The auto-answer resumes turn 3: finish_turn reports its cumulative usage again.
        ledger.merge_span(vec![(
            3,
            PairTokenUsage {
                input_tokens: 150,
                output_tokens: 60,
                context_used: 5200,
                context_size: 100_000,
                ..Default::default()
            },
        )]);
        // A distinct follow-up turn 4 completes normally.
        ledger.merge_span(vec![(
            4,
            PairTokenUsage { input_tokens: 90, output_tokens: 30, cost_usd: Some(0.02), ..Default::default() },
        )]);

        let total = ledger.total();
        assert_eq!(total.input_tokens, 240, "turn 3 counted once (150) + turn 4 (90): {total:?}");
        assert_eq!(total.output_tokens, 90, "{total:?}");
        assert_eq!(total.context_used, 5200, "same-turn context takes the latest: {total:?}");
        assert_eq!(total.context_size, 100_000, "{total:?}");
        assert_eq!(total.cost_usd, Some(0.02), "{total:?}");
    }
}
