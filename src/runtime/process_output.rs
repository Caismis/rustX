use rustx_execution_protocol::process::{
    OperationState, ProcessStream, SettledDisposition, SettledSnapshot,
};

pub(crate) const STDOUT: usize = 0;
pub(crate) const STDERR: usize = 1;

pub(crate) struct Delivery<'a> {
    pub(crate) sequence: u64,
    pub(crate) stream: ProcessStream,
    pub(crate) offset: u64,
    pub(crate) bytes: &'a [u8],
    pub(crate) capped: bool,
    pub(crate) last: bool,
}

pub(crate) struct OutputAccounting {
    pty: bool,
    cap: u64,
    cursor: u64,
    retained: [u64; 2],
    capped: [bool; 2],
    announced: [bool; 2],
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

    pub(crate) fn prefix_complete(&self, lane: usize) -> bool {
        self.retained[lane] == self.cap && self.capped[lane]
    }

    pub(crate) fn announce(&mut self, lane: usize) -> bool {
        !std::mem::replace(&mut self.announced[lane], true)
    }

    pub(crate) fn end(&mut self, final_sequence: u64) -> Result<(), &'static str> {
        if self.terminal.is_some() || final_sequence != self.cursor {
            return Err("output end does not match the delivered cursor");
        }
        self.terminal = Some(self.cursor);
        Ok(())
    }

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

    pub(crate) fn pending_allowed(&self) -> Result<(), &'static str> {
        if self.settled.is_some() || self.terminal.is_some() {
            Err("output pending despite a settled journal")
        } else {
            Ok(())
        }
    }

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
