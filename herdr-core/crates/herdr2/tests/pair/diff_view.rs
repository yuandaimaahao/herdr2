use super::*;
use serde_json::Value;

fn setup() -> (Session, String) {
    let s = Session::new();
    configure_fake_preset(&s);
    let repo = s.root.join("repo-diff-view");
    init_git_repo(&repo);
    let main = spawn_mock_claude_terminal(&s, repo.to_str().unwrap());
    s.json(&["pair", "bind", "--kind", "acp", "--main", &main, "--agent", "fake", "--sandbox", "false"]);
    (s, main)
}

fn dispatch_files(s: &Session, main: &str) -> String {
    let d = s.json(&[
        "pair",
        "dispatch",
        "--main",
        main,
        "--sync-context",
        "false",
        "SH:mkdir -p src/a src/b docs && echo alpha > src/a/one.txt && echo beta > src/b/two.txt && echo lock > Cargo.lock && echo note > docs/readme.md",
    ]);
    assert_eq!(d["status"], "pending", "{d}");
    d["dispatchId"].as_str().unwrap().to_owned()
}

fn paths(v: &Value) -> Vec<String> {
    v["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn pair_diff_stat_globs_exclude_and_pagination() {
    let (s, main) = setup();
    let id = dispatch_files(&s, &main);
    let diff = |extra: &[&str]| s.json(&[&["pair", "diff", "--main", &main, "--id", &id], extra].concat());

    let full = diff(&[]);
    let full_patch = full["patch"].as_str().unwrap().to_owned();
    let total = full_patch.len();
    assert_eq!(full["totalBytes"], total, "{full}");
    assert_eq!(full["nextOffset"], Value::Null, "{full}");
    assert_eq!(full["truncated"], false, "{full}");
    assert_eq!(paths(&full).len(), 4, "{full}");
    assert!(full["files"].as_array().unwrap().iter().all(|f| f["added"].as_u64() == Some(1)), "{full}");

    // --stat returns stats without hunks and keeps totalBytes.
    let stat = diff(&["--stat"]);
    assert_eq!(stat["stat"], true, "{stat}");
    assert_eq!(stat["patch"], "", "{stat}");
    assert_eq!(stat["nextOffset"], Value::Null, "{stat}");
    assert_eq!(stat["totalBytes"], total, "{stat}");
    assert_eq!(paths(&stat).len(), 4, "{stat}");
    // Repeatable --path globs and --exclude (exclude wins over include).
    let glob = diff(&["--path", "src/*/*.txt"]);
    assert_eq!(paths(&glob), ["src/a/one.txt", "src/b/two.txt"], "{glob}");
    let both = diff(&["--path", "src/a/*.txt", "--path", "docs/*.md"]);
    assert_eq!(paths(&both), ["docs/readme.md", "src/a/one.txt"], "{both}");
    let basename = diff(&["--path", "*.lock"]);
    assert_eq!(paths(&basename), ["Cargo.lock"], "{basename}");
    let excluded = diff(&["--exclude", "*.lock", "--exclude", "docs/**"]);
    let excluded_paths = paths(&excluded);
    assert!(!excluded_paths.iter().any(|p| p == "Cargo.lock" || p == "docs/readme.md"), "{excluded}");
    assert!(excluded_paths.iter().any(|p| p == "src/a/one.txt"), "{excluded}");
    let include_exclude = diff(&["--path", "*.txt", "--exclude", "src/b/*"]);
    assert_eq!(paths(&include_exclude), ["src/a/one.txt"], "{include_exclude}");

    // Byte pagination reassembles the complete filtered patch.
    let mut assembled = String::new();
    let mut offset = 0usize;
    let mut pages = 0usize;
    loop {
        let page = diff(&["--offset", &offset.to_string(), "--max-bytes", "60"]);
        assert_eq!(page["totalBytes"], total, "{page}");
        let chunk = page["patch"].as_str().unwrap().to_owned();
        assert!(chunk.len() <= 60, "{page}");
        assembled.push_str(&chunk);
        pages += 1;
        match page["nextOffset"].as_u64() {
            Some(next) => {
                assert_eq!(next as usize, offset + chunk.len(), "{page}");
                assert_eq!(page["truncated"], true, "{page}");
                offset = next as usize;
            }
            None => {
                assert_eq!(page["truncated"], false, "{page}");
                break;
            }
        }
        assert!(pages < 100, "pagination did not converge");
    }
    assert!(pages > 1, "expected multiple pages");
    assert_eq!(assembled, full_patch);

    let past = diff(&["--offset", &(total + 5).to_string()]);
    assert_eq!(past["patch"], "", "{past}");
    assert_eq!(past["nextOffset"], Value::Null, "{past}");

    // Live diff supports the same stat/filter view.
    let live_stat = s.json(&["pair", "diff", "--main", &main, "--live", "--id", &id, "--stat"]);
    assert_eq!(live_stat["live"], true, "{live_stat}");
    assert_eq!(live_stat["stat"], true, "{live_stat}");
    assert_eq!(live_stat["patch"], "", "{live_stat}");
    assert_eq!(paths(&live_stat).len(), 4, "{live_stat}");

    let (_, err) = s.err(&["--json", "pair", "diff", "--main", &main, "--id", &id, "--max-bytes", "0"]);
    assert_eq!(err["error"]["kind"], "invalid_params", "{err}");
    assert_eq!(err["error"]["message"], "maxBytes must be at least 1", "{err}");
}

#[test]
fn pair_compact_and_clear_human_report_reasons_hints_and_notes() {
    let (s, main) = setup();
    let compact = s.json(&["pair", "compact", "--main", &main]);
    assert_eq!(compact["compacted"], false, "{compact}");
    assert_eq!(compact["mode"], "unsupported", "{compact}");
    assert_eq!(compact["reason"], "unsupported_preset:fake", "{compact}");
    assert!(compact["hint"].as_str().unwrap_or("").contains("h2 pair clear"), "{compact}");
    let clear = s.json(&["pair", "clear", "--main", &main]);
    assert_eq!(clear["mode"], "restarted_fallback", "{clear}");
    assert!(clear["fallbackReason"].as_str().is_some_and(|s| !s.trim().is_empty()), "{clear}");
}
