//! Read-only projection of the retained Run snapshot. Worker totals and the
//! aggregate snapshot stats already contain attempt usage, so never add them.
use super::*;
use crate::drove::types::{Attempt, Outcome, RunSnapshot, TaskStatus, WorkerCheckStatus, parse_iso_ms};
use std::collections::{BTreeMap, VecDeque};

#[derive(Args)]
pub struct StatsArgs {
    /// Run ID (defaults to the current Run).
    #[arg(conflicts_with = "run")]
    run_pos: Option<String>,
    /// Run ID, equivalent to the positional argument.
    #[arg(long)]
    run: Option<String>,
    /// Target remote machine.
    #[arg(long)]
    on: Option<String>,
}

pub(super) fn report(paths: &Paths, args: StatsArgs) -> Result<(Value, String), RpcError> {
    let id = resolve_run_id(paths, args.on.as_deref(), args.run.or(args.run_pos), ResolveMode::Read)?;
    let (machine, id) = coord::target(&id, args.on.as_deref())?;
    let raw = proxy_call(paths, machine, "GET", &format!("/api/runs/{id}"), "", None)?;
    let snapshot: RunSnapshot =
        serde_json::from_value(raw).map_err(|e| RpcError::internal(format!("Incomplete Run snapshot: {e}")))?;
    let out = summarize(&snapshot);
    let human = format!(
        "Run {id}   accepted {} / {} decided   first pass {}   retries {}   handoffs {}\nPeak parallel tasks {}   known attempt cost {} ({} / {} priced)\n{}",
        out["accepted"],
        out["decided"],
        out["firstPassAccepted"],
        out["retries"],
        out["handoffs"],
        out["timing"]["peakTasks"],
        out["usage"]["cost"],
        out["usage"]["pricedAttempts"],
        out["usage"]["attempts"],
        out["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| format!(
                "  {}  {}  attempts {}  reviews {}  active {} ms",
                t["key"].as_str().unwrap_or_default(),
                t["status"].as_str().unwrap_or_default(),
                t["authorAttempts"],
                t["reviewAttempts"],
                t["activeMs"]
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok((out, human))
}

#[derive(Default)]
struct Usage {
    attempts: usize,
    priced: usize,
    metered: usize,
    failed: usize,
    cost: f64,
    tokens: u64,
    verify_ms: Option<u64>,
    approval_ms: Option<u64>,
}

fn add_time(total: &mut Option<u64>, value: Option<u64>) {
    if let Some(v) = value {
        *total = Some(total.unwrap_or_default().saturating_add(v));
    }
}

impl Usage {
    fn add(&mut self, a: &Attempt) {
        self.attempts += 1;
        self.failed += usize::from(a.outcome == Some(Outcome::Failed));
        if let Some(c) = a.cost.filter(|c| c.is_finite() && *c >= 0.0) {
            self.cost += c;
            self.priced += 1;
        }
        let n = a.tokens.input.saturating_add(a.tokens.output).saturating_add(a.tokens.cache_read);
        self.tokens = self.tokens.saturating_add(n);
        self.metered += usize::from(n > 0);
        add_time(&mut self.verify_ms, a.verify_ms);
        add_time(&mut self.approval_ms, a.approval_wait_ms);
    }
    fn value(&self) -> Value {
        json!({"attempts":self.attempts,"failedAttempts":self.failed,"pricedAttempts":self.priced,
        "cost":(self.priced>0).then_some(self.cost),"tokenReportingAttempts":self.metered,"tokens":(self.metered>0).then_some(self.tokens),
        "verifyMs":self.verify_ms,"approvalWaitMs":self.approval_ms})
    }
}

type Interval = (u64, u64);

fn interval(a: &Attempt) -> Option<Interval> {
    let start = parse_iso_ms(&a.started_at)?;
    let end = parse_iso_ms(a.ended_at.as_deref()?)?;
    (end >= start).then_some((start, end))
}

// Merge per task first. Inline reviewer intervals can be wholly contained in
// the author attempt. Counting them twice would overstate DAG parallelism.
fn merged(mut spans: Vec<Interval>) -> Vec<Interval> {
    spans.sort_unstable();
    let mut out: Vec<Interval> = vec![];
    for (a, b) in spans {
        if let Some(last) = out.last_mut()
            && last.1 >= a
        {
            last.1 = last.1.max(b);
        } else {
            out.push((a, b));
        }
    }
    out
}
fn duration(spans: &[Interval]) -> Option<u64> {
    (!spans.is_empty()).then(|| spans.iter().fold(0u64, |sum, (a, b)| sum.saturating_add(b - a)))
}

fn timing(spans: Vec<Interval>) -> Value {
    let work = duration(&spans);
    let mut points = vec![];
    for &(a, b) in &spans {
        if a < b {
            points.extend([(a, 1i64), (b, -1)]);
        }
    }
    points.sort_unstable();
    let (mut n, mut peak) = (0, 0);
    for (_, d) in points {
        n += d;
        peak = peak.max(n);
    }
    let union = merged(spans);
    let active = duration(&union);
    json!({"taskMs":work,"activeMs":active,"peakTasks":active.filter(|&n|n>0).map(|_|peak),
       "spanMs":union.last().zip(union.first()).map(|(b,a)|b.1-a.0),
       "overlapMs":work.zip(active).map(|(x,y)|x.saturating_sub(y)),
       "meanActiveTasks":work.zip(active).filter(|(_,y)|*y>0).map(|(x,y)|x as f64/y as f64)})
}

// Longest path by measured active work. Kahn's algorithm handles forward
// references without recursion; missing dependencies invalidate the estimate.
fn critical_path(keys: &[&str], deps: &[Vec<usize>], weights: &[u64]) -> Option<Value> {
    let mut children = vec![vec![]; keys.len()];
    let mut remaining: Vec<_> = deps.iter().map(Vec::len).collect();
    let mut queue = VecDeque::new();
    for (i, parents) in deps.iter().enumerate() {
        if parents.is_empty() {
            queue.push_back(i);
        }
        for &p in parents {
            children.get_mut(p)?.push(i);
        }
    }
    let mut prev = vec![None; keys.len()];
    let mut best = weights.to_vec();
    let mut seen = 0;
    while let Some(i) = queue.pop_front() {
        seen += 1;
        for &j in &children[i] {
            let candidate = best[i].saturating_add(weights[j]);
            if candidate > best[j] {
                best[j] = candidate;
                prev[j] = Some(i);
            }
            remaining[j] -= 1;
            if remaining[j] == 0 {
                queue.push_back(j);
            }
        }
    }
    if seen != keys.len() {
        return None;
    }
    let (mut i, &ms) = best.iter().enumerate().max_by_key(|(_, v)| *v)?;
    if ms == 0 {
        return None;
    }
    let mut path = vec![keys[i]];
    while let Some(p) = prev[i] {
        path.push(keys[p]);
        i = p;
    }
    path.reverse();
    Some(json!({"taskKeys":path,"activeMs":ms}))
}

fn summarize(s: &RunSnapshot) -> Value {
    let roles: BTreeMap<_, _> = s.workers.iter().filter_map(|w| Some((w.id.as_str(), w.role.as_deref()?))).collect();
    let mut by_task: BTreeMap<&str, Vec<&Attempt>> = BTreeMap::new();
    let mut by_role: BTreeMap<&str, Usage> = BTreeMap::new();
    let mut by_model: BTreeMap<(&str, Option<&str>), Usage> = BTreeMap::new();
    let mut total = Usage::default();
    let mut failures = BTreeMap::new();
    let mut review_time = None;
    for a in &s.attempts {
        by_task.entry(&a.task_id).or_default().push(a);
        let role = match a.kind.as_deref() {
            Some("review") => "reviewer",
            Some("exec") => "exec",
            _ if a.route_reason == "coordinator_takeover" => "coordinator",
            _ => roles.get(a.worker_id.as_str()).copied().unwrap_or("unknown"),
        };
        if let Some(f) = &a.failure {
            *failures.entry(json!(f.kind).as_str().unwrap_or("unknown").to_string()).or_insert(0usize) += 1;
        }
        total.add(a);
        by_role.entry(role).or_default().add(a);
        by_model.entry((&a.agent, a.model.as_deref())).or_default().add(a);
    }
    let ids: BTreeMap<_, _> = s.tasks.iter().enumerate().map(|(i, t)| (t.id.as_str(), i)).collect();
    let mut spans = vec![];
    let mut deps = vec![];
    let mut weights = vec![];
    let mut keys = vec![];
    let mut rows = vec![];
    let (mut accepted, mut decided, mut first, mut verified, mut retries, mut handoffs) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for t in &s.tasks {
        let attempts = by_task.get(t.id.as_str()).map_or(&[][..], Vec::as_slice);
        let mut usage = Usage::default();
        let mut authors = 0usize;
        let mut has_evidence = false;
        let mut rejections = 0u64;
        let mut reviews = vec![];
        let mut reworked = false;
        for &a in attempts {
            usage.add(a);
            let review = a.kind.as_deref() == Some("review");
            if !review {
                authors += 1;
                rejections += u64::from(a.verify_rejections.unwrap_or_default());
                has_evidence |= a.outcome == Some(Outcome::Succeeded)
                    && (a.verify_log_artifact_id.is_some()
                        || a.worker_check.as_ref().is_some_and(|c| c.status == WorkerCheckStatus::Passed));
            }
            if (review || t.assign.as_ref().and_then(|a| a.role.as_deref()) == Some("reviewer"))
                && let Some(w) = interval(a)
            {
                reviews.push(w);
            }
            reworked |= a.outcome == Some(Outcome::Failed)
                || a.review_round.as_ref().is_some_and(|r| r.round > 1 || r.verdict.as_deref() == Some("rejected"));
        }
        let review_ms = duration(&merged(reviews));
        add_time(&mut review_time, review_ms);
        let windows = merged(attempts.iter().filter_map(|a| interval(a)).collect());
        let active = duration(&windows);
        spans.extend(windows);
        keys.push(t.key.as_str());
        weights.push(active.unwrap_or(0));
        deps.push(t.deps.iter().map(|d| ids.get(d.as_str()).copied().unwrap_or(usize::MAX)).collect());
        let retry = authors.saturating_sub(1);
        let handoff = t.review_circuit.as_ref().is_some_and(|c| c.handoff_to_coordinator || c.handoff_at.is_some())
            || attempts.iter().any(|a| a.route_reason == "coordinator_takeover");
        let eligible = authors > 0 && matches!(t.status, TaskStatus::Succeeded | TaskStatus::Failed);
        let ok = eligible && t.status == TaskStatus::Succeeded;
        let passed = ok && authors == 1 && t.failures == 0 && rejections == 0 && !reworked && !handoff;
        accepted += usize::from(ok);
        decided += usize::from(eligible);
        first += usize::from(passed);
        verified += usize::from(passed && has_evidence);
        retries += retry;
        handoffs += usize::from(handoff);
        rows.push(json!({"key":t.key,"status":t.status,"authorAttempts":authors,"reviewAttempts":attempts.len()-authors,
           "retries":retry,"handoff":handoff,"verifyRejections":rejections,"firstPassAccepted":eligible.then_some(passed),
           "activeMs":active,"reviewMs":review_ms,"usage":usage.value()}));
    }
    let mut time = timing(spans);
    time["reviewMs"] = json!(review_time);
    time["timedAttempts"] = json!(s.attempts.iter().filter(|a| interval(a).is_some()).count());
    time["criticalPath"] = json!(critical_path(&keys, &deps, &weights));
    let control = s.run.ai_usage.as_ref().map(|ai| {
        json!({"calls":ai.calls,
        "tokens":ai.input_tokens.saturating_add(ai.output_tokens).saturating_add(ai.cache_hit_tokens),
        "cost":(ai.cost>0.0).then_some(ai.cost)})
    });
    json!({"runId":s.run.id,"status":s.run.status,"decided":decided,"accepted":accepted,"firstPassAccepted":first,
       "firstPassWithChecks":verified,"firstPassRate":(decided>0).then(||first as f64/decided as f64),
       "retries":retries,"handoffs":handoffs,"failures":failures,"usage":total.value(),"controlAi":control,
       "byRole":by_role.into_iter().map(|(role,u)|(role,u.value())).collect::<BTreeMap<_,_>>(),
       "byModel":by_model.into_iter().map(|((agent,model),u)|json!({"agent":agent,"model":model,"usage":u.value()})).collect::<Vec<_>>(),
       "timing":time,"tasks":rows})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_review_and_adjacent_tasks_do_not_inflate_concurrency() {
        let mut spans = merged(vec![(5, 9), (0, 10)]);
        spans.extend([(5, 12), (12, 15)]);
        let t = timing(spans);
        assert_eq!(t["peakTasks"], 2);
        assert_eq!(t["activeMs"], 15);
        assert_eq!(t["overlapMs"], 5);
        assert!(timing(vec![])["activeMs"].is_null());
        assert!(Usage::default().value()["cost"].is_null());
    }
    #[test]
    fn critical_path_weights_forward_dependencies_and_rejects_cycles() {
        let keys = ["end", "left", "right"];
        assert_eq!(
            critical_path(&keys, &[vec![1, 2], vec![], vec![]], &[5, 9, 4]).unwrap(),
            json!({"taskKeys":["left","end"],"activeMs":14})
        );
        assert!(critical_path(&keys, &[vec![1], vec![0], vec![]], &[5, 9, 4]).is_none());
    }
}
