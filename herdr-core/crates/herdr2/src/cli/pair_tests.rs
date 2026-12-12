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
