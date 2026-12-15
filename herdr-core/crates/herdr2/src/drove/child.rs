//! Scoped, cancellable child-process runner shared by Drove verify gates and `kind: exec` tasks.
//!
//! Mirrors `crate::exec`'s containment rules: every child starts in its own process group
//! (a job object on Windows) via [`crate::platform::exec_group`], its pipes are drained
//! concurrently, and on timeout or cancellation the whole group is sent TERM, then KILL after
//! a bounded 2s grace window, and is reaped — so nothing a verify/exec started keeps writing
//! to the workspace after the runner returns. Dropping the runner mid-flight (future
//! cancellation) ends the group too. On cancellation the output never claims the child exited
//! by itself: `cancelled: true` with no exit code.

use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;

const MAX_CAPTURE: usize = 4 << 20;
/// How long output may still come after everything was ended (a process that escaped
/// the group sweep may hold a pipe), and how long TERM gets before KILL.
const DRAIN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub(crate) struct ChildRunOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub stdout: String,
    pub stderr: String,
    #[allow(dead_code)] // kept for gate/exec log semantics
    pub duration_ms: u64,
}

impl ChildRunOutput {
    /// Combined `stdout\nstderr` as the verify gates historically logged it.
    pub fn combined(&self) -> String {
        match (self.stdout.trim(), self.stderr.trim()) {
            ("", "") => String::new(),
            (o, "") => o.to_string(),
            ("", e) => e.to_string(),
            (o, e) => format!("{o}\n{e}"),
        }
    }
}

/// A receiver that never fires (for call sites without a cancellation source). The sender
/// lives in a process-wide `OnceLock`: dropping it would close the channel and `wait_for`
/// would resolve immediately, silently acting as an instant cancellation.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn never_cancelled() -> watch::Receiver<bool> {
    static NEVER: std::sync::OnceLock<watch::Sender<bool>> = std::sync::OnceLock::new();
    NEVER.get_or_init(|| watch::channel(false).0).subscribe()
}

/// Waits until `cancel` turns true (shared by gate lock waits).
pub(crate) async fn cancelled_now(mut cancel: watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await;
}

/// Runs `cmd` (already fully configured by the caller, including cwd/stdin) to the end:
/// natural exit, `timeout`, or `cancel` — whichever comes first. Before the child is reaped
/// the WHOLE process group is killed (so nothing a run started — including grandchildren
/// that ignore TERM or outlive a naturally-exiting leader — keeps writing to the workspace
/// after the runner returns), and only then is the leader reaped and the guard disarmed, so
/// a reused pid is never signaled.
pub(crate) async fn run_controlled(
    mut cmd: tokio::process::Command,
    timeout: Duration,
    cancel: watch::Receiver<bool>,
) -> Result<ChildRunOutput, String> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    crate::platform::exec_group(&mut cmd);
    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|e| format!("failed to spawn: {e}"))?;
    // Never run uncontained.
    let group = match crate::platform::ExecGroup::new(&child) {
        Ok(group) => group,
        Err(e) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(format!("failed to contain child: {e}"));
        }
    };
    let mut tree = Tree { child: Some(child), group, disarmed: false };
    // Take the pipes before `main` borrows the tree (exec.rs ordering).
    let stdout_pipe = tree.child().stdout.take().expect("piped stdout");
    let stderr_pipe = tree.child().stderr.take().expect("piped stderr");
    let (ended_tx, ended_rx) = watch::channel(false);
    let main = async {
        // Not reaped yet: its group stays its own until everything is ended.
        let stop_reason = tokio::select! {
            () = crate::platform::exited(tree.child()) => None,
            _ = tokio::time::sleep(timeout) => Some(StopReason::Timeout),
            _ = cancelled_now(cancel) => Some(StopReason::Cancelled),
        };
        if stop_reason.is_some() {
            tree.term().await;
        }
        // Always sweep the group BEFORE reaping: a leader that exited (after TERM, or
        // naturally, leaving background grandchildren behind) does not empty its group.
        tree.kill_group();
        let _ = ended_tx.send(true);
        let status = tree.child().wait().await.ok();
        tree.disarm();
        (status, stop_reason)
    };
    let (mut out_buf, mut err_buf) = (Vec::new(), Vec::new());
    let ((status, stop_reason), (), ()) = tokio::join!(
        main,
        capture(stdout_pipe, &mut out_buf, ended_rx.clone()),
        capture(stderr_pipe, &mut err_buf, ended_rx),
    );
    let timed_out = stop_reason == Some(StopReason::Timeout);
    let was_cancelled = stop_reason == Some(StopReason::Cancelled);
    Ok(ChildRunOutput {
        // A group we ended never reports its own success; only a natural exit does.
        success: !timed_out && !was_cancelled && status.as_ref().is_some_and(|s| s.success()),
        exit_code: if timed_out || was_cancelled { None } else { status.as_ref().and_then(|s| s.code()) },
        timed_out,
        cancelled: was_cancelled,
        stdout: String::from_utf8_lossy(&out_buf).into_owned(),
        stderr: String::from_utf8_lossy(&err_buf).into_owned(),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum StopReason {
    Timeout,
    Cancelled,
}

/// Everything one run started: its child (reaped by `main`) and its process group.
/// RAII: dropped early (future cancelled) still ends the whole group; once `main` reaped
/// the child the guard is disarmed so a later drop never signals a reused pid.
struct Tree {
    child: Option<tokio::process::Child>,
    group: crate::platform::ExecGroup,
    disarmed: bool,
}

impl Tree {
    fn child(&mut self) -> &mut tokio::process::Child {
        self.child.as_mut().expect("child held until main reaps it")
    }

    /// TERM to the group, then a bounded grace wait for the leader (gives well-behaved
    /// children a clean exit before the inevitable KILL).
    async fn term(&mut self) {
        self.group.end();
        let grace = tokio::time::sleep(DRAIN);
        tokio::select! {
            () = crate::platform::exited(self.child()) => {}
            _ = grace => {}
        }
    }

    /// KILL the whole group. Must happen BEFORE the leader is reaped (the group id lives
    /// until then) and unconditionally — surviving grandchildren, including TERM-ignoring
    /// ones and orphans of a naturally-exited leader, must not outlive the runner.
    fn kill_group(&mut self) {
        self.group.kill();
    }

    /// The leader was reaped: its pid (and so group id) may be reused — never signal again.
    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for Tree {
    /// The caller's future went away before the child was reaped: end it all (TERM then
    /// KILL) and let `kill_on_drop`/the OS collect the leader. No-op once disarmed.
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Some(mut child) = self.child.take() {
            self.group.end();
            self.group.kill();
            let _ = child.start_kill();
        }
    }
}

/// Reads a pipe to its end (EOF, or `DRAIN` after everything was ended), keeping at most
/// `MAX_CAPTURE` bytes. Draining CONTINUES past the cap — a child blocked on a full pipe
/// would otherwise never exit on its own.
async fn capture(mut pipe: impl AsyncRead + Unpin, keep: &mut Vec<u8>, mut ended: watch::Receiver<bool>) {
    let give_up = async {
        let _ = ended.wait_for(|e| *e).await;
        tokio::time::sleep(DRAIN).await;
    };
    tokio::pin!(give_up);
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = tokio::select! {
            n = pipe.read(&mut buf) => n.unwrap_or(0),
            _ = &mut give_up => return,
        };
        if n == 0 {
            return;
        }
        let room = MAX_CAPTURE.saturating_sub(keep.len());
        keep.extend_from_slice(&buf[..n.min(room)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grandchildren schedule their marker write at 3s; absence is only meaningful AFTER
    /// that time has fully elapsed.
    const DELAYED_WRITE: Duration = Duration::from_secs(3);

    fn shell(cmd: &str) -> tokio::process::Command {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", cmd]);
        c
    }

    fn marker_path(name: &str) -> std::path::PathBuf {
        let tmp = crate::test_tmp().join(format!("drove-child-{name}-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&tmp).unwrap();
        tmp
    }

    #[tokio::test]
    async fn timeout_kills_delayed_group_writers() {
        let tmp = marker_path("timeout");
        let marker = tmp.join("delayed.marker");
        // A grandchild keeps running (and would write the marker late) after the direct child
        // is TERMed: only a group-wide kill stops it.
        let script = format!("sh -c 'sleep 3; touch {}' & sleep 30", marker.display());
        let started = Instant::now();
        let out = run_controlled(shell(&script), Duration::from_millis(300), never_cancelled()).await.unwrap();
        assert!(out.timed_out, "expected timeout: {out:?}");
        assert!(!out.success);
        assert_eq!(out.exit_code, None, "must not claim a natural exit after ending the group");
        assert!(started.elapsed() < DELAYED_WRITE, "TERM->KILL must be bounded: {:?}", started.elapsed());
        std::thread::sleep(DELAYED_WRITE + Duration::from_millis(500));
        assert!(
            !marker.exists(),
            "delayed group writer must never run even after its scheduled write time ({:?}) elapsed",
            DELAYED_WRITE
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn cancellation_kills_group_and_does_not_claim_exit() {
        let tmp = marker_path("cancel");
        let marker = tmp.join("delayed.marker");
        let script = format!("sh -c 'sleep 3; touch {}' & while :; do sleep 1; done", marker.display());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let started = Instant::now();
        let handle = tokio::spawn(run_controlled(shell(&script), Duration::from_secs(600), cancel_rx));
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel_tx.send(true).unwrap();
        let out = handle.await.unwrap().unwrap();
        assert!(out.cancelled, "expected cancellation: {out:?}");
        assert!(!out.success);
        assert_eq!(out.exit_code, None, "cancellation must not claim the child exited by itself");
        assert!(started.elapsed() < DELAYED_WRITE, "cancellation must end the group promptly");
        std::thread::sleep(DELAYED_WRITE + Duration::from_millis(500));
        assert!(!marker.exists(), "delayed group writer must never run after cancellation");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn term_ignoring_grandchild_is_killed() {
        let tmp = marker_path("termignore");
        let marker = tmp.join("delayed.marker");
        // The grandchild traps and ignores SIGTERM: only the post-grace SIGKILL stops it.
        let script = format!("sh -c 'trap \"\" TERM; sleep 3; touch {}' & sleep 30", marker.display());
        let started = Instant::now();
        let out = run_controlled(shell(&script), Duration::from_millis(300), never_cancelled()).await.unwrap();
        assert!(out.timed_out, "expected timeout: {out:?}");
        // TERM at ~0.3s, grace 2s, KILL by ~2.4s — well before the grandchild's 3s write.
        assert!(started.elapsed() < DELAYED_WRITE, "KILL must land before the delayed write: {:?}", started.elapsed());
        std::thread::sleep(DELAYED_WRITE + Duration::from_millis(500));
        assert!(!marker.exists(), "TERM-ignoring grandchild must be SIGKILLed before it writes");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn naturally_exited_leaders_background_writers_are_swept() {
        let tmp = marker_path("orphan");
        let marker = tmp.join("delayed.marker");
        // The leader exits NATURALLY at ~0.5s; its orphaned grandchild would write at 3s.
        let script = format!("sh -c 'sleep 3; touch {}' & sleep 0.5", marker.display());
        let out = run_controlled(shell(&script), Duration::from_secs(30), never_cancelled()).await.unwrap();
        assert!(!out.timed_out && !out.cancelled, "leader exited naturally: {out:?}");
        std::thread::sleep(DELAYED_WRITE + Duration::from_millis(500));
        assert!(!marker.exists(), "the group is killed before reaping even on natural leader exit");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn natural_exit_preserves_output_and_status() {
        let out = run_controlled(
            shell("echo hello-out; echo hello-err 1>&2; exit 7"),
            Duration::from_secs(10),
            never_cancelled(),
        )
        .await
        .unwrap();
        assert!(!out.success);
        assert_eq!(out.exit_code, Some(7));
        assert!(!out.timed_out && !out.cancelled);
        assert!(out.stdout.contains("hello-out"), "{out:?}");
        assert!(out.stderr.contains("hello-err"), "{out:?}");
    }
}
