use super::{Session, Value};
use std::{path::Path, process::Command};

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=drove@test", "-c", "user.name=Coordinator"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

pub(super) fn init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "--allow-empty", "-m", "init"]);
}

pub(super) fn candidate(task: &Value) -> &str {
    let d = &task["delivery"];
    d["candidate"]["commit"].as_str().or_else(|| d["providerHash"].as_str()).unwrap()
}

/// Exercise the actual coordinator CLI for each approval, including manual registration
/// when an independent sibling has already advanced HEAD.
pub(super) fn approve_and_wait(s: &Session, args: &[&str]) -> Value {
    for _ in 0..20 {
        let w = s.json(args);
        let Some(t) = w["tasks"].as_array().and_then(|tasks| tasks.iter().find(|t| t["status"] == "awaiting_approval"))
        else {
            return w;
        };
        assert_eq!(w["settled"], false);
        let id = t["id"].as_str().unwrap();
        let diff = s.json(&["drove", "diff", id]);
        let result = s.h2(&["drove", "merge", id, "--candidate", candidate(&diff)]);
        if !result.status.success() {
            let reason = String::from_utf8_lossy(&result.stderr);
            assert!(reason.contains("manual_required") && reason.contains("stale base"), "merge {id}: {reason}");
            let dir = Path::new(w["run"]["cwd"].as_str().unwrap());
            git(dir, &["cherry-pick", diff["delivery"]["candidate"]["commit"].as_str().unwrap()]);
            let sha = git(dir, &["rev-parse", "HEAD"]);
            s.json(&["drove", "merged", id, "--candidate", candidate(&diff), "--commit", &sha]);
        }
    }
    panic!("too many candidate decisions")
}
