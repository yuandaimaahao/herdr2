use super::*;

pub(super) fn execute_mail(paths: &Paths, caller: Option<String>, sub: PairSub) -> Result<Out, RpcError> {
    let mut caller = caller;
    let mut method = "pair.mailbox";
    let mut params = match sub {
        PairSub::Receipt | PairSub::Worker => {
            use std::io::{IsTerminal, Read};
            if std::io::stdin().is_terminal() {
                return Err(RpcError::invalid_params("pipe Pair JSON on stdin"));
            }
            let env = |name| {
                std::env::var(name).ok().filter(|v| !v.is_empty()).ok_or_else(|| {
                    RpcError::invalid_params("Pair command requires the assigned Pair worker environment")
                })
            };
            let caller = caller.ok_or_else(|| RpcError::invalid_params("missing Pair worker address"))?;
            let main = env("H2_PAIR_MAIN")?;
            let key = env("H2_PAIR_RECEIPT_KEY")?;
            let mut bytes = Vec::new();
            std::io::stdin()
                .take(16385)
                .read_to_end(&mut bytes)
                .map_err(|_| RpcError::invalid_params("cannot read Pair JSON"))?;
            if bytes.len() > 16384 {
                return Err(RpcError::invalid_params("Pair request exceeds 16 KiB"));
            }
            let (method, params) = if matches!(sub, PairSub::Receipt) {
                let report: crate::pair::types::PairReceiptBody = serde_json::from_slice(&bytes)
                    .map_err(|_| RpcError::invalid_params("invalid Pair receipt JSON"))?;
                ("pair.receipt", json!({"main":main,"caller":caller,"key":key,"report":report}))
            } else {
                if env("H2_PAIR_ROLE")? != "sub" {
                    return Err(RpcError::invalid_params("worker requires H2_PAIR_ROLE=sub"));
                }
                let mut args: serde_json::Map<String, Value> =
                    serde_json::from_slice(&bytes).map_err(|_| RpcError::invalid_params("invalid worker message"))?;
                for (name, value) in [("caller", caller), ("main", main), ("key", key)] {
                    if args.insert(name.into(), Value::String(value)).is_some() {
                        return Err(RpcError::invalid_params("worker identity is supplied by the session"));
                    }
                }
                ("pair.worker", Value::Object(args))
            };
            let stream = client::connect_existing(paths)
                .ok_or_else(|| RpcError::new("unavailable", "Pair Core unavailable", ""))?;
            let r = client::call(&stream, method, params)?;
            return Ok(Out { human: r.to_string(), json: r });
        }

        PairSub::Inbox(PairInboxArgs { id, after }) => json!({"action":"inbox","dispatchId":id,"after":after}),
        PairSub::Wait(PairWaitArgs { id, after, timeout, until_settled, wake_on_progress }) => {
            let mut params = json!({
                "action":"wait","dispatchId":id,"after":after,
                "untilSettled":until_settled,"wakeOnProgress":wake_on_progress
            });
            if let Some(timeout) = timeout {
                params["timeout"] = json!(timeout);
            }
            params
        }
        PairSub::Resume(PairResumeArgs { id, task_rev }) => {
            method = "pair.resume";
            json!({"dispatchId":id,"taskRev":task_rev})
        }
        PairSub::Nudge(PairNudgeArgs { id, task_rev, no_wait }) => {
            method = "pair.nudge";
            let mut p = json!({"dispatchId":id,"wait":!no_wait});
            if let Some(rev) = task_rev {
                p["taskRev"] = json!(rev);
            }
            p
        }
        PairSub::Reply(PairReplyArgs { main, id, task_rev, reply_to, selected, text }) => {
            if let Some(addr) = main {
                if caller.as_ref().is_some_and(|c| c != &addr) || addr.contains('/') {
                    return Err(RpcError::invalid_params("reply only applies to the local main"));
                }
                caller = Some(addr);
            }
            json!({"action":"reply","dispatchId":id,"taskRev":task_rev,"replyTo":reply_to,"selected":selected,"text":text})
        }
        _ => unreachable!(),
    };
    if crate::pair::is_pair_child_role(std::env::var("H2_PAIR_ROLE").ok().as_deref()) {
        return Err(RpcError::invalid_params("only the main can answer questions"));
    }
    params["caller"] = json!(caller.ok_or_else(|| RpcError::invalid_params("run inside the bound main session"))?);
    Ok(report_output(rpc_call(paths, method, params)?))
}
