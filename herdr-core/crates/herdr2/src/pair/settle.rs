//! Worker turn settling for dispatch finalization.
use super::*;

/// Waits for the worker's current turn to settle. The steerable window opens AND closes
/// atomically inside `wait_while_sub_working` (initial turn, auto-answer turn, patch reminder)
/// and is always closed before pin/review ever run (N2, findings 1-3). The post-steer
/// turn watermark is written back into `ctx.after_turn` (#2).
pub(super) async fn settle_turn(ctx: &mut DispatchFinalizeCtx) -> (crate::wait::WaitResult, bool) {
    let wait_res = meter::worker_wait(ctx).await;
    let is_timeout = !wait_res.ended && wait_res.reason == "timeout";
    if is_timeout {
        // Stage 1: graceful interrupt so cooperative sub-agents stay warm. Stage 2: if hung,
        // clear `b.sub_addr` FIRST so `on_session_closed_collect` cannot mistake the timeout
        // recycle for a user unbind, then kill & sweep the process group.
        let still_working = match ctx.sub_target {
            TargetKey::Agent(sub_id) => matches!(
                ctx.core.interrupt(sub_id, Duration::from_millis(1500)).await,
                Ok((crate::input::Interrupted::StillWorking, _)) | Err(_)
            ),
            TargetKey::Terminal(sub_tid) => matches!(
                ctx.core.pty_interrupt(sub_tid, Duration::from_millis(1500)).await,
                Ok((crate::pty_input::Interrupted::StillWorking, _)) | Err(_)
            ),
        };
        if still_working {
            {
                let mut inner = ctx.core.pair.inner.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(b) = inner.state.bindings.get_mut(&ctx.main_addr)
                    && b.sub_addr.as_deref() == Some(ctx.sub_addr.as_str())
                {
                    b.sub_addr = None;
                    b.context_synced = false;
                    b.last_synced_main_turn = 0;
                    resume::clear_sub_resume(&ctx.core.paths.state, b);
                    ctx.core.pair.persist_state_locked(&inner.state);
                }
            }
            terminate_sub_targets(&ctx.core, &[ctx.sub_target], true).await;
        }
    }

    (wait_res, is_timeout)
}
