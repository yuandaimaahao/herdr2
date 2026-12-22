use super::{Out, call};
use crate::paths::Paths;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::path::PathBuf;

const COMPACT_MAX: usize = 240;

#[derive(Args)]
pub(crate) struct CommunicationCli {
    #[command(subcommand)]
    pub action: CommunicationAction,
}

#[derive(Subcommand)]
pub(crate) enum CommunicationAction {
    /// Persist a message in the Core inbox protocol.
    Send {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        sender: Option<String>,
        #[arg(long)]
        recipient: String,
        #[arg(long, default_value = "message.send")]
        kind: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        version: Option<u64>,
        #[arg(long)]
        reply_to: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        /// JSON body. Plain text is wrapped as {"text": ...}.
        #[arg(long)]
        body: Option<String>,
        /// Read the message body from a file instead of --body.
        #[arg(long, value_name = "PATH")]
        body_file: Option<PathBuf>,
        /// Read the message body from stdin instead of --body.
        #[arg(long)]
        stdin: bool,
        /// Keep the message queued when the recipient session is unavailable.
        #[arg(long)]
        allow_queue: bool,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
        #[arg(trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Read durable events after a sequence number.
    Read {
        #[arg(long)]
        session: String,
        #[arg(long)]
        after: Option<u64>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value_t = 200)]
        limit: usize,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Wait for a message or task receipt.
    Wait {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        after: Option<u64>,
        #[arg(long)]
        timeout: Option<f64>,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Record a delivery or final receipt.
    Ack {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        status: String,
        #[arg(long, default_value = "cli")]
        source: String,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Cancel a message before or during delivery.
    Cancel {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "cli")]
        source: String,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Request an interrupt and preserve an unknown receipt when execution cannot be confirmed.
    Interrupt {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "cli")]
        source: String,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Resolve a recovery_required receipt explicitly without repeating the command.
    Recover {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        /// Recovery decision: `requeue`, `confirm` or `discard`.
        #[arg(long, default_value = "confirm")]
        action: String,
        #[arg(long, default_value = "cli")]
        source: String,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
}

#[derive(Args)]
pub(crate) struct TaskCli {
    #[command(subcommand)]
    pub action: TaskAction,
}

#[derive(Args)]
pub(crate) struct ArtifactCli {
    #[command(subcommand)]
    pub action: ArtifactAction,
}

#[derive(Subcommand)]
pub(crate) enum ArtifactAction {
    /// Create a bounded artifact for use by a message or task.
    Create {
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        path_or_ref: String,
        #[arg(long)]
        content: Option<String>,
        /// Read artifact content from a file instead of --content.
        #[arg(long, value_name = "PATH")]
        content_file: Option<PathBuf>,
        /// Read artifact content from stdin instead of --content.
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        sha256: Option<String>,
        #[arg(long)]
        expires_at: Option<u64>,
        #[arg(long)]
        id: Option<String>,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Read an artifact by ID.
    Read {
        id: String,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum TaskAction {
    /// Dispatch a versioned task to a CLI worker.
    Dispatch {
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        worker: String,
        #[arg(long)]
        objective: String,
        #[arg(long = "accept", action = clap::ArgAction::Append)]
        acceptance: Vec<String>,
        #[arg(long = "constraint", action = clap::ArgAction::Append)]
        constraints: Vec<String>,
        #[arg(long = "file", action = clap::ArgAction::Append)]
        files: Vec<String>,
        #[arg(long = "verify", action = clap::ArgAction::Append)]
        verify: Vec<String>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        /// Keep the dispatch queued when the worker session is unavailable.
        #[arg(long)]
        allow_queue: bool,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Update a task using an optimistic task version.
    Update {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        version: u64,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        status: String,
        #[arg(long)]
        body: Option<String>,
        /// Read the task update JSON payload from a file instead of --body.
        #[arg(long, value_name = "PATH")]
        body_file: Option<PathBuf>,
        /// Read the task update JSON payload from stdin instead of --body.
        #[arg(long)]
        stdin: bool,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
    /// Change task requirements and create the next task version.
    Steer {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long)]
        version: u64,
        #[arg(long)]
        actor: Option<String>,
        #[arg(long)]
        objective: Option<String>,
        #[arg(long = "accept", action = clap::ArgAction::Append)]
        acceptance: Vec<String>,
        #[arg(long = "constraint", action = clap::ArgAction::Append)]
        constraints: Vec<String>,
        #[arg(long = "file", action = clap::ArgAction::Append)]
        files: Vec<String>,
        #[arg(long = "verify", action = clap::ArgAction::Append)]
        verify: Vec<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        /// Bounded one-line summary output.
        #[arg(long)]
        compact: bool,
    },
}

fn session(value: Option<String>, sender: &str) -> String {
    value.or_else(|| std::env::var("H2_TERMINAL_ID").ok()).unwrap_or_else(|| sender.to_string())
}

fn parse_body(body: Option<String>, text: Vec<String>) -> Value {
    if let Some(body) = body {
        serde_json::from_str(&body).unwrap_or_else(|_| json!({"text": body}))
    } else {
        json!({"text": text.join(" ")})
    }
}

fn read_text_file(path: &PathBuf) -> Result<String, RpcError> {
    std::fs::read_to_string(path).map_err(|e| RpcError::invalid_params(format!("cannot read {}: {e}", path.display())))
}

fn read_stdin_text() -> Result<String, RpcError> {
    use std::io::Read;
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| RpcError::invalid_params(format!("failed reading stdin: {e}")))?;
    Ok(text)
}

fn raw_body_input(body: Option<String>, body_file: Option<PathBuf>, stdin: bool) -> Result<Option<String>, RpcError> {
    if usize::from(body.is_some()) + usize::from(body_file.is_some()) + usize::from(stdin) > 1 {
        return Err(RpcError::invalid_params("use only one of --body, --body-file or --stdin"));
    }
    if let Some(body) = body {
        Ok(Some(body))
    } else if let Some(path) = body_file {
        read_text_file(&path).map(Some)
    } else if stdin {
        read_stdin_text().map(Some)
    } else {
        Ok(None)
    }
}

fn raw_content_input(
    content: Option<String>,
    content_file: Option<PathBuf>,
    stdin: bool,
) -> Result<Option<String>, RpcError> {
    if usize::from(content.is_some()) + usize::from(content_file.is_some()) + usize::from(stdin) > 1 {
        return Err(RpcError::invalid_params("use only one of --content, --content-file or --stdin"));
    }
    if let Some(content) = content {
        Ok(Some(content))
    } else if let Some(path) = content_file {
        read_text_file(&path).map(Some)
    } else if stdin {
        read_stdin_text().map(Some)
    } else {
        Ok(None)
    }
}

fn bounded(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn summary(compact: bool, full: String, short: String) -> String {
    if compact { bounded(&short, COMPACT_MAX) } else { full }
}

fn recover_status(action: &str) -> Result<&'static str, RpcError> {
    match action {
        "requeue" => Ok("requeued"),
        "confirm" => Ok("recovered"),
        "discard" => Ok("discarded"),
        other => {
            Err(RpcError::invalid_params(format!("unknown recover action {other:?}; use requeue, confirm or discard")))
        }
    }
}

fn event_lines(r: &Value, compact: bool) -> String {
    let count = r["events"].as_array().map_or(0, Vec::len);
    let gap = r["has_gap"].as_bool().unwrap_or(false);
    let head = format!(
        "{count} events through seq {}{}",
        r["next_seq"],
        if gap { " (sequence gap, read again with --after)" } else { "" }
    );
    if compact {
        return bounded(&head, COMPACT_MAX);
    }
    let mut lines = vec![head];
    if let Some(events) = r["events"].as_array() {
        for event in events.iter().take(20) {
            lines.push(format!(
                "#{} {} {}{}",
                event["seq"],
                event["kind"].as_str().unwrap_or("?"),
                event["message_id"].as_str().or_else(|| event["task_id"].as_str()).unwrap_or("-"),
                event["payload"]["outcome"].as_str().map(|o| format!(" [{o}]")).unwrap_or_default()
            ));
        }
        if events.len() > 20 {
            lines.push(format!("… {} more events (use --after {} or --limit)", events.len() - 20, r["next_seq"]));
        }
    }
    lines.join("\n")
}

pub(crate) fn execute(paths: &Paths, action: CommunicationAction) -> Result<Out, RpcError> {
    let call = |method: &str, params: Value| call(paths, method, params);
    match action {
        CommunicationAction::Send {
            session: raw_session,
            sender: raw_sender,
            recipient,
            kind,
            task,
            version,
            reply_to,
            idempotency_key,
            body,
            body_file,
            stdin,
            allow_queue,
            compact,
            text,
        } => {
            let sender = raw_sender.unwrap_or_else(super::caller);
            let session = session(raw_session, &sender);
            let payload = parse_body(raw_body_input(body, body_file, stdin)?, text);
            let r = call(
                "message.send",
                json!({"session_id":session,"sender":sender,"recipient":recipient,"kind":kind,"task_id":task,"task_version":version,"reply_to":reply_to,"idempotency_key":idempotency_key,"body":payload,"allow_queue":allow_queue}),
            )?;
            let line = format!(
                "{} {} ({})",
                r["message"]["message_id"].as_str().unwrap_or("message"),
                r["status"].as_str().unwrap_or("queued"),
                if r["duplicate"].as_bool().unwrap_or(false) { "duplicate" } else { "accepted" }
            );
            let artifacts = r["message"]["artifact_refs"].as_array().map_or(0, Vec::len);
            let short = if artifacts > 0 { format!("{line} artifacts={artifacts}") } else { line.clone() };
            Ok(Out { json: r, human: summary(compact, line, short) })
        }
        CommunicationAction::Read { session, after, id, limit, compact } => {
            let r = call("message.read", json!({"session_id":session,"after":after,"message_id":id,"limit":limit}))?;
            let count = r["events"].as_array().map_or(0, Vec::len);
            let short = format!(
                "{} events through seq {}{}",
                count,
                r["next_seq"],
                if r["has_gap"].as_bool().unwrap_or(false) { " gap" } else { "" }
            );
            let full = event_lines(&r, false);
            Ok(Out { human: summary(compact, full, short), json: r })
        }
        CommunicationAction::Wait { session, id, task, after, timeout, compact } => {
            let r = call(
                "message.wait",
                json!({"session_id":session,"message_id":id,"task_id":task,"after":after,"timeout":timeout}),
            )?;
            let count = r["events"].as_array().map_or(0, Vec::len);
            let short = format!("{count} events through seq {}", r["next_seq"]);
            let full = event_lines(&r, false);
            Ok(Out { human: summary(compact, full, short), json: r })
        }
        CommunicationAction::Ack { session, id, status, source, compact } => {
            let r = call("message.ack", json!({"session_id":session,"message_id":id,"status":status,"source":source}))?;
            let line = format!("{}: {}", id, r["status"].as_str().unwrap_or("recorded"));
            Ok(Out { human: summary(compact, line.clone(), line), json: r })
        }
        CommunicationAction::Cancel { session, id, source, compact } => {
            let r = call("message.cancel", json!({"session_id":session,"message_id":id,"source":source}))?;
            let line = format!(
                "{}: {} ({} {})",
                id,
                r["status"].as_str().unwrap_or("cancelled"),
                r["phase"].as_str().unwrap_or("-"),
                r["outcome"].as_str().unwrap_or("-")
            );
            let short = format!(
                "{}: {} {}",
                id,
                r["status"].as_str().unwrap_or("cancelled"),
                r["outcome"].as_str().unwrap_or("-")
            );
            Ok(Out { human: summary(compact, line, short), json: r })
        }
        CommunicationAction::Interrupt { session, id, source, compact } => {
            let r = call("message.interrupt", json!({"session_id":session,"message_id":id,"source":source}))?;
            let line = format!(
                "{}: {} ({} {})",
                id,
                r["status"].as_str().unwrap_or("unknown"),
                r["phase"].as_str().unwrap_or("-"),
                r["outcome"].as_str().unwrap_or("-")
            );
            let short = format!(
                "{}: {} {}",
                id,
                r["status"].as_str().unwrap_or("unknown"),
                r["outcome"].as_str().unwrap_or("-")
            );
            Ok(Out { human: summary(compact, line, short), json: r })
        }
        CommunicationAction::Recover { session, id, action, source, compact } => {
            let status = recover_status(&action)?;
            let r = call("message.ack", json!({"session_id":session,"message_id":id,"status":status,"source":source}))?;
            let line = format!("{}: {} ({})", id, r["status"].as_str().unwrap_or("recovered"), action);
            Ok(Out { human: summary(compact, line.clone(), line), json: r })
        }
    }
}

pub(crate) fn execute_task(paths: &Paths, action: TaskAction) -> Result<Out, RpcError> {
    let call = |method: &str, params: Value| call(paths, method, params);
    match action {
        TaskAction::Dispatch {
            session: raw_session,
            owner: raw_owner,
            worker,
            objective,
            acceptance,
            constraints,
            files,
            verify,
            id,
            idempotency_key,
            allow_queue,
            compact,
        } => {
            let owner = raw_owner.unwrap_or_else(super::caller);
            let session = session(raw_session, &owner);
            let r = call(
                "task.dispatch",
                json!({"session_id":session,"owner":owner,"worker":worker,"objective":objective,"acceptance":acceptance,"constraints":constraints,"files":files,"verify":verify,"task_id":id,"idempotency_key":idempotency_key,"allow_queue":allow_queue}),
            )?;
            let line = format!(
                "task {} dispatched to {} ({})",
                r["task"]["task_id"].as_str().unwrap_or("?"),
                r["task"]["worker"].as_str().unwrap_or("?"),
                r["message"]["status"].as_str().unwrap_or("queued")
            );
            let short = format!(
                "task {} -> {} {}",
                r["task"]["task_id"].as_str().unwrap_or("?"),
                r["task"]["worker"].as_str().unwrap_or("?"),
                r["message"]["status"].as_str().unwrap_or("queued")
            );
            Ok(Out { human: summary(compact, line, short), json: r })
        }
        TaskAction::Update { session, id, version, actor: raw_actor, status, body, body_file, stdin, compact } => {
            let actor = raw_actor.unwrap_or_else(super::caller);
            let payload = raw_body_input(body, body_file, stdin)?
                .map(|b| parse_body(Some(b), Vec::new()))
                .unwrap_or_else(|| json!({}));
            let r = call(
                "task.update",
                json!({"session_id":session,"task_id":id,"task_version":version,"actor":actor,"status":status,"payload":payload}),
            )?;
            let line = format!(
                "task {} is {} (v{})",
                r["task_id"].as_str().unwrap_or("?"),
                r["status"].as_str().unwrap_or("?"),
                r["task_version"].as_u64().unwrap_or(0)
            );
            Ok(Out { human: summary(compact, line.clone(), line), json: r })
        }
        TaskAction::Steer {
            session,
            id,
            version,
            actor: raw_actor,
            objective,
            acceptance,
            constraints,
            files,
            verify,
            idempotency_key,
            compact,
        } => {
            let actor = raw_actor.unwrap_or_else(super::caller);
            let r = call(
                "task.steer",
                json!({"session_id":session,"task_id":id,"task_version":version,"actor":actor,"objective":objective,"acceptance":acceptance,"constraints":constraints,"files":files,"verify":verify,"idempotency_key":idempotency_key}),
            )?;
            let line = format!(
                "task {} moved to version {}",
                r["task_id"].as_str().unwrap_or("?"),
                r["task_version"].as_u64().unwrap_or(0)
            );
            Ok(Out { human: summary(compact, line.clone(), line), json: r })
        }
    }
}

pub(crate) fn execute_artifact(paths: &Paths, action: ArtifactAction) -> Result<Out, RpcError> {
    let call = |method: &str, params: Value| call(paths, method, params);
    match action {
        ArtifactAction::Create {
            owner,
            kind,
            path_or_ref,
            content,
            content_file,
            stdin,
            sha256,
            expires_at,
            id,
            compact,
        } => {
            let owner = owner.unwrap_or_else(super::caller);
            let content = raw_content_input(content, content_file, stdin)?;
            let r = call(
                "artifact.create",
                json!({
                    "artifact_id": id,
                    "owner": owner,
                    "kind": kind,
                    "path_or_ref": path_or_ref,
                    "content": content,
                    "sha256": sha256,
                    "expires_at": expires_at,
                }),
            )?;
            let line = format!(
                "artifact {} created ({} bytes)",
                r["artifact_id"].as_str().unwrap_or("?"),
                r["size"].as_u64().unwrap_or(0)
            );
            Ok(Out { human: summary(compact, line.clone(), line), json: r })
        }
        ArtifactAction::Read { id, compact } => {
            let r = call("artifact.read", json!({"artifact_id": id}))?;
            let line = format!(
                "artifact {} ({} bytes, sha256 {})",
                r["artifact_id"].as_str().unwrap_or("?"),
                r["size"].as_u64().unwrap_or(0),
                r["sha256"].as_str().unwrap_or("-")
            );
            let short =
                format!("artifact {} {}", r["artifact_id"].as_str().unwrap_or("?"), r["size"].as_u64().unwrap_or(0));
            Ok(Out { human: summary(compact, line, short), json: r })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_summary_is_bounded() {
        let long = "a".repeat(1000);
        let out = summary(true, long.clone(), long);
        assert_eq!(out.chars().count(), COMPACT_MAX);
        assert!(out.ends_with('…'));
        let short = summary(true, "full".into(), "short".into());
        assert_eq!(short, "short");
    }

    #[test]
    fn recover_action_maps_to_receipt_statuses() {
        assert_eq!(recover_status("requeue").unwrap(), "requeued");
        assert_eq!(recover_status("confirm").unwrap(), "recovered");
        assert_eq!(recover_status("discard").unwrap(), "discarded");
        assert_eq!(recover_status("nope").unwrap_err().kind, "invalid_params");
    }

    #[test]
    fn event_lines_truncate_large_reads() {
        let events: Vec<Value> = (1..=25)
            .map(|i| json!({"seq": i, "kind": "message.accepted", "message_id": "m1", "payload": {}}))
            .collect();
        let r = json!({"events": events, "next_seq": 25, "has_gap": false});
        let full = event_lines(&r, false);
        assert!(full.contains("25 events through seq 25"));
        assert!(full.contains("5 more events"));
        assert_eq!(event_lines(&r, true), "25 events through seq 25");
    }
}
