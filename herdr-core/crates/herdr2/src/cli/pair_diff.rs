//! `h2 pair diff` parameter building and human-readable formatting.

use super::{Out, rpc_call};
use crate::paths::Paths;
use crate::rpc::RpcError;
use serde_json::{Value, json};

pub(super) struct DiffArgs {
    pub attempt: bool,
    pub main: Option<String>,
    pub dispatch_id: Option<String>,
    pub live: bool,
    pub path: Vec<String>,
    pub exclude: Vec<String>,
    pub stat: bool,
    pub offset: Option<usize>,
    pub max_bytes: Option<usize>,
    pub on: Option<String>,
    pub external_repo: Option<String>,
}

pub(super) fn execute(paths: &Paths, caller: Option<String>, args: DiffArgs) -> Result<Out, RpcError> {
    let DiffArgs { attempt, main, dispatch_id, live, path, exclude, stat, offset, max_bytes, on, external_repo } = args;
    let mut params = json!({});
    if let Some(main) = main {
        params["main"] = json!(main);
    }
    if let Some(caller) = caller {
        params["caller"] = json!(caller);
    }
    if let Some(dispatch_id) = dispatch_id {
        params["dispatchId"] = json!(dispatch_id);
    }
    if live {
        params["live"] = json!(true);
    }
    match path.as_slice() {
        [] => {}
        [only] => params["path"] = json!(only),
        many => params["paths"] = json!(many),
    }
    if !exclude.is_empty() {
        params["exclude"] = json!(exclude);
    }
    if stat {
        params["stat"] = json!(true);
    }
    if let Some(offset) = offset {
        params["offset"] = json!(offset);
    }
    if let Some(max_bytes) = max_bytes {
        params["maxBytes"] = json!(max_bytes);
    }
    if let Some(on) = on {
        params["on"] = json!(on);
    }
    if let Some(repo) = &external_repo {
        params["externalRepo"] = json!(repo);
    }
    if attempt {
        params["attempt"] = json!(true);
    }
    let r = rpc_call(paths, "pair.diff", params)?;
    if attempt && r["attempt"] != true {
        return Err(RpcError::invalid_params("target daemon lacks attempt diffs"));
    }
    if let Some(repo) = external_repo
        && r["postRef"] != format!("external:{repo}")
    {
        return Err(RpcError::invalid_params("target daemon does not support external diffs"));
    }
    if live && r["live"] != true {
        return Err(RpcError::new("unavailable", "The daemon did not return a live diff", "upgrade the target daemon"));
    }
    let human = format_diff(&r, offset.unwrap_or(0));
    Ok(Out { json: r, human })
}

fn format_diff(r: &Value, requested_offset: usize) -> String {
    let id = r["dispatchId"].as_str().unwrap_or("?");
    let total = r["totalBytes"].as_u64().unwrap_or(0);
    let next = r["nextOffset"].as_u64();
    let truncated = r["truncated"] == true;
    let body = if r["stat"].as_bool() == Some(true) {
        let files = r["files"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        if files.is_empty() {
            format!("No diff changes for dispatch {id}")
        } else {
            let mut lines = Vec::with_capacity(files.len() + 1);
            let (mut added_total, mut deleted_total) = (0u64, 0u64);
            for file in files {
                let path = file["path"].as_str().unwrap_or("?");
                let added = file["added"].as_u64().unwrap_or(0);
                let deleted = file["deleted"].as_u64().unwrap_or(0);
                added_total = added_total.saturating_add(added);
                deleted_total = deleted_total.saturating_add(deleted);
                if file["binary"].as_bool() == Some(true) {
                    lines.push(format!("  {path} | [binary]"));
                } else {
                    lines.push(format!("  {path} | +{added} -{deleted}"));
                }
            }
            lines.push(format!("{} file(s) changed, +{added_total} -{deleted_total}", files.len()));
            lines.join("\n")
        }
    } else {
        let patch = r["patch"].as_str().unwrap_or("");
        let mut human = if patch.is_empty() {
            if requested_offset > 0 && total > 0 && requested_offset as u64 >= total {
                format!("Offset {requested_offset} is at or past end of diff ({total} bytes) for dispatch {id}")
            } else {
                format!("No diff changes for dispatch {id}")
            }
        } else {
            patch.to_string()
        };
        if let Some(next) = next {
            human.push_str(&format!("\n[patch page ends at byte {next}/{total} — continue with --offset {next}]"));
        }
        human
    };
    if r["live"].as_bool() == Some(true) {
        let mut human = format!("LIVE (unverified)  {}\n{body}", r["worktree"].as_str().unwrap_or(""));
        if truncated && next.is_none() {
            human.push_str("\n[patch truncated — use --path to narrow the diff]");
        }
        human
    } else {
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_formatting_lists_files_and_totals_with_live_header() {
        let r = json!({
            "dispatchId": "dp_1", "stat": true, "totalBytes": 123,
            "files": [
                {"path": "src/a.rs", "added": 3, "deleted": 2, "binary": false},
                {"path": "blob.bin", "added": 0, "deleted": 0, "binary": true}
            ]
        });
        let human = format_diff(&r, 0);
        assert_eq!(human, "  src/a.rs | +3 -2\n  blob.bin | [binary]\n2 file(s) changed, +3 -2");
        let live =
            format_diff(&json!({"dispatchId": "dp_1", "stat": true, "live": true, "worktree": "/wt", "files": []}), 0);
        assert_eq!(live, "LIVE (unverified)  /wt\nNo diff changes for dispatch dp_1");
    }

    #[test]
    fn patch_formatting_handles_pages_offsets_and_live_truncation() {
        let page = format_diff(&json!({"dispatchId": "dp_1", "patch": "abc", "totalBytes": 10, "nextOffset": 3}), 0);
        assert_eq!(page, "abc\n[patch page ends at byte 3/10 — continue with --offset 3]");
        let past = format_diff(&json!({"dispatchId": "dp_1", "patch": "", "totalBytes": 10, "nextOffset": null}), 12);
        assert_eq!(past, "Offset 12 is at or past end of diff (10 bytes) for dispatch dp_1");
        let empty = format_diff(&json!({"dispatchId": "dp_1", "patch": "", "totalBytes": 0}), 0);
        assert_eq!(empty, "No diff changes for dispatch dp_1");
        let live = format_diff(
            &json!({"dispatchId": "dp_1", "patch": "abc", "totalBytes": 10, "live": true, "worktree": "/wt", "truncated": true}),
            0,
        );
        assert!(live.starts_with("LIVE (unverified)  /wt\nabc"), "{live}");
        assert!(live.ends_with("[patch truncated — use --path to narrow the diff]"), "{live}");
        let live_paged = format_diff(
            &json!({"dispatchId": "dp_1", "patch": "abc", "totalBytes": 10, "nextOffset": 3, "live": true, "worktree": "/wt", "truncated": true}),
            0,
        );
        assert!(live_paged.contains("[patch page ends at byte 3/10"), "{live_paged}");
        assert!(!live_paged.contains("patch truncated"), "{live_paged}");
    }
}
