//! Shared reading of a verification command's output.
//!
//! Pair and Drove both reject an exit-0 libtest run whose filter matched nothing.
//! A timeout, cancellation, missing command, or that filtered-out run is not evidence
//! of a code defect, so it must not start a repair or let a Breaker claim one.

/// Appended when a filter matched nothing. Pair's no-auto-retry policy keys off this text.
pub(crate) const ZERO_TESTS_NOTE: &str =
    "[zero-tests] verify command exited 0 but ran 0 tests (filter matched nothing); check test filter syntax";

/// What a finished verification command establishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerifyVerdict {
    Passed,
    Failed,
    /// Exit produced only `0 passed` summaries because the filter matched nothing.
    FilteredZero,
    Timeout,
    Cancelled,
    /// The shell could not start the command, or the command was not found.
    Unavailable,
}

impl VerifyVerdict {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::FilteredZero => "zero_tests",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Process result the gates and the Breaker both already have, without the I/O types.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VerifySnapshot<'a> {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub output: &'a str,
}

/// Parses the `N <label>` counter on a libtest `test result:` line.
fn libtest_count(line: &str, label: &str) -> Option<u64> {
    let needle = format!(" {label}");
    let mut best: Option<u64> = None;
    let mut from = 0usize;
    while let Some(rel) = line[from..].find(&needle) {
        let at = from + rel;
        let num_start = line[..at].rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
        if num_start < at
            && let Ok(n) = line[num_start..at].parse()
        {
            best = Some(n);
        }
        from = at + needle.len();
    }
    best
}

/// True when output ran zero tests because the filter matched nothing: it contains
/// `running 0 tests`, every `test result:` summary reports `0 passed` and `0 failed`,
/// and at least one summary has `N filtered out` with `N > 0`. A real failure, a passing
/// target, a genuinely empty suite, or output that is not libtest does not match.
pub(crate) fn detect_zero_tests_filtered(output: &str) -> bool {
    if !output.contains("running 0 tests") {
        return false;
    }
    let summaries: Vec<&str> = output.lines().filter(|l| l.contains("test result:")).collect();
    if summaries.is_empty() {
        return false;
    }
    summaries.iter().all(|l| libtest_count(l, "passed") == Some(0) && libtest_count(l, "failed").unwrap_or(0) == 0)
        && summaries.iter().any(|l| libtest_count(l, "filtered out").unwrap_or(0) > 0)
}

/// Flips an exit-0 verify to a failure when the test filter matched nothing.
pub(crate) fn apply_zero_tests_guard(combined: &str, ok: bool) -> (String, bool) {
    if ok && detect_zero_tests_filtered(combined) {
        (annotate_for_log(combined, VerifyVerdict::FilteredZero), false)
    } else {
        (combined.to_string(), ok)
    }
}

/// Adds the shared note once so logs and errors say how to fix the filter.
pub(crate) fn annotate_for_log(output: &str, verdict: VerifyVerdict) -> String {
    if verdict == VerifyVerdict::FilteredZero && !output.contains(ZERO_TESTS_NOTE) {
        format!("{output}\n{ZERO_TESTS_NOTE}")
    } else {
        output.to_string()
    }
}

fn command_unavailable(v: VerifySnapshot<'_>) -> bool {
    if v.success {
        return false;
    }
    // 127: POSIX shell. 9009: Windows `cmd` when the program name is unknown.
    // A finished command that merely prints those words is a normal result.
    if matches!(v.exit_code, Some(127) | Some(9009)) {
        return true;
    }
    v.exit_code.is_none()
        && (v.output.starts_with("failed to spawn:") || v.output.starts_with("failed to contain child:"))
}

/// Process status decides first. Filter text and the `[zero-tests]` note are consulted
/// only after a successful exit, so a real failure is never reported as "exited 0".
pub(crate) fn classify_verification(v: VerifySnapshot<'_>) -> VerifyVerdict {
    if v.cancelled {
        return VerifyVerdict::Cancelled;
    }
    if v.timed_out {
        return VerifyVerdict::Timeout;
    }
    if command_unavailable(v) {
        return VerifyVerdict::Unavailable;
    }
    if !v.success {
        return VerifyVerdict::Failed;
    }
    if detect_zero_tests_filtered(v.output) { VerifyVerdict::FilteredZero } else { VerifyVerdict::Passed }
}

/// Recovery may requeue a real verification failure. Only our own error code counts.
pub(crate) fn failure_is_bad_filter(message: &str) -> bool {
    message.starts_with("verify_zero_tests")
}

/// Incorrect filters are not fixed by editing the candidate.
pub(crate) fn blocks_automatic_code_repair(verdict: VerifyVerdict) -> bool {
    verdict == VerifyVerdict::FilteredZero
}

/// A Breaker claim counts only when the command ran and failed for a code reason.
pub(crate) fn breaker_may_claim_defect(v: VerifySnapshot<'_>, claims_broken: bool) -> bool {
    claims_broken && classify_verification(v) == VerifyVerdict::Failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(
        success: bool,
        exit_code: Option<i32>,
        timed_out: bool,
        cancelled: bool,
        output: &str,
    ) -> VerifySnapshot<'_> {
        VerifySnapshot { success, exit_code, timed_out, cancelled, output }
    }

    #[test]
    fn zero_tests_detected_only_when_every_target_ran_zero_and_filter_matched() {
        let single = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out; finished in 0.00s";
        assert!(detect_zero_tests_filtered(single), "{single}");

        let multi = "running 3 tests\n...\ntest result: ok. 3 passed; 0 failed; 0 filtered out; finished in 0.01s\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s";
        assert!(!detect_zero_tests_filtered(multi), "{multi}");

        assert!(!detect_zero_tests_filtered("Build finished: 42 targets compiled\nwarning: unused variable"));
        assert!(!detect_zero_tests_filtered(""));

        let no_filter = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        assert!(!detect_zero_tests_filtered(no_filter), "{no_filter}");

        let odd = "running 0 tests\ntest result: ok. NO-COUNT passed; 5 filtered out";
        assert!(!detect_zero_tests_filtered(odd), "{odd}");
    }

    #[test]
    fn zero_tests_guard_flips_ok_and_preserves_real_results() {
        let passing = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 measured; 9 filtered out";
        let (out, ok) = apply_zero_tests_guard(passing, true);
        assert!(!ok, "{out}");
        assert!(out.contains(ZERO_TESTS_NOTE), "{out}");
        assert!(out.starts_with("running 0 tests"), "{out}");
        assert_eq!(annotate_for_log(&out, VerifyVerdict::FilteredZero), out);

        let real = "running 4 tests\ntest result: ok. 4 passed; 0 filtered out";
        assert_eq!(apply_zero_tests_guard(real, true), (real.to_string(), true));
        let failed = "running 0 tests\ntest result: ok. 0 passed; 3 filtered out";
        assert_eq!(apply_zero_tests_guard(failed, false), (failed.to_string(), false));

        let empty = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s";
        assert_eq!(classify_verification(snap(true, Some(0), false, false, empty)), VerifyVerdict::Passed);
        assert_eq!(classify_verification(snap(true, Some(0), false, false, "build finished")), VerifyVerdict::Passed);
        let mixed = "running 2 tests\ntest result: ok. 2 passed; 0 failed; 0 filtered out\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 3 filtered out";
        assert_eq!(classify_verification(snap(true, Some(0), false, false, mixed)), VerifyVerdict::Passed);
    }

    #[test]
    fn zero_tests_filter_blocks_repair_and_breaker_ignores_invalid_verification() {
        let filtered = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s";
        let filtered_snap = snap(true, Some(0), false, false, filtered);
        assert_eq!(classify_verification(filtered_snap), VerifyVerdict::FilteredZero);
        assert!(blocks_automatic_code_repair(VerifyVerdict::FilteredZero));
        assert!(!blocks_automatic_code_repair(VerifyVerdict::Failed));
        assert!(!blocks_automatic_code_repair(VerifyVerdict::Timeout));
        assert!(!breaker_may_claim_defect(filtered_snap, true));

        let timed = snap(false, None, true, false, "verify command timed out");
        let cancelled = snap(false, None, false, true, "verify command cancelled");
        let missing = snap(false, Some(127), false, false, "sh: no-such: not found");
        let windows = snap(false, Some(9009), false, false, "not recognized");
        let spawn = snap(false, None, false, false, "failed to spawn: No such file or directory");
        for case in [timed, cancelled, missing, windows, spawn] {
            let verdict = classify_verification(case);
            assert_ne!(verdict, VerifyVerdict::Failed, "{verdict:?}");
            assert!(!blocks_automatic_code_repair(verdict));
            assert!(!breaker_may_claim_defect(case, true), "{verdict:?}");
        }

        let defect = "running 1 tests\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 2 filtered out";
        let failed = snap(false, Some(101), false, false, defect);
        assert_eq!(classify_verification(failed), VerifyVerdict::Failed);
        assert!(breaker_may_claim_defect(failed, true));
        assert!(!breaker_may_claim_defect(failed, false));
        assert!(!breaker_may_claim_defect(snap(true, Some(0), false, false, "echo ok"), true));

        let mixed = "running 1 test\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.00s";
        assert!(!detect_zero_tests_filtered(mixed), "{mixed}");
        let mixed_fail = snap(false, Some(101), false, false, mixed);
        assert_eq!(classify_verification(mixed_fail), VerifyVerdict::Failed);
        let (out, ok) = apply_zero_tests_guard(mixed, false);
        assert!(!ok);
        assert!(!out.contains("exited 0"), "{out}");
        assert!(!out.contains(ZERO_TESTS_NOTE), "{out}");
        assert_eq!(apply_zero_tests_guard(mixed, true), (mixed.to_string(), true));

        let echoed = format!("build finished\n{ZERO_TESTS_NOTE}");
        assert_eq!(classify_verification(snap(true, Some(0), false, false, &echoed)), VerifyVerdict::Passed);
        assert_eq!(classify_verification(snap(false, Some(1), false, false, &echoed)), VerifyVerdict::Failed);
        assert_eq!(
            classify_verification(snap(true, Some(0), false, false, "ok\nfailed to spawn: not a runtime error")),
            VerifyVerdict::Passed
        );
        assert_eq!(
            classify_verification(snap(false, Some(1), false, false, "assertion failed to spawn: child")),
            VerifyVerdict::Failed
        );
        assert!(failure_is_bad_filter("verify_zero_tests: filter matched nothing"));
        assert!(!failure_is_bad_filter("verify_failed: output mentioned verify_zero_tests"));
    }
}
