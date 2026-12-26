//! Task accounting over a single pair.get snapshot.
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn role(samples: &[&Value]) -> Value {
    let mut out = json!({"samples":samples.len(),"missing":{},"missingRate":{}});
    for key in [
        "inputTokens",
        "outputTokens",
        "cachedReadTokens",
        "cacheWriteTokens",
        "deltaContextTokens",
        "contextUsed",
        "costUsd",
        "estimatedCostUsd",
    ] {
        let values: Vec<_> = samples
            .iter()
            .filter_map(|v| {
                let n = v[key].as_f64()?;
                // Older adapters serialize omitted counts as zero. A context sample
                // can have a real zero growth. Other zero counts are ambiguous.
                (n > 0.
                    || (key == "deltaContextTokens" && v["contextUsed"].as_u64().unwrap_or(0) > 0)
                    || key == "costUsd"
                    || key == "estimatedCostUsd")
                    .then_some(n)
            })
            .collect();
        let name = if key == "contextUsed" { "maxObservedContext" } else { key };
        out["missing"][name] = json!(samples.len() - values.len());
        out["missingRate"][name] =
            json!((!samples.is_empty()).then(|| (samples.len() - values.len()) as f64 / samples.len() as f64));
        out[name] = if values.is_empty() {
            Value::Null
        } else if key == "costUsd" || key == "estimatedCostUsd" {
            json!(values.iter().sum::<f64>())
        } else if key == "contextUsed" {
            json!(values.iter().copied().fold(0., f64::max) as u64)
        } else {
            json!(values.iter().sum::<f64>() as u64)
        };
    }
    // Effective cost ledger: prefers provider-reported `costUsd` per sample, falling back to
    // deterministic catalog-rate `estimatedCostUsd` when exact model + tokens were observed.
    let eff_values: Vec<f64> =
        samples.iter().filter_map(|v| v["costUsd"].as_f64().or_else(|| v["estimatedCostUsd"].as_f64())).collect();
    out["missing"]["effectiveCostUsd"] = json!(samples.len() - eff_values.len());
    out["missingRate"]["effectiveCostUsd"] =
        json!((!samples.is_empty()).then(|| (samples.len() - eff_values.len()) as f64 / samples.len() as f64));
    out["effectiveCostUsd"] = if eff_values.is_empty() { Value::Null } else { json!(eff_values.iter().sum::<f64>()) };
    let inp = out["inputTokens"].as_u64().unwrap_or(0);
    let cached = out["cachedReadTokens"].as_u64().unwrap_or(0);
    let total_prompt = inp.saturating_add(cached);
    out["cacheHitRatio"] = if total_prompt > 0 { json!(cached as f64 / total_prompt as f64) } else { Value::Null };
    out
}

fn turn_key(m: &Value) -> Option<(u64, Option<u64>)> {
    m["mainTurn"].as_u64().map(|n| (n, m["mainStartedMs"].as_u64()))
}

fn task_id(r: &Value) -> &str {
    r["taskId"].as_str().or_else(|| r["id"].as_str()).unwrap_or_default()
}

fn summarize(id: &str, records: &[&Value], shared: &BTreeSet<(u64, Option<u64>)>) -> Value {
    let mut main = Vec::new();
    let mut worker = Vec::new();
    let mut reviewer = Vec::new();
    let mut ai = Vec::new();
    let mut turns = BTreeSet::new();
    let mut shared_turns = BTreeSet::new();
    let mut rounds = Vec::new();
    let mut elapsed = 0;
    let mut auto = 0;
    let mut checks = 0;
    let mut calls = 0;
    let mut missing_meters = 0;
    let mut shared_or_partial = false;
    for r in records {
        let m = &r["meter"];
        let v = &r["verify"];
        let review = &r["review"];
        let by_main = r["byMain"] == true;
        let turn = turn_key(m);
        if m.is_null() {
            missing_meters += 1;
        }
        if let Some(n) = turn
            && shared.contains(&n)
        {
            shared_turns.insert(n);
            shared_or_partial = true;
        } else if turn.is_none_or(|n| turns.insert(n)) {
            let mut usage = m["mainUsage"].clone();
            if m["mainContextBefore"].is_null() && usage.is_object() {
                usage["deltaContextTokens"] = Value::Null;
            }
            main.push(usage);
        }
        if !by_main {
            worker.push(&r["usage"]);
        }
        if review.is_object() {
            reviewer.push(&review["usage"]);
        }
        let n = m["coreAiCalls"].as_u64().unwrap_or(0);
        calls += n;
        if n > 0 {
            ai.push(&m["coreAiUsage"]);
        }
        if v["autoRetried"] == true {
            auto += 1;
        }
        if v["ok"] == true || r["workerCheck"]["status"] == "passed" {
            checks += 1;
        }
        elapsed += r["elapsedMs"].as_u64().unwrap_or(0);
        rounds.push(json!({"dispatchId":r["id"],"delivery":m["delivery"],"status":r["status"],
            "checkoutMs":m["checkoutMs"],"decisionLatencyMs":m["decisionLatencyMs"],
            "receiptState":r["receiptState"],"reviewerProcessFailure":review["verdict"]=="error",
            "elapsedMs":r["elapsedMs"],"byMain":by_main,"verifyMs":v["durationMs"],"verified":v["ok"], "workerCheck":r["workerCheck"]["status"],
            "reviewMs":review["durationMs"],"verdict":review["verdict"],"handoff":review["handoffToMain"]==true,
            "autoRetried":v["autoRetried"]==true,"coreAiMs":m["coreAiMs"],"mainTurn":m["mainTurn"],"mainTurnMs":m["mainTurnMs"],"workerWaitMs":m["workerWaitMs"],
            "sizeBucket":super::sizing::record_size_bucket(r),"slice":r["slice"].is_object(),
            "outOfScope":r["outOfScope"].as_str().is_some_and(|s|!s.trim().is_empty()),
            "splitAdvisory":r["splitAdvisory"].is_object(),"takenOver":r["takenOver"]==true}));
    }
    let main = main.iter().collect::<Vec<_>>();
    let mut roles = json!({"main":role(&main),"worker":role(&worker),"reviewer":role(&reviewer),"coreAi":role(&ai)});
    roles["coreAi"]["calls"] = json!(calls);
    let mut costs = Vec::new();
    let mut est_costs = Vec::new();
    let mut eff_costs = Vec::new();
    let mut eff_partial = false;
    for v in roles.as_object().unwrap().values() {
        if let Some(n) = v["costUsd"].as_f64() {
            costs.push(n);
        }
        if let Some(n) = v["estimatedCostUsd"].as_f64() {
            est_costs.push(n);
        }
        if let Some(n) = v["effectiveCostUsd"].as_f64() {
            eff_costs.push(n);
        }
        if v["missing"]["costUsd"] != 0 {
            shared_or_partial = true;
        }
        if v["missing"]["effectiveCostUsd"] != 0 {
            eff_partial = true;
        }
    }
    let first = records[0];
    let last = records.last().unwrap();
    let incomplete = first["id"] != id;
    let status = first["status"].as_str().unwrap_or_default();
    let settled = super::isolation::repairable_status(status)
        || matches!(status, "merged" | "done" | "rolled_back" | "cancelled");
    let first_pass = (!incomplete && settled).then(|| {
        matches!(first["status"].as_str(), Some("merged" | "done"))
            && (first["verify"]["ok"] == true || first["workerCheck"]["status"] == "passed")
            && first["verify"]["autoRetried"] != true
    });
    let main_checks = records.iter().filter(|r| r["byMain"] == true && r["verify"].is_object()).count();
    let window = first["createdMs"]
        .as_u64()
        .zip(last["createdMs"].as_u64())
        .map(|(a, b)| b.saturating_sub(a) + last["elapsedMs"].as_u64().unwrap_or(0));
    json!({"taskId":id,"attempts":rounds,"dispatchMs":elapsed,"observedWindowMs":window,
        "firstPassVerifiedAndAccepted":first_pass,"firstAttemptMissing":incomplete,
        "verifiedRounds":checks,"autoRepairs":auto,"workerReworks":worker.len().saturating_sub(usize::from(!incomplete)),
        "mainChecks":main_checks,"takeovers":usize::from(records.iter().any(|r|r["takenOver"]==true || r["byMain"]==true)),"roles":roles,
        "reportedCostUsd":(!costs.is_empty()).then(||costs.iter().sum::<f64>()),
        "estimatedCostUsd":(!est_costs.is_empty()).then(||est_costs.iter().sum::<f64>()),
        "effectiveCostUsd":(!eff_costs.is_empty()).then(||eff_costs.iter().sum::<f64>()),
        "costIncomplete":shared_or_partial || incomplete || missing_meters>0,
        "effectiveCostIncomplete":eff_partial || !shared_turns.is_empty() || incomplete || missing_meters>0,
        "sharedMainTurns":shared_turns,"missingMeters":missing_meters})
}

/// Decision and self-report denominators are intentionally independent. An
/// automatic no-change completion is not an explicit Main acceptance.
fn collaboration(records: &[&Value], task: &Value) -> Value {
    let first = records[0];
    let final_status = records.last().and_then(|r| r["status"].as_str());
    let accepted = match final_status {
        Some("merged") => Some(true),
        Some("rejected") => Some(false),
        _ => None,
    };
    let rounds: Vec<_> = records.iter().filter(|r| r["byMain"] != true && r["status"] != "dispatching").collect();
    let revisions = task["revisions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let observed =
        task["version"].as_u64() == Some(revisions.len() as u64) && first["id"].as_str() == Some(task_id(first));
    let delivered = revisions.iter().filter(|r| r["delivered"] == true).count();
    let corrective = revisions
        .iter()
        .filter(|r| r["delivered"] == true && matches!(r["kind"].as_str(), Some("replace" | "correct")))
        .count();
    let first_accepted = accepted.and_then(|a| {
        (first["id"].as_str() == Some(task_id(first))).then_some(a && records.len() == 1 && first["byMain"] != true)
    });
    json!({
        "ownerAccepted":accepted, "firstRoundAccepted":first_accepted,
        "firstRoundWithoutSteer":first_accepted.and_then(|v| observed.then_some(v && delivered==0)),
        "deliveredSteers":observed.then_some(delivered),"correctiveSteers":observed.then_some(corrective),
        "retainedRevisions":revisions.len(),
        "workerAttempts":rounds.len(),
        "reportedPassed":rounds.iter().filter(|r|r["workerCheck"]["status"]=="passed").count(),
        "missingReports":rounds.iter().filter(|r|r["workerCheck"].is_null()).count(),
        "independentVerifications":rounds.iter().filter(|r|r["verify"].is_object()).count(),
        "reviewerErrors":rounds.iter().filter(|r|r["review"]["verdict"]=="error").count(),
        "reviewReturns":rounds.iter().filter(|r|r["review"]["verdict"]=="changes_requested").count(),
        "ownerReturns":rounds.iter().filter(|r|r["status"]=="rejected").count(),
        "reworkDispatchMs": (first["id"].as_str()==Some(task_id(first))).then(||rounds.iter().skip(1)
            .map(|r|r["elapsedMs"].as_u64()).sum::<Option<u64>>()).flatten()
    })
}

// A quiet binding is not a delivery failure. Only count notice IDs with at
// least one independently observed event. Intent requires labeled QA samples.
fn awareness_metrics(b: &Value) -> Value {
    let Some(samples) = b["awarenessSamples"].as_array() else { return Value::Null };
    let n = samples.len();
    let count = |key: &str| samples.iter().filter(|s| s[key].is_u64()).count();
    let elapsed = |start: &str, end: &str| {
        samples.iter().filter_map(|s| s[end].as_u64()?.checked_sub(s[start].as_u64()?)).collect::<Vec<_>>()
    };
    let delivered = count("deliveredMs");
    let confirmed = count("acknowledgedMs");
    json!({"observedNotices":n, "delivered":delivered,"confirmed":confirmed,
        "deliveryRate":(n>0).then(||delivered as f64/n as f64),
        "confirmationRate":(n>0).then(||confirmed as f64/n as f64),
        "confirmedBeforeDelivery":samples.iter().filter(|s|s["confirmedBeforeDelivery"]==true).count(),
        "withDispatch":count("firstDispatchMs"),
        "deliveryToConfirmationMs":elapsed("deliveredMs","acknowledgedMs"),
        "confirmationToFirstDispatchMs":elapsed("acknowledgedMs","firstDispatchMs")})
}

#[derive(Default, Clone)]
struct BucketAcc {
    attempts: u64,
    accepted: u64,
    decisions: u64,
    reworks: u64,
    takeovers: u64,
    elapsed_ms: u64,
}

fn binding_metrics(binding: &Value, tasks: &[Value], selected: bool, trimmed: bool) -> Value {
    let mut buckets: BTreeMap<&str, BucketAcc> = BTreeMap::new();
    let (mut sliced, mut with_out_of_scope, mut advisories) = (0u64, 0u64, 0u64);
    for task in tasks {
        let first_accepted = task["collaboration"]["firstRoundAccepted"].as_bool();
        let attempts = task["attempts"].as_array().map(Vec::as_slice).unwrap_or_default();
        for (idx, a) in attempts.iter().enumerate() {
            if a["slice"] == true {
                sliced += 1;
            }
            if a["outOfScope"] == true {
                with_out_of_scope += 1;
            }
            if a["splitAdvisory"] == true {
                advisories += 1;
            }
            let Some(bucket) = a["sizeBucket"].as_str() else { continue };
            let entry = buckets.entry(bucket).or_default();
            entry.attempts += 1;
            entry.elapsed_ms = entry.elapsed_ms.saturating_add(a["elapsedMs"].as_u64().unwrap_or(0));
            if idx == 0
                && let Some(accepted) = first_accepted
            {
                entry.decisions += 1;
                if accepted {
                    entry.accepted += 1;
                }
            }
            if idx > 0 {
                entry.reworks += 1;
            }
            if a["takenOver"] == true || a["byMain"] == true {
                entry.takeovers += 1;
            }
        }
    }
    let bucket_view = |key: &str| {
        let e = buckets.get(key).cloned().unwrap_or_default();
        json!({"attempts":e.attempts,"firstRoundAccepted":e.accepted,
            "firstRoundAcceptanceRate":(e.decisions>0).then(||e.accepted as f64/e.decisions as f64),
            "reworks":e.reworks,"takeovers":e.takeovers,
            "avgElapsedMs":(e.attempts>0).then(||e.elapsed_ms/e.attempts)})
    };
    let explorations = binding["explorations"].as_array().map(Vec::as_slice).unwrap_or_default();
    let usage: Vec<_> = explorations.iter().map(|sample| &sample["usage"]).collect();
    let measured = tasks.iter().filter(|t| t["costIncomplete"] == false && t["reportedCostUsd"].is_number()).count();
    let accepted = tasks.iter().filter(|t| t["collaboration"]["ownerAccepted"] == true).count();
    let decisions = tasks.iter().filter(|t| t["collaboration"]["firstRoundAccepted"].is_boolean()).count();
    let first = tasks.iter().filter(|t| t["collaboration"]["firstRoundAccepted"] == true).count();
    let complete = !selected
        && !trimmed
        && accepted > 0
        && measured == tasks.len()
        && binding["explorationsTrimmed"] != true
        && explorations.iter().all(|s| s["usage"]["costUsd"].is_number())
        && tasks
            .iter()
            .all(|t| t["attempts"].as_array().is_some_and(|a| a.iter().all(|r| r["status"] != "dispatching")));
    let unit_cost = complete.then(|| {
        (tasks.iter().filter_map(|t| t["reportedCostUsd"].as_f64()).sum::<f64>()
            + explorations.iter().filter_map(|s| s["usage"]["costUsd"].as_f64()).sum::<f64>())
            / accepted as f64
    });
    let eff_measured =
        tasks.iter().filter(|t| t["effectiveCostIncomplete"] == false && t["effectiveCostUsd"].is_number()).count();
    let eff_complete = !selected
        && !trimmed
        && accepted > 0
        && eff_measured == tasks.len()
        && binding["explorationsTrimmed"] != true
        && explorations.iter().all(|s| s["usage"]["costUsd"].is_number() || s["usage"]["estimatedCostUsd"].is_number())
        && tasks
            .iter()
            .all(|t| t["attempts"].as_array().is_some_and(|a| a.iter().all(|r| r["status"] != "dispatching")));
    let eff_unit_cost = eff_complete.then(|| {
        (tasks.iter().filter_map(|t| t["effectiveCostUsd"].as_f64()).sum::<f64>()
            + explorations
                .iter()
                .filter_map(|s| s["usage"]["costUsd"].as_f64().or_else(|| s["usage"]["estimatedCostUsd"].as_f64()))
                .sum::<f64>())
            / accepted as f64
    });
    json!({"awarenessAcrossBinding":awareness_metrics(binding),"acceptedTasks":accepted,"firstRoundDecisions":decisions,"firstRoundAccepted":first,
        "firstRoundAcceptanceRate":(decisions>0).then(||first as f64/decisions as f64),
        "tasksWithCompleteDispatchCost":measured,"taskCostCoverage":(!tasks.is_empty()).then(||measured as f64/tasks.len() as f64),
        "retainedCostPerAcceptedTaskUsd":unit_cost,
        "tasksWithCompleteEffectiveCost":eff_measured,
        "effectiveCostPerAcceptedTaskUsd":eff_unit_cost,
        "exploreAcrossBinding":{"attempts":explorations.len(),"trimmed":binding["explorationsTrimmed"]==true,
            "worker":explorations.iter().filter(|s|s["mode"]=="worker").count(),
            "failed":explorations.iter().filter(|s|s["ok"]==false).count(),
            "elapsedMs":explorations.iter().map(|s|s["elapsedMs"].as_u64()).sum::<Option<u64>>(),
            "usage":role(&usage)},
        "bySizeBucket":{"small":bucket_view("small"),"medium":bucket_view("medium"),"large":bucket_view("large")},
        "slicing":{"slicedDispatches":sliced,"withOutOfScope":with_out_of_scope,"oversizedAdvisories":advisories}})
}

pub(crate) fn stats(resp: &Value, selected: Option<&str>) -> Result<Value, String> {
    let b = &resp["binding"];
    if b.is_null() {
        return Err("no pair binding".into());
    }
    let mut tasks: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut owners = BTreeMap::new();
    let mut shared = BTreeSet::new();
    let mut shared_usage = BTreeMap::new();
    let mut completed = 0;
    for r in b["history"].as_array().into_iter().flatten() {
        let Some(id) = r["id"].as_str() else { continue };
        if !ids.insert(id) {
            continue;
        }
        if r["status"] != "dispatching" {
            completed += 1;
        }
        let task = task_id(r);
        if let Some(turn) = turn_key(&r["meter"])
            && owners.insert(turn, task).is_some_and(|prev| prev != task)
        {
            shared.insert(turn);
            shared_usage.insert(turn, &r["meter"]["mainUsage"]);
        }
        tasks.entry(task).or_default().push(r);
    }
    if let Some(id) = selected
        && !tasks.contains_key(id)
    {
        return Err("task not in retained history".into());
    }
    let result = tasks
        .iter()
        .filter(|(id, _)| selected.is_none_or(|s| s == **id))
        .map(|(id, records)| {
            let mut item = summarize(id, records, &shared);
            item["collaboration"] = collaboration(records, &b["tasks"][*id]);
            let mut metrics = super::dialogue::Metrics::default();
            let workers = records.iter().filter(|a| a["byMain"] != true);
            for r in workers.clone() {
                if let Ok(messages) = serde_json::from_value::<Vec<super::mailbox::PairMessage>>(r["messages"].clone())
                {
                    metrics.observe(&messages);
                }
            }
            metrics.attempts(workers.filter_map(|r| r["task"].as_str().map(|t| (t, r["resumedFrom"].is_string()))));
            item["mailbox"] = json!(metrics);
            item["mailbox"]["unresolved"] = if b["mailbox"]["dispatchId"] == records.last().unwrap()["id"] {
                b["mailbox"]["unresolved"].clone()
            } else {
                json!(0)
            };
            item
        })
        .collect::<Vec<_>>();
    let trimmed = b["totalDispatches"].as_u64().unwrap_or(0) > completed;
    let metrics = binding_metrics(b, &result, selected.is_some(), trimmed);
    Ok(json!({"mainAddr":resp["mainAddr"],"tasks":result,"metrics":metrics,
        "historyTrimmed":b["totalDispatches"].as_u64().unwrap_or(0)>completed,
        "sharedMainAcrossBinding":role(&shared_usage.into_values().collect::<Vec<_>>()),
        "coverage":"Retained dispatches. Awareness rates cover up to 32 notices with observed delivery, confirmation or dispatch. Missing callbacks without other evidence are unobservable. Confirmation is not authorization. Explore samples cover the binding and are not attributed to individual tasks. Decision latency includes idle time. Main covers dispatching ACP turns or terminal dispatch windows. Counts are reported subtotals. Null and missing counts include ambiguous zeroes."}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_stats_keep_confirmation_without_delivery_and_missing_times_distinct() {
        assert_eq!(awareness_metrics(&json!({})), Value::Null);
        let m = awareness_metrics(&json!({"awarenessSamples":[
            {"deliveredMs":100,"acknowledgedMs":110,"firstDispatchMs":135},
            {"acknowledgedMs":200,"confirmedBeforeDelivery":true},
            {"deliveredMs":300}
        ]}));
        assert_eq!(m["delivered"], 2);
        assert_eq!(m["confirmed"], 2);
        assert_eq!(m["confirmedBeforeDelivery"], 1);
        assert_eq!(m["deliveryToConfirmationMs"], json!([10]));
        assert_eq!(m["confirmationToFirstDispatchMs"], json!([25]));
    }

    #[test]
    fn stats_separate_worker_reports_from_owner_acceptance_and_unknowns() {
        let r = json!({"binding":{"history":[
            {"id":"a","taskId":"a","status":"merged","workerCheck":{"status":"passed"}},
            {"id":"a","taskId":"a","status":"merged","workerCheck":{"status":"passed"}},
            {"id":"b","taskId":"b","status":"rejected","workerCheck":{"status":"passed"}},
            {"id":"c","taskId":"b","status":"merged","review":{"verdict":"approved"}},
            {"id":"d","taskId":"d","status":"done"}
        ],"tasks":{"a":{"version":0}}, "explorations":[{"mode":"worker","ok":false,"elapsedMs":300}] }});
        let result = stats(&r, None).unwrap();
        let metrics = &result["metrics"];
        assert_eq!(metrics["acceptedTasks"], 2);
        assert_eq!(metrics["firstRoundAcceptanceRate"], 0.5);
        assert_eq!(metrics["retainedCostPerAcceptedTaskUsd"], Value::Null);
        assert_eq!(metrics["exploreAcrossBinding"]["failed"], 1);
        assert_eq!(metrics["exploreAcrossBinding"]["usage"]["costUsd"], Value::Null);
        let first = &result["tasks"][0]["collaboration"];
        assert_eq!(first["reportedPassed"], 1);
        assert_eq!(first["independentVerifications"], 0);
        assert_eq!(first["firstRoundWithoutSteer"], true);
        assert_eq!(result["tasks"][1]["collaboration"]["deliveredSteers"], Value::Null);
        assert_eq!(result["tasks"][1]["collaboration"]["missingReports"], 1);
    }

    #[test]
    fn worker_checks_count_only_reported_passes() {
        for (status, passed) in [("skipped", false), ("failed", false), ("passed", true)] {
            let record = json!({"id":"a","status":"merged","workerCheck":{"status":status}});
            let s = stats(&json!({"binding":{"history":[record]}}), None).unwrap();
            let task = &s["tasks"][0];
            assert_eq!(task["firstPassVerifiedAndAccepted"], passed);
            assert_eq!(task["verifiedRounds"], usize::from(passed));
        }
    }

    #[test]
    fn task_costs_and_turns_do_not_double_count() {
        let a = json!({"id":"d","taskId":"d","status":"rejected","usage":{"costUsd":1,"inputTokens":12},
            "verify":{"autoRetried":true,"ok":true},"review":{"usage":{"costUsd":2}},
            "meter":{"mainTurn":3,"mainUsage":{"inputTokens":10,"costUsd":3},"coreAiCalls":1,"coreAiUsage":{"inputTokens":40}}});
        let b = json!({"id":"e","taskId":"d","status":"merged","byMain":true,"meter":{"mainTurn":3,"mainUsage":{"inputTokens":10,"costUsd":3}}});
        let result = stats(&json!({"binding":{"history":[a,a,b]}}), None).unwrap();
        let t = &result["tasks"][0];
        assert_eq!(t["attempts"].as_array().unwrap().len(), 2);
        assert_eq!(t["reportedCostUsd"], 6.);
        assert_eq!(t["roles"]["main"]["inputTokens"], 10);
        assert_eq!(t["roles"]["coreAi"]["inputTokens"], 40);
        assert_eq!(t["roles"]["coreAi"]["missing"]["costUsd"], 1);
        assert_eq!(t["firstPassVerifiedAndAccepted"], false);
        assert_eq!(t["autoRepairs"], 1);
        assert_eq!(t["takeovers"], 1);
        assert_eq!(t["mainChecks"], 0);
        assert_eq!(t["workerReworks"], 0);
        let result =
            stats(&json!({"binding":{"totalDispatches":9,"history":[a,b,{"id":"x","meter":a["meter"]}]}}), Some("d"))
                .unwrap();
        assert_eq!(result["historyTrimmed"], true);
        assert_eq!(result["sharedMainAcrossBinding"]["inputTokens"], 10);
        assert_eq!(result["tasks"][0]["reportedCostUsd"], 3.);
    }

    #[test]
    fn mcp_plan_and_stats_use_only_get() {
        let snapshot = json!({"bound":true,"binding":{
            "status":"ready","spec":{"reviewer":{"enabled":true}},
            "activeTask":{"dispatchId":"d","phase":"taken_over","nextActions":["finish","rollback"]},
            "takeover":{"taskId":"t","dispatchId":"d","findings":["large"]},
            "reviewHandoffTurn":0,"consecutiveFailures":2,"history":[]
        }});
        for action in ["plan", "stats"] {
            let result = crate::pair::mcp_tool::invoke(
                Some("a1"),
                json!({"action":action,"risk":"high","files_hint":["auth.rs"],"verify_cmd":"exit 1",
                    "new_task":true,"main":"a2","on":"host"}),
                &|method, params| {
                    assert_eq!(method, "pair.get");
                    assert_eq!(params, json!({"main":"a2","caller":"a1","on":"host"}));
                    Ok(snapshot.clone())
                },
            )
            .unwrap();
            if action == "plan" {
                assert_eq!(result, crate::pair::report::status(&snapshot));
                assert!(result.get("action").is_none());
                let b = &result["binding"];
                assert_eq!(b["reviewerEnabled"], true);
                assert_eq!(b["takeover"], json!({"taskId":"t","dispatchId":"d"}));
                assert_eq!(b["reviewHandoffTurn"], 0);
                assert_eq!(b["activeTask"]["nextActions"], json!(["finish", "rollback"]));
            } else {
                assert_eq!(result["tasks"], json!([]));
            }
        }
    }
    #[test]
    fn stats_bucket_sizes_and_slicing_metrics() {
        let r = json!({"binding":{"history":[
            {"id":"a","taskId":"a","status":"merged","workerCheck":{"status":"passed"},"elapsedMs":100,
             "sizeMetrics":{"bucket":"small","filesChanged":1,"linesAdded":5,"linesDeleted":0,"taskBytes":10}},
            {"id":"b1","taskId":"b1","status":"changes_requested","elapsedMs":200,"takenOver":false,
             "sizeMetrics":{"bucket":"large","filesChanged":12,"linesAdded":400,"linesDeleted":100,"taskBytes":10},
             "slice":{"index":1,"total":2},"outOfScope":"no docs","splitAdvisory":{"level":"oversized","score":7,"reasons":[],"hint":"split"}},
            {"id":"b2","taskId":"b1","status":"merged","workerCheck":{"status":"passed"},"elapsedMs":400,"takenOver":true,
             "sizeMetrics":{"bucket":"large","filesChanged":10,"linesAdded":50,"linesDeleted":10,"taskBytes":10}},
            {"id":"c","taskId":"c","status":"done","elapsedMs":300,
             "files":[{"path":"a","added":150,"deleted":0},{"path":"b","added":100,"deleted":0}]}
        ],"tasks":{"a":{"version":0},"b1":{"version":0},"c":{"version":0}}}});
        let result = stats(&r, None).unwrap();
        let m = &result["metrics"];
        let small = &m["bySizeBucket"]["small"];
        assert_eq!(small["attempts"], 1);
        assert_eq!(small["firstRoundAccepted"], 1);
        assert_eq!(small["firstRoundAcceptanceRate"], 1.0);
        assert_eq!(small["reworks"], 0);
        assert_eq!(small["avgElapsedMs"], 100);
        let large = &m["bySizeBucket"]["large"];
        assert_eq!(large["attempts"], 2);
        assert_eq!(large["firstRoundAccepted"], 0);
        assert_eq!(large["firstRoundAcceptanceRate"], 0.0);
        assert_eq!(large["reworks"], 1);
        assert_eq!(large["takeovers"], 1);
        assert_eq!(large["avgElapsedMs"], 300);
        // Legacy record with files only falls back to medium (2 files, 250 lines).
        assert_eq!(m["bySizeBucket"]["medium"]["attempts"], 1);
        assert_eq!(m["bySizeBucket"]["medium"]["avgElapsedMs"], 300);
        assert_eq!(m["slicing"]["slicedDispatches"], 1);
        assert_eq!(m["slicing"]["withOutOfScope"], 1);
        assert_eq!(m["slicing"]["oversizedAdvisories"], 1);
    }

    #[test]
    fn stats_compute_cache_hit_ratio_and_effective_cost_preserving_reported_cost_separation() {
        let r = json!({"mainAddr":"t1","totalDispatches":1,"binding":{"totalDispatches":1,"history":[
            {"id":"t1","taskId":"t1","status":"merged","workerCheck":{"status":"passed"},"elapsedMs":120,
             "usage":{"inputTokens":20_000,"cachedReadTokens":80_000,"cacheWriteTokens":10_000,"outputTokens":5_000,"estimatedCostUsd":0.165,"model":"claude-sonnet-4-5"},
             "meter":{"delivery":"merged","mainTurn":1,"mainUsage":{"inputTokens":10_000,"cachedReadTokens":30_000,"outputTokens":2_000,"costUsd":0.069},"coreAiCalls":0}}
        ],"tasks":{"t1":{"version":0}}}});
        let out = stats(&r, None).unwrap();
        let task = &out["tasks"][0];
        // Provider-reported cost covers only main ($0.069); worker only has estimatedCostUsd ($0.165).
        assert!((task["reportedCostUsd"].as_f64().unwrap() - 0.069).abs() < 1e-8);
        assert_eq!(
            task["costIncomplete"], true,
            "strict reportedCostUsd stays incomplete when worker has estimate only"
        );
        assert!((task["estimatedCostUsd"].as_f64().unwrap() - 0.165).abs() < 1e-8);
        assert!((task["effectiveCostUsd"].as_f64().unwrap() - 0.234).abs() < 1e-8);
        assert_eq!(task["effectiveCostIncomplete"], false);
        assert!((task["roles"]["worker"]["cacheHitRatio"].as_f64().unwrap() - 0.8).abs() < 1e-8);
        assert!((out["metrics"]["effectiveCostPerAcceptedTaskUsd"].as_f64().unwrap() - 0.234).abs() < 1e-8);
    }
}
