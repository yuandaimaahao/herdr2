use super::{Out, call};
use crate::paths::Paths;
use crate::rpc::RpcError;
use clap::{Args, Subcommand};
use serde_json::{Value, json};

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
    },
    /// Cancel a message before or during delivery.
    Cancel {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "cli")]
        source: String,
    },
    /// Request an interrupt and preserve an unknown receipt when execution cannot be confirmed.
    Interrupt {
        #[arg(long)]
        session: String,
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "cli")]
        source: String,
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
        #[arg(long)]
        sha256: Option<String>,
        #[arg(long)]
        expires_at: Option<u64>,
        #[arg(long)]
        id: Option<String>,
    },
    /// Read an artifact by ID.
    Read { id: String },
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
            text,
        } => {
            let sender = raw_sender.unwrap_or_else(super::caller);
            let session = session(raw_session, &sender);
            let r = call(
                "message.send",
                json!({"session_id":session,"sender":sender,"recipient":recipient,"kind":kind,"task_id":task,"task_version":version,"reply_to":reply_to,"idempotency_key":idempotency_key,"body":parse_body(body,text)}),
            )?;
            let human = format!(
                "{} {} ({})",
                r["message"]["message_id"].as_str().unwrap_or("message"),
                r["status"].as_str().unwrap_or("queued"),
                if r["duplicate"].as_bool().unwrap_or(false) { "duplicate" } else { "accepted" }
            );
            Ok(Out { json: r, human })
        }
        CommunicationAction::Read { session, after, id, limit } => {
            let r = call("message.read", json!({"session_id":session,"after":after,"message_id":id,"limit":limit}))?;
            Ok(Out {
                human: format!(
                    "{} events through seq {}{}",
                    r["events"].as_array().map_or(0, Vec::len),
                    r["next_seq"],
                    if r["has_gap"].as_bool().unwrap_or(false) {
                        " (sequence gap, read again with --after)"
                    } else {
                        ""
                    }
                ),
                json: r,
            })
        }
        CommunicationAction::Wait { session, id, task, after, timeout } => {
            let r = call(
                "message.wait",
                json!({"session_id":session,"message_id":id,"task_id":task,"after":after,"timeout":timeout}),
            )?;
            Ok(Out {
                human: format!("{} events through seq {}", r["events"].as_array().map_or(0, Vec::len), r["next_seq"]),
                json: r,
            })
        }
        CommunicationAction::Ack { session, id, status, source } => {
            let r = call("message.ack", json!({"session_id":session,"message_id":id,"status":status,"source":source}))?;
            Ok(Out { human: format!("{}: {}", id, r["status"].as_str().unwrap_or("recorded")), json: r })
        }
        CommunicationAction::Cancel { session, id, source } => {
            let r = call("message.cancel", json!({"session_id":session,"message_id":id,"source":source}))?;
            Ok(Out { human: format!("{}: cancelled", id), json: r })
        }
        CommunicationAction::Interrupt { session, id, source } => {
            let r = call("message.interrupt", json!({"session_id":session,"message_id":id,"source":source}))?;
            Ok(Out { human: format!("{}: interrupt requested", id), json: r })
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
        } => {
            let owner = raw_owner.unwrap_or_else(super::caller);
            let session = session(raw_session, &owner);
            let r = call(
                "task.dispatch",
                json!({"session_id":session,"owner":owner,"worker":worker,"objective":objective,"acceptance":acceptance,"constraints":constraints,"files":files,"verify":verify,"task_id":id,"idempotency_key":idempotency_key}),
            )?;
            Ok(Out {
                human: format!(
                    "task {} dispatched to {}",
                    r["task"]["task_id"].as_str().unwrap_or("?"),
                    r["task"]["worker"].as_str().unwrap_or("?")
                ),
                json: r,
            })
        }
        TaskAction::Update { session, id, version, actor: raw_actor, status, body } => {
            let actor = raw_actor.unwrap_or_else(super::caller);
            let payload = body
                .map(|b| serde_json::from_str(&b).unwrap_or_else(|_| json!({"text":b})))
                .unwrap_or_else(|| json!({}));
            let r = call(
                "task.update",
                json!({"session_id":session,"task_id":id,"task_version":version,"actor":actor,"status":status,"payload":payload}),
            )?;
            Ok(Out {
                human: format!(
                    "task {} is {}",
                    r["task_id"].as_str().unwrap_or("?"),
                    r["status"].as_str().unwrap_or("?")
                ),
                json: r,
            })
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
        } => {
            let actor = raw_actor.unwrap_or_else(super::caller);
            let r = call(
                "task.steer",
                json!({"session_id":session,"task_id":id,"task_version":version,"actor":actor,"objective":objective,"acceptance":acceptance,"constraints":constraints,"files":files,"verify":verify,"idempotency_key":idempotency_key}),
            )?;
            Ok(Out {
                human: format!(
                    "task {} moved to version {}",
                    r["task_id"].as_str().unwrap_or("?"),
                    r["task_version"].as_u64().unwrap_or(0)
                ),
                json: r,
            })
        }
    }
}

pub(crate) fn execute_artifact(paths: &Paths, action: ArtifactAction) -> Result<Out, RpcError> {
    let call = |method: &str, params: Value| call(paths, method, params);
    match action {
        ArtifactAction::Create { owner, kind, path_or_ref, content, sha256, expires_at, id } => {
            let owner = owner.unwrap_or_else(super::caller);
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
            Ok(Out { human: format!("artifact {} created", r["artifact_id"].as_str().unwrap_or("?")), json: r })
        }
        ArtifactAction::Read { id } => {
            let r = call("artifact.read", json!({"artifact_id": id}))?;
            Ok(Out { human: format!("artifact {} ({})", r["artifact_id"].as_str().unwrap_or("?"), r["size"]), json: r })
        }
    }
}
