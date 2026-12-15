//! Read-only projection of the retained Run snapshot. Worker totals and the
//! aggregate snapshot stats already contain attempt usage, so never add them.
use super::*;
use crate::drove::types::{Attempt, Outcome, RunSnapshot, Task, TaskStatus, WorkerCheckStatus, parse_iso_ms};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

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
        "Run {id}   accepted {} / {} decided   first pass {}   retries {}   handoffs {}\nPeak parallel tasks {}   known attempt cost {} ({} / {} priced)   retry cost {} ({:?} ms)   approval exposure union {:?} ms (per-task sum {:?} ms)\n{}",
        out["accepted"],
        out["decided"],
        out["firstPassAccepted"],
        out["retries"],
        out["handoffs"],
        out["timing"]["peakTasks"],
        out["usage"]["cost"],
        out["usage"]["pricedAttempts"],
        out["usage"]["attempts"],
        out["retryUsage"]["cost"],
        out["retryUsage"]["activeMs"],
        out["approvalExposure"]["downstreamUnionExposureMs"],
        out["approvalExposure"]["downstreamTaskExposureMs"],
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
        "cost":(self.priced>0).then_some(self.cost),"tokenReportingAttempts":self.metered,
        "unmeteredAttempts":self.attempts.saturating_sub(self.metered),
        "tokens":(self.metered>0).then_some(self.tokens),
        "verifyMs":self.verify_ms,"approvalWaitMs":self.approval_ms})
    }
    fn has_complete_cost(&self) -> bool {
        self.attempts > 0 && self.priced == self.attempts
    }
    fn has_complete_tokens(&self) -> bool {
        self.attempts > 0 && self.metered == self.attempts
    }
}

#[derive(Default)]
struct ReuseSamples {
    warm: usize,
    cold: usize,
    unknown: usize,
}

impl ReuseSamples {
    fn add(&mut self, a: &Attempt) {
        if is_actual_worker_attempt(a) {
            if a.reused {
                self.warm += 1;
            } else {
                self.cold += 1;
            }
        } else {
            self.unknown += 1;
        }
    }
    fn value(&self) -> Value {
        let samples = self.warm.saturating_add(self.cold);
        json!({"warmAttempts":self.warm,"coldAttempts":self.cold,"unknownAttempts":self.unknown,
          "warmRate":(samples>0).then(||self.warm as f64/samples as f64)})
    }
}

/// Only real Drove worker sessions count as warm/cold reuse samples. Exec tasks,
/// coordinator takeover attempts and other non-worker attempts stay in unknown.
fn is_actual_worker_attempt(a: &Attempt) -> bool {
    a.kind.as_deref() != Some("exec")
        && a.worker_id != "exec"
        && a.worker_id != "coordinator"
        && a.route_reason != "coordinator_takeover"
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

fn task_role(t: &Task, roles: &BTreeMap<&str, &str>) -> String {
    t.assign
        .as_ref()
        .and_then(|a| a.role.as_deref())
        .or_else(|| t.assign.as_ref().and_then(|a| a.worker.as_deref()).and_then(|w| roles.get(w).copied()))
        .unwrap_or("unknown")
        .to_string()
}

fn is_investigation_task(t: &Task, roles: &BTreeMap<&str, &str>, exploration: bool) -> bool {
    exploration || task_role(t, roles).eq_ignore_ascii_case("researcher")
}

fn investigation_scope(task: &Task) -> Vec<String> {
    let mut out: BTreeSet<String> = task
        .files
        .iter()
        .map(|f| f.trim().trim_start_matches("./").replace('\\', "/").trim_end_matches('/').to_string())
        .filter(|f| !f.is_empty())
        .collect();
    let target = task.spec.target.trim();
    if !target.is_empty() && target != "workspace" {
        out.insert(target.to_string());
    }
    out.into_iter().collect()
}

fn scopes_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| {
        b.iter().any(|y| {
            x == y
                || x == "**"
                || y == "**"
                || x.strip_suffix("/**").is_some_and(|d| y == d || y.starts_with(&format!("{d}/")))
                || y.strip_suffix("/**").is_some_and(|d| x == d || x.starts_with(&format!("{d}/")))
        })
    })
}

/// Estimated downstream approval exposure. Per-task exposure is the union of ancestor
/// approval windows clipped to that task's first start; the global union only merges those
/// intervals and is still an estimate, not a causal wall-clock latency.
fn downstream_approval_exposure(
    tasks: &[Task],
    by_task: &BTreeMap<&str, Vec<&Attempt>>,
) -> (Option<Value>, BTreeMap<String, u64>) {
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, t) in tasks.iter().enumerate() {
        ids.insert(t.id.as_str(), i);
        ids.insert(t.key.as_str(), i);
    }
    let windows: Vec<Vec<Interval>> = tasks
        .iter()
        .map(|t| {
            let mut out = Vec::new();
            if let Some(attempts) = by_task.get(t.id.as_str()) {
                for a in attempts {
                    if let (Some(start), Some(wait)) =
                        (a.ended_at.as_deref().and_then(parse_iso_ms), a.approval_wait_ms)
                        && wait > 0
                    {
                        out.push((start, start.saturating_add(wait)));
                    }
                }
            }
            merged(out)
        })
        .collect();
    let observed = tasks
        .iter()
        .any(|t| by_task.get(t.id.as_str()).is_some_and(|a| a.iter().any(|a| a.approval_wait_ms.is_some())));
    if !observed {
        return (None, BTreeMap::new());
    }
    let mut ancestors: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); tasks.len()];
    for (i, t) in tasks.iter().enumerate() {
        let mut stack: Vec<usize> = t.deps.iter().filter_map(|d| ids.get(d.as_str()).copied()).collect();
        while let Some(p) = stack.pop() {
            if ancestors[i].insert(p) {
                stack.extend(tasks[p].deps.iter().filter_map(|d| ids.get(d.as_str()).copied()));
            }
        }
    }
    let mut per_task = BTreeMap::new();
    let mut all_spans = Vec::new();
    let mut task_exposure_sum = 0u64;
    for (i, t) in tasks.iter().enumerate() {
        let Some(start) = by_task.get(t.id.as_str()).and_then(|a| {
            a.iter().filter(|a| a.kind.as_deref() != Some("review")).filter_map(|a| parse_iso_ms(&a.started_at)).min()
        }) else {
            continue;
        };
        let mut relevant = Vec::new();
        for &p in &ancestors[i] {
            relevant.extend(windows[p].iter().copied());
        }
        let clipped: Vec<Interval> = merged(relevant)
            .into_iter()
            .filter_map(|(a, b)| {
                let end = b.min(start);
                (start > a && end > a).then_some((a, end))
            })
            .collect();
        let exposure = duration(&clipped).unwrap_or(0);
        if exposure > 0 {
            per_task.insert(t.key.clone(), exposure);
            task_exposure_sum = task_exposure_sum.saturating_add(exposure);
            all_spans.extend(clipped);
        }
    }
    let union = duration(&merged(all_spans)).unwrap_or(0);
    let value = json!({
        "estimate": true,
        "downstreamTaskExposureMs": task_exposure_sum,
        "downstreamUnionExposureMs": union,
        "downstreamTasks": per_task.len(),
        "note": "Estimated per-task downstream exposure to upstream approval waits; per-task sums can overlap and neither field is causal wall-clock latency."
    });
    (Some(value), per_task)
}

fn summarize(s: &RunSnapshot) -> Value {
    let roles: BTreeMap<_, _> = s.workers.iter().filter_map(|w| Some((w.id.as_str(), w.role.as_deref()?))).collect();
    let mut by_task: BTreeMap<&str, Vec<&Attempt>> = BTreeMap::new();
    let mut by_role: BTreeMap<&str, Usage> = BTreeMap::new();
    let mut by_model: BTreeMap<(&str, Option<&str>), Usage> = BTreeMap::new();
    let mut total = Usage::default();
    let mut failures = BTreeMap::new();
    let mut review_time = None;
    let mut retry_usage = Usage::default();
    let mut retry_spans = vec![];
    let mut reuse = ReuseSamples::default();
    let mut reuse_by_role: BTreeMap<&str, ReuseSamples> = BTreeMap::new();
    let mut exec_groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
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
        reuse.add(a);
        if is_actual_worker_attempt(a) {
            reuse_by_role.entry(role).or_default().add(a);
        }
        if a.retry_of.is_some() {
            retry_usage.add(a);
            if let Some(w) = interval(a) {
                retry_spans.push(w);
            }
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
    let mut accepted_cost = 0.0f64;
    let mut accepted_priced = 0usize;
    let mut accepted_tokens = 0u64;
    let mut accepted_metered = 0usize;
    let mut investigation_usage = Usage::default();
    let mut investigation_tasks = 0usize;
    let mut investigation_scopes: Vec<Vec<String>> = vec![];
    let mut duplicate_investigations = 0usize;
    let mut task_verify_groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut verification_attempts = 0usize;
    let mut verify_rejections_total = 0u64;
    for t in &s.tasks {
        let attempts = by_task.get(t.id.as_str()).map_or(&[][..], Vec::as_slice);
        let mut usage = Usage::default();
        let mut authors = 0usize;
        let mut has_evidence = false;
        let mut rejections = 0u64;
        let mut reviews = vec![];
        let mut reworked = false;
        let mut retry_attempts = 0usize;
        let mut retry_cost = 0.0f64;
        let mut retry_priced = 0usize;
        let mut retry_tokens = 0u64;
        let mut retry_metered = 0usize;
        for &a in attempts {
            usage.add(a);
            let review = a.kind.as_deref() == Some("review");
            if !review {
                authors += 1;
                rejections += u64::from(a.verify_rejections.unwrap_or_default());
                has_evidence |= a.outcome == Some(Outcome::Succeeded)
                    && (a.verify_log_artifact_id.is_some()
                        || a.worker_check.as_ref().is_some_and(|c| c.status == WorkerCheckStatus::Passed));
                if authors > 1 {
                    if a.retry_of.is_none() {
                        retry_usage.add(a);
                        if let Some(w) = interval(a) {
                            retry_spans.push(w);
                        }
                    }
                    retry_attempts += 1;
                    if let Some(c) = a.cost.filter(|c| c.is_finite() && *c >= 0.0) {
                        retry_cost += c;
                        retry_priced += 1;
                    }
                    let n = a.tokens.input.saturating_add(a.tokens.output).saturating_add(a.tokens.cache_read);
                    retry_tokens = retry_tokens.saturating_add(n);
                    retry_metered += usize::from(n > 0);
                }
            }
            if a.verify_ms.is_some() || a.verify_log_artifact_id.is_some() || a.verify_rejections.is_some() {
                verification_attempts += 1;
            }
            if (review || t.assign.as_ref().and_then(|a| a.role.as_deref()) == Some("reviewer"))
                && let Some(w) = interval(a)
            {
                reviews.push(w);
            }
            reworked |= a.outcome == Some(Outcome::Failed)
                || a.review_round.as_ref().is_some_and(|r| r.round > 1 || r.verdict.as_deref() == Some("rejected"));
        }
        verify_rejections_total = verify_rejections_total.saturating_add(rejections);
        if let Some(cmd) = t.spec.verify_cmd().map(str::trim).filter(|s| !s.is_empty()) {
            task_verify_groups.entry(cmd.to_string()).or_default().push(t.key.as_str());
        }
        if t.kind.as_deref() == Some("exec")
            && let Some(cmd) = t.exec.as_ref().and_then(|e| e.cmd.as_deref()).map(str::trim).filter(|s| !s.is_empty())
        {
            exec_groups.entry(cmd.to_string()).or_default().push(t.key.as_str());
        }
        let role_name = task_role(t, &roles);
        if is_investigation_task(t, &roles, s.run.exploration == Some(true)) {
            investigation_tasks += 1;
            for &a in attempts {
                investigation_usage.add(a);
            }
            let scope = investigation_scope(t);
            if !scope.is_empty() && investigation_scopes.iter().any(|prev| scopes_overlap(prev, &scope)) {
                duplicate_investigations += 1;
            }
            investigation_scopes.push(scope);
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
        if ok && usage.has_complete_cost() {
            accepted_cost += usage.cost;
            accepted_priced += 1;
        }
        if ok && usage.has_complete_tokens() {
            accepted_tokens = accepted_tokens.saturating_add(usage.tokens);
            accepted_metered += 1;
        }
        let mut row = json!({"key":t.key,"status":t.status,"authorAttempts":authors,"reviewAttempts":attempts.len()-authors,
           "retries":retry,"handoff":handoff,"verifyRejections":rejections,"firstPassAccepted":eligible.then_some(passed),
           "activeMs":active,"reviewMs":review_ms,"role":role_name,"usage":usage.value(),
           "retryUsage":{"attempts":retry_attempts,"pricedAttempts":retry_priced,
             "cost":(retry_priced>0).then_some(retry_cost),"tokenReportingAttempts":retry_metered,
             "tokens":(retry_metered>0).then_some(retry_tokens)}});
        if retry_attempts > 0 {
            row["retryUsage"]["unmeteredAttempts"] = json!(retry_attempts.saturating_sub(retry_metered));
        }
        rows.push(row);
    }
    let (approval_exposure, exposure_by_task) = downstream_approval_exposure(&s.tasks, &by_task);
    for row in &mut rows {
        if let Some(key) = row["key"].as_str()
            && let Some(ms) = exposure_by_task.get(key)
        {
            row["approvalExposureMs"] = json!(ms);
        }
    }
    let duplicate_groups = task_verify_groups.values().filter(|v| v.len() >= 2).count();
    let duplicate_tasks: usize = task_verify_groups.values().filter(|v| v.len() >= 2).map(Vec::len).sum();
    let duplicate_exec_groups = exec_groups.values().filter(|v| v.len() >= 2).count();
    let duplicate_exec_tasks: usize = exec_groups.values().filter(|v| v.len() >= 2).map(Vec::len).sum();
    let policy_tasks = s
        .run
        .verify_policy
        .as_ref()
        .map(|p| p.tasks.iter().filter(|k| s.tasks.iter().any(|t| &t.key == *k)).count())
        .unwrap_or(0);
    let reuse_by_role: BTreeMap<&str, Value> = reuse_by_role.iter().map(|(role, r)| (*role, r.value())).collect();
    let mut time = timing(spans);
    let retry_ms = duration(&merged(retry_spans));
    time["reviewMs"] = json!(review_time);
    time["retryMs"] = json!(retry_ms);
    time["timedAttempts"] = json!(s.attempts.iter().filter(|a| interval(a).is_some()).count());
    time["criticalPath"] = json!(critical_path(&keys, &deps, &weights));
    let control = s.run.ai_usage.as_ref().and_then(|ai| {
        let tokens = ai.input_tokens.saturating_add(ai.output_tokens).saturating_add(ai.cache_hit_tokens);
        (ai.calls > 0 || tokens > 0 || ai.cost > 0.0).then(
            || json!({"calls":ai.calls,"tokens":(tokens>0).then_some(tokens),"cost":(ai.cost>0.0).then_some(ai.cost)}),
        )
    });
    let mut retry_value = retry_usage.value();
    retry_value["activeMs"] = json!(retry_ms);
    let total_value = total.value();
    json!({"runId":s.run.id,"status":s.run.status,"decided":decided,"accepted":accepted,"firstPassAccepted":first,
       "firstPassWithChecks":verified,"firstPassRate":(decided>0).then(||first as f64/decided as f64),
       "retries":retries,"handoffs":handoffs,"failures":failures,"usage":total_value,"controlAi":control,
       "reuse":{
         "warmAttempts":reuse.warm,"coldAttempts":reuse.cold,"unknownAttempts":reuse.unknown,
         "warmRate":(reuse.warm+reuse.cold>0).then(||reuse.warm as f64/(reuse.warm+reuse.cold) as f64),
         "byRole":reuse_by_role},
       "retryUsage":retry_value,
       "verification":{"taskAttempts":verification_attempts,"verifyRejections":verify_rejections_total,
         "verifyMs":total.verify_ms},
       "investigation":{"tasks":investigation_tasks,"usage":investigation_usage.value()},
       "planEstimates":{
         "planBased":true,
         "note":"Estimated from plan task definitions only; not measured executions.",
         "duplicateVerifyCommandGroups":duplicate_groups,
         "duplicateVerifyTasks":duplicate_tasks,
         "estimatedDuplicateVerifyRuns":duplicate_tasks.saturating_sub(duplicate_groups),
         "convergedVerifyTasks":policy_tasks,
         "estimatedDeferredVerifyRunsSaved":policy_tasks.saturating_sub(1),
         "duplicateExecCommandGroups":duplicate_exec_groups,
         "duplicateExecTasks":duplicate_exec_tasks,
         "estimatedDuplicateExecRuns":duplicate_exec_tasks.saturating_sub(duplicate_exec_groups),
         "duplicateInvestigationTasks":duplicate_investigations},
       "approvalExposure":approval_exposure,
       "acceptance":{"acceptedTasks":accepted,"pricedTasks":accepted_priced,
         "unpricedTasks":accepted.saturating_sub(accepted_priced),
         "cost":(accepted_priced>0).then_some(accepted_cost),
         "costPerTask":(accepted_priced>0).then(||accepted_cost/accepted_priced as f64),
         "meteredTasks":accepted_metered,"unmeteredTasks":accepted.saturating_sub(accepted_metered),
         "tokens":(accepted_metered>0).then_some(accepted_tokens),
         "tokensPerTask":(accepted_metered>0).then(||accepted_tokens as f64/accepted_metered as f64)},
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
        assert!(ReuseSamples::default().value()["warmRate"].is_null());
    }
    fn iso(ms: u64) -> String {
        format!("2026-01-01T00:00:{:02}.{:03}Z", ms / 1000, ms % 1000)
    }

    fn sample_snapshot() -> RunSnapshot {
        let task =
            |id: &str, key: &str, role: Option<&str>, files: Vec<&str>, deps: Vec<&str>, verify: Option<&str>| {
                json!({
                    "id": id, "runId": "run_1", "key": key, "title": key,
                    "assign": role.map(|r| json!({"role": r})),
                    "spec": {"target":"workspace","change":"c","acceptance":"a","verify":verify},
                    "files": files, "deps": deps, "status":"succeeded", "failures":0,
                    "createdAt": iso(0), "updatedAt": iso(0)
                })
            };
        let attempt = |id: &str,
                       task: &str,
                       worker: &str,
                       kind: Option<&str>,
                       route: &str,
                       reused: bool,
                       start: u64,
                       end: u64,
                       cost: Option<f64>,
                       tokens: u64,
                       retry_of: Option<&str>,
                       approval: Option<u64>,
                       verify_ms: Option<u64>,
                       verify_log: Option<&str>,
                       verify_rej: Option<u32>| {
            json!({
                "id": id, "taskId": task, "runId":"run_1", "workerId": worker, "agent":"fake",
                "routeReason": route, "reused": reused,
                "startedAt": iso(start), "endedAt": iso(end),
                "outcome":"succeeded", "kind": kind,
                "tokens":{"input":tokens,"output":0,"cacheRead":0},
                "cost": cost, "retryOf": retry_of, "approvalWaitMs": approval,
                "verifyMs": verify_ms, "verifyLogArtifactId": verify_log,
                "verifyRejections": verify_rej
            })
        };
        let tasks = vec![
            task("ta", "a", Some("coder"), vec![], vec![], Some("cargo test --all")),
            task("tb", "b", Some("coder"), vec![], vec!["ta"], Some("cargo test --all")),
            task("tc", "c", Some("tester"), vec![], vec!["ta"], None),
            task("te", "exec1", None, vec![], vec![], None),
            task("tx", "exec2", None, vec![], vec![], None),
            task("tt", "takeover", Some("coder"), vec![], vec![], None),
            task("tr1", "research1", Some("researcher"), vec!["src/**"], vec![], None),
            task("tr2", "research2", Some("researcher"), vec!["src/a.rs"], vec![], None),
        ];
        let attempts = vec![
            attempt("a1", "ta", "w1", None, "retry", false, 0, 1000, Some(1.0), 10, None, None, None, None, Some(1)),
            attempt(
                "a2",
                "ta",
                "w1",
                None,
                "retry",
                true,
                2000,
                4000,
                Some(2.0),
                20,
                Some("a1"),
                Some(5000),
                Some(100),
                Some("v1"),
                None,
            ),
            attempt(
                "a3",
                "tb",
                "w1",
                None,
                "retry",
                true,
                10000,
                11000,
                Some(4.0),
                0,
                None,
                None,
                Some(50),
                Some("v2"),
                None,
            ),
            attempt("a4", "tc", "w2", None, "retry", false, 10000, 11000, None, 0, None, None, None, None, None),
            attempt("a5", "te", "exec", Some("exec"), "exec", false, 0, 100, None, 0, None, None, None, None, None),
            attempt(
                "a6",
                "tt",
                "coordinator",
                Some("author"),
                "coordinator_takeover",
                false,
                0,
                100,
                None,
                0,
                None,
                None,
                None,
                None,
                None,
            ),
        ];
        let workers = vec![
            json!({"id":"w1","runId":"run_1","agent":"fake","sessionKey":"run_1:w1","cwd":"/tmp",
                   "state":"idle","role":"coder","createdAt":iso(0),"lastActiveAt":iso(0)}),
            json!({"id":"w2","runId":"run_1","agent":"fake","sessionKey":"run_1:w2","cwd":"/tmp",
                   "state":"idle","role":"tester","createdAt":iso(0),"lastActiveAt":iso(0)}),
        ];
        let run = json!({
            "id":"run_1", "objective":"stats", "cwd":"/tmp",
            "coordinator":{"host":"local","hostSession":"t1","generation":1},
            "maxConcurrency":2, "status":"active",
            "verify":{"cmd":"cargo test --all"},
            "verifyPolicy":{"mode":"defer_to_run","tasks":["a","b"],"localVerify":{"a":"true","b":"true"},"command":"cargo test --all"},
            "aiUsage":{"calls":2,"inputTokens":0,"outputTokens":0,"cacheHitTokens":0,"cost":0.0},
            "createdAt":iso(0), "updatedAt":iso(12000)
        });
        let tasks_json: Vec<Value> = tasks
            .into_iter()
            .map(|mut t| {
                if t["key"] == "exec1" || t["key"] == "exec2" {
                    t["kind"] = json!("exec");
                    t["exec"] = json!({"cmd":"cargo build --all"});
                }
                t
            })
            .collect();
        serde_json::from_value(json!({
            "run": run, "tasks": tasks_json, "workers": workers, "attempts": attempts,
            "pendingMessages": [], "messages": [], "stats": {"tokens": 0, "cost": 0.0}
        }))
        .unwrap()
    }

    #[test]
    fn stats_separate_worker_reuse_unknowns_exposure_union_and_plan_estimates() {
        let out = summarize(&sample_snapshot());
        assert_eq!(out["reuse"]["warmAttempts"], 2, "{out}");
        assert_eq!(out["reuse"]["coldAttempts"], 2, "{out}");
        assert_eq!(
            out["reuse"]["unknownAttempts"], 2,
            "exec and coordinator_takeover are not worker cold samples: {out}"
        );
        assert_eq!(out["reuse"]["warmRate"], 0.5, "{out}");
        assert_eq!(out["reuse"]["byRole"]["coder"]["warmAttempts"], 2, "{out}");
        assert_eq!(out["reuse"]["byRole"]["coder"]["coldAttempts"], 1, "{out}");
        assert_eq!(out["reuse"]["byRole"]["tester"]["coldAttempts"], 1, "{out}");
        assert!(out["reuse"]["byRole"].get("exec").is_none(), "{out}");
        assert!(out["reuse"]["byRole"].get("coordinator").is_none(), "{out}");

        assert_eq!(out["retryUsage"]["attempts"], 1, "{out}");
        assert_eq!(out["retryUsage"]["cost"], 2.0, "{out}");
        assert_eq!(out["retryUsage"]["tokens"], 20, "{out}");
        assert_eq!(out["retryUsage"]["activeMs"], 2000, "{out}");

        let exp = &out["approvalExposure"];
        assert_eq!(exp["estimate"], true, "{out}");
        assert_eq!(exp["downstreamTaskExposureMs"], 10000, "{out}");
        assert_eq!(exp["downstreamUnionExposureMs"], 5000, "parallel exposure intervals union: {out}");
        assert_eq!(exp["downstreamTasks"], 2, "{out}");
        assert!(exp["note"].as_str().unwrap().contains("causal wall-clock"), "{out}");
        assert!(out.get("approvalBlockedMs").is_none(), "ambiguous wall-clock field must be gone: {out}");

        assert_eq!(out["verification"]["taskAttempts"], 3, "{out}");
        assert_eq!(out["verification"]["verifyRejections"], 1, "{out}");
        assert_eq!(out["verification"]["verifyMs"], 150, "{out}");
        assert!(out["verification"].get("estimatedDuplicateFullRuns").is_none(), "{out}");
        let plan = &out["planEstimates"];
        assert_eq!(plan["planBased"], true, "{out}");
        assert_eq!(plan["estimatedDuplicateVerifyRuns"], 1, "{out}");
        assert_eq!(plan["estimatedDeferredVerifyRunsSaved"], 1, "{out}");
        assert_eq!(plan["estimatedDuplicateExecRuns"], 1, "duplicate build estimate is explicitly plan-based: {out}");
        assert_eq!(plan["duplicateInvestigationTasks"], 1, "{out}");
        assert_eq!(out["investigation"]["tasks"], 2, "{out}");
        assert!(out["investigation"]["usage"]["tokens"].is_null(), "{out}");

        assert_eq!(out["acceptance"]["acceptedTasks"], 5, "{out}");
        assert_eq!(out["acceptance"]["pricedTasks"], 2, "{out}");
        assert_eq!(out["acceptance"]["unpricedTasks"], 3, "{out}");
        assert_eq!(out["acceptance"]["cost"], 7.0, "{out}");
        assert_eq!(out["acceptance"]["costPerTask"], 3.5, "{out}");
        assert_eq!(out["acceptance"]["meteredTasks"], 1, "{out}");
        assert_eq!(out["acceptance"]["tokens"], 30, "{out}");
        assert_eq!(out["acceptance"]["unmeteredTasks"], 4, "{out}");
        assert_eq!(out["usage"]["tokens"], 30, "{out}");
        assert_eq!(out["usage"]["tokenReportingAttempts"], 2, "{out}");
        assert_eq!(out["usage"]["unmeteredAttempts"], 4, "{out}");
        assert_eq!(out["controlAi"]["calls"], 2, "{out}");
        assert!(out["controlAi"]["tokens"].is_null(), "zero control tokens are missing, not 0: {out}");
        assert!(out["controlAi"]["cost"].is_null(), "{out}");
        assert_eq!(out["usage"]["attempts"], 6, "control AI must not be double-counted in attempt usage: {out}");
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
