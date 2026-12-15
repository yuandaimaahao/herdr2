//! Checkout maintenance uses the private Core proxy. Recovery artifacts are
//! immutable Git refs in the same namespace as Pair, with Drove-specific IDs.
use super::*;

#[derive(Args)]
pub struct Scope {
    /// Limit inventory to one Run.
    #[arg(long)]
    run: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[arg(long)]
    on: Option<String>,
}

#[derive(Args)]
pub struct Gc {
    #[command(flatten)]
    scope: Scope,
    /// Preview retained worktrees without taking snapshots or releasing files (default).
    #[arg(long, conflicts_with = "apply")]
    dry_run: bool,
    /// Retry release of known retired checkouts after all safety checks.
    #[arg(long)]
    apply: bool,
}

#[derive(Args)]
pub struct Recovery {
    /// Git owner checkout. Defaults to the local current directory.
    #[arg(long, global = true)]
    repo: Option<String>,
    /// Target remote machine (`h2 machine ls`).
    #[arg(long, global = true)]
    on: Option<String>,
    #[command(subcommand)]
    action: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// List immutable Drove recovery snapshots.
    List,
    /// Display the saved patch.
    Inspect {
        /// Drove recovery ID or full ref name (`refs/herdr2/recovery/<id>`).
        target: String,
    },
    /// Materialize the saved tree outside the owner repository.
    Restore {
        /// Drove recovery ID or full ref name (`refs/herdr2/recovery/<id>`).
        target: String,
        /// Destination directory (absolute path; must be new or empty and outside the owner repository).
        #[arg(long, value_name = "DIR")]
        to: String,
    },
}

fn guard() -> Result<(), RpcError> {
    for key in ["H2_DROVE_WORKER_ID", "H2_DROVE_WORKER_TOKEN", "H2_DROVE_WORKER_TICKET"] {
        if std::env::var_os(key).is_some_and(|v| !v.is_empty()) {
            return Err(RpcError::invalid_params("Worker cannot maintain checkouts"));
        }
    }
    Ok(())
}

pub(super) fn gc(paths: &Paths, args: Gc) -> Result<(Value, String), RpcError> {
    report(paths, args.scope, args.apply)
}

pub(super) fn report(paths: &Paths, args: Scope, apply: bool) -> Result<(Value, String), RpcError> {
    guard()?;
    let query = if let Some(run) = args.run {
        if run.is_empty() || !run.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(RpcError::invalid_params("Invalid run ID"));
        }
        format!("run={run}")
    } else {
        String::new()
    };
    let (method, path) = if apply { ("POST", "/api/worktrees/gc") } else { ("GET", "/api/worktrees") };
    let mut res = proxy_call(paths, args.on.as_deref(), method, path, &query, None)?;
    res["dryRun"] = json!(!apply);
    let rows = res["worktrees"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut lines = vec![format!("Drove worktrees ({})", if apply { "after release checks" } else { "read-only" })];
    if rows.is_empty() {
        lines.push("No Drove worktrees found.".into());
    }
    for r in rows {
        let mut line = format!(
            "{}  {}  {}",
            r["runId"].as_str().unwrap_or(""),
            r["state"].as_str().unwrap_or("?"),
            r["path"].as_str().unwrap_or("")
        );
        if let Some(reason) = r["reason"].as_str().filter(|s| !s.trim().is_empty()) {
            line.push_str(&format!("  reason={reason}"));
        }
        if let Some(refs) = r["refs"].as_array().filter(|v| !v.is_empty()) {
            line.push_str(&format!("  refs={}", json!(refs)));
        }
        if r["eligible"].as_bool() == Some(true) {
            line.push_str("  eligible");
        }
        if r["held"].as_bool() == Some(true) {
            line.push_str("  held");
        }
        if let Some(uncovered) = r["uncovered"].as_array().filter(|v| !v.is_empty()) {
            line.push_str(&format!("  uncovered={}", json!(uncovered)));
        }
        lines.push(line);
    }
    Ok((res, lines.join("\n")))
}

fn drove_ref(id: &str) -> bool {
    let id = id.strip_prefix("refs/herdr2/recovery/").unwrap_or(id);
    (id.starts_with("att_") || id.starts_with("drove_")) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(super) fn recovery(paths: &Paths, args: Recovery) -> Result<(Value, String), RpcError> {
    guard()?;
    let repo = match args.repo {
        Some(repo) if !repo.trim().is_empty() => repo,
        None if args.on.is_none() => {
            std::env::current_dir().map_err(|e| RpcError::internal(e.to_string()))?.display().to_string()
        }
        _ => return Err(RpcError::invalid_params("Provide --repo on the target machine")),
    };
    let (op, target, to) = match args.action {
        Operation::List => ("list", None, None),
        Operation::Inspect { target } => ("inspect", Some(target), None),
        Operation::Restore { target, to } => ("restore", Some(target), Some(to)),
    };
    if target.as_ref().is_some_and(|t| !drove_ref(t)) {
        return Err(RpcError::invalid_params("Expected a Drove recovery ID"));
    }
    let mut params = json!({"repo": repo, "on": args.on});
    if let Some(t) = target {
        params["target"] = json!(t);
    }
    if let Some(t) = to {
        params["to"] = json!(t);
    }
    let mut res = call_core(paths, &format!("pair.recovery.{op}"), params)?;
    if let Some(entries) = res["entries"].as_array_mut() {
        entries.retain(|e| e["id"].as_str().is_some_and(drove_ref));
    }
    let text = if op == "list" {
        let entries = res["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        if entries.is_empty() {
            format!("No Drove recovery points in {}.", res["repoRoot"].as_str().unwrap_or("repository"))
        } else {
            let mut lines = vec![format!("{:<28} {:<12} {:<6} {}", "ID", "OID", "FILES", "CREATED / LINKED")];
            for e in entries {
                let id = e["id"].as_str().unwrap_or("-");
                let oid = e["oid"].as_str().unwrap_or("-");
                let short = &oid[..oid.len().min(10)];
                let files = e["changedFiles"].as_u64().unwrap_or(0);
                let created = e["createdIso"].as_str().unwrap_or("-");
                let linked = e["linkedCheckout"].as_str().map(|c| format!(" (checkout {c})")).unwrap_or_default();
                lines.push(format!("{id:<28} {short:<12} {files:<6} {created}{linked}"));
            }
            lines.join("\n")
        }
    } else if op == "inspect" {
        format!(
            "{}  {}\n{}\n{}{}",
            res["reference"],
            res["oid"],
            res["stat"].as_str().unwrap_or(""),
            res["patch"].as_str().unwrap_or(""),
            if res["truncated"] == true { "\n[truncated]" } else { "" }
        )
    } else {
        serde_json::to_string_pretty(&res).unwrap_or_default()
    };
    Ok((res, text))
}
