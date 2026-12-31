//! Bounded schedules over the production gates, isolated from the runtime build.
#![cfg(all(test, rustx_loom))]

use loom::sync;

#[path = "../../../src/runtime/workflow/output_state.rs"]
mod output_state;
#[path = "../../../src/runtime/subagent/registry/resume_activity.rs"]
mod resume_activity;
#[path = "../../process-supervisor/src/signal.rs"]
pub mod signal;

mod runtime {
    mod workflow {
        mod tests {
            use crate::output_state::{OutputState, State, WorkflowOutputSubmission as Submission};
            use std::sync::Arc;
            use std::sync::atomic::{AtomicBool, Ordering};

            #[test]
            fn loom_workflow_output_preserves_the_first_terminal_result() {
                let submitted = Arc::new(AtomicBool::new(false));
                let cancelled = Arc::new(AtomicBool::new(false));
                let output_won = submitted.clone();
                let cancel_won = cancelled.clone();
                loom::model(move || {
                    let latch = loom::sync::Arc::new(OutputState::pending());
                    assert_eq!(
                        latch.submit(false, |_| Err("invalid".into())),
                        Submission::Invalid("invalid".into())
                    );
                    let other = latch.clone();
                    let cancel = loom::thread::spawn(move || other.cancel("user"));
                    let submission = latch.submit(true, |_| {
                        loom::thread::yield_now();
                        Ok(())
                    });
                    let did_cancel = cancel.join().unwrap();
                    assert_eq!(
                        latch.submit(false, |_| panic!("validated late output")),
                        Submission::Stale
                    );
                    assert!(!latch.cancel("parent"));
                    if did_cancel {
                        assert_eq!(submission, Submission::Stale);
                        assert_eq!(latch.snapshot(), State::Cancelled("user"));
                        cancel_won.store(true, Ordering::Relaxed);
                    } else {
                        assert_eq!(submission, Submission::Committed);
                        assert_eq!(latch.snapshot(), State::Committed(true));
                        output_won.store(true, Ordering::Relaxed);
                    }
                });
                assert!(submitted.load(Ordering::Relaxed));
                assert!(cancelled.load(Ordering::Relaxed));
            }
        }
    }

    mod subagent {
        mod registry {
            mod agents {
                use crate::resume_activity::ResumeCount;
                use loom::sync::atomic::{AtomicBool, Ordering};
                use loom::sync::{Arc, Mutex};
                use loom::{cell::Cell, thread};

                #[test]
                fn loom_resume_activity_stays_visible_until_the_last_guard_drops() {
                    loom::model(|| {
                        let count = ResumeCount::default();
                        let state = Arc::new(Mutex::new(()));
                        let changes = tokio::sync::watch::Sender::new(0);
                        let active = || count.observe(&state, |(), active| active);
                        assert_eq!(active(), Some(false));
                        let first = count.reserve(&state.lock().unwrap(), &changes);
                        assert_eq!(active(), Some(true));
                        let second_acquired = Arc::new(Cell::new(false));
                        let witness = second_acquired.clone();
                        let owner = state.clone();
                        let owner_count = count.clone();
                        let notifications = changes.clone();
                        let reserve = thread::spawn(move || {
                            let state = owner.lock().unwrap();
                            let guard = owner_count.reserve(&state, &notifications);
                            witness.set(true);
                            guard
                        });
                        let releasing = Arc::new(AtomicBool::new(false));
                        let started = releasing.clone();
                        let release = thread::spawn(move || {
                            started.store(true, Ordering::Relaxed);
                            drop(first);
                        });
                        count.observe(&state, |(), active| {
                            if !active {
                                assert!(releasing.load(Ordering::Relaxed));
                                assert!(!second_acquired.get());
                            }
                        });
                        let second = reserve.join().unwrap();
                        release.join().unwrap();
                        assert_eq!(active(), Some(true));
                        drop(second);
                        assert_eq!(active(), Some(false));
                        assert_eq!(*changes.borrow(), 4);
                    });
                }
            }
        }
    }
}
