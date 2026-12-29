use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub(crate) static CAPTURES: AtomicUsize = AtomicUsize::new(0);
pub(crate) static DIRECTORY_WAKEUPS: AtomicUsize = AtomicUsize::new(0);
pub(crate) static WAKEUPS: AtomicUsize = AtomicUsize::new(0);
pub(crate) static BLOCKING_JOBS: AtomicUsize = AtomicUsize::new(0);
pub(crate) static ROUTES: AtomicUsize = AtomicUsize::new(0);
pub(crate) static ENCODES: AtomicUsize = AtomicUsize::new(0);
pub(crate) static OUTBOUND_PEAK: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn write(path: &std::path::Path) {
    let counters = serde_json::json!({
        "sqlite": rustx_durable::sqlite::session_profile::sample(),
        "status_captures": CAPTURES.load(Relaxed),
        "directory_wakeups": DIRECTORY_WAKEUPS.load(Relaxed),
        "status_wakeups": WAKEUPS.load(Relaxed),
        "status_jobs": BLOCKING_JOBS.load(Relaxed),
        "routes_enumerated": ROUTES.load(Relaxed),
        "encode_attempts": ENCODES.load(Relaxed),
        "max_reserved_slots": OUTBOUND_PEAK.load(Relaxed),
    });
    std::fs::write(path.with_extension("counters"), counters.to_string())
        .expect("write requested session counters");
}
