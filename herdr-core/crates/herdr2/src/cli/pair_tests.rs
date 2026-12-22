use super::pair_progress::*;
use super::*;

#[test]
fn format_dispatch_progress_line_switches_to_reviewer_and_omits_zero_ctx() {
    let dispatching = json!({
        "status": "dispatching",
        "subAddr": "t3t",
        "subState": "working",
        "totalUsage": { "contextUsed": 0 }
    });
    assert_eq!(format_dispatch_progress_line(&dispatching, 30), "[h2 pair] waiting on t3t (30s, state=working)...");

    let live_cursor = json!({
        "status": "dispatching",
        "subAddr": "t15z",
        "subState": "working",
        "subContextUsed": 100_000,
        "subContextSize": 500_000,
        "subActivity": "Thinking… 12s · Edited patch_file.rs +122 -102",
        "totalUsage": { "contextUsed": 0 }
    });
    assert_eq!(
        format_dispatch_progress_line(&live_cursor, 330),
        "[h2 pair] waiting on t15z (330s, state=working, ctx=100k/500k)... — Thinking… 12s · Edited patch_file.rs +122 -102"
    );

    let reviewing = json!({
        "status": "reviewing",
        "subAddr": "t3t",
        "subState": "done",
        "reviewerAddr": "t3v",
        "reviewerState": "working",
        "reviewerTotalUsage": { "contextUsed": 75375 }
    });
    assert_eq!(
        format_dispatch_progress_line(&reviewing, 210),
        "[h2 pair] reviewing on t3v (210s, state=working, ctx=75375)..."
    );
}

#[test]
fn dispatch_cli_parses_slice_out_of_scope_and_allow_large() {
    use clap::Parser as _;
    assert!(std::mem::size_of::<PairSub>() <= 256, "PairSub grew to {}", std::mem::size_of::<PairSub>());
    let cli = crate::cli::Cli::try_parse_from([
        "h2",
        "pair",
        "dispatch",
        "--slice",
        "1/3",
        "--slice-label",
        "types",
        "--plan-summary",
        "slice plan",
        "--out-of-scope",
        "do not touch insights.rs",
        "--allow-large",
        "implement slice",
    ])
    .unwrap();
    match cli.cmd.expect("pair subcommand") {
        crate::cli::Cmd::Pair(PairCli { sub: PairSub::Dispatch(args) }) => {
            let PairDispatchArgs { slice, slice_label, plan_summary, out_of_scope, allow_large, task, .. } = *args;
            assert_eq!(slice.as_deref(), Some("1/3"));
            assert_eq!(slice_label.as_deref(), Some("types"));
            assert_eq!(plan_summary.as_deref(), Some("slice plan"));
            assert_eq!(out_of_scope.as_deref(), Some("do not touch insights.rs"));
            assert!(allow_large);
            assert_eq!(task.as_deref(), Some("implement slice"));
        }
        _ => panic!("expected pair dispatch subcommand"),
    }

    let parsed = crate::pair::slice::cli_slice_params(Some("2/4"), Some("cli".into()), None).unwrap().unwrap();
    assert_eq!(parsed["index"], 2);
    assert_eq!(parsed["total"], 4);
    assert_eq!(parsed["label"], "cli");
    let err = crate::pair::slice::cli_slice_params(None, Some("cli".into()), None).unwrap_err();
    assert!(err.contains("--slice"), "{err}");
    let err = crate::pair::slice::cli_slice_params(Some("3/2"), None, None).unwrap_err();
    assert!(err.contains("total"), "{err}");
}

#[test]
fn config_set_cli_parses_split_guard_mode() {
    use clap::Parser as _;
    let cli = crate::cli::Cli::try_parse_from(["h2", "pair", "config-set", "--split-guard", "warn"]).unwrap();
    match cli.cmd.expect("pair subcommand") {
        crate::cli::Cmd::Pair(PairCli { sub: PairSub::ConfigSet(args) }) => {
            let PairConfigSetArgs { split_guard, .. } = *args;
            assert_eq!(split_guard, Some(crate::pair::types::PairSplitGuardMode::Warn));
        }
        _ => panic!("expected pair config-set subcommand"),
    }
    use crate::pair::types::PairSplitGuardMode;
    assert_eq!(PairSplitGuardMode::default(), PairSplitGuardMode::ConfirmOnce);
    assert_eq!(PairSplitGuardMode::default().as_str(), "confirm_once");
    assert!(PairSplitGuardMode::ConfirmOnce.is_default());
    assert!(!PairSplitGuardMode::Off.is_default());
}

#[test]
fn dispatch_cli_parses_provider_verification_flags() {
    use crate::pair::verification::{PairVerificationCheck, cli_verification_params};
    use clap::Parser as _;

    let cli = crate::cli::Cli::try_parse_from([
        "h2",
        "pair",
        "dispatch",
        "--verify",
        "provider:check",
        "--verify-target",
        "services",
        "--verify-required",
        "build,feature-check",
        "verify provider target",
    ])
    .unwrap();
    match cli.cmd.expect("pair subcommand") {
        crate::cli::Cmd::Pair(PairCli { sub: PairSub::Dispatch(args) }) => {
            let PairDispatchArgs { verify, verify_target, verify_required, task, .. } = *args;
            assert_eq!(verify.as_deref(), Some("provider:check"));
            assert_eq!(verify_target.as_deref(), Some("services"));
            assert_eq!(verify_required, vec![PairVerificationCheck::Build, PairVerificationCheck::FeatureCheck]);
            assert_eq!(task.as_deref(), Some("verify provider target"));
            let encoded = cli_verification_params(verify_target, verify_required).unwrap().unwrap();
            assert_eq!(encoded["target"], "services");
            assert_eq!(encoded["required"], json!(["build", "feature-check"]));
        }
        _ => panic!("expected pair dispatch subcommand"),
    }

    assert!(crate::cli::Cli::try_parse_from(["h2", "pair", "dispatch", "--verify-target", "services", "x"]).is_err());
    assert!(crate::cli::Cli::try_parse_from(["h2", "pair", "dispatch", "--verify-required", "build", "x"]).is_err());
    assert!(cli_verification_params(None, vec![]).unwrap().is_none());
    assert!(cli_verification_params(Some("services".into()), vec![]).is_err());
    assert!(cli_verification_params(None, vec![PairVerificationCheck::Build]).is_err());
    assert!(
        cli_verification_params(
            Some("services".into()),
            vec![PairVerificationCheck::Build, PairVerificationCheck::Build],
        )
        .is_err()
    );
}
