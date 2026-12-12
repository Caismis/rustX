use super::{Arbitration, ClientReply, invalid};
use rustx_execution_protocol::TreeProgress;
use std::cell::{Cell, RefCell};
use std::io;
use std::time::{Duration, Instant};

// Bound work per grant renewal even on a fast disk. Slow IO also triggers
// a checkpoint. The callback never waits for the Server under a commit grant.
const SLICE_STEPS: u64 = 128;

pub(super) struct Authority<'a> {
    pub(super) arbitration: &'a Arbitration,
    pub(super) progress: Cell<TreeProgress>,
    last_report: Cell<Instant>,
    report: &'a dyn Fn(TreeProgress) -> io::Result<()>,
}

impl<'a> Authority<'a> {
    pub(super) fn new(
        arbitration: &'a Arbitration,
        report: &'a dyn Fn(TreeProgress) -> io::Result<()>,
    ) -> Self {
        Self {
            arbitration,
            progress: Cell::new(TreeProgress::ZERO),
            last_report: Cell::new(Instant::now()),
            report,
        }
    }

    pub(super) fn check(&self) -> io::Result<()> {
        self.arbitration.check_grant()?;
        let mut progress = self.progress.get();
        progress.steps = progress
            .steps
            .get()
            .checked_add(1)
            .ok_or_else(|| invalid("tree work counter overflow"))?
            .into();
        self.progress.set(progress);
        if progress.steps.get().is_multiple_of(SLICE_STEPS)
            || self.last_report.get().elapsed() >= Duration::from_secs(1)
        {
            (self.report)(progress)?;
            self.last_report.set(Instant::now());
            self.arbitration.check_grant()?;
        }
        Ok(())
    }

    pub(super) fn changed(&self) {
        let mut progress = self.progress.get();
        progress.changes = progress.changes.get().saturating_add(1).into();
        self.progress.set(progress);
    }

    pub(super) fn commit(&self, crossing: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        self.arbitration.with_grant(|| {
            crossing()?;
            self.changed();
            Ok(())
        })
    }
}

pub(super) fn with_mutation(
    arbitration: &Arbitration,
    report: &mut dyn FnMut(TreeProgress) -> io::Result<()>,
    execute: impl FnOnce(&Authority<'_>) -> io::Result<()>,
) -> ClientReply {
    let report = RefCell::new(report);
    let send = |progress| report.borrow_mut()(progress);
    let authority = Authority::new(arbitration, &send);
    let result = authority.check().and_then(|()| execute(&authority));
    let progress = authority.progress.get();
    match result {
        Ok(()) => ClientReply::TreeMutated(progress),
        Err(error) if progress.changes.get() != 0 => ClientReply::TreeOutcomeUnknown {
            progress,
            kind: crate::read_error(&error),
        },
        Err(error) => ClientReply::Error {
            kind: crate::read_error(&error),
        },
    }
}
