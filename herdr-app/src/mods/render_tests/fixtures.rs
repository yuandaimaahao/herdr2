use super::*;

pub(super) fn module(mut values: BTreeMap<String, Value>, calls: Rc<RefCell<Calls>>) -> HostModule {
    if let Some(Value::Object(map)) = values.remove("shared") {
        let mut s = calls.borrow_mut();
        for (k, v) in map {
            s.shared.insert(k, v);
        }
    }
    let mut module = HostModule::new("herdr");
    for (name, value) in values {
        module = module.function(name, move |_| Ok(to_host(&value)));
    }
    let shared = calls.clone();
    module = module.function("shared", move |a| {
        Ok(shared
            .borrow()
            .shared
            .get(a.string(0)?)
            .map(to_host)
            .unwrap_or(HostValue::Null))
    });
    let shared = calls.clone();
    module = module.function("setShared", move |a| {
        shared
            .borrow_mut()
            .shared
            .insert(a.string(0)?.into(), from_host(a.value(1)?));
        Ok(HostValue::Null)
    });
    module = module.function("renderMermaid", |a| {
        let source = a.get(0).and_then(HostValue::as_str).unwrap_or("");
        let options = a.get(1).map(from_host).unwrap_or(Value::Null);
        Ok(to_host(&crate::mermaid::render_mermaid_value(source, &options)))
    });
    for name in [
        "run",
        "playSound",
        "setAgentOrder",
        "setWindowTitle",
        "setBadge",
        "openOverlay",
        "closeOverlay",
        "notify",
    ] {
        let calls = calls.clone();
        module = module.function(name, move |a| {
            if name == "run" {
                let command = a.string(0)?;
                let command = crate::commands::find(command)
                    .unwrap_or_else(|| panic!("unknown shipped mod command {command}"));
                let args = a.get(1).map(from_host).unwrap_or(Value::Null);
                crate::commands::validate_args(command, &args).unwrap();
            }
            calls.borrow_mut().effects.push((
                name.into(),
                (0..2).filter_map(|i| a.get(i).map(from_host)).collect(),
            ));
            Ok(if name == "openOverlay" || name == "notify" {
                "fixture-overlay".into()
            } else {
                HostValue::Null
            })
        });
    }
    module = module.function("pasteClipboardAttachments", |_| {
        Ok(HostValue::Array(vec![]))
    });
    module = module.function("prepareAttachments", |a| {
        let paths = a
            .get(0)
            .map(from_host)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let out: Vec<Value> = paths
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .map(|p| {
                let name = p.rsplit(['/', '\\']).next().unwrap_or(&p).to_string();
                let is_img = name.ends_with(".png") || name.ends_with(".jpg") || name.ends_with(".webp");
                if is_img {
                    json!({ "kind": "image", "path": p, "preview": null, "name": name, "mimeType": "image/png", "bytes": 2048 })
                } else {
                    json!({ "kind": "resource", "path": p, "name": name, "mimeType": "text/markdown", "bytes": 512 })
                }
            })
            .collect();
        Ok(to_host(&Value::Array(out)))
    });
    module = module.async_function("pickAttachments", |_| {
        Ok(async { Ok(HostValue::Array(vec![])) })
    });
    module = module.async_function("knownAgents", |_| {
        Ok(async { Ok(HostValue::Array(vec![])) })
    });
    module = module.async_function("pickFolder", |_| Ok(async { Ok(HostValue::Null) }));
    module = module.async_function("nextCommand", |_| {
        Ok(std::future::pending::<gpui_shell::HostResult>())
    });
    module = module.cancellable_async_function("watchFolder", HostValue::Array(vec![]), |_| {
        Ok(std::future::pending::<gpui_shell::HostResult>())
    });
    for name in [
        "exec",
        "hc",
        "h2",
        "readTextFile",
        "readImageDataUrl",
        "writeTextFile",
    ] {
        let calls = calls.clone();
        module = module.async_function(name, move |a| {
            let first = a.get(0).map(from_host).unwrap_or(Value::Null);
            let reply = match name {
                "readImageDataUrl" => Some(
                    first
                        .as_str()
                        .and_then(|p| calls.borrow().images.get(p).cloned())
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                ),
                "readTextFile" if first == "/fixture/app/settings.json" || first == "/fixture/.ssh/config" => Some(Value::Null),
                "readTextFile" if first.as_str().is_some_and(|p| calls.borrow().files.contains_key(p)) => {
                    first.as_str().and_then(|p| {
                        calls.borrow_mut().reads.push(p.to_owned());
                        calls.borrow().files.get(p).cloned()
                    }).map(Value::String)
                }
                "readTextFile" => first
                    .as_str()
                    .and_then(|p| p.strip_prefix("/fixture/app/layouts/"))
                    .and_then(|p| p.strip_suffix(".json"))
                    .filter(|n| crate::window::shipped_layouts().contains(n))
                    .map(|_| json!("{}")),
                "writeTextFile" => {
                    let text = a.get(1).map(from_host).unwrap_or(Value::Null);
                    let expected = a.get(2).map(from_host).unwrap_or(Value::Null);
                    let on = a
                        .get(3)
                        .map(from_host)
                        .and_then(|v| v.get("on").cloned())
                        .unwrap_or(Value::Null);
                    if let (Some(path), Some(text_str)) = (first.as_str(), text.as_str()) {
                        let mut c = calls.borrow_mut();
                        c.writes.push((path.to_owned(), text_str.to_owned(), expected, on));
                        c.files.insert(path.to_owned(), text_str.to_owned());
                        Some(Value::Null)
                    } else {
                        None
                    }
                }
                "hc" | "h2" if first == json!(["machine", "ls", "--json"]) => {
                    Some(json!({"code":0,"stdout":"{\"machines\":[{\"name\":\"remote\",\"state\":\"online\"}]}","stderr":""}))
                }
                "hc" | "h2" if first == json!(["ai", "status", "--json"]) => {
                    Some(json!({"code":0,"stdout":"{\"configured\":true,\"enabled\":true,\"model\":\"gpt-5.4\",\"baseUrl\":\"https://api.example.com/v1\"}","stderr":""}))
                }
                "hc" | "h2" if first == json!(["machine", "add", "host", "--json"]) => {
                    Some(json!({"code":1,"stdout":"{\"error\":{\"kind\":\"host_key\",\"message\":\"unknown host key\"}}","stderr":""}))
                }
                "hc" | "h2" if first == json!(["read", "--json", "t1"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "transcript",
                            "entries": [
                                {"kind":"user","turn":1,"text":"Fix CLI layout","ts_ms":1700000000000i64},
                                {"kind":"assistant","turn":1,"text":"Updated the layout.","ts_ms":1700000001000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "t_large_working"]) => {
                    let mut entries = Vec::new();
                    let mut ts = 1_795_250_000_000i64;
                    for turn in 1..=26 {
                        entries.push(json!({
                            "kind": "user",
                            "turn": turn,
                            "text": format!("Turn {turn}: inspect `herdr-app/defaults/mods/peek/main.js:120` and fix working CLI chat view rendering."),
                            "ts_ms": ts
                        }));
                        ts += 1000;
                        for step in 0..4 {
                            entries.push(json!({
                                "kind": "thought",
                                "turn": turn,
                                "text": format!("**Step {step}** Checking transcript rendering and QuickJS budget for turn {turn}."),
                                "ts_ms": ts
                            }));
                            entries.push(json!({
                                "id": "",
                                "kind": "tool_call",
                                "turn": turn,
                                "title": format!("read_file /home/zzh0838/Project/herdr2/herdr-app/defaults/mods/peek/main.js #{step}"),
                                "tool_kind": "read",
                                "status": "completed",
                                "detail": format!("line 1: fn sample_{turn}_{step}() {{}}\nline 2: return ok;\n"),
                                "ts_ms": ts + 100
                            }));
                            ts += 500;
                        }
                        if turn < 26 {
                            entries.push(json!({
                                "kind": "assistant",
                                "turn": turn,
                                "text": format!("Finished turn {turn} after inspecting `herdr-app/src/window.rs:1600` and `herdr-app/defaults/mods/peek/acp_model.js:900`.\n\n```js\nconst turn = {turn};\n```"),
                                "ts_ms": ts
                            }));
                        } else {
                            // Active working turn with many steps (defaultExpanded = true while working)
                            for extra in 0..45 {
                                entries.push(json!({
                                    "id": "",
                                    "kind": "tool_call",
                                    "turn": turn,
                                    "title": format!("run_command cargo test step_{extra}"),
                                    "tool_kind": "execute",
                                    "status": if extra == 44 { "in_progress" } else { "completed" },
                                    "detail": format!("cargo test --locked step_{extra}\npassed"),
                                    "ts_ms": ts + extra * 100
                                }));
                            }
                        }
                    }
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "transcript",
                            "session_meta": {
                                "model": "gemini-4-neon-high",
                                "provider": "agy",
                                "session_id": "test-large-working"
                            },
                            "entries": entries,
                            "text": "working..."
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["get", "--json", "t1"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "t1",
                            "state": "live",
                            "cwd": "/fixture/project"
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "t_idle"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "screen",
                            "entries": [],
                            "text": "────────────────────────────────────\n ▐▛███▛█ Claude Code\n❯ Try \"fix lint errors\""
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "t_snap"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "screen",
                            "entries": [],
                            "text": "────────────────────────────────────\nbuild succeeded in 2.4s"
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "t_rich"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "transcript",
                            "entries": [
                                {"kind":"user","turn":1,"text":"编译+安装","ts_ms":1700000000000i64},
                                {"kind":"thought","turn":1,"text":"Running release build and checking targets.","ts_ms":1700000001000i64},
                                {"kind":"tool_call","turn":1,"id":"tc1","title":"cargo xwin build --release","tool_kind":"execute","status":"completed","ts_ms":1700000002000i64},
                                {"kind":"assistant","turn":1,"text":"已完成编译与安装，结果如下：\n\n| 目标 | 状态 | 产物 |\n|---|---|---|\n| Linux Core | 通过 | `herdr2` |\n| Windows App | 通过 | `herdr2.exe` |\n\n1. 验证单测：\n\n   ```sh\n   cargo test -p herdr2\n   ```\n\n```rust\nfn main() {\n    println!(\"ok\");\n}\n```","ts_ms":1700000003000i64},
                                {"kind":"user","turn":2,"text":"请对比一下：第一行：检查对齐；\n第二行：检查多行用户气泡宽度与边框是否重叠。","ts_ms":1700000010000i64},
                                {"kind":"assistant","turn":2,"text":"已确认气泡、表格和代码块均对齐且无双重边框。","ts_ms":1700000011000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "a_rb"]) => {
                    let rewound = calls.borrow().shared.contains_key("checkpoint.sync");
                    let entries = if rewound {
                        json!([
                            {"kind":"user","turn":1,"text":"Add add/sub","ts_ms":1700000000000i64},
                            {"kind":"assistant","turn":1,"text":"Implemented add and sub.","ts_ms":1700000001000i64},
                            {"kind":"rewind","to_turn":1,"restore_files":true,"ts_ms":1700000009000i64}
                        ])
                    } else {
                        json!([
                            {"kind":"user","turn":1,"text":"Add add/sub","ts_ms":1700000000000i64},
                            {"kind":"assistant","turn":1,"text":"Implemented add and sub.","ts_ms":1700000001000i64},
                            {"kind":"user","turn":2,"text":"Add trigonometry","ts_ms":1700000002000i64},
                            {"kind":"assistant","turn":2,"text":"Implemented sin and cos.","ts_ms":1700000003000i64}
                        ])
                    };
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "turn",
                            "entries": entries
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["get", "--json", "a_rb"]) => {
                    let rewound = calls.borrow().shared.contains_key("checkpoint.sync");
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a_rb",
                            "state": "live",
                            "turn": if rewound { 1 } else { 2 },
                            "cwd": "/fixture/project",
                            "config_options": []
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "a_media"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "how": "transcript",
                            "entries": [
                                {
                                    "kind": "user",
                                    "turn": 1,
                                    "text": "Check this screenshot and spec",
                                    "attachments": [
                                        {"kind": "image", "mime_type": "image/png", "name": "bug-shot.png", "path": "/fixture/files/bug-shot.png", "bytes": 2048},
                                        {"kind": "resource", "mime_type": "text/markdown", "name": "spec.md", "path": "/fixture/files/spec.md", "text": "# Spec\nFix header overlap.", "bytes": 128}
                                    ],
                                    "ts_ms": 1700000000000i64
                                },
                                {
                                    "kind": "tool_call",
                                    "turn": 1,
                                    "id": "tc-shot",
                                    "title": "Capture UI preview",
                                    "tool_kind": "read",
                                    "status": "completed",
                                    "attachments": [
                                        {"kind": "image", "mime_type": "image/png", "name": "after.png", "path": "/fixture/files/after.png", "bytes": 4096}
                                    ],
                                    "ts_ms": 1700000001000i64
                                },
                                {
                                    "kind": "assistant",
                                    "turn": 1,
                                    "text": "Updated layout and verified screenshot.",
                                    "attachments": [
                                        {"kind": "image", "mime_type": "image/png", "name": "verified.png", "path": "/fixture/files/verified.png", "bytes": 3072},
                                        {"kind": "resource_link", "mime_type": "text/html", "name": "Design doc", "uri": "https://example.com/design"}
                                    ],
                                    "ts_ms": 1700000002000i64
                                }
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["get", "--json", "a_media"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a_media",
                            "state": "live",
                            "turn": 1,
                            "cwd": "/fixture/project",
                            "prompt_capabilities": {"image": true, "audio": false, "embeddedContext": true},
                            "config_options": []
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "a_hist"]) || first == json!(["read", "--json", "t_hist"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": true,
                            "entries": [
                                {"kind":"user","turn":1,"text":"first prompt","ts_ms":1700000000000i64},
                                {"kind":"assistant","turn":1,"text":"Done 1","ts_ms":1700000001000i64},
                                {"kind":"user","turn":2,"text":"multi line one\nmulti line two","ts_ms":1700000002000i64},
                                {"kind":"assistant","turn":2,"text":"Done 2","ts_ms":1700000003000i64},
                                {"kind":"user","turn":3,"text":"latest prompt","ts_ms":1700000004000i64},
                                {"kind":"assistant","turn":3,"text":"Done 3","ts_ms":1700000005000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["get", "--json", "a_hist"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a_hist",
                            "config_options": []
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["read", "--json", "a1"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "complete": false,
                            "entries": [
                                {"kind":"user","turn":1,"from":"t1","text":"<h2 from=\"t1\">Fix bug</h2>","ts_ms":1700000000000i64},
                                {"kind":"thought","turn":1,"text":"Inspecting parser state.","ts_ms":1700000001000i64},
                                {"kind":"tool_call","turn":1,"id":"tc1","title":"Read src/main.rs","tool_kind":"read","status":"completed","ts_ms":1700000002000i64},
                                {"kind":"plan","turn":1,"items":["Check inputs","Add regression test"],"ts_ms":1700000003000i64},
                                {"kind":"assistant","turn":1,"text":"Found the issue.\n\n```rust\nfn fix() -> bool { true }\n```","ts_ms":1700000004000i64},
                                {"kind":"stderr","text":"warn: unused helper","ts_ms":1700000005000i64},
                                {"kind":"error","turn":2,"message":"Sandbox warning","ts_ms":1700000006000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["get", "--json", "a1"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a1",
                            "config_options": [
                                {"id":"model","name":"Model","category":"model","kind":"select","current_value":"gpt-5.4","options":[{"value":"gpt-5.4","name":"GPT-5.4"},{"value":"gpt-5.3-codex","name":"GPT-5.3 Codex"}]},
                                {"id":"reasoning_effort","name":"Reasoning Effort","category":"thought_level","kind":"select","current_value":"high","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]},
                                {"id":"fast-mode","name":"Fast Mode","category":"model_config","kind":"boolean","current_value":true},
                                {"id":"mode","name":"Mode","category":"mode","kind":"select","current_value":"code","options":[{"value":"code","name":"Code"},{"value":"architect","name":"Architect"}]}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["config", "--json", "a1", "--id", "fast-mode", "--bool", "true"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a1",
                            "config_options": [
                                {"id":"model","name":"Model","category":"model","kind":"select","current_value":"gpt-5.4","options":[{"value":"gpt-5.4","name":"GPT-5.4"},{"value":"gpt-5.3-codex","name":"GPT-5.3 Codex"}]},
                                {"id":"fast-mode","name":"Fast Mode","category":"model_config","kind":"boolean","current_value":true}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["inbox", "edit", "--json", "a1", "102", "Updated second prompt"]) => {
                    calls.borrow_mut().effects.push(("inbox.edit".into(), vec![first.clone()]));
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a1",
                            "inbox_len": 2,
                            "inbox": [
                                {"id": 101, "text": "First queued prompt", "queued_ms": 1700000000000i64},
                                {"id": 102, "text": "Updated second prompt", "from": "t1", "queued_ms": 1700000060000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["inbox", "rm", "--json", "a1", "101"]) => {
                    calls.borrow_mut().effects.push(("inbox.rm".into(), vec![first.clone()]));
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a1",
                            "inbox_len": 1,
                            "inbox": [
                                {"id": 102, "text": "Updated second prompt", "from": "t1", "queued_ms": 1700000060000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["inbox", "send", "--json", "a1", "102"]) => {
                    calls.borrow_mut().effects.push(("inbox.send".into(), vec![first.clone()]));
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "address": "a1",
                            "inbox_len": 1,
                            "inbox": [
                                {"id": 101, "text": "First queued prompt", "queued_ms": 1700000000000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("ai") && arr.get(1).and_then(Value::as_str) == Some("polish-prompt")) => {
                    calls.borrow_mut().effects.push(("h2.polish".into(), vec![first.clone()]));
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "usedAi": true,
                            "polished": "Polished prompt with clear constraints",
                            "summary": "Clarified intent and constraints"
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("send") && arr.get(1).and_then(Value::as_str) == Some("--json")) => {
                    calls.borrow_mut().effects.push(("h2.send".into(), vec![first.clone()]));
                    Some(json!({"code":0,"stdout":"{\"status\":\"working\",\"turn\":2,\"started\":true,\"inbox_len\":0}","stderr":""}))
                }
                "hc" | "h2" if first == json!(["interrupt", "--json", "a1"]) => {
                    calls.borrow_mut().interrupted.push("a1".into());
                    Some(json!({"code":0,"stdout":"{\"outcome\":\"stopped\"}","stderr":""}))
                }
                "hc" | "h2" if first == json!(["interrupt", "--json", "t1"]) => {
                    calls.borrow_mut().interrupted.push("t1".into());
                    Some(json!({"code":0,"stdout":"{\"outcome\":\"stopped\"}","stderr":""}))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("pair")) => {
                    let sub = first.as_array().and_then(|arr| arr.get(1)).and_then(Value::as_str).unwrap_or("");
                    let payload = match sub {
                        "status" => json!({"bound": false, "main": "t1"}),
                        "config" => json!({"agent": "codex", "kind": "acp", "permission": "approve-all"}),
                        _ => json!({}),
                    };
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&payload).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("drove") && matches!(arr.get(1).and_then(Value::as_str), Some("settings" | "probe"))) => {
                    let is_probe = first.as_array().and_then(|arr| arr.get(1)).and_then(Value::as_str) == Some("probe");
                    let agents_list = json!([
                        {
                            "id": "claude",
                            "installed": true,
                            "models": ["claude-opus-4-7", "claude-sonnet-4-6", "opus", "sonnet"],
                            "defaultModel": "claude-opus-4-7",
                            "efforts": ["low", "medium", "high", "xhigh", "max"],
                            "defaultEffort": "high",
                            "modelEfforts": {}
                        },
                        {
                            "id": "codex",
                            "installed": true,
                            "models": ["gpt-5.4", "gpt-5.3-codex"],
                            "defaultModel": "gpt-5.4",
                            "efforts": ["low", "medium", "high", "xhigh"],
                            "defaultEffort": "high",
                            "modelEfforts": {}
                        },
                        {
                            "id": "agy",
                            "installed": true,
                            "models": [
                                "gemini-4-carbon-high",
                                "gemini-4-carbon-medium",
                                "gemini-4-carbon-low",
                                "gemini-4-neon-xhigh",
                                "gemini-4-neon-high",
                                "gemini-4-neon-medium",
                                "gemini-4-neon-low",
                                "gemini-pro-orchestrator"
                            ],
                            "defaultModel": "gemini-4-carbon-high",
                            "efforts": ["low", "medium", "high", "xhigh"],
                            "defaultEffort": "high",
                            "modelEfforts": {
                                "gemini-4-carbon": ["low", "medium", "high"],
                                "gemini-4-neon": ["low", "medium", "high", "xhigh"]
                            }
                        }
                    ]);
                    let body = if is_probe {
                        json!({ "fullProbe": true, "agents": agents_list })
                    } else {
                        json!({ "agents": { "agents": agents_list } })
                    };
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&body).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["checkpoint", "ls", "--json", "t1"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "target": "t1",
                            "isolation": {"level": "isolated_worktree", "blockers": []},
                            "checkpoints": [
                                {"turn": 0, "ts_ms": 1000, "files": []},
                                {"turn": 1, "prompt": "Fix CLI layout", "ts_ms": 2000, "files": [{"path": "src/main.rs", "added": 2, "deleted": 1}]}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first == json!(["checkpoint", "diff", "--json", "t1", "--to", "1"]) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "turn": 1,
                            "patch": "diff --git a/src/main.rs b/src/main.rs\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,1 +1,2 @@\n-old\n+new\n+added\n"
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("cron")) => {
                    let sub = first.as_array().and_then(|arr| arr.get(1)).and_then(Value::as_str).unwrap_or("");
                    calls.borrow_mut().effects.push((format!("h2.cron.{sub}"), vec![first.clone()]));
                    let payload = match sub {
                        "ls" | "list" => json!({"jobs": [], "running_count": 0, "scheduler_running": true}),
                        "status" => json!({"scheduler_running": true, "total_jobs": 0, "enabled_jobs": 0, "paused_jobs": 0, "running_jobs": 0, "max_parallel_jobs": 4}),
                        "runs" => json!({"runs": [], "trashed_count": 0}),
                        "run-trash" => json!({"run_ids": ["r1111111"], "count": 1, "deleted_files": 0, "trashed_count": 1}),
                        "run-restore" => json!({"run_ids": ["r1111111"], "count": 1, "deleted_files": 0, "trashed_count": 0}),
                        "run-purge" => json!({"run_ids": ["r1111111"], "count": 1, "deleted_files": 1, "trashed_count": 0}),
                        "runs-empty-trash" => json!({"run_ids": ["r1111111"], "count": 1, "deleted_files": 1, "trashed_count": 0}),
                        "output" => json!({"run_id": "r1", "job_id": "c1", "job_name": "job", "status": "completed", "path": "/tmp/out.md", "content": ""}),
                        "create" => json!({"id": "c9999999", "name": "created-job", "kind": "acp", "agent": "claude", "state": "scheduled", "enabled": true}),
                        "edit" => json!({"id": "c1234567", "name": "edited-job", "kind": "acp", "agent": "claude", "state": "scheduled", "enabled": true}),
                        "optimize-schedule" => json!({
                            "usedAi": true,
                            "schedule": "0 9-18/2 * * 1-5",
                            "optimizedDescription": "每个工作日 09:00-18:00 每2小时",
                            "nextRunAt": "2026-12-01T12:00:00+08:00",
                            "summary": "已优化为工作日每2小时"
                        }),
                        _ => json!({}),
                    };
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&payload).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("session") && arr.get(1).and_then(Value::as_str) == Some("ls")) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "agent": "pi",
                            "agent_name": "Pi",
                            "cwd": "/fixture/project",
                            "sessions": [
                                {
                                    "session_id": "sess-1",
                                    "agent": "pi",
                                    "title": "Fix CLI layout",
                                    "preview": "Fix CLI layout",
                                    "turns": 2,
                                    "created_ms": 1700000000000i64,
                                    "updated_ms": 1700000005000i64,
                                    "model": "claude-sonnet-4-6",
                                    "git_branch": "main",
                                    "current": true,
                                    "resume_command": "pi --session sess-1"
                                }
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("session") && arr.get(1).and_then(Value::as_str) == Some("read")) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "session_id": "sess-1",
                            "agent": "pi",
                            "agent_name": "Pi",
                            "title": "Fix CLI layout",
                            "model": "claude-sonnet-4-6",
                            "updated_ms": 1700000005000i64,
                            "resume_command": "pi --session sess-1",
                            "entries": [
                                {"kind": "user", "turn": 1, "text": "Fix CLI layout", "ts_ms": 1700000000000i64},
                                {"kind": "assistant", "turn": 1, "text": "Updated the layout.", "ts_ms": 1700000001000i64}
                            ]
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("message") && arr.get(1).and_then(Value::as_str) == Some("read")) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "session_id": "t1",
                            "events": [],
                            "next_seq": 0,
                            "has_gap": false
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("message") && arr.get(1).and_then(Value::as_str) == Some("send")) => {
                    Some(json!({"code":13,"stdout":"","stderr":"{\"error\":{\"kind\":\"session_unavailable\",\"message\":\"fixture message queue unavailable\"}}"}))
                }
                "hc" | "h2" if first.as_array().is_some_and(|arr| arr.first().and_then(Value::as_str) == Some("migration") && arr.get(1).and_then(Value::as_str) == Some("status")) => {
                    Some(json!({
                        "code": 0,
                        "stdout": serde_json::to_string(&json!({
                            "acp_sessions": [],
                            "session_summary": {"total": 0, "archived": 0, "read_only": 0, "transcript_entries": 0},
                            "legacy_config_keys": [],
                            "inject_mcp_configured": false,
                            "mcp_candidates": [],
                            "third_party_mcp_count": 0,
                            "dismissed": false,
                            "notice": null,
                            "state_path": "/fixture/migration.json"
                        })).unwrap(),
                        "stderr": ""
                    }))
                }
                // The files panel lists a folder with sh: kind and name pairs.
                "exec" if first == "sh" && a.get(1).map(from_host).and_then(|v| v.get(2).cloned()) == Some(json!("files")) => {
                    Some(json!({"code":0,"stdout":"d\u{0}src\u{0}f\u{0}README.md\u{0}","stderr":""}))
                }
                "exec" if first == "sh" && a.get(1).map(from_host).and_then(|v| v.get(2).cloned()) == Some(json!("files-mkdir")) => {
                    let argv = a.get(1).map(from_host).unwrap_or(Value::Null);
                    calls.borrow_mut().effects.push(("exec.mkdir".into(), vec![first.clone(), argv]));
                    Some(json!({"code":0,"stdout":"","stderr":""}))
                }
                "exec" if first == "sh" && a.get(1).map(from_host).and_then(|v| v.get(2).cloned()) == Some(json!("files-mv")) => {
                    let argv = a.get(1).map(from_host).unwrap_or(Value::Null);
                    calls.borrow_mut().effects.push(("exec.mv".into(), vec![first.clone(), argv]));
                    Some(json!({"code":0,"stdout":"","stderr":""}))
                }
                "exec" if first == "sh" && a.get(1).map(from_host).and_then(|v| v.get(2).cloned()) == Some(json!("files-rm")) => {
                    let argv = a.get(1).map(from_host).unwrap_or(Value::Null);
                    calls.borrow_mut().effects.push(("exec.rm".into(), vec![first.clone(), argv]));
                    Some(json!({"code":0,"stdout":"","stderr":""}))
                }
                "exec"
                    if first == "git"
                        && [
                            json!(["rev-parse", "--show-toplevel"]),
                            json!(["rev-parse", "--show-toplevel", "--show-prefix"]),
                            json!(["rev-parse", "--path-format=absolute", "--git-common-dir"]),
                            json!(["status", "--porcelain=v2", "--branch"]),
                            json!(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch"]),
                            json!(["--no-optional-locks", "-c", "core.fsmonitor=false", "status", "--porcelain"]),
                            json!(["rev-parse", "--abbrev-ref", "HEAD"]),
                        ]
                        .contains(&a.get(1).map(from_host).unwrap_or(Value::Null)) =>
                {
                    Some(json!({"code":128,"stdout":"","stderr":"fixture: not a git repository"}))
                }
                _ => None,
            };
            let result = if let Some(reply) = reply {
                Ok(to_host(&reply))
            } else {
                let message = format!("unexpected {name}: {first}, {:?}", a.get(1));
                calls.borrow_mut().unexpected.push(message.clone());
                Err(HostError::new(message))
            };
            Ok(std::future::ready(result))
        });
    }
    module.declarations(DECLARATIONS)
}

