//! Client-side decisions and accounting over a single pair.get snapshot.
use super::types::REWORK_CIRCUIT_BREAKER_LIMIT;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Normal,
    High,
    #[default]
    Unknown,
}

pub(super) fn path_risk(path: &str) -> Option<&'static str> {
    let name = path.to_lowercase();
    [
        "auth",
        "permission",
        "secret",
        "security",
        "crypto",
        "migration",
        "schema",
        "concurr",
        "sandbox",
        "payment",
        "credential",
        "token",
        "rollback",
        "retention",
        "persist",
        "cleanup",
        "delete",
        "revert",
    ]
    .into_iter()
    .find(|word| name.contains(word))
}

pub(crate) fn plan(response: &Value, risk: Risk, files: &[String], new_task: bool) -> Value {
    let b = &response["binding"];
    let a = &b["activeTask"];

    let last = b["history"].as_array().and_then(|h| h.last()).unwrap_or(&Value::Null);
    let phase = a["phase"].as_str().or_else(|| last["status"].as_str()).unwrap_or("");
    let sensitive = files.iter().any(|p| path_risk(p).is_some());
    let repair = !new_task && super::isolation::repairable_status(phase);
    let reviewer = b["spec"]["reviewer"]["enabled"] == true;
    let high = risk == Risk::High || sensitive || repair;
    let (action, reason) = if !b["pendingPermission"].is_null()
        || !b["pendingQuestion"].is_null()
        || (phase == "blocked" && !b["activeDispatchId"].is_null())
    {
        ("resolve", "blocked")
    } else if !b["activeDispatchId"].is_null() || matches!(phase, "dispatching" | "reviewing" | "finishing") {
        ("wait", "active_dispatch")
    } else if phase == "pending" {
        ("inspect", "pending_candidate")
    } else if !b["takeover"].is_null() {
        ("finish", "main_owns_checkout")
    } else if !new_task
        && (!b["reviewHandoffTurn"].is_null()
            || (repair && last["review"]["handoffToMain"] == true)
            || (b["consecutiveFailures"].as_u64().unwrap_or(0) >= u64::from(REWORK_CIRCUIT_BREAKER_LIMIT)
                && !matches!(phase, "merged" | "rolled_back" | "done" | "applied")))
    {
        ("takeover", "handoff_or_repeated_failure")
    } else if risk == Risk::Low && files.len() == 1 && !high {
        ("direct", "single_low_risk_file")
    } else if b.is_null() {
        ("bind", "no_worker")
    } else if risk == Risk::Unknown && !high {
        ("explore", "clarify_scope")
    } else if high {
        ("implement_review", if repair { "rework" } else { "high_risk" })
    } else {
        ("implement", "bounded_and_verifiable")
    };
    json!({"action":action,"reason":reason,"dispatchId":a["dispatchId"],"phase":a["phase"],
        "reviewerEnabled":reviewer,"reviewMode":(action=="implement_review").then_some("force"),
        "riskSignals": files.iter().filter_map(|p| path_risk(p)).collect::<BTreeSet<_>>(),
        "needsReviewer":action=="implement_review"&&!reviewer,
        "requiresSandboxedAcpAndBwrap":false,"advisory":true})
}

fn role(samples: &[&Value]) -> Value {
    let mut out = json!({"samples":samples.len(),"missing":{},"missingRate":{}});
    for key in ["inputTokens", "outputTokens", "cachedReadTokens", "deltaContextTokens", "contextUsed", "costUsd"] {
        let values: Vec<_> = samples
            .iter()
            .filter_map(|v| {
                let n = v[key].as_f64()?;
                // Older adapters serialize omitted counts as zero. A context sample
                // can have a real zero growth. Other zero counts are ambiguous.
                (n > 0.
                    || (key == "deltaContextTokens" && v["contextUsed"].as_u64().unwrap_or(0) > 0)
                    || key == "costUsd")
                    .then_some(n)
            })
            .collect();
        let name = if key == "contextUsed" { "maxObservedContext" } else { key };
        out["missing"][name] = json!(samples.len() - values.len());
        out["missingRate"][name] =
            json!((!samples.is_empty()).then(|| (samples.len() - values.len()) as f64 / samples.len() as f64));
        out[name] = if values.is_empty() {
            Value::Null
        } else if key == "costUsd" {
            json!(values.iter().sum::<f64>())
        } else if key == "contextUsed" {
            json!(values.iter().copied().fold(0., f64::max) as u64)
        } else {
            json!(values.iter().sum::<f64>() as u64)
        };
    }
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
            "autoRetried":v["autoRetried"]==true,"coreAiMs":m["coreAiMs"],"mainTurn":m["mainTurn"],"mainTurnMs":m["mainTurnMs"],"workerWaitMs":m["workerWaitMs"]}));
    }
    let main = main.iter().collect::<Vec<_>>();
    let mut roles = json!({"main":role(&main),"worker":role(&worker),"reviewer":role(&reviewer),"coreAi":role(&ai)});
    roles["coreAi"]["calls"] = json!(calls);
    let mut costs = Vec::new();
    for v in roles.as_object().unwrap().values() {
        if let Some(n) = v["costUsd"].as_f64() {
            costs.push(n);
        }
        if v["missing"]["costUsd"] != 0 {
            shared_or_partial = true;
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
        "costIncomplete":shared_or_partial || incomplete || missing_meters>0,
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

fn binding_metrics(binding: &Value, tasks: &[Value], selected: bool, trimmed: bool) -> Value {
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
    json!({"acceptedTasks":accepted,"firstRoundDecisions":decisions,"firstRoundAccepted":first,
        "firstRoundAcceptanceRate":(decisions>0).then(||first as f64/decisions as f64),
        "tasksWithCompleteDispatchCost":measured,"taskCostCoverage":(!tasks.is_empty()).then(||measured as f64/tasks.len() as f64),
        "retainedCostPerAcceptedTaskUsd":unit_cost,
        "exploreAcrossBinding":{"attempts":explorations.len(),"trimmed":binding["explorationsTrimmed"]==true,
            "worker":explorations.iter().filter(|s|s["mode"]=="worker").count(),
            "failed":explorations.iter().filter(|s|s["ok"]==false).count(),
            "elapsedMs":explorations.iter().map(|s|s["elapsedMs"].as_u64()).sum::<Option<u64>>(),
            "usage":role(&usage)}})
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
            item
        })
        .collect::<Vec<_>>();
    let trimmed = b["totalDispatches"].as_u64().unwrap_or(0) > completed;
    let metrics = binding_metrics(b, &result, selected.is_some(), trimmed);
    Ok(json!({"mainAddr":resp["mainAddr"],"tasks":result,"metrics":metrics,
        "historyTrimmed":b["totalDispatches"].as_u64().unwrap_or(0)>completed,
        "sharedMainAcrossBinding":role(&shared_usage.into_values().collect::<Vec<_>>()),
        "coverage":"Retained dispatches. Explore samples cover the binding and are not attributed to individual tasks. Decision latency includes idle time. Main covers dispatching ACP turns or terminal dispatch windows. Counts are reported subtotals. Null and missing counts include ambiguous zeroes."}))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn decisions_prioritize_blockers_and_handoff() {
        let p = |b: Value, risk| plan(&json!({"binding":b}), risk, &["one.rs".into()], false)["action"].clone();
        assert_eq!(p(json!({}), Risk::Low), "direct");
        assert_eq!(p(json!({}), Risk::Unknown), "explore");
        assert_eq!(p(json!({}), Risk::Normal), "implement");
        assert_eq!(p(json!({}), Risk::High), "implement_review");
        assert_eq!(p(json!({"consecutiveFailures":2}), Risk::Low), "takeover");
        assert_eq!(p(json!({"reviewHandoffTurn":0}), Risk::Low), "takeover");
        assert_eq!(p(json!({"reviewHandoffTurn":3,"pendingQuestion":{}}), Risk::Low), "resolve");
        assert_eq!(p(json!({"activeTask":{"phase":"rejected"}}), Risk::Low), "implement_review");
        assert_eq!(p(json!({"activeDispatchId":"running"}), Risk::Normal), "wait");
        assert_eq!(p(json!({"takeover":{}}), Risk::Low), "finish");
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
    fn mcp_advice_and_stats_use_only_get() {
        for action in ["plan", "stats"] {
            let result = crate::pair::mcp_tool::invoke(
                Some("a1"),
                json!({"action":action,"risk":"high","verify_cmd":"exit 1"}),
                &|method, params| {
                    assert_eq!(method, "pair.get");
                    assert!(params.get("verifyCmd").is_none());
                    assert_eq!(params["caller"], "a1");
                    Ok(json!({"binding":{"history":[]}}))
                },
            )
            .unwrap();
            if action == "plan" {
                assert_eq!(result["action"], "implement_review");
            } else {
                assert_eq!(result["tasks"], json!([]));
            }
        }
    }
}
