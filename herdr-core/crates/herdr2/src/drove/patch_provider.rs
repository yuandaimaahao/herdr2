//! Pluggable external `PatchProvider` protocol for `h2 drove worker patch-init` / `patch-export`.
//!
//! Decouples Core from specific remote/multi-repo tooling (`buildlink`, `aosp-harness`, etc.):
//! - Discovery priority: `H2_DROVE_PATCH_PROVIDER` env -> `DroveConfig.patch_provider` (`drove.json`)
//!   -> workspace hook `.herdr2/patch-provider` (walking up worktree/harness overlays).
//! - Protocol: JSON over stdin -> stdout (`op: "init"` and `op: "diff"`), allowing optional log
//!   lines before a final JSON line or `H2_DROVE_PATCH_JSON:<json>` marker.

use super::types::DroveConfig;
use crate::paths::Paths;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const WORKSPACE_PROVIDER_REL: &str = ".herdr2/patch-provider";
const JSON_MARKER: &str = "H2_DROVE_PATCH_JSON:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PatchProviderSpec {
    pub argv: Vec<String>,
    pub source: &'static str,
}

#[derive(Clone, Debug)]
pub(super) struct ProviderDiffEntry<'a> {
    pub label: &'a str,
    pub root: &'a str,
    pub baseline: &'a str,
    pub filters: &'a [String],
    pub excludes: &'a [String],
    pub prefix: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProviderInitRepo {
    pub label: String,
    pub root: String,
    pub baseline: String,
}

fn parse_provider_argv_str(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('[')
        && let Ok(arr) = serde_json::from_str::<Vec<String>>(trimmed)
    {
        return arr.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    }
    if Path::new(trimmed).is_file() {
        return vec![trimmed.to_string()];
    }
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(q) if c == '\\' && q == '"' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn load_configured_patch_provider() -> Vec<String> {
    let config_path = std::env::var_os("H2_DROVE_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            Paths::from_env().ok().map(|p| {
                p.config.parent().unwrap_or_else(|| Path::new(".")).join("drove.json")
            })
        });
    let Some(path) = config_path else {
        return Vec::new();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(cfg) = serde_json::from_str::<DroveConfig>(&raw) else {
        return Vec::new();
    };
    cfg.patch_provider.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn workspace_provider_candidates(work_cwd: &str, target_dir: &str) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for raw in [target_dir, work_cwd] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if !roots.contains(&p) {
            roots.push(p.clone());
        }
        if let Ok(bin_canon) = fs::canonicalize(p.join("bin"))
            && let Some(main_root) = bin_canon.parent()
        {
            let mp = main_root.to_path_buf();
            if !roots.contains(&mp) {
                roots.push(mp);
            }
        }
        let mut cur: Option<&Path> = p.parent();
        for _ in 0..2 {
            if let Some(anc) = cur {
                let ap = anc.to_path_buf();
                if !roots.contains(&ap) {
                    roots.push(ap);
                }
                cur = anc.parent();
            } else {
                break;
            }
        }
    }
    roots.into_iter().map(|r| r.join(WORKSPACE_PROVIDER_REL)).collect()
}

/// Discovers an external `PatchProvider` in priority order:
/// 1. `H2_DROVE_PATCH_PROVIDER` environment override;
/// 2. `DroveConfig.patch_provider` from `drove.json`;
/// 3. Workspace hook `.herdr2/patch-provider`.
pub(super) fn discover_patch_provider(work_cwd: &str, target_dir: &str) -> Option<PatchProviderSpec> {
    if let Ok(env_raw) = std::env::var("H2_DROVE_PATCH_PROVIDER") {
        let argv = parse_provider_argv_str(&env_raw);
        if !argv.is_empty() {
            return Some(PatchProviderSpec { argv, source: "env" });
        }
    }
    let cfg_argv = load_configured_patch_provider();
    if !cfg_argv.is_empty() {
        return Some(PatchProviderSpec { argv: cfg_argv, source: "drove.json" });
    }
    for cand in workspace_provider_candidates(work_cwd, target_dir) {
        if cand.is_file() {
            let abs = if cand.is_absolute() {
                cand
            } else {
                std::env::current_dir().map(|d| d.join(&cand)).unwrap_or(cand)
            };
            return Some(PatchProviderSpec { argv: vec![abs.display().to_string()], source: "workspace" });
        }
    }
    None
}

fn parse_provider_response(stdout: &str) -> Option<Value> {
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(JSON_MARKER)
            && let Ok(val) = serde_json::from_str::<Value>(rest.trim())
            && val.is_object()
        {
            return Some(val);
        }
    }
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if trimmed.starts_with('{')
            && let Ok(val) = serde_json::from_str::<Value>(trimmed)
            && val.is_object()
        {
            return Some(val);
        }
    }
    serde_json::from_str::<Value>(stdout.trim()).ok().filter(Value::is_object)
}

fn run_provider_json(spec: &PatchProviderSpec, work_cwd: &str, payload: &Value) -> Result<Value, String> {
    let Some((prog, args)) = spec.argv.split_first() else {
        return Err("patch provider command is empty".into());
    };
    let mut cmd = super::bg_std_command(prog);
    cmd.args(args)
        .current_dir(work_cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("failed spawning patch provider `{prog}`: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let _ = stdin.write_all(body.as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("patch provider `{prog}` wait failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if let Some(val) = parse_provider_response(&stdout) {
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(val);
        }
        let err = val
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("patch provider returned ok=false");
        return Err(err.to_string());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
    Err(format!("patch provider `{prog}` failed (status {:?}): {detail}", out.status.code()))
}

pub(super) fn invoke_patch_provider_init(
    spec: &PatchProviderSpec,
    attempt_id: &str,
    work_cwd: &str,
    repos: &[(String, String)],
    reset: bool,
) -> Result<Vec<ProviderInitRepo>, String> {
    let repos_json: Vec<Value> = repos.iter().map(|(l, r)| json!({ "label": l, "root": r })).collect();
    let payload = json!({
        "op": "init",
        "attemptId": attempt_id,
        "cwd": work_cwd,
        "reset": reset,
        "repos": repos_json,
    });
    let val = run_provider_json(spec, work_cwd, &payload)?;
    let mut out = Vec::new();
    if let Some(arr) = val.get("repos").and_then(Value::as_array) {
        for item in arr {
            let Some(root) = item.get("root").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(baseline) =
                item.get("baseline").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            if !out.iter().any(|r: &ProviderInitRepo| r.root == root) {
                out.push(ProviderInitRepo { label, root: root.to_string(), baseline: baseline.to_string() });
            }
        }
    }
    if out.is_empty()
        && let Some(obj) = val.get("trees").and_then(Value::as_object)
    {
        let labels_obj = val.get("labels").and_then(Value::as_object);
        for (k, v) in obj {
            if let Some(sha) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let label = labels_obj
                    .and_then(|m| m.get(k))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                out.push(ProviderInitRepo { label, root: k.clone(), baseline: sha.to_string() });
            }
        }
    }
    Ok(out)
}

pub(super) fn invoke_patch_provider_diff(
    spec: &PatchProviderSpec,
    attempt_id: &str,
    work_cwd: &str,
    entries: &[ProviderDiffEntry<'_>],
    filters: &[String],
    excludes: &[String],
) -> Result<(String, bool), String> {
    let entries_json: Vec<Value> = entries
        .iter()
        .map(|e| {
            json!({
                "label": e.label,
                "root": e.root,
                "baseline": e.baseline,
                "filters": e.filters,
                "excludes": e.excludes,
                "prefix": e.prefix,
            })
        })
        .collect();
    let payload = json!({
        "op": "diff",
        "attemptId": attempt_id,
        "cwd": work_cwd,
        "entries": entries_json,
        "filters": filters,
        "excludes": excludes,
    });
    let val = run_provider_json(spec, work_cwd, &payload)?;
    let patch = val.get("patch").and_then(Value::as_str).unwrap_or("").to_string();
    let truncated = val.get("truncated").and_then(Value::as_bool).unwrap_or(false);
    Ok((patch, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_provider_response_with_prefix_or_plain_json() {
        let prefixed = "debug line\nH2_DROVE_PATCH_JSON:{\"ok\":true,\"trees\":{\"/r\":\"abc\"}}\n";
        let v1 = parse_provider_response(prefixed).unwrap();
        assert_eq!(v1["trees"]["/r"], json!("abc"));

        let plain = "warning: ignored\n{\"ok\":true,\"patch\":\"diff --git a/x b/x\\n\",\"truncated\":false}\n";
        let v2 = parse_provider_response(plain).unwrap();
        assert_eq!(v2["truncated"], json!(false));
    }

    #[test]
    fn invokes_workspace_provider_roundtrip_and_reports_errors() {
        let tmp = std::env::temp_dir().join(format!("h2-patch-provider-test-{}", super::super::crypto::rand_id("t")));
        let ws = tmp.join("ws");
        let hook_dir = ws.join(".herdr2");
        fs::create_dir_all(&hook_dir).unwrap();

        let script_path = ws.join("mock_provider.py");
        fs::write(
            &script_path,
            r#"import json, sys
req = json.loads(sys.stdin.read())
if req["op"] == "init":
    print(json.dumps({"ok": True, "trees": {"remote/repoA": "tree_111"}}))
elif req["op"] == "diff":
    print(json.dumps({"ok": True, "patch": "diff --git a/remote/repoA/f.txt b/remote/repoA/f.txt\n+hi\n", "truncated": False}))
else:
    print(json.dumps({"ok": False, "error": "unsupported op"}))
"#,
        )
        .unwrap();

        // Check workspace discovery via `.herdr2/patch-provider` file (executed with python3 via env override).
        let hook = hook_dir.join("patch-provider");
        fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
        let ws_spec = discover_patch_provider(ws.to_str().unwrap(), ws.to_str().unwrap()).unwrap();
        assert_eq!(ws_spec.source, "workspace");

        // Exercise JSON round-trip using a python3 argv spec.
        let spec = PatchProviderSpec {
            argv: vec!["python3".into(), script_path.display().to_string()],
            source: "env",
        };
        let trees = invoke_patch_provider_init(&spec, "att_1", ws.to_str().unwrap(), &[], true).unwrap();
        assert_eq!(trees.len(), 1);
        assert_eq!(trees[0].root, "remote/repoA");
        assert_eq!(trees[0].baseline, "tree_111");

        let entry = ProviderDiffEntry {
            label: "repoA",
            root: "remote/repoA",
            baseline: "tree_111",
            filters: &[],
            excludes: &[],
            prefix: "repoA/",
        };
        let (patch, truncated) =
            invoke_patch_provider_diff(&spec, "att_1", ws.to_str().unwrap(), &[entry], &[], &[]).unwrap();
        assert!(!truncated);
        assert!(patch.contains("diff --git a/remote/repoA/f.txt"));

        // Structured `repos` response preserves semantic labels and supports empty-entries `diff` with filters.
        let structured_py = ws.join("structured_provider.py");
        fs::write(
            &structured_py,
            r#"import json, sys
req = json.loads(sys.stdin.read())
if req["op"] == "init":
    print(json.dumps({"ok": True, "repos": [{"label": "frameworks/base", "root": "/srv/aosp/frameworks/base", "baseline": "t_fb"}]}))
elif req["op"] == "diff":
    assert req["entries"] == [] and req["filters"] == ["frameworks/base/Foo.java"] and req["excludes"] == ["Bar.java"]
    print(json.dumps({"ok": True, "patch": "diff --git a/frameworks/base/Foo.java b/frameworks/base/Foo.java\n+ok\n", "truncated": False}))
"#,
        )
        .unwrap();
        let s_spec = PatchProviderSpec {
            argv: vec!["python3".into(), structured_py.display().to_string()],
            source: "env",
        };
        let s_repos = invoke_patch_provider_init(&s_spec, "att_2", ws.to_str().unwrap(), &[], true).unwrap();
        assert_eq!(
            s_repos,
            vec![ProviderInitRepo {
                label: "frameworks/base".into(),
                root: "/srv/aosp/frameworks/base".into(),
                baseline: "t_fb".into(),
            }]
        );
        let (s_patch, _) = invoke_patch_provider_diff(
            &s_spec,
            "att_2",
            ws.to_str().unwrap(),
            &[],
            &["frameworks/base/Foo.java".into()],
            &["Bar.java".into()],
        )
        .unwrap();
        assert!(s_patch.contains("frameworks/base/Foo.java"));

        // Path with spaces in existing file is preserved as single argv element.
        let spaced_dir = tmp.join("dir with spaces");
        fs::create_dir_all(&spaced_dir).unwrap();
        let spaced_bin = spaced_dir.join("my provider");
        fs::write(&spaced_bin, "#!/bin/sh\nexit 0\n").unwrap();
        assert_eq!(parse_provider_argv_str(spaced_bin.to_str().unwrap()), vec![spaced_bin.display().to_string()]);

        // Failing provider returns Err cleanly so caller can fall back gracefully.
        let bad_spec = PatchProviderSpec {
            argv: vec!["python3".into(), "-c".into(), "import sys; print('{\"ok\":false,\"error\":\"boom\"}')".into()],
            source: "env",
        };
        let err = invoke_patch_provider_init(&bad_spec, "att_1", ws.to_str().unwrap(), &[], true).unwrap_err();
        assert!(err.contains("boom"), "{err}");

        let _ = fs::remove_dir_all(&tmp);
    }
}
