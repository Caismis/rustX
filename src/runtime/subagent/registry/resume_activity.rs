use super::sync::{Mutex, MutexGuard, atomic::AtomicUsize};
use std::sync::{Arc, atomic::Ordering};
use tokio::sync::watch;

#[derive(Clone, Default)]
pub(super) struct ResumeCount(Arc<AtomicUsize>);

pub(super) struct ResumeActivity {
    count: ResumeCount,
    changes: watch::Sender<u64>,
}

impl ResumeCount {
    pub(super) fn reserve<S>(
        &self,
        _state: &MutexGuard<'_, S>,
        changes: &watch::Sender<u64>,
    ) -> ResumeActivity {
        self.0.fetch_add(1, Ordering::AcqRel);
        changes.send_modify(|revision| *revision += 1);
        ResumeActivity {
            count: self.clone(),
            changes: changes.clone(),
        }
    }

    pub(super) fn observe<S, T>(
        &self,
        state: &Mutex<S>,
        read: impl FnOnce(&S, bool) -> T,
    ) -> Option<T> {
        let state = state.try_lock().ok()?;
        Some(read(&state, self.0.load(Ordering::Acquire) != 0))
    }
}

impl Drop for ResumeActivity {
    fn drop(&mut self) {
        self.count.0.fetch_sub(1, Ordering::AcqRel);
        self.changes.send_modify(|revision| *revision += 1);
    }
}
