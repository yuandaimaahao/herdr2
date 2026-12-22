#[allow(unused_imports)]
use super::*;

pub(super) fn read_bounded_lines(path: &Path) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let len = meta.len();
    let mut buf = Vec::new();
    let truncated = len > MAX_FILE_BYTES;
    if truncated && file.seek(SeekFrom::Start(len - MAX_FILE_BYTES)).is_err() {
        return Vec::new();
    }
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if truncated && !lines.is_empty() {
        lines.remove(0);
    }
    lines
}

pub(super) fn merge_tool_output(entries: &mut [Entry], idx: usize, new_status: &str, output_snippet: Option<String>) {
    let Some(Entry::ToolCall { status, detail, .. }) = entries.get_mut(idx) else {
        return;
    };
    *status = new_status.to_string();
    let Some(out) = output_snippet.as_deref().and_then(cap_tool_detail) else {
        return;
    };
    match detail {
        Some(prev) if !prev.contains(&out) => {
            *detail = cap_tool_detail(&format!("{prev}\n\n{out}"));
        }
        None => *detail = Some(out),
        _ => {}
    }
}

pub(super) fn value_text_snippet(val: Option<&Value>) -> Option<String> {
    let val = val?;
    match val {
        Value::String(s) => cap_tool_detail(s),
        Value::Array(arr) => {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(|item| {
                    item.as_str()
                        .or_else(|| item.get("text").and_then(Value::as_str))
                        .or_else(|| item.get("output").and_then(Value::as_str))
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() { None } else { cap_tool_detail(&parts.join("\n")) }
        }
        Value::Object(obj) => obj
            .get("output")
            .or_else(|| obj.get("stdout"))
            .or_else(|| obj.get("text"))
            .or_else(|| obj.get("stderr"))
            .and_then(Value::as_str)
            .and_then(cap_tool_detail),
        _ => None,
    }
}

pub(super) fn claude_tool_detail(name: &str, input: &Value) -> Option<String> {
    if let Some(q) = format_question_tool_detail(name, input) {
        return Some(q);
    }
    match name {
        "Edit" | "MultiEdit" => {
            let path = input.get("file_path").and_then(Value::as_str).unwrap_or("file");
            let old_t = input.get("old_string").and_then(Value::as_str).unwrap_or("");
            let new_t = input.get("new_string").and_then(Value::as_str).unwrap_or("");
            if old_t.is_empty() && new_t.is_empty() {
                return None;
            }
            let mut diff = format!("--- {path}\n+++ {path}");
            for line in old_t.lines().take(25) {
                diff.push_str("\n- ");
                diff.push_str(line);
            }
            for line in new_t.lines().take(25) {
                diff.push_str("\n+ ");
                diff.push_str(line);
            }
            cap_tool_detail(&diff)
        }
        "Write" => {
            let content = input.get("content").and_then(Value::as_str)?;
            cap_tool_detail(content)
        }
        "Bash" => {
            let cmd = input.get("command").and_then(Value::as_str)?.trim();
            if cmd.contains('\n') || cmd.len() > 120 { cap_tool_detail(cmd) } else { None }
        }
        _ => None,
    }
}

pub(crate) fn parse_claude_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let settings = load_claude_settings();
    parse_claude_jsonl_with_settings(path, settings.as_ref())
}

pub(super) fn parse_claude_jsonl_with_settings(path: &Path, settings: Option<&Value>) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut entries: Vec<Entry> = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut tool_indices: HashMap<String, usize> = HashMap::new();
    let mut turn: u64 = 0;
    let mut active_context_window: Option<u64> = None;
    let mut model_windows: HashMap<String, u64> = HashMap::new();
    let mut last_used: Option<u64> = None;

    let apply_model_switch = |raw_spec: &str,
                              meta: &mut ReadSessionMeta,
                              active_context_window: &mut Option<u64>,
                              model_windows: &mut HashMap<String, u64>| {
        let (resolved_model, resolved_window) = resolve_claude_model_spec(raw_spec, settings);
        let prev_base = meta.model.as_deref().map(|m| strip_model_context_suffix(m).to_ascii_lowercase());
        let next_base = strip_model_context_suffix(&resolved_model).to_ascii_lowercase();
        if prev_base.as_deref() != Some(next_base.as_str()) {
            *active_context_window = None;
        }
        if let Some(sz) = resolved_window {
            if !next_base.is_empty() {
                model_windows.insert(next_base, sz);
            }
            *active_context_window = Some(sz);
        }
        meta.model = Some(resolved_model);
    };

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if meta.session_id.is_none()
            && let Some(sid) = v.get("sessionId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            meta.session_id = Some(sid.to_string());
        }
        if let Some(pm) = v.get("permissionMode").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            meta.mode =
                Some(if pm == "bypassPermissions" { "dangerously-skip-permissions".into() } else { pm.to_string() });
        }
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || v.get("isMeta").and_then(Value::as_bool) == Some(true)
            || v.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
            || v.get("isVisibleInTranscriptOnly").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let ts_ms = v.get("timestamp").and_then(Value::as_str).map(parse_ts_ms).unwrap_or(0);
        match v.get("type").and_then(Value::as_str) {
            Some("system") => {
                if v.get("subtype").and_then(Value::as_str) == Some("compact_boundary") {
                    entries.push(Entry::Thought {
                        turn,
                        text: "[compacted] 上下文已自动压缩，继续执行中…".to_string(),
                        ts_ms,
                    });
                }
            }
            Some("user") => {
                let Some(content) = v.pointer("/message/content") else {
                    continue;
                };
                match content {
                    Value::String(s) => {
                        if let Some(raw_spec) = parse_claude_model_switch_stdout(s) {
                            apply_model_switch(&raw_spec, &mut meta, &mut active_context_window, &mut model_windows);
                        }
                        if is_claude_command_noise(s) {
                            continue;
                        }
                        let clean = strip_system_reminders(s);
                        let attachments = media::extract_inline_image_paths(&clean);
                        if !clean.is_empty() || !attachments.is_empty() {
                            turn += 1;
                            entries.push(Entry::User { turn, from: None, text: clean, attachments, ts_ms });
                        }
                    }
                    Value::Array(blocks) => {
                        let mut text_parts = Vec::new();
                        let mut attachments = Vec::new();
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str) {
                                Some("tool_result") => {
                                    if let Some(id) = block.get("tool_use_id").and_then(Value::as_str)
                                        && let Some(&idx) = tool_indices.get(id)
                                    {
                                        let is_err = block.get("is_error").and_then(Value::as_bool) == Some(true);
                                        let new_status = if is_err { "failed" } else { "completed" };
                                        let out = value_text_snippet(block.get("content"));
                                        merge_tool_output(&mut entries, idx, new_status, out);
                                    }
                                }
                                Some("text") => {
                                    if let Some(raw) = block.get("text").and_then(Value::as_str) {
                                        if let Some(raw_spec) = parse_claude_model_switch_stdout(raw) {
                                            apply_model_switch(
                                                &raw_spec,
                                                &mut meta,
                                                &mut active_context_window,
                                                &mut model_windows,
                                            );
                                        }
                                        if is_claude_command_noise(raw)
                                            || raw.trim_start().starts_with("[Request interrupted by user")
                                        {
                                            continue;
                                        }
                                        let clean = strip_system_reminders(raw);
                                        if !clean.is_empty() {
                                            text_parts.push(clean);
                                        }
                                    }
                                }
                                _ => {
                                    if let Some(att) = media::extract_content_block_image(block) {
                                        media::merge_dedup_attachments(&mut attachments, vec![att]);
                                    }
                                }
                            }
                        }
                        let joined = text_parts.join("\n\n");
                        media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&joined));
                        if !joined.is_empty() || !attachments.is_empty() {
                            turn += 1;
                            entries.push(Entry::User {
                                turn,
                                from: None,
                                text: joined,
                                attachments,
                                ts_ms,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Some("api-request") => {
                let req_model =
                    v.pointer("/params/model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                let beta_1m = v.pointer("/params/betas").and_then(Value::as_array).is_some_and(|betas| {
                    betas.iter().filter_map(Value::as_str).any(|b| b.to_ascii_lowercase().starts_with("context-1m-"))
                });
                let req_window = req_model.and_then(parse_context_window_from_model_name).or(if beta_1m {
                    Some(1_000_000)
                } else {
                    None
                });
                if let Some(m) = req_model {
                    let prev_base =
                        meta.model.as_deref().map(|cur| strip_model_context_suffix(cur).to_ascii_lowercase());
                    let next_base = strip_model_context_suffix(m).to_ascii_lowercase();
                    if prev_base.as_deref() != Some(next_base.as_str()) {
                        active_context_window = None;
                        meta.model = Some(m.to_string());
                    }
                    if let Some(sz) = req_window {
                        if !next_base.is_empty() {
                            model_windows.insert(next_base, sz);
                        }
                        active_context_window = Some(sz);
                    }
                } else if let Some(sz) = req_window {
                    active_context_window = Some(sz);
                }
            }
            Some("cost-state") => {
                if let Some(map) = v.get("modelUsage").and_then(Value::as_object) {
                    let cur_base = meta.model.as_deref().map(|m| strip_model_context_suffix(m).to_ascii_lowercase());
                    for (model_key, entry) in map {
                        let sz = entry
                            .get("contextWindow")
                            .or_else(|| entry.get("context_window"))
                            .and_then(Value::as_u64)
                            .filter(|&n| n > 0)
                            .or_else(|| parse_context_window_from_model_name(model_key));
                        if let Some(sz) = sz {
                            let key_base = strip_model_context_suffix(model_key).to_ascii_lowercase();
                            if !key_base.is_empty() {
                                model_windows.insert(key_base.clone(), sz);
                            }
                            if cur_base.is_none() || cur_base.as_deref() == Some(key_base.as_str()) {
                                active_context_window = Some(sz);
                            }
                        }
                    }
                }
            }
            Some("assistant") => {
                if let Some(model) =
                    v.pointer("/message/model").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
                {
                    let prev_base = meta.model.as_deref().map(|m| strip_model_context_suffix(m).to_ascii_lowercase());
                    let next_base = strip_model_context_suffix(model).to_ascii_lowercase();
                    if prev_base.as_deref() != Some(next_base.as_str()) {
                        active_context_window = None;
                        meta.model = Some(model.to_string());
                    } else if parse_context_window_from_model_name(model).is_some()
                        || meta.model.as_deref().and_then(parse_context_window_from_model_name).is_none()
                    {
                        meta.model = Some(model.to_string());
                    }
                    if let Some(sz) = parse_context_window_from_model_name(model) {
                        if !next_base.is_empty() {
                            model_windows.insert(next_base, sz);
                        }
                        active_context_window = Some(sz);
                    }
                }
                if let Some(usage) = v.pointer("/message/usage") {
                    let input_tok = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_create = usage.get("cache_creation_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read = usage.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let used = input_tok + cache_create + cache_read;
                    if used > 0 {
                        last_used = Some(used);
                    }
                }
                let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else {
                    continue;
                };
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("thinking") => {
                            if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                                let clean = text.trim();
                                if !clean.is_empty() {
                                    entries.push(Entry::Thought { turn, text: clean.to_string(), ts_ms });
                                }
                            }
                        }
                        Some("tool_use") => {
                            let id = block.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let input = block.get("input").unwrap_or(&Value::Null);
                            if name == "TodoWrite"
                                && let Some(todos) = input.get("todos").and_then(Value::as_array)
                            {
                                let items = format_todos(todos);
                                if !items.is_empty() {
                                    entries.push(Entry::Plan { turn, items, ts_ms });
                                }
                                continue;
                            }
                            let (tool_kind, title) = summarize_claude_tool(name, input);
                            let detail = claude_tool_detail(name, input);
                            let idx = entries.len();
                            entries.push(Entry::ToolCall {
                                turn,
                                id: id.clone(),
                                title,
                                tool_kind,
                                status: "in_progress".to_string(),
                                detail,
                                attachments: vec![],
                                ts_ms,
                            });
                            if !id.is_empty() {
                                tool_indices.insert(id, idx);
                            }
                        }
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                let clean = text.trim();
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
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(used) = last_used {
        let model_base = meta.model.as_deref().map(|m| strip_model_context_suffix(m).to_ascii_lowercase());
        let size = active_context_window
            .or_else(|| meta.model.as_deref().and_then(parse_context_window_from_model_name))
            .or_else(|| model_base.as_deref().and_then(|b| model_windows.get(b).copied()))
            .or_else(|| meta.model.as_deref().and_then(|m| lookup_claude_settings_context_window_in(m, settings)))
            .unwrap_or(if used > 200_000 { 1_000_000 } else { 200_000 });
        meta.context_usage = Some(AcpContextUsage { used, size });
    }
    if !entries.is_empty() || !meta.is_empty() {
        if meta.session_id.is_none()
            && let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with("agent-"))
        {
            meta.session_id = Some(stem.to_string());
        }
        meta.provider.get_or_insert_with(|| "claude".to_string());
    }
    (entries, meta)
}

pub(super) fn load_claude_settings() -> Option<Value> {
    let home = home_dir()?;
    let settings_path = claude_root(&home, None).join("settings.json");
    let raw = fs::read_to_string(settings_path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(super) fn strip_ansi_csi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ('@'..='~').contains(&ch) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

pub(super) fn parse_claude_model_switch_stdout(raw: &str) -> Option<String> {
    let inner = if let Some(start) = raw.find("<local-command-stdout>") {
        let after = &raw[start + "<local-command-stdout>".len()..];
        let end = after.find("</local-command-stdout>").unwrap_or(after.len());
        &after[..end]
    } else {
        return None;
    };
    let clean = strip_ansi_csi(inner);
    let lower = clean.to_ascii_lowercase();
    let prefix = "set model to ";
    let idx = lower.find(prefix)?;
    let rest = clean[idx + prefix.len()..].trim();
    if rest.is_empty() {
        return None;
    }
    if let Some(after_tick) = rest.strip_prefix('`')
        && let Some(end_tick) = after_tick.find('`')
    {
        let spec = after_tick[..end_tick].trim();
        if !spec.is_empty() {
            return Some(spec.to_string());
        }
    }
    let first_line = rest.lines().next().unwrap_or(rest).trim();
    let lower_line = first_line.to_ascii_lowercase();
    let cut = [" and saved as your default", " for this session", " (saved as default"]
        .iter()
        .filter_map(|marker| lower_line.find(marker))
        .min()
        .unwrap_or(first_line.len());
    let spec = first_line[..cut].trim().trim_end_matches('.').trim();
    (!spec.is_empty()).then(|| spec.to_string())
}

pub(super) fn resolve_claude_model_spec(raw_spec: &str, settings: Option<&Value>) -> (String, Option<u64>) {
    let spec = raw_spec.trim();
    if let Some(v) = settings
        && let Some(opts) = v.pointer("/modelPicker/options").and_then(Value::as_array)
    {
        for opt in opts {
            let label = opt.get("label").and_then(Value::as_str).map(str::trim).unwrap_or("");
            let model = opt.get("model").and_then(Value::as_str).map(str::trim).unwrap_or("");
            if model.is_empty() {
                continue;
            }
            if (!label.is_empty() && label.eq_ignore_ascii_case(spec))
                || model.eq_ignore_ascii_case(spec)
                || strip_model_context_suffix(model).eq_ignore_ascii_case(spec)
            {
                let sz =
                    parse_context_window_from_model_name(model).or_else(|| parse_context_window_from_model_name(spec));
                return (model.to_string(), sz);
            }
        }
    }
    // Official Claude Code output like `Default (recommended) (claude-sonnet-4-6)` or `Opus (claude-opus-4-6[1m])`.
    if let Some(open) = spec.rfind('(')
        && let Some(inside) = spec[open + 1..].strip_suffix(')')
    {
        let cand = inside.trim();
        if !cand.is_empty()
            && !cand.contains(char::is_whitespace)
            && (cand.contains('-') || cand.contains('/') || cand.contains('[') || cand.contains('@'))
        {
            let sz = parse_context_window_from_model_name(cand)
                .or_else(|| parse_context_window_from_model_name(spec))
                .or_else(|| lookup_claude_settings_context_window_in(cand, settings));
            return (cand.to_string(), sz);
        }
    }
    let sz =
        parse_context_window_from_model_name(spec).or_else(|| lookup_claude_settings_context_window_in(spec, settings));
    (spec.to_string(), sz)
}

pub(super) fn parse_token_size_suffix(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(num) = s.strip_suffix('m') {
        let v: f64 = num.parse().ok()?;
        if v.is_finite() && v > 0.0 {
            return Some((v * 1_000_000.0).round() as u64);
        }
    } else if let Some(num) = s.strip_suffix('k') {
        let v: f64 = num.parse().ok()?;
        if v.is_finite() && v > 0.0 {
            return Some((v * 1_000.0).round() as u64);
        }
    } else if let Ok(v) = s.parse::<u64>()
        && v >= 16_000
    {
        return Some(v);
    }
    None
}

pub(super) fn strip_model_context_suffix(model: &str) -> &str {
    let mut s = model.trim();
    if let Some(idx) = s.rfind('[')
        && s.ends_with(']')
    {
        s = &s[..idx];
    }
    if let Some(idx) = s.rfind('@')
        && parse_token_size_suffix(&s[idx + 1..]).is_some()
    {
        s = &s[..idx];
    }
    s.trim()
}

pub(super) fn parse_context_window_from_model_name(model: &str) -> Option<u64> {
    let s = model.trim();
    // Match `[1m]`, `[500k]` anywhere in the model name/label.
    let mut rest = s;
    while let Some(start) = rest.find('[') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else { break };
        if let Some(sz) = parse_token_size_suffix(&after[..end]) {
            return Some(sz);
        }
        rest = &after[end + 1..];
    }
    // Match `@500k` or `@ 500k` (even when followed by ` · Cursor` or whitespace).
    let mut at_rest = s;
    while let Some(at) = at_rest.find('@') {
        let after = at_rest[at + 1..].trim_start();
        let tok_end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(after.len());
        if tok_end > 0
            && let Some(sz) = parse_token_size_suffix(&after[..tok_end])
        {
            return Some(sz);
        }
        at_rest = after;
    }
    None
}

pub(super) fn lookup_claude_settings_context_window_in(model: &str, settings: Option<&Value>) -> Option<u64> {
    let v = settings?;
    let base = strip_model_context_suffix(model).to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    if let Some(opts) = v.pointer("/modelPicker/options").and_then(Value::as_array) {
        for opt in opts {
            if let Some(m) = opt.get("model").and_then(Value::as_str)
                && strip_model_context_suffix(m).eq_ignore_ascii_case(&base)
                && let Some(sz) = parse_context_window_from_model_name(m)
            {
                return Some(sz);
            }
        }
    }
    if let Some(env) = v.get("env").and_then(Value::as_object) {
        for (k, val) in env {
            if k.ends_with("_MODEL")
                && let Some(m) = val.as_str()
                && strip_model_context_suffix(m).eq_ignore_ascii_case(&base)
                && let Some(sz) = parse_context_window_from_model_name(m)
            {
                return Some(sz);
            }
        }
    }
    None
}

pub(super) fn is_claude_command_noise(s: &str) -> bool {
    s.contains("<local-command-caveat>")
        || s.contains("<command-name>")
        || s.contains("<local-command-stdout>")
        || s.contains("<local-command-stderr>")
}

pub(crate) fn strip_system_reminders(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<system-reminder>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + "<system-reminder>".len()..];
        if let Some(end) = after.find("</system-reminder>") {
            rest = &after[end + "</system-reminder>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub(super) fn format_todos(todos: &[Value]) -> Vec<String> {
    todos
        .iter()
        .filter_map(|t| {
            let content = t.get("content").and_then(Value::as_str)?.trim();
            if content.is_empty() {
                return None;
            }
            let prefix = match t.get("status").and_then(Value::as_str) {
                Some("completed") => "[x] ",
                Some("in_progress") => "[~] ",
                _ => "[ ] ",
            };
            Some(format!("{prefix}{content}"))
        })
        .collect()
}

pub(super) fn summarize_claude_tool(name: &str, input: &Value) -> (Option<String>, String) {
    if let Some(q) = summarize_question_tool(name, input) {
        return q;
    }
    let str_field = |k: &str| input.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    match name {
        "Bash" => {
            let title = str_field("command").or_else(|| str_field("description")).unwrap_or("Bash");
            (Some("execute".into()), title.to_string())
        }
        "Read" => {
            let title = match str_field("file_path") {
                Some(p) => format!("Read {p}"),
                None => "Read".to_string(),
            };
            (Some("read".into()), title)
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let path = str_field("file_path").or_else(|| str_field("notebook_path"));
            let title = match path {
                Some(p) => format!("{name} {p}"),
                None => name.to_string(),
            };
            (Some("edit".into()), title)
        }
        "Grep" | "Glob" | "WebSearch" | "WebFetch" => {
            let q = str_field("pattern").or_else(|| str_field("query")).or_else(|| str_field("url"));
            let title = match q {
                Some(q) => format!("{name} {q}"),
                None => name.to_string(),
            };
            (Some("search".into()), title)
        }
        _ => (None, name.to_string()),
    }
}

pub(super) fn codex_tool_detail(name: &str, args: &Value) -> Option<String> {
    if let Some(q) = format_question_tool_detail(name, args) {
        return Some(q);
    }
    match name {
        "apply_patch" => args.as_str().and_then(cap_tool_detail),
        "shell" | "shell_command" | "exec_command" => {
            let cmd = args.get("command").or_else(|| args.get("cmd")).and_then(Value::as_str)?.trim();
            if cmd.contains('\n') || cmd.len() > 120 { cap_tool_detail(cmd) } else { None }
        }
        _ => None,
    }
}

pub(crate) fn parse_codex_jsonl(path: &Path) -> (Vec<Entry>, ReadSessionMeta) {
    let lines = read_bounded_lines(path);
    let mut parsed: Vec<Value> = Vec::new();
    let mut has_event_user_msg = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if v.get("type").and_then(Value::as_str) == Some("event_msg")
            && v.pointer("/payload/type").and_then(Value::as_str) == Some("user_message")
        {
            has_event_user_msg = true;
        }
        parsed.push(v);
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut meta = ReadSessionMeta::default();
    let mut tool_indices: HashMap<String, usize> = HashMap::new();
    let mut turn: u64 = 0;

    for v in parsed {
        let ts_ms = v.get("timestamp").and_then(Value::as_str).map(parse_ts_ms).unwrap_or(0);
        match v.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                if meta.session_id.is_none()
                    && let Some(sid) =
                        v.pointer("/payload/id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                {
                    meta.session_id = Some(sid.to_string());
                }
                if let Some(m) = v.pointer("/payload/model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    meta.model = Some(m.to_string());
                }
            }
            Some("turn_context") => {
                if let Some(payload) = v.get("payload") {
                    if let Some(m) = payload.get("model").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                        meta.model = Some(m.to_string());
                    }
                    if let Some(e) = payload.get("effort").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                        meta.reasoning_effort = Some(e.to_string());
                    }
                    if let Some(p) =
                        payload.get("approval_policy").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
                    {
                        meta.mode = Some(p.to_string());
                    }
                }
            }
            Some("event_msg") => {
                let ev_type = v.pointer("/payload/type").and_then(Value::as_str);
                if ev_type == Some("user_message") {
                    let clean = v.pointer("/payload/message").and_then(Value::as_str).map(str::trim).unwrap_or("");
                    let mut attachments = v.get("payload").map(media::extract_codex_event_images).unwrap_or_default();
                    media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(clean));
                    if !clean.is_empty() || !attachments.is_empty() {
                        turn += 1;
                        entries.push(Entry::User {
                            turn,
                            from: None,
                            text: clean.to_string(),
                            attachments,
                            ts_ms,
                        });
                    }
                } else if ev_type == Some("token_count")
                    && let Some(info) = v.pointer("/payload/info")
                {
                    let used = info
                        .pointer("/last_token_usage/total_tokens")
                        .or_else(|| info.pointer("/total_token_usage/total_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let size = info.get("model_context_window").and_then(Value::as_u64).unwrap_or(0);
                    if size > 0 {
                        meta.context_usage = Some(AcpContextUsage { used, size });
                    }
                } else if ev_type == Some("context_compacted") {
                    let already_marked = matches!(
                        entries.last(),
                        Some(Entry::Thought { text, .. }) if text.starts_with("[compacted]")
                    );
                    if !already_marked {
                        entries.push(Entry::Thought {
                            turn,
                            text: "[compacted] 上下文已自动压缩，继续执行中…".to_string(),
                            ts_ms,
                        });
                    }
                }
            }
            Some("compacted") => {
                let already_marked = matches!(
                    entries.last(),
                    Some(Entry::Thought { text, .. }) if text.starts_with("[compacted]")
                );
                if !already_marked {
                    entries.push(Entry::Thought {
                        turn,
                        text: "[compacted] 上下文已自动压缩，继续执行中…".to_string(),
                        ts_ms,
                    });
                }
            }
            Some("response_item") => {
                let Some(payload) = v.get("payload") else {
                    continue;
                };
                match payload.get("type").and_then(Value::as_str) {
                    Some("reasoning") => {
                        let summary_parts: Vec<&str> = payload
                            .get("summary")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !summary_parts.is_empty() {
                            entries.push(Entry::Thought { turn, text: summary_parts.join("\n\n"), ts_ms });
                        }
                    }
                    Some("function_call") | Some("custom_tool_call") => {
                        let call_id = payload.get("call_id").and_then(Value::as_str).unwrap_or("").to_string();
                        let name = payload.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let raw_args = payload.get("arguments").or_else(|| payload.get("input"));
                        let args_val = match raw_args {
                            Some(Value::String(s)) => {
                                serde_json::from_str::<Value>(s).unwrap_or(Value::String(s.clone()))
                            }
                            Some(other) => other.clone(),
                            None => Value::Null,
                        };
                        if name == "update_plan"
                            && let Some(plan) = args_val.get("plan").and_then(Value::as_array)
                        {
                            let items: Vec<String> = plan
                                .iter()
                                .filter_map(|p| {
                                    let step = p.get("step").and_then(Value::as_str)?.trim();
                                    if step.is_empty() {
                                        return None;
                                    }
                                    let prefix = match p.get("status").and_then(Value::as_str) {
                                        Some("completed") => "[x] ",
                                        Some("in_progress") => "[~] ",
                                        _ => "[ ] ",
                                    };
                                    Some(format!("{prefix}{step}"))
                                })
                                .collect();
                            if !items.is_empty() {
                                entries.push(Entry::Plan { turn, items, ts_ms });
                            }
                            continue;
                        }
                        let (tool_kind, title) = summarize_codex_tool(name, &args_val);
                        let detail = codex_tool_detail(name, &args_val);
                        let idx = entries.len();
                        entries.push(Entry::ToolCall {
                            turn,
                            id: call_id.clone(),
                            title,
                            tool_kind,
                            status: "in_progress".to_string(),
                            detail,
                            attachments: vec![],
                            ts_ms,
                        });
                        if !call_id.is_empty() {
                            tool_indices.insert(call_id, idx);
                        }
                    }
                    Some("function_call_output") | Some("custom_tool_call_output") => {
                        if let Some(call_id) = payload.get("call_id").and_then(Value::as_str)
                            && let Some(&idx) = tool_indices.get(call_id)
                        {
                            let failed = codex_output_failed(payload.get("output"));
                            let new_status = if failed { "failed" } else { "completed" };
                            let out = value_text_snippet(payload.get("output"));
                            merge_tool_output(&mut entries, idx, new_status, out);
                        }
                    }
                    Some("message") => {
                        let role = payload.get("role").and_then(Value::as_str);
                        if role == Some("assistant") {
                            let text = join_codex_message_texts(payload, &["output_text", "text"]);
                            if !text.is_empty() {
                                entries.push(Entry::Assistant { turn, text, attachments: vec![], ts_ms });
                            }
                        } else if role == Some("user") {
                            let content_imgs = media::extract_content_images(payload.get("content"));
                            if has_event_user_msg {
                                if !content_imgs.is_empty()
                                    && let Some(Entry::User { attachments, .. }) = entries.iter_mut().rev().find(|e| matches!(e, Entry::User { .. }))
                                {
                                    media::merge_dedup_attachments(attachments, content_imgs);
                                }
                            } else {
                                let parts: Vec<String> = payload
                                    .get("content")
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter(|b| b.get("type").and_then(Value::as_str) == Some("input_text"))
                                            .filter_map(|b| b.get("text").and_then(Value::as_str))
                                            .map(str::trim)
                                            .filter(|t| {
                                                !t.is_empty()
                                                    && !t.starts_with("<environment_context>")
                                                    && !t.starts_with("<permissions instructions>")
                                                    && !t.starts_with("# AGENTS.md")
                                            })
                                            .map(str::to_string)
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let joined = parts.join("\n\n");
                                let mut attachments = content_imgs;
                                media::merge_dedup_attachments(&mut attachments, media::extract_inline_image_paths(&joined));
                                if !joined.is_empty() || !attachments.is_empty() {
                                    turn += 1;
                                    entries.push(Entry::User {
                                        turn,
                                        from: None,
                                        text: joined,
                                        attachments,
                                        ts_ms,
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if !entries.is_empty() || !meta.is_empty() {
        if meta.session_id.is_none() {
            meta.session_id = codex_sid_from_header(path);
        }
        meta.provider.get_or_insert_with(|| "codex".to_string());
    }
    (entries, meta)
}

pub(super) fn join_codex_message_texts(payload: &Value, types: &[&str]) -> String {
    payload
        .get("content")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|b| b.get("type").and_then(Value::as_str).is_some_and(|t| types.contains(&t)))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        })
        .unwrap_or_default()
}

pub(super) fn summarize_codex_tool(name: &str, args: &Value) -> (Option<String>, String) {
    if let Some(q) = summarize_question_tool(name, args) {
        return q;
    }
    let str_field = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    match name {
        "shell" | "shell_command" | "exec_command" => {
            if let Some(cmd) = str_field("command").or_else(|| str_field("cmd")) {
                return (Some("execute".into()), cmd.to_string());
            }
            if let Some(arr) = args.get("command").and_then(Value::as_array) {
                let joined: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                if !joined.is_empty() {
                    return (Some("execute".into()), joined.join(" "));
                }
            }
            (Some("execute".into()), name.to_string())
        }
        "apply_patch" => {
            let summary = args
                .as_str()
                .and_then(|s| {
                    s.lines().find(|l| {
                        l.starts_with("*** Update File:")
                            || l.starts_with("*** Add File:")
                            || l.starts_with("*** Delete File:")
                    })
                })
                .map(|l| l.trim_start_matches('*').trim().to_string())
                .unwrap_or_else(|| "apply_patch".to_string());
            (Some("edit".into()), summary)
        }
        "read_file" | "view_file" => {
            let p = str_field("path").or_else(|| str_field("file_path"));
            (Some("read".into()), p.map_or_else(|| name.to_string(), |p| format!("{name} {p}")))
        }
        "grep" | "rg" | "find_files" | "web_search" => {
            let q = str_field("pattern").or_else(|| str_field("query")).or_else(|| str_field("q"));
            (Some("search".into()), q.map_or_else(|| name.to_string(), |q| format!("{name} {q}")))
        }
        _ => (None, name.to_string()),
    }
}

pub(super) fn codex_output_failed(output: Option<&Value>) -> bool {
    let Some(output) = output else {
        return false;
    };
    let text = match output {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => {
            if obj.get("is_error").and_then(Value::as_bool) == Some(true) {
                return true;
            }
            if let Some(code) = output.pointer("/metadata/exit_code").and_then(Value::as_i64)
                && code != 0
            {
                return true;
            }
            obj.get("output").and_then(Value::as_str).unwrap_or("")
        }
        _ => return false,
    };
    if let Ok(parsed) = serde_json::from_str::<Value>(text)
        && let Some(code) = parsed.pointer("/metadata/exit_code").and_then(Value::as_i64)
        && code != 0
    {
        return true;
    }
    if let Some(rest) = text.trim_start().strip_prefix("Exit code:")
        && let Some(num) = rest.split_whitespace().next()
        && num.parse::<i64>().is_ok_and(|c| c != 0)
    {
        return true;
    }
    false
}

pub(crate) fn is_claude_user_noise(raw: &str) -> bool {
    is_claude_command_noise(raw) || raw.trim_start().starts_with("[Request interrupted by user")
}

pub(crate) fn clean_claude_text(raw: &str) -> String {
    strip_system_reminders(raw)
}
