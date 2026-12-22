//! CodeBuddy CLI (`~/.codebuddy/projects/<slug>/<session_id>.jsonl`) discovery and JSONL parsing.

use super::*;

pub(crate) fn codebuddy_root(home: &Path) -> PathBuf {
    if let Some(env_dir) = std::env::var_os("CODEBUDDY_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(env_dir);
    }
    home.join(".codebuddy")
}

/// Exact CodeBuddy workspace slug (`normalizeWorkspacePathBase`):
/// replace `/`, `\`, `:` with `-`, collapse consecutive `-`, and trim leading/trailing `-`.
/// Preserves `.` and `_`, and has no leading hyphen.
pub(crate) fn codebuddy_slug(cwd: &str) -> String {
    let mut out = String::with_capacity(cwd.len());
    let mut prev_dash = false;
    for ch in cwd.chars() {
        if matches!(ch, '/' | '\\' | ':') || ch == '-' {
            if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(ch);
            prev_dash = false;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub(crate) fn find_codebuddy_session_file_in(home: &Path, cwd: &str, sid: &str) -> Option<PathBuf> {
    let clean_sid = sid.trim();
    if clean_sid.is_empty() || clean_sid.contains('/') || clean_sid.contains('\\') {
        return None;
    }
    let projects = codebuddy_root(home).join("projects");
    if !projects.is_dir() {
        return None;
    }
    if !cwd.trim().is_empty() {
        let exact = projects.join(codebuddy_slug(cwd)).join(format!("{clean_sid}.jsonl"));
        if exact.is_file() {
            return Some(exact);
        }
    }
    if let Ok(dirs) = fs::read_dir(&projects) {
        for entry in dirs.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let cand = dir.join(format!("{clean_sid}.jsonl"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub(crate) fn find_codebuddy_session_file(cwd: &str, sid: &str) -> Option<PathBuf> {
    let home = home_dir()?;
    find_codebuddy_session_file_in(&home, cwd, sid)
}

pub(super) fn discover_codebuddy(home: &Path, cwd: &str, min_mtime: u64) -> Vec<Candidate> {
    let projects = codebuddy_root(home).join("projects");
    if !projects.is_dir() {
        return Vec::new();
    }
    let slug_dir = projects.join(codebuddy_slug(cwd));
    let mut out = Vec::new();
    if slug_dir.is_dir() {
        collect_codebuddy_dir(&slug_dir, min_mtime, &mut out);
        return out;
    }
    if let Ok(dirs) = fs::read_dir(&projects) {
        for entry in dirs.flatten() {
            let dir = entry.path();
            if dir.is_dir() {
                collect_codebuddy_dir(&dir, min_mtime, &mut out);
            }
        }
    }
    out.retain(|c| codebuddy_file_cwd(&c.path).is_some_and(|fc| cwd_matches(&fc, cwd)));
    out
}

fn collect_codebuddy_dir(dir: &Path, min_mtime: u64, out: &mut Vec<Candidate>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") || !path.is_file() {
            continue;
        }
        let mt = mtime_ms(&path);
        if mt < min_mtime {
            continue;
        }
        let first_ts_ms = codebuddy_first_ts(&path);
        out.push(Candidate { path, provider: Provider::Codebuddy, mtime_ms: mt, first_ts_ms });
    }
}

fn codebuddy_first_ts(path: &Path) -> u64 {
    let Ok(file) = File::open(path) else {
        return 0;
    };
    let reader = BufReader::new(file);
    for line in reader.lines().take(12).flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let ts = parse_codebuddy_ts(&v);
        if ts > 0 {
            return ts;
        }
    }
    0
}

fn codebuddy_file_cwd(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    for line in reader.lines().take(16).flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(c) = v.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return Some(c.to_string());
        }
    }
    None
}

fn parse_codebuddy_ts(v: &Value) -> u64 {
    match v.get("timestamp") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => parse_ts_ms(s),
        _ => 0,
    }
}

fn extract_codebuddy_user_text(v: &Value) -> Option<String> {
    let content = v.get("content")?;
    match content {
        Value::String(s) => {
            if is_claude_user_noise(s) {
                return None;
            }
            let clean = clean_claude_text(s);
            (!clean.is_empty()).then_some(clean)
        }
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                let btype = block.get("type").and_then(Value::as_str);
                if matches!(btype, Some("input_text" | "text"))
                    && let Some(raw) = block.get("text").and_then(Value::as_str)
                    && !is_claude_user_noise(raw)
                {
                    let clean = clean_claude_text(raw);
                    if !clean.is_empty() {
                        parts.push(clean);
                    }
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        _ => None,
    }
}

fn extract_codebuddy_tool_output(val: Option<&Value>) -> Option<String> {
    let val = val?;
    match val {
        Value::String(s) => cap_tool_detail(s),
        Value::Object(obj) => obj
            .get("text")
            .or_else(|| obj.get("output"))
            .or_else(|| obj.get("stdout"))
            .or_else(|| obj.get("stderr"))
            .and_then(Value::as_str)
            .and_then(cap_tool_detail),
        Value::Array(_) => value_text_snippet(Some(val)),
        _ => None,
    }
}

pub(crate) fn parse_codebuddy_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut entries: Vec<Entry> = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut tool_indices: HashMap<String, usize> = HashMap::new();
    let mut turn: u64 = 0;
    let mut active_context_window: Option<u64> = None;

    for line in &lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let ts_ms = parse_codebuddy_ts(&v);
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");

        if let Some(m) = v.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            meta.model = Some(m.to_string());
        }
        if let Some(cw) = v.get("contextWindow").and_then(Value::as_u64).filter(|&n| n > 0) {
            active_context_window = Some(cw);
        }

        if let Some(usage) = v.pointer("/message/usage") {
            let input = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
            let output = usage.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
            let total = usage.get("total_tokens").and_then(Value::as_u64).unwrap_or(input + output);
            if total > 0 {
                let size = active_context_window.unwrap_or(200_000);
                meta.context_usage = Some(AcpContextUsage { used: total, size });
            }
        }

        match typ {
            "session-meta" => {}
            "message" => {
                let role = v.get("role").and_then(Value::as_str).unwrap_or("");
                match role {
                    "user" => {
                        let text = extract_codebuddy_user_text(&v).unwrap_or_default();
                        let mut attachments = media::extract_content_images(v.get("content"));
                        media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&text));
                        if !text.is_empty() || !attachments.is_empty() {
                            turn += 1;
                            entries.push(Entry::User { turn, from: None, text, attachments, ts_ms });
                        }
                    }
                    "assistant" => {
                        if let Some(s) = v.get("content").and_then(Value::as_str) {
                            let clean = s.trim();
                            if !clean.is_empty() {
                                entries.push(Entry::Assistant {
                                    turn,
                                    text: clean.to_string(),
                                    attachments: vec![],
                                    ts_ms,
                                });
                            }
                        } else if let Some(blocks) = v.get("content").and_then(Value::as_array) {
                            for block in blocks {
                                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                                match btype {
                                    "output_text" | "text" => {
                                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                                            let clean = t.trim();
                                            if !clean.is_empty() {
                                                entries.push(Entry::Assistant {
                                                    turn,
                                                    text: clean.to_string(),
                                                    attachments: vec![],
                                                    ts_ms,
                                                });
                                            }
                                        }
                                    }
                                    "reasoning" | "thinking" => {
                                        if let Some(t) =
                                            block.get("text").or_else(|| block.get("thinking")).and_then(Value::as_str)
                                        {
                                            let clean = t.trim();
                                            if !clean.is_empty() {
                                                entries.push(Entry::Thought { turn, text: clean.to_string(), ts_ms });
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            "reasoning" => {
                if let Some(t) = v.get("text").or_else(|| v.get("summary")).and_then(Value::as_str) {
                    let clean = t.trim();
                    if !clean.is_empty() {
                        entries.push(Entry::Thought { turn, text: clean.to_string(), ts_ms });
                    }
                }
            }
            "function_call" => {
                let name = v.get("name").and_then(Value::as_str).unwrap_or("tool");
                let call_id = v.get("callId").and_then(Value::as_str).unwrap_or("");
                let args_val = match v.get("arguments") {
                    Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).unwrap_or(Value::Null),
                    Some(other) => other.clone(),
                    None => Value::Null,
                };
                let (tool_kind, title) = summarize_claude_tool(name, &args_val);
                let detail = claude_tool_detail(name, &args_val);
                let idx = entries.len();
                entries.push(Entry::ToolCall {
                    turn,
                    id: call_id.to_string(),
                    title,
                    tool_kind,
                    status: "in_progress".to_string(),
                    detail,
                    attachments: vec![],
                    ts_ms,
                });
                if !call_id.is_empty() {
                    tool_indices.insert(call_id.to_string(), idx);
                }
            }
            "function_call_result" => {
                let call_id = v.get("callId").and_then(Value::as_str).unwrap_or("");
                let status_raw = v.get("status").and_then(Value::as_str).unwrap_or("completed");
                let new_status = if status_raw.eq_ignore_ascii_case("error")
                    || status_raw.eq_ignore_ascii_case("failed")
                    || v.get("isError").and_then(Value::as_bool) == Some(true)
                {
                    "failed"
                } else {
                    "completed"
                };
                let out_snip = extract_codebuddy_tool_output(v.get("output"));
                if let Some(&idx) = tool_indices.get(call_id) {
                    merge_tool_output(&mut entries, idx, new_status, out_snip);
                }
            }
            _ => {}
        }
    }

    cap_entries(&mut entries);
    (entries, meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codebuddy_slug_matches_normalize_workspace_path_base() {
        assert_eq!(codebuddy_slug("/home/zzh0838/Work/KnowBase/AI2D/herdr2"), "home-zzh0838-Work-KnowBase-AI2D-herdr2");
        assert_eq!(codebuddy_slug("/tmp/cb.slug_test-abc"), "tmp-cb.slug_test-abc");
        assert_eq!(codebuddy_slug(r"C:\Users\dev\my_repo.v1"), "C-Users-dev-my_repo.v1");
    }

    #[test]
    fn codebuddy_discovery_and_parser_handle_real_schema() {
        let home = std::env::temp_dir().join(format!("h2-cb-disc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let cwd = "/tmp/cb.slug_test-abc";
        let proj = home.join(".codebuddy/projects").join(codebuddy_slug(cwd));
        fs::create_dir_all(&proj).unwrap();
        let sid = "cb-sid-1";
        let path = proj.join(format!("{sid}.jsonl"));
        let lines = [
            json!({"type":"session-meta","contextWindow":256000,"timestamp":1797395508000u64}),
            json!({"id":"u1","timestamp":1797395508080u64,"type":"message","role":"user","content":[{"type":"input_text","text":"Fix bug"}],"sessionId":sid,"cwd":cwd}),
            json!({"id":"fc1","parentId":"u1","timestamp":1797395508200u64,"type":"function_call","callId":"call_1","name":"Bash","arguments":"{\"command\":\"cargo test\"}","sessionId":sid,"cwd":cwd,"message":{"usage":{"input_tokens":120,"output_tokens":30,"total_tokens":150}}}),
            json!({"id":"fr1","parentId":"fc1","timestamp":1797395508500u64,"type":"function_call_result","name":"Bash","callId":"call_1","status":"completed","output":{"type":"text","text":"ok"},"sessionId":sid,"cwd":cwd}),
            json!({"id":"a1","parentId":"fr1","timestamp":1797395508900u64,"type":"message","role":"assistant","status":"completed","content":[{"type":"reasoning","text":"Checking"},{"type":"output_text","text":"All tests pass."}],"sessionId":sid,"cwd":cwd}),
        ];
        let body = lines.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n") + "\n";
        fs::write(&path, body).unwrap();

        assert_eq!(find_codebuddy_session_file_in(&home, cwd, sid).as_deref(), Some(path.as_path()));
        let found = discover_codebuddy(&home, cwd, 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].provider, Provider::Codebuddy);

        let (entries, meta) = parse_codebuddy_jsonl(&path);
        assert_eq!(meta.context_usage.as_ref().map(|u| (u.used, u.size)), Some((150, 256000)));
        assert!(matches!(&entries[0], Entry::User { turn: 1, text, .. } if text == "Fix bug"));
        assert!(
            matches!(&entries[1], Entry::ToolCall { status, detail: Some(d), .. } if status == "completed" && d == "ok")
        );
        assert!(matches!(&entries[2], Entry::Thought { text, .. } if text == "Checking"));
        assert!(matches!(&entries[3], Entry::Assistant { text, .. } if text == "All tests pass."));
        let _ = fs::remove_dir_all(&home);
    }
}
