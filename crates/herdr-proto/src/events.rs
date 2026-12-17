//! Strongly-typed Core event kinds and client-side state reducer shared between
//! `herdr-core` (`events.subscribe` producer) and `herdr-app` (`EventLines` consumer).

use serde_json::{Value, json};
use std::collections::HashMap;

/// Every event discriminator emitted on `events.subscribe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventKind {
    Created,
    Restarted,
    Removed,
    Finished,
    Lost,
    Status,
    Turn,
    Title,
    Digest,
    Labels,
    Keep,
    Size,
    Foreground,
    Config,
    Commands,
    Usage,
    Transcript,
    Checkpoint,
    Lineage,
    Doc,
}

impl EventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Restarted => "restarted",
            Self::Removed => "removed",
            Self::Finished => "finished",
            Self::Lost => "lost",
            Self::Status => "status",
            Self::Turn => "turn",
            Self::Title => "title",
            Self::Digest => "digest",
            Self::Labels => "labels",
            Self::Keep => "keep",
            Self::Size => "size",
            Self::Foreground => "foreground",
            Self::Config => "config",
            Self::Commands => "commands",
            Self::Usage => "usage",
            Self::Transcript => "transcript",
            Self::Checkpoint => "checkpoint",
            Self::Lineage => "lineage",
            Self::Doc => "doc",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "created" => Some(Self::Created),
            "restarted" => Some(Self::Restarted),
            "removed" => Some(Self::Removed),
            "finished" => Some(Self::Finished),
            "lost" => Some(Self::Lost),
            "status" => Some(Self::Status),
            "turn" => Some(Self::Turn),
            "title" => Some(Self::Title),
            "digest" => Some(Self::Digest),
            "labels" => Some(Self::Labels),
            "keep" => Some(Self::Keep),
            "size" => Some(Self::Size),
            "foreground" => Some(Self::Foreground),
            "config" => Some(Self::Config),
            "commands" => Some(Self::Commands),
            "usage" => Some(Self::Usage),
            "transcript" => Some(Self::Transcript),
            "checkpoint" => Some(Self::Checkpoint),
            "lineage" => Some(Self::Lineage),
            "doc" => Some(Self::Doc),
            _ => None,
        }
    }
}

/// What a batch of incoming `events.subscribe` bytes changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pushed {
    /// A layout document changed, or events were missed: read documents again.
    pub docs: bool,
    pub terminals: bool,
}

/// Incremental `events.subscribe` NDJSON stream accumulator and state reducer.
#[derive(Default)]
pub struct EventLines {
    pending: Vec<u8>,
    seq: u64,
    terminals: Vec<Value>,
    agents: Vec<Value>,
    seen: HashMap<String, u64>,
    resynced: bool,
}

impl EventLines {
    /// Initializes from `events.subscribe` snapshot (`seq`, `terminals`, `agents`).
    pub fn new(snapshot: &Value) -> Self {
        let terminals = snapshot["terminals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let agents = snapshot["agents"].as_array().cloned().unwrap_or_default();
        EventLines {
            seq: snapshot["seq"].as_u64().unwrap_or(0),
            terminals,
            agents,
            resynced: true,
            ..Default::default()
        }
    }

    /// Returns highest observed `herdr.seen` per address since last call, plus resync flag.
    pub fn take_seen(&mut self) -> (HashMap<String, u64>, bool) {
        (
            std::mem::take(&mut self.seen),
            std::mem::take(&mut self.resynced),
        )
    }

    fn note_seen(&mut self, address: &Value, labels: &Value) {
        let (Some(address), Some(seen)) = (
            address.as_str(),
            labels["herdr.seen"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok()),
        ) else {
            return;
        };
        let high = self.seen.entry(address.to_owned()).or_default();
        *high = (*high).max(seen);
    }

    /// Returns live terminals and live ACP agents in core list order.
    pub fn live(&self) -> Value {
        let terminals: Vec<&Value> = self
            .terminals
            .iter()
            .filter(|t| t["state"] == "live")
            .collect();
        let agents: Vec<&Value> = self
            .agents
            .iter()
            .filter(|a| a["state"] == "live")
            .collect();
        json!({ "terminals": terminals, "agents": agents })
    }

    /// Returns live terminals and live ACP agents with normalized cross-machine parent addresses.
    pub fn live_for(&self, hello: &Value, machines: &Value) -> Value {
        let mut live = self.live();
        if let Some(terminals) = live["terminals"].as_array_mut() {
            normalize_parents(terminals, hello, machines);
        }
        if let Some(agents) = live["agents"].as_array_mut() {
            normalize_parents(agents, hello, machines);
        }
        live
    }

    /// Returns true if no partial NDJSON bytes remain buffered across frames.
    pub fn pending_is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn push(&mut self, bytes: &[u8]) -> Pushed {
        self.pending.extend_from_slice(bytes);
        let mut consumed = 0;
        let mut pushed = Pushed::default();
        let lines: Vec<Value> = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| {
                let line =
                    serde_json::from_slice::<Value>(&self.pending[consumed..i]).unwrap_or_default();
                consumed = i + 1;
                line
            })
            .collect();
        self.pending.drain(..consumed);
        for line in lines {
            let p = &line["params"];
            match line["method"].as_str() {
                Some("missed") => {
                    self.terminals = p["terminals"].as_array().cloned().unwrap_or_default();
                    self.agents = p["agents"].as_array().cloned().unwrap_or_default();
                    self.seq = p["seq"].as_u64().unwrap_or(self.seq);
                    self.resynced = true;
                    pushed.docs = true;
                    pushed.terminals = true;
                }
                Some("event") if p["seq"].as_u64().is_none_or(|s| s > self.seq) => {
                    self.seq = p["seq"].as_u64().unwrap_or(self.seq);
                    if p["type"].as_str().and_then(EventKind::parse) == Some(EventKind::Doc) {
                        pushed.docs = true;
                    } else {
                        pushed.terminals |= self.apply(p);
                    }
                }
                _ => {}
            }
        }
        pushed
    }

    fn apply(&mut self, p: &Value) -> bool {
        if !p["terminal"].is_null() {
            self.apply_record(p, false)
        } else if !p["agent"].is_null() {
            self.apply_record(p, true)
        } else {
            false
        }
    }

    fn apply_record(&mut self, p: &Value, is_agent: bool) -> bool {
        let Some(kind) = p["type"].as_str().and_then(EventKind::parse) else {
            return false;
        };
        let address = if is_agent {
            &p["agent"]
        } else {
            &p["terminal"]
        };
        let data = &p["data"];
        if matches!(
            kind,
            EventKind::Created | EventKind::Restarted | EventKind::Labels
        ) {
            let labels = if !data["labels"].is_null() {
                &data["labels"]
            } else {
                &data["record"]["labels"]
            };
            self.note_seen(address, labels);
        }
        let list = if is_agent {
            &mut self.agents
        } else {
            &mut self.terminals
        };
        let at = list.iter().position(|t| &t["address"] == address);
        let whole = match kind {
            EventKind::Created | EventKind::Restarted => Some(data),
            EventKind::Labels => data.get("record"),
            _ => None,
        };
        if let Some(record) = whole {
            let mut next = record.clone();
            if let Some(i) = at {
                for seq_key in ["transcript_seq", "checkpoint_seq"] {
                    let prev = list[i][seq_key].as_u64().unwrap_or(0);
                    let bumped = if kind == EventKind::Restarted {
                        prev + 1
                    } else {
                        prev
                    };
                    if bumped > 0 {
                        next[seq_key] = json!(bumped);
                    }
                }
                if is_agent && kind == EventKind::Labels && next.get("context_usage").is_some() {
                    next["context_usage"] =
                        merge_context_usage(&list[i]["context_usage"], &next["context_usage"]);
                }
                list[i] = next;
            } else {
                list.push(next);
            }
            return true;
        }
        let Some(i) = at else { return false };
        if kind == EventKind::Removed {
            list.remove(i);
            return true;
        }
        let t = &mut list[i];
        let mut set = |keys: &[&str]| keys.iter().for_each(|k| t[*k] = data[*k].clone());
        match kind {
            EventKind::Finished | EventKind::Lost => {
                set(&["reason", "exit_code", "signal", "finished_ms"]);
                t["state"] = if kind == EventKind::Lost {
                    "live"
                } else {
                    "finished"
                }
                .into();
                if kind == EventKind::Lost {
                    t["pid"] = Value::Null;
                    if !data["argv"].is_null() {
                        t["argv"] = data["argv"].clone();
                    }
                    if !data["cwd"].is_null() {
                        t["cwd"] = data["cwd"].clone();
                    }
                }
                if !is_agent || kind == EventKind::Finished {
                    t["pending_permission"] = Value::Null;
                    t["pending_question"] = Value::Null;
                }
                if is_agent && kind == EventKind::Finished {
                    t["inbox_len"] = json!(0);
                    t["inbox"] = json!([]);
                    t["paused_inbox"] = json!([]);
                }
                if let Some(r) = t.as_object_mut() {
                    r.remove("foreground");
                }
            }
            EventKind::Status => {
                set(&["status", "records", "reported"]);
                for k in ["working_since", "work_ms", "total_work_ms", "status_ms"] {
                    if let Some(v) = data.get(k) {
                        t[k] = v.clone();
                    }
                }
                if is_agent {
                    t["pending_permission"] = data["pending_permission"].clone();
                    t["pending_question"] = data["pending_question"].clone();
                    if !data["inbox_len"].is_null() {
                        t["inbox_len"] = data["inbox_len"].clone();
                    }
                    if !data["inbox"].is_null() {
                        t["inbox"] = data["inbox"].clone();
                    } else if data["inbox_len"].as_u64() == Some(0) {
                        t["inbox"] = json!([]);
                    }
                    if let Some(paused) = data.get("paused_inbox") {
                        t["paused_inbox"] = paused.clone();
                    }
                }
            }
            EventKind::Turn => set(&["turn"]),
            EventKind::Title => set(&["title"]),
            EventKind::Digest => set(&["semantic_title", "micro_summary"]),
            EventKind::Labels => set(&["labels"]),
            EventKind::Keep => set(&["keep"]),
            EventKind::Lineage => set(&["lineage"]),
            EventKind::Size => set(&["cols", "rows"]),
            EventKind::Foreground => t["foreground"] = data.clone(),
            EventKind::Config if is_agent => {
                set(&["model", "mode", "permission_mode", "config_options"])
            }
            EventKind::Commands if is_agent => set(&["available_commands"]),
            EventKind::Usage if is_agent => {
                let merged = merge_context_usage(&t["context_usage"], data);
                if t["context_usage"] == merged {
                    return false;
                }
                t["context_usage"] = merged;
            }
            EventKind::Transcript if is_agent => {
                let next = t["transcript_seq"].as_u64().unwrap_or(0) + 1;
                t["transcript_seq"] = json!(next);
            }
            EventKind::Checkpoint => {
                let next = t["checkpoint_seq"].as_u64().unwrap_or(0) + 1;
                t["checkpoint_seq"] = json!(next);
            }
            _ => return false,
        }
        true
    }
}

pub fn merge_context_usage(prev: &Value, next: &Value) -> Value {
    let next_used = next.get("used").and_then(Value::as_u64);
    let next_size = next.get("size").and_then(Value::as_u64);
    let prev_used = prev.get("used").and_then(Value::as_u64).unwrap_or(0);
    let prev_size = prev.get("size").and_then(Value::as_u64).unwrap_or(0);
    if next_used == Some(0) && prev_used > 0 {
        let size = next_size.filter(|&s| s > 0).unwrap_or(prev_size);
        let mut merged = next.clone();
        if let Some(obj) = merged.as_object_mut() {
            obj.insert("used".into(), json!(prev_used));
            if size > 0 {
                obj.insert("size".into(), json!(size));
            }
            return merged;
        }
        return json!({ "used": prev_used, "size": size });
    }
    next.clone()
}

pub fn normalize_parent_address(parent: &str, hello: &Value, machines: &Value) -> Option<String> {
    let (prefix, id) = parent.split_once('/')?;
    let local =
        [hello["core"]["id"].as_str(), hello["core"]["name"].as_str()].contains(&Some(prefix));
    if local {
        return Some(id.to_owned());
    }
    let known = machines["machines"].as_array().into_iter().flatten();
    let machine = known
        .clone()
        .find(|m| m["name"] == prefix || m["id"] == prefix)
        .or_else(|| {
            let mut hosts = known.filter(|m| m["host"] == prefix);
            match (hosts.next(), hosts.next()) {
                (Some(machine), None) => Some(machine),
                _ => None,
            }
        });
    let name = machine.and_then(|m| m["name"].as_str())?;
    Some(format!("{name}/{id}"))
}

pub fn normalize_parents(records: &mut [Value], hello: &Value, machines: &Value) {
    for record in records {
        if let Some(parent) = record["parent"].as_str()
            && let Some(normalized) = normalize_parent_address(parent, hello, machines)
        {
            record["parent"] = normalized.into();
        }
        if let Some(parent) = record.pointer("/lineage/parent").and_then(Value::as_str)
            && let Some(normalized) = normalize_parent_address(parent, hello, machines)
            && let Some(lineage) = record.get_mut("lineage").and_then(Value::as_object_mut)
        {
            lineage.insert("parent".into(), normalized.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_kinds_round_trip() {
        let all = [
            EventKind::Created,
            EventKind::Restarted,
            EventKind::Removed,
            EventKind::Finished,
            EventKind::Lost,
            EventKind::Status,
            EventKind::Turn,
            EventKind::Title,
            EventKind::Digest,
            EventKind::Labels,
            EventKind::Keep,
            EventKind::Size,
            EventKind::Foreground,
            EventKind::Config,
            EventKind::Commands,
            EventKind::Usage,
            EventKind::Transcript,
            EventKind::Checkpoint,
            EventKind::Doc,
        ];
        for k in all {
            assert_eq!(EventKind::parse(k.as_str()), Some(k));
        }
    }

    #[test]
    fn reducer_tracks_agent_and_terminal_transitions() {
        let mut lines = EventLines::new(&json!({
            "seq": 1,
            "terminals": [{ "address": "t1", "state": "live", "turn": 0 }],
            "agents": [{ "address": "a1", "state": "live", "turn": 1, "context_usage": { "used": 1200, "size": 200000 } }]
        }));
        let chunk = format!(
            "{}\n{}\n",
            json!({"method": "event", "params": {"seq": 2, "type": "turn", "terminal": "t1", "data": {"turn": 3}}}),
            json!({"method": "event", "params": {"seq": 3, "type": "usage", "agent": "a1", "data": {"used": 0, "size": 200000}}}),
        );
        let pushed = lines.push(chunk.as_bytes());
        assert!(pushed.terminals);
        let live = lines.live();
        assert_eq!(live["terminals"][0]["turn"], 3);
        assert_eq!(
            live["agents"][0]["context_usage"]["used"], 1200,
            "zero usage must not erase non-zero watermark"
        );
    }

    #[test]
    fn lost_event_updates_parked_argv_and_cwd_and_clears_foreground() {
        let mut lines = EventLines::new(&json!({
            "seq": 10,
            "terminals": [{
                "address": "t2",
                "state": "live",
                "pid": 4210,
                "argv": ["/bin/zsh"],
                "cwd": "/home/u",
                "foreground": { "pid": 4299, "name": "claude", "argv": ["claude"], "cwd": "/home/u/Work/ProjB" },
                "status": { "state": "idle", "app": "claude-code" },
                "reported": true,
                "turn": 3,
                "pending_permission": { "title": "Run bash" }
            }],
            "agents": []
        }));
        let parked = format!(
            "{}\n",
            json!({
                "method": "event",
                "params": {
                    "seq": 11,
                    "type": "lost",
                    "terminal": "t2",
                    "data": {
                        "reason": "parked",
                        "exit_code": null,
                        "signal": null,
                        "finished_ms": null,
                        "argv": ["/bin/zsh", "-ic", "\"$@\"; exec \"$0\" -i", "/bin/zsh", "claude"],
                        "cwd": "/home/u/Work/ProjB"
                    }
                }
            })
        );
        let pushed = lines.push(parked.as_bytes());
        assert!(pushed.terminals);
        let t2 = &lines.live()["terminals"][0];
        assert_eq!(t2["state"], "live");
        assert_eq!(t2["reason"], "parked");
        assert!(t2["pid"].is_null());
        assert!(t2.get("foreground").is_none());
        assert!(t2["pending_permission"].is_null());
        assert_eq!(t2["cwd"], "/home/u/Work/ProjB");
        assert_eq!(
            t2["argv"],
            json!([
                "/bin/zsh",
                "-ic",
                "\"$@\"; exec \"$0\" -i",
                "/bin/zsh",
                "claude"
            ])
        );
        assert_eq!(t2["status"]["app"], "claude-code");
        assert_eq!(t2["turn"], 3);
    }
}
