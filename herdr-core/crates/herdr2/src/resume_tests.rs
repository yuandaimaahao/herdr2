use super::*;

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
}

fn signed_report(body_no_mac: &str, token: &str) -> Vec<u8> {
    let mac = compute_osc7577_mac(body_no_mac.as_bytes(), token);
    format!("{body_no_mac}:mac={mac}").into_bytes()
}

#[test]
fn spec_test_vectors_and_token_format() {
    // Official spec vector from https://superlogical.com/rex/docs/build/program-resume:
    // body = `pid=74877:time=1795543200:clear=1`, token = `dummy-token-replace-me`
    let clear_mac = compute_osc7577_mac(b"pid=74877:time=1795543200:clear=1", "dummy-token-replace-me");
    assert_eq!(clear_mac, "c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93");

    let nvim_body =
        "pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt";
    let nvim_mac = compute_osc7577_mac(nvim_body.as_bytes(), "dummy-token-replace-me");
    assert_eq!(nvim_mac, "9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b");

    let tok = generate_token();
    assert!((22..=64).contains(&tok.len()));
    assert!(tok.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
}

#[test]
fn scanner_reassembles_chunked_bel_and_st_sequences() {
    let mut scanner = Osc7577Scanner::default();
    let stream = b"hello\x1b]7577;first\x07mid\x1b]2;title\x07\x1b]7577;second\x1b\\tail";
    for b in stream {
        scanner.push_bytes(std::slice::from_ref(b));
    }
    assert_eq!(scanner.take_bodies(), vec![b"first".to_vec(), b"second".to_vec()]);
}

#[test]
fn verify_enforces_mac_time_window_monotonic_replay_and_strict_fields() {
    let token = "dummy-token-replace-me";
    let now = 1_795_543_200u64;
    let mut last_times = BTreeMap::new();

    // Valid accept
    let valid = signed_report(
        &format!("pid=74877:time={now}:argv={},{}:cwd={}", b64("nvim"), b64("-S"), b64("/tmp/s.vim")),
        token,
    );
    assert_eq!(
        verify_and_parse_osc7577(&valid, token, now + 10, &last_times),
        ReportOutcome::Accept {
            pid: 74877,
            time: now,
            argv: vec!["nvim".into(), "-S".into()],
            cwd: Some("/tmp/s.vim".into()),
        }
    );
    last_times.insert(74877, now);

    // Wrong token -> Ignore (no side effect)
    assert_eq!(verify_and_parse_osc7577(&valid, "wrong-token", now, &last_times), ReportOutcome::Ignore);

    // Outside 60s window -> Ignore
    assert_eq!(verify_and_parse_osc7577(&valid, token, now + 61, &last_times), ReportOutcome::Ignore);

    // Earlier time than last accepted for same pid -> Ignore
    let earlier = signed_report(&format!("pid=74877:time={}:clear=1", now - 5), token);
    assert_eq!(verify_and_parse_osc7577(&earlier, token, now, &last_times), ReportOutcome::Ignore);

    // Relative argv[0] (`./nvim`) with valid mac & time -> Reject with owner_pid = Some(74877)
    let rel_prog = signed_report(&format!("pid=74877:time={}:argv={}", now + 1, b64("./nvim")), token);
    assert_eq!(
        verify_and_parse_osc7577(&rel_prog, token, now + 1, &last_times),
        ReportOutcome::Reject { owner_pid: Some(74877) }
    );

    // Unsupported `need` key -> Reject
    let unknown_need =
        signed_report(&format!("pid=74877:time={}:need=futurekey:futurekey=1:argv={}", now + 2, b64("nvim")), token);
    assert_eq!(
        verify_and_parse_osc7577(&unknown_need, token, now + 2, &last_times),
        ReportOutcome::Reject { owner_pid: Some(74877) }
    );

    // Control char in decoded argv -> Reject
    let ctrl_arg =
        signed_report(&format!("pid=74877:time={}:argv={},{}", now + 3, b64("nvim"), b64("bad\ncmd")), token);
    assert_eq!(
        verify_and_parse_osc7577(&ctrl_arg, token, now + 3, &last_times),
        ReportOutcome::Reject { owner_pid: Some(74877) }
    );
}

#[test]
fn declarative_detect_and_osc7577_rules_work_as_configured() {
    let top_cfg: crate::config::Config = toml::from_str(
        r#"
        [resume]
        enabled = true
        trust_osc7577 = true

        [resume.rules.ssh]
        detect = true
        command = ["ssh", "*"]
        flags = { "-A" = "keep", "-p" = { action = "keep", values = 1 }, "-v" = "drop" }

        [resume.rules.codex]
        enabled = false

        [resume.rules.crush]
        command = ["crush", "--session", ":uuid"]
        flags = { "-y" = "keep", "--model" = { action = "keep", values = 1 }, "--continue" = "drop" }
        except = ["run", "server"]
        "#,
    )
    .expect("valid top-level config toml");
    top_cfg.validate().expect("validates cleanly");
    let cfg = &top_cfg.resume;

    // 1) `detect = true` for `ssh` keeps `-p 2200 -A`, drops `-v`, rejects remote command `ls`.
    let ssh_ok = vec!["ssh".into(), "-p".into(), "2200".into(), "-v".into(), "-A".into(), "devbox".into()];
    assert_eq!(
        match_detect_rule(cfg, &ssh_ok, "/tmp"),
        Some(vec!["ssh".into(), "-p".into(), "2200".into(), "-A".into(), "devbox".into()])
    );
    let ssh_extra = vec!["ssh".into(), "devbox".into(), "ls".into()];
    assert_eq!(match_detect_rule(cfg, &ssh_extra, "/tmp"), None);

    // 2) Disabled rule blocks OSC 7577 report for `codex`, while untrusted `nvim` passes via `trust_osc7577 = true`.
    assert_eq!(filter_osc7577_by_config(cfg, &["codex".into(), "resume".into()], "/tmp"), None);
    assert_eq!(
        filter_osc7577_by_config(cfg, &["nvim".into(), "-S".into(), "/tmp/a.vim".into()], "/tmp"),
        Some(vec!["nvim".into(), "-S".into(), "/tmp/a.vim".into()])
    );

    // 3) `crush` rule filters flags and enforces `except`.
    let uuid = "015d3962-6f9e-45c3-92bc-c7cef5068215";
    let crush_ok = vec![
        "crush".into(),
        "--session".into(),
        uuid.into(),
        "-y".into(),
        "--continue".into(),
        "--model=sonnet".into(),
        "initial prompt".into(),
    ];
    assert_eq!(
        filter_osc7577_by_config(cfg, &crush_ok, "/tmp"),
        Some(vec!["crush".into(), "--session".into(), uuid.into(), "-y".into(), "--model=sonnet".into()])
    );
    let crush_except = vec!["crush".into(), "--session".into(), uuid.into(), "-y".into(), "run".into()];
    assert_eq!(filter_osc7577_by_config(cfg, &crush_except, "/tmp"), None);
}
