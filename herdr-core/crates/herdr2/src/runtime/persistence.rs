//! Ordered registry and checkpoint persistence, without disk IO on the core state lock.
use crate::paths::write_atomic;
use serde::de::DeserializeOwned;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use tokio::sync::watch;

pub(super) fn sanitize_ckpt_key(raw: &str) -> String {
    let s: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(128)
        .collect();
    if s.is_empty() { "unknown".into() } else { s }
}

pub(super) enum CheckpointFileOp {
    Write(PathBuf, Vec<u8>),
    Remove(PathBuf),
}

#[derive(Default)]
struct CheckpointPending {
    ops: VecDeque<(u64, CheckpointFileOp)>,
    latest_by_path: HashMap<PathBuf, (u64, Option<Vec<u8>>)>,
    submitted: u64,
    written: u64,
    closed: bool,
}

pub(crate) struct CheckpointWriter {
    queue: Arc<(Mutex<CheckpointPending>, Condvar)>,
    completed: watch::Receiver<u64>,
    worker: Option<JoinHandle<()>>,
}

impl CheckpointWriter {
    pub fn new() -> io::Result<Self> {
        let queue = Arc::new((Mutex::new(CheckpointPending::default()), Condvar::new()));
        let (done, completed) = watch::channel(0);
        let work = queue.clone();
        let worker = std::thread::Builder::new().name("checkpoint-writer".into()).spawn(move || {
            let (mutex, changed) = &*work;
            let mut q = mutex.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if let Some((seq, op)) = q.ops.pop_front() {
                    drop(q);
                    let path = match op {
                        CheckpointFileOp::Write(path, bytes) => {
                            if let Some(parent) = path.parent() {
                                let _ = crate::platform::private_dir(parent);
                            }
                            if let Err(e) = write_atomic(&path, &bytes) {
                                let _ = writeln!(io::stderr(), "core: cannot save checkpoint {}: {e}", path.display());
                            }
                            path
                        }
                        CheckpointFileOp::Remove(path) => {
                            let _ = std::fs::remove_file(&path);
                            path
                        }
                    };
                    q = mutex.lock().unwrap_or_else(|p| p.into_inner());
                    if q.latest_by_path.get(&path).is_some_and(|(s, _)| *s == seq) {
                        q.latest_by_path.remove(&path);
                    }
                    q.written = seq;
                    done.send_replace(seq);
                    changed.notify_all();
                } else if q.closed {
                    break;
                } else {
                    q = changed.wait(q).unwrap_or_else(|p| p.into_inner());
                }
            }
        })?;
        Ok(Self { queue, completed, worker: Some(worker) })
    }

    pub(super) fn enqueue(&self, batch: Vec<CheckpointFileOp>) {
        if batch.is_empty() {
            return;
        }
        let (mutex, changed) = &*self.queue;
        let mut q = mutex.lock().unwrap_or_else(|p| p.into_inner());
        for op in batch {
            q.submitted += 1;
            let seq = q.submitted;
            match &op {
                CheckpointFileOp::Write(path, bytes) => {
                    q.latest_by_path.insert(path.clone(), (seq, Some(bytes.clone())));
                }
                CheckpointFileOp::Remove(path) => {
                    q.latest_by_path.insert(path.clone(), (seq, None));
                }
            }
            q.ops.push_back((seq, op));
        }
        changed.notify_all();
    }

    /// Reads state for `path`, serving any un-flushed write/delete directly from memory so callers
    /// see linearizable state without holding `Mutex<State>` across disk I/O.
    pub fn read_state<T: DeserializeOwned + Default>(&self, path: &Path) -> io::Result<T> {
        let pending = {
            let q = self.queue.0.lock().unwrap_or_else(|p| p.into_inner());
            q.latest_by_path.get(path).map(|(_, v)| v.clone())
        };
        match pending {
            Some(Some(bytes)) => {
                serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
            }
            Some(None) => Ok(T::default()),
            None => crate::paths::read_state(path),
        }
    }

    /// Reads an existing checkpoint file (returning `None` if missing or queued for deletion).
    pub fn read_existing<T: DeserializeOwned>(&self, path: &Path) -> Option<T> {
        let pending = {
            let q = self.queue.0.lock().unwrap_or_else(|p| p.into_inner());
            q.latest_by_path.get(path).map(|(_, v)| v.clone())
        };
        match pending {
            Some(Some(bytes)) => serde_json::from_slice(&bytes).ok(),
            Some(None) => None,
            None => std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()),
        }
    }

    pub fn flush_sync(&self) {
        let (mutex, changed) = &*self.queue;
        let mut q = mutex.lock().unwrap_or_else(|p| p.into_inner());
        let target = q.submitted;
        while q.written < target && !q.closed {
            q = changed.wait(q).unwrap_or_else(|p| p.into_inner());
        }
    }

    pub async fn flush(&self) -> io::Result<()> {
        let version = self.queue.0.lock().unwrap_or_else(|p| p.into_inner()).submitted;
        let mut completed = self.completed.clone();
        completed
            .wait_for(|written| *written >= version)
            .await
            .map_err(|_| io::Error::other("checkpoint writer stopped"))?;
        Ok(())
    }
}

impl Drop for CheckpointWriter {
    fn drop(&mut self) {
        let (mutex, changed) = &*self.queue;
        mutex.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        changed.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) struct RegistryWriter {
    queue: Arc<(Mutex<Pending>, Condvar)>,
    completed: watch::Receiver<u64>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Pending {
    latest: Option<(u64, Vec<u8>)>,
    submitted: u64,
    closed: bool,
}

impl RegistryWriter {
    pub fn new(path: PathBuf) -> io::Result<Self> {
        Self::start(move |bytes| write_atomic(&path, bytes))
    }

    pub(super) fn start(mut write: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static) -> io::Result<Self> {
        let queue = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
        let (done, completed) = watch::channel(0);
        let work = queue.clone();
        let worker = std::thread::Builder::new().name("registry-writer".into()).spawn(move || {
            let (mutex, changed) = &*work;
            let mut pending = mutex.lock().unwrap();
            loop {
                if let Some((version, bytes)) = pending.latest.take() {
                    drop(pending);
                    if let Err(e) = write(&bytes) {
                        let _ = writeln!(io::stderr(), "core: cannot save agents: {e}");
                    }
                    done.send_replace(version);
                    pending = mutex.lock().unwrap();
                } else if pending.closed {
                    break;
                } else {
                    pending = changed.wait(pending).unwrap();
                }
            }
        })?;
        Ok(Self { queue, completed, worker: Some(worker) })
    }

    /// Called under the core lock: snapshots enter the queue in state order.
    pub fn save(&self, bytes: Vec<u8>) {
        let (mutex, changed) = &*self.queue;
        let mut pending = mutex.lock().unwrap();
        pending.submitted += 1;
        pending.latest = Some((pending.submitted, bytes));
        changed.notify_one();
    }

    /// Wait for the current snapshot, not for unrelated future saves. Never hold the core lock.
    pub async fn flush(&self) -> io::Result<()> {
        let version = self.queue.0.lock().unwrap().submitted;
        let mut completed = self.completed.clone();
        completed
            .wait_for(|written| *written >= version)
            .await
            .map_err(|_| io::Error::other("registry writer stopped"))?;
        Ok(())
    }
}

impl Drop for RegistryWriter {
    fn drop(&mut self) {
        let (mutex, changed) = &*self.queue;
        mutex.lock().unwrap().closed = true;
        changed.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_slow_write_keeps_only_the_newest_pending_snapshot_and_drop_flushes_it() {
        let (started, writes) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let writer = RegistryWriter::start(move |bytes| {
            started.send(bytes.to_vec()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        })
        .unwrap();
        writer.save(vec![1]);
        assert_eq!(writes.recv_timeout(Duration::from_secs(5)).unwrap(), [1]);
        writer.save(vec![2]);
        writer.save(vec![3]);
        let (finished, done) = mpsc::channel();
        let closing = std::thread::spawn(move || {
            drop(writer);
            finished.send(()).unwrap();
        });
        assert!(done.try_recv().is_err());
        release.send(()).unwrap();
        assert_eq!(writes.recv_timeout(Duration::from_secs(5)).unwrap(), [3]);
        assert!(done.try_recv().is_err());
        release.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        closing.join().unwrap();
        assert!(writes.try_recv().is_err());
    }

    #[tokio::test]
    async fn flush_waits_for_the_atomic_replacement() {
        let root = std::env::temp_dir().join(format!("h2-writer-{}", crate::platform::random_hex()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("agents.json");
        let writer = RegistryWriter::new(path.clone()).unwrap();
        writer.save(b"first".to_vec());
        writer.save(b"last".to_vec());
        writer.flush().await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"last");
        assert!(!path.with_extension("tmp").exists());
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_flush_does_not_wait_for_later_snapshots() {
        let (started, writes) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let writer = RegistryWriter::start(move |bytes| {
            started.send(bytes.to_vec()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        })
        .unwrap();
        writer.save(vec![1]);
        assert_eq!(writes.recv_timeout(Duration::from_secs(5)).unwrap(), [1]);
        {
            let waiting = writer.flush();
            tokio::pin!(waiting);
            assert!(tokio::time::timeout(Duration::from_millis(10), &mut waiting).await.is_err());
            writer.save(vec![2]);
            release.send(()).unwrap();
            assert_eq!(writes.recv_timeout(Duration::from_secs(5)).unwrap(), [2]);
            tokio::time::timeout(Duration::from_secs(1), &mut waiting).await.unwrap().unwrap();
        }
        release.send(()).unwrap();
        drop(writer);
    }

    #[tokio::test]
    async fn a_flush_can_be_cancelled_and_a_failed_write_does_not_fail_the_barrier() {
        let (started, writes) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let writer = RegistryWriter::start(move |_| {
            started.send(()).unwrap();
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            Err(io::Error::other("disk failed"))
        })
        .unwrap();
        writer.save(vec![1]);
        writes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(10), writer.flush()).await.is_err());
        release.send(()).unwrap();
        writer.flush().await.unwrap();
        writer.flush().await.unwrap();
    }
}
