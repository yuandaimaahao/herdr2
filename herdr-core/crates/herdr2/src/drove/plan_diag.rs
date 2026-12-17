//! Pure, bounded advisory diagnostics for `h2 drove plan --dry-run` previews.
//! Deterministic, read-only and additive: a valid plan stays valid, output is capped,
//! and nothing here mutates tasks or configuration.

use super::types::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Above this task count the order-sensitive analyses are skipped outright (and the
/// preview says so); the remaining checks stay linear and cheap.
const MAX_ORDER_ANALYSIS_TASKS: usize = 256;
/// Declared files considered per task (advisory scope only).
const MAX_FILES_PER_TASK: usize = 16;
/// Hard cap on emitted warnings keeps preview output bounded.
const MAX_WARNINGS: usize = 20;

/// One advisory warning: a stable kind, the involved task keys and a short reason.
/// Details never echo raw commands or full paths.
fn warning(kind: &str, keys: Vec<String>, detail: String) -> Value {
    json!({ "kind": kind, "taskKeys": keys, "detail": detail })
}

/// A task that can write: exec always; otherwise any role except readonly (isolated or
/// not — readonly stays read-only even when isolated). Templates expand later, so they
/// are judged through their children instead.
fn is_writer(task: &Task, cfg: &DroveConfig) -> bool {
    if task.template == Some(true) {
        return false;
    }
    if task.kind.as_deref() == Some("exec") {
        return true;
    }
    let role = task.assign.as_ref().and_then(|a| a.role.as_deref());
    super::config::role_spec_for(cfg, role).2 != RoleAccessMode::Readonly
}

/// Normalized advisory scope entry: `./`-stripped, backslashes unified, no trailing
/// slash. Normalization happens exactly once, here.
fn norm_entry(entry: &str) -> String {
    entry.trim().trim_start_matches("./").replace('\\', "/").trim_end_matches('/').to_string()
}

/// Bounded, pre-normalized declared scope for overlap analysis.
fn bounded_files(task: &Task) -> Vec<String> {
    task.files.iter().map(|f| norm_entry(f)).filter(|f| !f.is_empty()).take(MAX_FILES_PER_TASK).collect()
}

/// Obvious overlap of two already-normalized entries, including directory globs: equal
/// entries, a `dir/**` glob covering the other entry, or a bare directory prefix.
fn entries_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a == "**" || b == "**" {
        return true;
    }
    fn dir_of(e: &str) -> &str {
        e.strip_suffix("/**").unwrap_or(e)
    }
    let covers =
        |dir: &str, other: &str| !dir.contains(['*', '?']) && (dir == other || other.starts_with(&format!("{dir}/")));
    covers(dir_of(a), b) || covers(dir_of(b), a)
}

fn scopes_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| b.iter().any(|y| entries_overlap(x, y)))
}

/// Wildcard-stripped literal form of a declared entry for the sensitive-path check.
/// Segments written without wildcards stay verbatim, so real dotfiles (`.env`,
/// `.github/**`) keep their signal; wildcard segments survive only when stripping
/// leaves a meaningful literal (`v*` -> `v`), never a glob artifact (`src/*` ->
/// `src/.rs`). Entries that reduce to nothing are not judged.
fn literal_for_risk(entry: &str) -> Option<String> {
    let segments: Vec<String> = norm_entry(entry)
        .split('/')
        .filter_map(|seg| {
            if !seg.contains(['*', '?']) {
                // Written literally: real dotfiles (`.env`, `.github`) are kept as-is.
                Some(seg.to_string())
            } else {
                // Glob artifact only when stripping leaves nothing or a dot-prefix.
                let stripped = seg.replace(['*', '?'], "");
                (!stripped.is_empty() && !stripped.starts_with('.')).then_some(stripped)
            }
        })
        .collect();
    (!segments.is_empty()).then(|| segments.join("/"))
}

/// Ancestor bitsets: `anc[i]` holds every task index that must finish before `i`.
/// DFS with memoization handles forward references (a task may depend on one declared
/// later in the same batch); cycles were already rejected by graph validation.
fn ancestor_sets(tasks: &[Task]) -> Vec<Vec<bool>> {
    let index: BTreeMap<&str, usize> = tasks.iter().enumerate().map(|(i, t)| (t.id.as_str(), i)).collect();
    let adj: Vec<Vec<usize>> =
        tasks.iter().map(|t| t.deps.iter().filter_map(|d| index.get(d.as_str()).copied()).collect()).collect();
    let mut memo: Vec<Option<Vec<bool>>> = vec![None; tasks.len()];
    let mut on_stack = vec![false; tasks.len()];
    fn visit(i: usize, adj: &[Vec<usize>], memo: &mut Vec<Option<Vec<bool>>>, on_stack: &mut Vec<bool>) -> Vec<bool> {
        if let Some(done) = memo[i].clone() {
            return done;
        }
        if on_stack[i] {
            return Vec::new();
        }
        on_stack[i] = true;
        let mut set = vec![false; adj.len()];
        for &j in &adj[i] {
            set[j] = true;
            for (k, before) in visit(j, adj, memo, on_stack).into_iter().enumerate() {
                if before {
                    set[k] = true;
                }
            }
        }
        on_stack[i] = false;
        memo[i] = Some(set.clone());
        set
    }
    (0..tasks.len()).map(|i| visit(i, &adj, &mut memo, &mut on_stack)).collect()
}

fn is_investigation_task(task: &Task, cfg: &DroveConfig) -> bool {
    if task.kind.as_deref() == Some("exec") || task.template == Some(true) {
        return false;
    }
    let role = task.assign.as_ref().and_then(|a| a.role.as_deref());
    role.is_some_and(|r| r.trim().eq_ignore_ascii_case("researcher"))
        || super::config::role_spec_for(cfg, role).2 == RoleAccessMode::Readonly
}

/// Advisory warnings for a validated dry-run task set.
pub(super) fn dry_run_warnings(tasks: &[Task], cfg: &DroveConfig) -> Vec<Value> {
    dry_run_warnings_with_policy(tasks, cfg, None)
}

/// Same diagnostics with knowledge of an explicit verification-convergence policy so
/// already-converged duplicate verification groups are not recommended again.
pub(super) fn dry_run_warnings_with_policy(
    tasks: &[Task],
    cfg: &DroveConfig,
    verify_policy: Option<&VerifyPolicy>,
) -> Vec<Value> {
    let mut warnings: Vec<Value> = Vec::new();
    let policy_tasks: BTreeSet<&str> =
        verify_policy.map(|p| p.tasks.iter().map(String::as_str).collect()).unwrap_or_default();
    let policy_cmd = verify_policy.and_then(|p| p.command.as_deref()).map(str::trim);

    // Repeated independent verify commands: same non-empty command on several tasks.
    // The command itself is never echoed.
    let mut verify_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in tasks {
        if let Some(cmd) = t.spec.verify_cmd()
            && !cmd.trim().is_empty()
        {
            verify_groups.entry(cmd.trim().to_string()).or_default().push(t.key.clone());
        }
    }
    for (cmd, keys) in verify_groups {
        if keys.len() >= 2 {
            if policy_cmd == Some(cmd.as_str()) && keys.iter().all(|k| policy_tasks.contains(k.as_str())) {
                continue;
            }
            // Bounded keys: cap the list and say how many more exist.
            let shown: Vec<String> = keys.iter().take(16).cloned().collect();
            let extra = keys.len() - shown.len();
            let extra_note = if extra > 0 { format!(" (+{extra} more)") } else { String::new() };
            warnings.push(warning(
                "duplicate_verify_command",
                shown,
                format!(
                    "{} tasks run the same independent verify command; configure verifyPolicy.tasks with localVerify or verifyMode `both` to run the full command once at final Run verification, or share an upstream check / split per scope{extra_note}",
                    keys.len()
                ),
            ));
        }
    }

    // Repeated exec/build commands are duplicated work even when verify commands differ.
    let mut exec_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for t in tasks {
        if t.kind.as_deref() != Some("exec") || t.template == Some(true) {
            continue;
        }
        let Some(cmd) = t.exec.as_ref().and_then(|e| e.cmd.as_deref()).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        exec_groups.entry(cmd.to_string()).or_default().push(t.key.clone());
    }
    for keys in exec_groups.into_values() {
        if keys.len() >= 2 {
            let shown: Vec<String> = keys.iter().take(16).cloned().collect();
            let extra = keys.len() - shown.len();
            let extra_note = if extra > 0 { format!(" (+{extra} more)") } else { String::new() };
            warnings.push(warning(
                "duplicate_exec_command",
                shown,
                format!(
                    "{} exec tasks run the same command; converge repeated build/setup into one task and let dependents consume its artifact or shared contract{extra_note}",
                    keys.len()
                ),
            ));
        }
    }

    // Shared read-only investigation should reuse one result instead of repeating reads.
    let investigations: Vec<&Task> = tasks.iter().filter(|t| is_investigation_task(t, cfg)).collect();
    for i in 0..investigations.len() {
        for j in (i + 1)..investigations.len() {
            let a = investigations[i];
            let b = investigations[j];
            let files_a = bounded_files(a);
            let files_b = bounded_files(b);
            let same_target = !a.spec.target.trim().is_empty()
                && a.spec.target.trim() != "workspace"
                && a.spec.target.trim() == b.spec.target.trim();
            if scopes_overlap(&files_a, &files_b) || same_target {
                warnings.push(warning(
                    "shared_investigation",
                    vec![a.key.clone(), b.key.clone()],
                    "read-only investigation tasks overlap; share one researcher/explore result, add a dependency, or publish findings through a contract instead of repeating the investigation".into(),
                ));
            }
        }
    }

    // Sensitive declared paths without an adversarial review. Counts only — the
    // details never echo the declared paths themselves.
    for t in tasks {
        if t.review.is_some() || t.files.is_empty() {
            continue;
        }
        let hits = t
            .files
            .iter()
            .take(MAX_FILES_PER_TASK)
            .filter(|f| {
                literal_for_risk(f)
                    .is_some_and(|lit| super::approval::sensitive_declared_path(&lit.to_ascii_lowercase()))
            })
            .count();
        if hits > 0 {
            warnings.push(warning(
                "sensitive_path_without_review",
                vec![t.key.clone()],
                format!(
                    "declares {hits} sensitive path(s) by the shared risk criteria but has no task review configured; add an independent task review or list it under goal.individualPaths for individual approval"
                ),
            ));
        }
    }

    if tasks.len() > MAX_ORDER_ANALYSIS_TASKS {
        warnings.push(warning(
            "order_analysis_skipped",
            Vec::new(),
            format!("plan has {} tasks; overlap and ordering diagnostics skipped", tasks.len()),
        ));
    } else if tasks.len() >= 2 {
        let anc = ancestor_sets(tasks);
        let writers: Vec<Option<Vec<String>>> =
            tasks.iter().map(|t| is_writer(t, cfg).then(|| bounded_files(t))).collect();
        for i in 0..tasks.len() {
            let Some(files_i) = writers[i].as_ref() else { continue };
            if files_i.is_empty() {
                continue;
            }
            for j in (i + 1)..tasks.len() {
                let Some(files_j) = writers[j].as_ref() else { continue };
                if files_j.is_empty() || !scopes_overlap(files_i, files_j) {
                    continue;
                }
                let keys = vec![tasks[i].key.clone(), tasks[j].key.clone()];
                if anc[i][j] || anc[j][i] {
                    warnings.push(warning(
                        "serial_same_files",
                        keys,
                        "ordered tasks write the same declared files; merge them into one task or split the file scopes while keeping the dependency to avoid repeated handoffs".into(),
                    ));
                } else {
                    warnings.push(warning(
                        "parallel_writer_overlap",
                        keys,
                        "unordered writers declare overlapping files (including directory globs); queue them with an explicit dependency/when edge or give them disjoint scopes to avoid merge conflicts".into(),
                    ));
                }
            }
        }
    }

    let concrete_tasks: Vec<&Task> = tasks.iter().filter(|t| t.template != Some(true)).collect();
    if concrete_tasks.len() == 1 && warnings.is_empty() {
        let t = concrete_tasks[0];
        let has_review = t.review.is_some();
        if is_writer(t, cfg) && !has_review {
            warnings.push(warning(
                "single_task_use_pair_or_direct",
                vec![t.key.clone()],
                "single low-risk task does not benefit from DAG orchestration; consider Pair for one worker/review loop or direct execution unless Drove approval and gates are required".into(),
            ));
        }
    }

    if warnings.len() > MAX_WARNINGS {
        let total = warnings.len();
        warnings.truncate(MAX_WARNINGS);
        warnings.push(warning(
            "warnings_truncated",
            Vec::new(),
            format!("showing the first {MAX_WARNINGS} of {total} diagnostics"),
        ));
    }
    warnings
}

/// Read-only runtime advisories: plan-shape suggestions plus actionable failure next steps.
/// Never mutates tasks or plans; callers decide whether to replan, retry or take over.
pub(super) fn runtime_advisories(tasks: &[Task], cfg: &DroveConfig) -> Vec<Value> {
    let mut warnings = dry_run_warnings(tasks, cfg);
    warnings.retain(|w| w["kind"] != "single_task_use_pair_or_direct");
    for t in tasks {
        if t.failures >= 2 && matches!(t.status, TaskStatus::Failed | TaskStatus::Blocked) {
            warnings.push(warning(
                "repeated_failure_replan",
                vec![t.key.clone()],
                format!(
                    "task failed {} times; inspect evidence and replan its role/split/budget or use `h2 drove takeover {}` for direct repair instead of blindly retrying again",
                    t.failures, t.key
                ),
            ));
        }
        let handoff = t
            .review_circuit
            .as_ref()
            .is_some_and(|c| c.handoff_to_coordinator || c.stage == ReviewCircuitStage::HandoffToCoordinator);
        if handoff
            || (t.status == TaskStatus::Failed && t.exec_phase == Some(TaskPhase::Rework) && t.delivery.is_some())
        {
            warnings.push(warning(
                "repeated_failure_takeover",
                vec![t.key.clone()],
                format!(
                    "retained checkout is available for {}; use `h2 drove takeover {}`, edit in place, then `h2 drove verify {}` or retry with a targeted hint",
                    t.key, t.key, t.key
                ),
            ));
        }
    }
    if warnings.len() > MAX_WARNINGS {
        let total = warnings.len();
        warnings.truncate(MAX_WARNINGS);
        warnings.push(warning(
            "warnings_truncated",
            Vec::new(),
            format!("showing the first {MAX_WARNINGS} of {total} diagnostics"),
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(key: &str, files: &[&str], deps: &[&str]) -> Task {
        Task {
            id: format!("id_{key}"),
            run_id: "run_1".into(),
            key: key.into(),
            title: key.into(),
            phase: None,
            spec: Spec {
                target: "t".into(),
                change: "c".into(),
                constraints: None,
                ownership: None,
                acceptance: "a".into(),
                verify: None,
                verify_mode: None,
            },
            tags: Vec::new(),
            files: files.iter().map(|f| f.to_string()).collect(),
            strict_files: None,
            deps: deps.iter().map(|d| format!("id_{d}")).collect(),
            implicit_deps: Vec::new(),
            plan_order: None,
            output_schema: None,
            isolation: Isolation::None,
            effective_isolation: None,
            isolation_reason: None,
            timeout_sec: None,
            stall_warn_sec: None,
            stall_kill_sec: None,
            when: None,
            assign: None,
            status: TaskStatus::Ready,
            result: None,
            failures: 0,
            created_at: String::new(),
            updated_at: String::new(),
            kind: None,
            exec_phase: None,
            delivery: None,
            execution_version: None,
            trigger_rule: None,
            context: None,
            exec: None,
            foreach_from: None,
            template: None,
            expansion_state: None,
            expanded_from: None,
            review: None,
            review_state: None,
            review_circuit: None,
            candidate_result: None,
            cache: None,
            cached_from: None,
            retry_on_worker_reported: None,
            fork_from: None,
            fork_mode: None,
            channels: Vec::new(),
            research_refs: Vec::new(),
            takeover: None,
            spec_version: 0,
            effective_change: None,
            spec_revisions: Vec::new(),
        }
    }

    fn cfg() -> DroveConfig {
        DroveConfig::default()
    }

    fn kinds(warnings: &[Value]) -> Vec<&str> {
        warnings.iter().map(|w| w["kind"].as_str().unwrap()).collect()
    }

    #[test]
    fn parallel_overlap_including_directory_globs() {
        let tasks =
            vec![task("w1", &["src/**"], &[]), task("w2", &["src/a.rs"], &[]), task("w3", &["docs/guide.md"], &[])];
        let warnings = dry_run_warnings(&tasks, &cfg());
        assert_eq!(kinds(&warnings), vec!["parallel_writer_overlap"], "{warnings:?}");
        assert_eq!(warnings[0]["taskKeys"], json!(["w1", "w2"]));
    }

    #[test]
    fn ordering_covers_direct_and_transitive_forward_references() {
        // Declared in list order A, B, C with A -> B -> C (forward refs).
        let forward =
            vec![task("a", &["src/x.rs"], &["b"]), task("b", &["src/x.rs"], &["c"]), task("c", &["src/x.rs"], &[])];
        // All three pairs (a,b), (a,c), (b,c) are ordered through the forward chain.
        assert_eq!(
            kinds(&dry_run_warnings(&forward, &cfg())),
            vec!["serial_same_files", "serial_same_files", "serial_same_files"]
        );

        // Direct ordering, reverse declaration order, still serial (not parallel).
        let ordered = vec![task("w2", &["src/a.rs"], &["w1"]), task("w1", &["src/**"], &[])];
        assert_eq!(kinds(&dry_run_warnings(&ordered, &cfg())), vec!["serial_same_files"]);

        // Disjoint scopes stay quiet.
        assert!(dry_run_warnings(&[task("w1", &["src/**"], &[]), task("w3", &["docs/*"], &[])], &cfg()).is_empty());
    }

    #[test]
    fn readonly_roles_are_excluded_even_when_isolated() {
        let mut researcher = task("ro", &["src/shared.rs"], &[]);
        researcher.assign = Some(Assign { role: Some("researcher".into()), ..Default::default() });
        researcher.isolation = Isolation::Worktree;
        let writer = task("w", &["src/shared.rs"], &[]);
        assert!(dry_run_warnings(&[researcher, writer], &cfg()).is_empty());
    }

    #[test]
    fn duplicate_verify_groups_without_echoing_the_command() {
        let mut a = task("a", &["src/a.rs"], &[]);
        a.spec.verify = Some(VerifySpec::Cmd("cargo test --all".into()));
        let mut b = task("b", &["src/b.rs"], &[]);
        b.spec.verify = Some(VerifySpec::Cmd("  cargo test --all ".into()));
        let mut c = task("c", &["src/c.rs"], &[]);
        c.spec.verify = Some(VerifySpec::Cmd("cargo test -p other".into()));
        let warnings = dry_run_warnings(&[a, b, c], &cfg());
        assert_eq!(kinds(&warnings), vec!["duplicate_verify_command"], "{warnings:?}");
        assert_eq!(warnings[0]["taskKeys"], json!(["a", "b"]));
        assert!(!warnings[0].to_string().contains("cargo"), "command text must not be echoed");

        // A large duplicate group caps its key list.
        let mut fleet = Vec::new();
        for i in 0..20 {
            let mut t = task(&format!("d{i}"), &[&format!("p{i}/m.rs")], &[]);
            t.spec.verify = Some(VerifySpec::Cmd("same cmd".into()));
            fleet.push(t);
        }
        let capped = dry_run_warnings(&fleet, &cfg());
        assert_eq!(capped[0]["taskKeys"].as_array().unwrap().len(), 16, "{capped:?}");
        assert!(capped[0]["detail"].as_str().unwrap().contains("+4 more"), "{}", capped[0]);
    }

    #[test]
    fn sensitive_paths_counted_without_echoing_and_pure_globs_ignored() {
        let mut deploys = task("ops", &["deploy/**", "infra/secrets.yaml"], &[]);
        deploys.kind = Some("exec".into());
        let mut reviewed = task("sec", &["auth/token.rs"], &[]);
        reviewed.review = Some(ReviewSpec {
            mode: None,
            agent: None,
            model: None,
            effort: None,
            fast: None,
            different_agent: None,
            criteria: Some("inspect".into()),
            max_rounds: None,
            test_paths: Some(Vec::new()),
            verify_cmd: None,
            keep_regression_tests: None,
        });
        let normal = task("normal", &["src/**", "src/*.rs", "*.md"], &[]);
        let warnings = dry_run_warnings(&[deploys, reviewed, normal], &cfg());
        assert_eq!(kinds(&warnings), vec!["sensitive_path_without_review"], "{warnings:?}");
        assert_eq!(warnings[0]["taskKeys"], json!(["ops"]));
        assert!(warnings[0]["detail"].as_str().unwrap().contains("2 sensitive"), "{}", warnings[0]);
        assert!(!warnings[0].to_string().contains("deploy/"), "declared paths must not be echoed");

        // Real dotfiles keep their signal; glob artifacts stay silent.
        let dotfiles = task("envs", &[".env", ".github/workflows/ci.yaml"], &[]);
        let flagged = dry_run_warnings(&[dotfiles], &cfg());
        assert_eq!(kinds(&flagged), vec!["sensitive_path_without_review"], "{flagged:?}");
        assert!(flagged[0]["detail"].as_str().unwrap().contains("2 sensitive"), "{}", flagged[0]);
    }

    #[test]
    fn actionable_suggestions_cover_exec_investigation_single_and_policy_resolution() {
        let mut exec_a = task("ea", &["out/a"], &[]);
        exec_a.kind = Some("exec".into());
        exec_a.exec = Some(ExecSpec { cmd: Some("cargo build --all".into()), ..Default::default() });
        let mut exec_b = task("eb", &["out/b"], &[]);
        exec_b.kind = Some("exec".into());
        exec_b.exec = Some(ExecSpec { cmd: Some("  cargo build --all ".into()), ..Default::default() });
        let mut r1 = task("r1", &["src/core/**"], &[]);
        r1.assign = Some(Assign { role: Some("researcher".into()), ..Default::default() });
        let mut r2 = task("r2", &["src/core/lib.rs"], &[]);
        r2.assign = Some(Assign { role: Some("researcher".into()), ..Default::default() });
        let warnings = dry_run_warnings(&[exec_a, exec_b, r1, r2], &cfg());
        assert_eq!(kinds(&warnings), vec!["duplicate_exec_command", "shared_investigation"], "{warnings:?}");
        assert_eq!(warnings[0]["taskKeys"], json!(["ea", "eb"]));
        assert!(!warnings[0].to_string().contains("cargo"), "exec command text must not be echoed");
        assert_eq!(warnings[1]["taskKeys"], json!(["r1", "r2"]));

        let single = task("only", &[], &[]);
        let warnings = dry_run_warnings(&[single], &cfg());
        assert_eq!(kinds(&warnings), vec!["single_task_use_pair_or_direct"], "{warnings:?}");
        assert!(warnings[0]["detail"].as_str().unwrap().contains("Pair"));

        let mut va = task("va", &["a"], &[]);
        va.spec.verify = Some(VerifySpec::Cmd("cargo test --all".into()));
        let mut vb = task("vb", &["b"], &[]);
        vb.spec.verify = Some(VerifySpec::Cmd("cargo test --all".into()));
        let mut policy = VerifyPolicy {
            mode: Some("defer_to_run".into()),
            tasks: vec!["va".into(), "vb".into()],
            local_verify: BTreeMap::new(),
            command: Some("cargo test --all".into()),
        };
        let warnings = dry_run_warnings_with_policy(&[va.clone(), vb.clone()], &cfg(), Some(&policy));
        assert!(warnings.is_empty(), "converged duplicate verify must not be suggested again: {warnings:?}");
        policy.command = Some("cargo test --other".into());
        let warnings = dry_run_warnings_with_policy(&[va, vb], &cfg(), Some(&policy));
        assert_eq!(kinds(&warnings), vec!["duplicate_verify_command"], "{warnings:?}");
    }

    #[test]
    fn runtime_advisories_cover_repeated_failure_replan_and_takeover() {
        let mut failed = task("flaky", &[], &[]);
        failed.status = TaskStatus::Failed;
        failed.failures = 2;
        failed.exec_phase = Some(TaskPhase::Rework);
        failed.delivery = Some(
            serde_json::from_value(json!({
                "worktree":"/tmp/wt","base":"a","branch":"b","workerId":"w","attemptId":"att_1"
            }))
            .unwrap(),
        );
        let warnings = runtime_advisories(&[failed], &cfg());
        assert_eq!(kinds(&warnings), vec!["repeated_failure_replan", "repeated_failure_takeover"], "{warnings:?}");
        assert!(warnings[0]["detail"].as_str().unwrap().contains("takeover"));
        assert!(warnings[1]["detail"].as_str().unwrap().contains("h2 drove takeover"));
        assert!(!warnings.iter().any(|w| w["kind"] == "single_task_use_pair_or_direct"), "{warnings:?}");
    }

    #[test]
    fn output_is_bounded_and_large_plans_surface_skipping() {
        let mut many = Vec::new();
        for i in 0..80 {
            many.push(task(&format!("w{i}"), &["src/**"], &[]));
        }
        let warnings = dry_run_warnings(&many, &cfg());
        assert_eq!(warnings.len(), MAX_WARNINGS + 1, "capped entries plus a truncation marker");
        assert_eq!(warnings.last().unwrap()["kind"], "warnings_truncated");

        let mut huge = Vec::new();
        for i in 0..300 {
            huge.push(task(&format!("q{i}"), &[&format!("pkg{i}/**")], &[]));
        }
        let skipped = dry_run_warnings(&huge, &cfg());
        assert_eq!(kinds(&skipped), vec!["order_analysis_skipped"], "{skipped:?}");
    }
}
