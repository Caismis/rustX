//! Per-operation verification of the Client's ordered output journal.
//!
//! Each delivered page is checked against the stream it names and the bytes
//! already retained for that stream before anything is buffered or announced.
//! The terminal snapshot is checked against what was actually delivered. A
//! contradiction is a protocol violation for the caller to retire on, never a
//! value to repair.

use rustx_execution_protocol::process::{
    OperationState, ProcessStream, SettledDisposition, SettledSnapshot,
};

pub(crate) const STDOUT: usize = 0;
pub(crate) const STDERR: usize = 1;

/// One verified page, exactly as the Client reported it.
pub(crate) struct Delivery<'a> {
    pub(crate) sequence: u64,
    pub(crate) stream: ProcessStream,
    pub(crate) offset: u64,
    pub(crate) bytes: &'a [u8],
    pub(crate) capped: bool,
    pub(crate) last: bool,
}

/// What one operation's output must look like, accumulated page by page.
pub(crate) struct OutputAccounting {
    pty: bool,
    cap: u64,
    /// The global ordered-output cursor: the total retained bytes so far.
    cursor: u64,
    /// Retained bytes per lane (`[stdout, stderr]`; PTY output is stdout).
    retained: [u64; 2],
    /// Lanes on which the Client has reported truncation at least once.
    capped: [bool; 2],
    /// Lanes whose truncation announcement has been queued.
    announced: [bool; 2],
    /// The final sequence the Client proved through `last` or `OutputEnd`.
    terminal: Option<u64>,
    settled: Option<SettledSnapshot>,
}

impl OutputAccounting {
    pub(crate) fn new(pty: bool, cap: u32) -> Self {
        Self {
            pty,
            cap: u64::from(cap),
            cursor: 0,
            retained: [0; 2],
            capped: [false; 2],
            announced: [false; 2],
            terminal: None,
            settled: None,
        }
    }

    /// The cursor to request the next page from.
    pub(crate) fn cursor(&self) -> u64 {
        self.cursor
    }

    fn lane(&self, stream: ProcessStream) -> Result<usize, &'static str> {
        match (stream, self.pty) {
            (ProcessStream::Pty, true) | (ProcessStream::Stdout, false) => Ok(STDOUT),
            (ProcessStream::Stderr, false) => Ok(STDERR),
            _ => Err("output stream does not belong to this operation's mode"),
        }
    }

    /// Admits one page, returning the lane it grew. Nothing changes on refusal.
    pub(crate) fn admit(&mut self, delivery: &Delivery<'_>) -> Result<usize, &'static str> {
        if self.terminal.is_some() {
            return Err("output page follows the final entry");
        }
        let lane = self.lane(delivery.stream)?;
        let length = u64::try_from(delivery.bytes.len()).map_err(|_| "output page too long")?;
        if delivery.offset != self.retained[lane] {
            return Err("output offset does not continue the retained stream");
        }
        let retained = self.retained[lane]
            .checked_add(length)
            .ok_or("retained output overflows")?;
        if retained > self.cap {
            return Err("output exceeds the stream cap");
        }
        if self.cursor.checked_add(length) != Some(delivery.sequence) {
            return Err("output sequence does not advance by the page");
        }
        if self.capped[lane] && !delivery.capped {
            return Err("stream truncation was withdrawn");
        }
        self.retained[lane] = retained;
        self.cursor = delivery.sequence;
        self.capped[lane] |= delivery.capped;
        if delivery.last {
            self.terminal = Some(self.cursor);
        }
        Ok(lane)
    }

    /// Whether `lane`'s retained prefix is provably complete: it reached the
    /// cap and the Client has reported truncation, so no later byte of the lane
    /// can be retained. The truncation announcement belongs right after it.
    pub(crate) fn prefix_complete(&self, lane: usize) -> bool {
        self.retained[lane] == self.cap && self.capped[lane]
    }

    /// Claims `lane`'s truncation announcement; `true` exactly once.
    pub(crate) fn announce(&mut self, lane: usize) -> bool {
        !std::mem::replace(&mut self.announced[lane], true)
    }

    /// `OutputEnd` at the requested cursor proves the journal is complete.
    pub(crate) fn end(&mut self, final_sequence: u64) -> Result<(), &'static str> {
        if self.terminal.is_some() || final_sequence != self.cursor {
            return Err("output end does not match the delivered cursor");
        }
        self.terminal = Some(self.cursor);
        Ok(())
    }

    /// A reply reporting the operation's state. Settlement is monotone: once the
    /// Client has settled, no later reply may describe it as unsettled.
    pub(crate) fn observe(&mut self, state: &OperationState) -> Result<(), &'static str> {
        match state {
            OperationState::Settled(snapshot) => {
                if self.settled.is_some_and(|known| known != *snapshot) {
                    return Err("settled snapshot changed between replies");
                }
                if self
                    .terminal
                    .is_some_and(|end| end != snapshot.final_sequence.get())
                {
                    return Err("settled final sequence disagrees with the delivered terminal");
                }
                self.settled = Some(*snapshot);
                Ok(())
            }
            _ if self.settled.is_some() || self.terminal.is_some() => {
                Err("operation regressed from settled")
            }
            _ => Ok(()),
        }
    }

    /// A `OutputPending` answer is only honest while the journal can still grow.
    pub(crate) fn pending_allowed(&self) -> Result<(), &'static str> {
        if self.settled.is_some() || self.terminal.is_some() {
            Err("output pending despite a settled journal")
        } else {
            Ok(())
        }
    }

    /// Checks the settled snapshot against every page actually delivered.
    pub(crate) fn finish(&self, snapshot: &SettledSnapshot) -> Result<(), &'static str> {
        if self.settled != Some(*snapshot) {
            return Err("terminal snapshot was not observed");
        }
        let final_sequence = snapshot.final_sequence.get();
        if final_sequence != self.cursor {
            return Err("final sequence disagrees with the delivered cursor");
        }
        if self.retained[STDOUT].checked_add(self.retained[STDERR]) != Some(final_sequence) {
            return Err("final sequence disagrees with the retained bytes");
        }
        if snapshot.disposition == SettledDisposition::Unknown && snapshot.exit_code.is_some() {
            return Err("an unknown outcome carries an exit code");
        }
        if self.pty && (snapshot.stderr_total.get() != 0 || snapshot.stderr_truncated) {
            return Err("PTY operation reports pipe stderr");
        }
        for (lane, total, truncated) in [
            (
                STDOUT,
                snapshot.stdout_total.get(),
                snapshot.stdout_truncated,
            ),
            (
                STDERR,
                snapshot.stderr_total.get(),
                snapshot.stderr_truncated,
            ),
        ] {
            let retained = self.retained[lane];
            if total < retained {
                return Err("stream total is below its retained bytes");
            }
            if truncated != (total > retained) {
                return Err("stream truncation disagrees with its totals");
            }
            if self.capped[lane] && !truncated {
                return Err("reported truncation is missing from the settled snapshot");
            }
            if retained > self.cap {
                return Err("retained bytes exceed the stream cap");
            }
        }
        Ok(())
    }
}
