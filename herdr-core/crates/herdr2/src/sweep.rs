//! Cleanup for exec requests and agents abandoned by a crash, never
//! normal agent ends. Inherited tokens find even detached descendants.
//! A process that leaves the session and drops its environment escapes.
//!
//! OS-specific process enumeration and signaling live behind `crate::platform`.

pub const VAR: &str = "H2_SCOPE";
/// Marks h2's own cores: never swept, nor anything beneath them
/// (an agent may start another session's core, which is not its own).
pub const RUNTIME: &str = "H2_RUNTIME";

/// A fresh cleanup token, stamped with when it was made: no process
/// started before it can carry it, so a sweep need not read those.
pub fn token() -> String {
    format!("{}-{}", crate::platform::sweep_clock_now(), crate::platform::random_hex())
}

/// The oldest a process carrying one of `tokens` can be (`sweep_clock_now()`'s clock);
/// 0 when one has no stamp (made by an older h2).
pub(crate) fn oldest(tokens: &[String]) -> u64 {
    let stamp = |t: &String| t.split_once('-').and_then(|(s, _)| s.parse::<u64>().ok());
    tokens.iter().map(stamp).min().flatten().unwrap_or(0)
}

/// Hang up, then terminate, then kill every process carrying one of `tokens`
/// (on Windows, Job Objects handle process-tree termination automatically).
pub fn sweep(tokens: &[String]) {
    crate::platform::sweep_scopes(tokens);
}

/// Live processes (excluding zombies, us, and h2's own cores) carrying `H2_SCOPE=<one of tokens>`,
/// plus their descendants.
pub fn members(tokens: &[String]) -> Vec<i32> {
    crate::platform::sweep_members(tokens)
}

impl crate::runtime::Core {
    pub(crate) fn sweep_in_background(&self, scopes: Vec<String>) {
        if scopes.is_empty() {
            return;
        }
        self.sweeps.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let sweeps = self.sweeps.clone();
        let sweep_done = self.sweep_done.clone();
        std::thread::spawn(move || {
            sweep(&scopes);
            if sweeps.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                sweep_done.notify_waiters();
            }
        });
    }

    pub(crate) async fn sweeps_drained(&self) {
        loop {
            let notified = self.sweep_done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.sweeps.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oldest_extracts_minimum_timestamp_or_zero_for_unstamped_tokens() {
        let tokens = vec!["900-abcd".to_string(), "420-ef01".to_string(), "1200-2345".to_string()];
        assert_eq!(oldest(&tokens), 420);
        let legacy = vec!["900-abcd".to_string(), "unstamped".to_string()];
        assert_eq!(oldest(&legacy), 0);
        assert_eq!(oldest(&[]), 0);
    }
}
