use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Counts the changes to a repository that can change its review, as
/// file-system events report them, so the diff watcher
/// (`diff_watch_interval_ms`) reads the repository only after one. Started by
/// `VcsBackend::watch_changes`; dropping it stops the events.
pub struct ChangeWatcher {
    changes: Arc<AtomicU64>,
    _events: Box<dyn Send>,
}

impl ChangeWatcher {
    /// `events` is whatever keeps the events coming, held until this is
    /// dropped. Its handler adds to `changes`.
    pub(crate) fn new(changes: Arc<AtomicU64>, events: impl Send + 'static) -> Self {
        Self {
            changes,
            _events: Box::new(events),
        }
    }

    /// How many changes have been seen. A reader that records this before it
    /// reads the repository has seen everything up to it, and a different
    /// count later means it has something new to read.
    pub fn changes(&self) -> u64 {
        self.changes.load(Ordering::Acquire)
    }
}
