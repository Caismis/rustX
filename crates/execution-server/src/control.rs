//! Bounded control queues, validated receipts, and independent lane workers.

use super::*;

/// The shared state behind the cloneable [`ControlHandle`]: the bounded
/// command queue, the one in-flight command awaiting its receipt, and
/// the terminal error every orphan waiter is resolved with.
pub(super) struct ControlShared {
    state: Mutex<ControlState>,
    ready: Condvar,
    capacity: Condvar,
    #[cfg(test)]
    pub(super) before_capacity_wait: Mutex<Option<mpsc::Sender<()>>>,
    #[cfg(test)]
    pub(super) before_revoke_send: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    #[cfg(test)]
    pub(super) before_revoke_confirmation: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

pub(super) struct ControlState {
    /// Queued commands not yet delivered to the peer — FIFO, one per
    /// answered poll.
    pub(super) queue: VecDeque<ControlCommand>,
    /// The command the last turn delivered, awaiting its receipt.
    inflight: Option<ControlCommand>,
    /// The worker's stop handle — set once at spawn.
    stop: Option<ChannelShutdown>,
    /// Whether [`ControlHandle::stop`] requested an orderly end — the
    /// worker exits without detaching the pair.
    stop_requested: bool,
    /// The terminal error new and orphan waiters resolve to once the
    /// lane is dead.
    closed: Option<io::Error>,
}

/// One queued or in-flight server command and its private waiter.
pub(super) struct ControlCommand {
    request: ControlRequest,
    deadline: Option<Instant>,
    responder: mpsc::Sender<io::Result<ControlReply>>,
}

impl ControlShared {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(ControlState {
                queue: VecDeque::new(),
                inflight: None,
                stop: None,
                stop_requested: false,
                closed: None,
            }),
            ready: Condvar::new(),
            capacity: Condvar::new(),
            #[cfg(test)]
            before_capacity_wait: Mutex::new(None),
            #[cfg(test)]
            before_revoke_send: Mutex::new(None),
            #[cfg(test)]
            before_revoke_confirmation: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn pause_before_revocation_confirmation(&self, receipt: Option<&ControlReply>) {
        if matches!(receipt, Some(ControlReply::Revoked))
            && let Some((entered, resume)) = self.before_revoke_confirmation.lock().unwrap().take()
        {
            let _ = entered.send(());
            let _ = resume.recv();
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, ControlState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `request` and returns the receipt future — refused
    /// immediately when the bounded queue is full or the lane is dead.
    pub(super) fn enqueue(
        &self,
        request: ControlRequest,
    ) -> io::Result<mpsc::Receiver<io::Result<ControlReply>>> {
        self.enqueue_waiting(request, None)
    }

    fn enqueue_waiting(
        &self,
        request: ControlRequest,
        deadline: Option<Instant>,
    ) -> io::Result<mpsc::Receiver<io::Result<ControlReply>>> {
        let refused =
            || io::Error::new(io::ErrorKind::WouldBlock, "control command budget is full");
        let mut state = self.lock();
        loop {
            if let Some(closed) = &state.closed {
                return Err(io::Error::new(closed.kind(), "control lane is closed"));
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(refused());
            }
            let in_flight = state.queue.len() + usize::from(state.inflight.is_some());
            if in_flight < MAX_CONTROL_COMMANDS {
                let (responder, receipt) = mpsc::channel();
                state.queue.push_back(ControlCommand {
                    request,
                    deadline,
                    responder,
                });
                self.ready.notify_one();
                return Ok(receipt);
            }
            let remaining = deadline
                .ok_or_else(refused)?
                .saturating_duration_since(Instant::now());
            #[cfg(test)]
            if let Some(entered) = self.before_capacity_wait.lock().unwrap().take() {
                let _ = entered.send(());
            }
            state = self
                .capacity
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Delivers the poll's receipt to the in-flight waiter. Every legal
    /// shape is checked against the command it answers: a receipt with
    /// no in-flight command, a missing receipt for a delivered one, or a
    /// receipt the wrong shape or echo for its request is a protocol
    /// violation that fails the lane, not just the waiter.
    pub(super) fn resolve(
        &self,
        receipt: Option<ControlReply>,
        confirm_revocation: impl FnOnce(Instant) -> bool,
    ) -> bool {
        let mut state = self.lock();
        let command = state.inflight.take();
        if command.is_some() {
            self.capacity.notify_all();
        }
        match (command, receipt) {
            (None, None) => true,
            (Some(command), Some(reply)) => {
                if receipt_matches(&command.request, &reply) {
                    if matches!(reply, ControlReply::Revoked)
                        && !command.deadline.is_some_and(confirm_revocation)
                    {
                        let _ = command.responder.send(Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "control command outlived its budget",
                        )));
                        return false;
                    }
                    let _ = command.responder.send(Ok(reply));
                    true
                } else {
                    // The dishonest receipt still consumes the command:
                    // the waiter learns the lane failed, never a false
                    // success.
                    let _ = command.responder.send(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "control receipt does not match its request",
                    )));
                    false
                }
            }
            (Some(command), None) => {
                let _ = command.responder.send(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "control poll carries no receipt for a delivered request",
                )));
                false
            }
            (None, Some(_)) => false,
        }
    }

    fn revoke_deadline(&self) -> Option<Instant> {
        self.lock()
            .inflight
            .as_ref()
            .filter(|command| matches!(command.request, ControlRequest::Revoke))
            .and_then(|command| command.deadline)
    }

    /// Moves the next queued command into the in-flight slot — only
    /// while nothing is in flight: at most one server command is ever
    /// outstanding on the lane.
    fn next_command(&self) -> Option<ControlRequest> {
        let mut state = self.lock();
        if state.inflight.is_some() {
            return None;
        }
        state.inflight = state.queue.pop_front();
        state
            .inflight
            .as_ref()
            .map(|command| command.request.clone())
    }

    pub(super) fn wait_next_command(&self) -> Option<ControlRequest> {
        let mut state = self
            .ready
            .wait_while(self.lock(), |state| {
                state.closed.is_none() && state.queue.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        if state.closed.is_some() {
            return None;
        }
        state.inflight = state.queue.pop_front();
        state
            .inflight
            .as_ref()
            .map(|command| command.request.clone())
    }

    pub(super) fn reject(&self, error: io::Error) {
        if let Some(command) = self.lock().inflight.take() {
            let _ = command.responder.send(Err(error));
            self.capacity.notify_all();
        }
    }

    /// Arms the worker's stop handle — once, at spawn.
    pub(super) fn arm_stop(&self, stop: ChannelShutdown) {
        self.lock().stop = Some(stop);
    }

    /// Orderly stop: the worker exits without detaching the pair —
    /// the pair's own teardown is the caller's. Every waiter resolves
    /// closed and the worker's read wakes.
    fn close(&self, error: io::Error) {
        let mut state = self.lock();
        state.stop_requested = true;
        Self::drain(&mut state, error);
        self.capacity.notify_all();
        self.ready.notify_one();
        if let Some(stop) = state.stop.take() {
            stop.shutdown();
        }
    }

    /// The worker's teardown: resolve every orphan waiter — commands
    /// never delivered and the in-flight one never answered — then mark
    /// the lane closed so late callers fail instead of queueing. This
    /// is never an orderly stop: the pair's fate is decided by the
    /// caller that observes the lane ended.
    pub(super) fn terminate(&self, error: io::Error) {
        let mut state = self.lock();
        Self::drain(&mut state, error);
        self.capacity.notify_all();
    }

    /// Resolves every outstanding waiter with `error` and marks the
    /// lane closed — under the caller's existing hold.
    fn drain(state: &mut ControlState, error: io::Error) {
        state.closed.get_or_insert(error);
        for command in state.queue.drain(..).chain(state.inflight.take()) {
            let _ = command.responder.send(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "control lane is closed",
            )));
        }
    }

    /// Whether the shutdown was requested through [`Self::close`].
    fn stop_requested(&self) -> bool {
        self.lock().stop_requested
    }
}

/// The cloneable Server command path on the paired control lane —
/// independent of the data lane's dispatch lock. `health` and
/// `cancel_mutation` queue bounded commands delivered on the peer's own
/// turn-taking polls and return only verified receipts;
/// the lane ends with the connection's own lifecycle teardown. Every
/// clone shares the one lane: at
/// most [`MAX_CONTROL_COMMANDS`] queued plus in-flight commands, probes
/// included.
#[derive(Clone)]
pub struct ControlHandle {
    pub(super) shared: Arc<ControlShared>,
    pub(super) context: Option<ContextId>,
}

impl ControlHandle {
    /// Routes unkeyed tickets and watches to the given Session context.
    #[must_use]
    pub fn for_context(&self, context: ContextId) -> Self {
        Self {
            shared: self.shared.clone(),
            context: Some(context),
        }
    }

    /// A liveness round trip on the control lane: the fresh nonce must
    /// come back echoed — never a replayed proof.
    ///
    /// # Errors
    ///
    /// Returns the queue-full [`io::ErrorKind::WouldBlock`], the closed
    /// lane's terminal error, [`io::ErrorKind::TimedOut`] past the
    /// command budget, or the worker's protocol-violation error.
    pub fn health(&self) -> io::Result<()> {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        let nonce = DecimalU64::new(u64::from_be_bytes(nonce));
        let receipt = self.shared.enqueue(ControlRequest::Health { nonce })?;
        match receipt.recv_timeout(CONTROL_COMMAND_TIMEOUT) {
            Ok(Ok(ControlReply::Healthy { nonce: echoed })) if echoed == nonce => Ok(()),
            Ok(Ok(_)) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "control health receipt echoes a foreign nonce",
            )),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "control command outlived its budget",
            )),
        }
    }

    /// Cancels the live mutation commit for `ticket` on the Client:
    /// the disposition is the Client's own arbitration — a
    /// [`CancelDisposition::CancelledBeforeCommit`] proves the publish
    /// never crossed, [`CancelDisposition::AlreadyCrossed`] that it had,
    /// and [`CancelDisposition::Unknown`] that no live ticket matched.
    /// `Unknown` is returned as-is — never retried.
    ///
    /// # Errors
    ///
    /// The same error kinds as [`Self::health`].
    pub fn cancel_mutation(&self, ticket: DecimalU64) -> io::Result<CancelDisposition> {
        self.cancel_mutation_by(ticket, Instant::now() + CONTROL_COMMAND_TIMEOUT)
    }

    /// Cancels a mutation within one absolute budget for queue admission and receipt.
    ///
    /// # Errors
    ///
    /// Returns the same admission and receipt errors as [`Self::cancel_process_by`].
    pub fn cancel_mutation_by(
        &self,
        ticket: DecimalU64,
        deadline: Instant,
    ) -> io::Result<CancelDisposition> {
        let context = self
            .context
            .clone()
            .ok_or_else(connection::unknown_context)?;
        let receipt = self.enqueue_until(
            &ControlRequest::CancelMutation { context, ticket },
            deadline,
        )?;
        match receipt.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(ControlReply::MutationCancelled {
                ticket: echoed,
                disposition,
            })) if echoed == ticket => Ok(disposition),
            Ok(Ok(ControlReply::UnknownContext { .. })) => Err(connection::unknown_context()),
            Ok(Ok(_)) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "control cancel receipt answers a foreign ticket",
            )),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "control command outlived its budget",
            )),
        }
    }

    /// Cancels one live process operation on the Client by its complete
    /// operation key: the disposition is the Client's own arbitration —
    /// [`ProcessCancelDisposition::CancelledBeforeStart`] proves zero
    /// business spawn, [`ProcessCancelDisposition::CancellationRequested`]
    /// that containment is physically underway (never already complete),
    /// and `Unknown` when the Client cannot prove a disposition. Cold
    /// lookups are retried under the same deadline while the lane stays free.
    ///
    /// # Errors
    ///
    /// The same error kinds as [`Self::health`].
    pub fn cancel_process(
        &self,
        key: &rustx_execution_protocol::process::ProcessOperationKey,
    ) -> io::Result<ProcessCancelDisposition> {
        self.cancel_process_by(key, Instant::now() + CONTROL_COMMAND_TIMEOUT)
    }

    /// [`Self::cancel_process`] under one absolute `deadline` covering both
    /// the queue wait and the correlated receipt. Only a refusal the queue
    /// returns before anything is queued — the bounded budget being full — is
    /// waited on inside the deadline; a dead lane fails at once. A
    /// budget still full at the deadline is an explicit
    /// [`io::ErrorKind::WouldBlock`]: the command was never queued.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::WouldBlock`] when the budget stayed full to the
    /// deadline, the closed lane's terminal error, or
    /// [`io::ErrorKind::TimedOut`] when the receipt missed the deadline.
    pub fn cancel_process_by(
        &self,
        key: &rustx_execution_protocol::process::ProcessOperationKey,
        deadline: Instant,
    ) -> io::Result<ProcessCancelDisposition> {
        if self
            .context
            .as_ref()
            .is_some_and(|context| ContextId::from(key) != *context)
        {
            return Err(connection::unknown_context());
        }
        let mut pending = false;
        loop {
            let receipt = self
                .enqueue_until(
                    &ControlRequest::CancelProcess { key: key.clone() },
                    deadline,
                )
                .map_err(|error| {
                    if pending && error.kind() == io::ErrorKind::WouldBlock {
                        io::ErrorKind::TimedOut.into()
                    } else {
                        error
                    }
                })?;
            match receipt.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(ControlReply::ProcessCancelled {
                    key: echoed,
                    disposition,
                })) if echoed == *key => {
                    if disposition != ProcessCancelDisposition::Pending {
                        return Ok(disposition);
                    }
                    // Yield the lane to live cancellations and health checks while the
                    // Client's blocking worker looks up this identity.
                    pending = true;
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(std::time::Duration::from_millis(1)),
                    );
                }
                Ok(Ok(ControlReply::UnknownContext { .. })) => {
                    return Err(connection::unknown_context());
                }
                Ok(Ok(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "control cancel receipt answers a foreign process key",
                    ));
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
    }

    fn enqueue_until(
        &self,
        request: &ControlRequest,
        deadline: Instant,
    ) -> io::Result<mpsc::Receiver<io::Result<ControlReply>>> {
        self.shared.enqueue_waiting(request.clone(), Some(deadline))
    }

    /// Retire one exact native file observer without acquiring the data lock.
    ///
    /// # Errors
    ///
    /// A lost, late, or negative receipt leaves physical cleanup unconfirmed.
    pub fn stop_watch(&self, id: WatchId) -> io::Result<()> {
        self.stop_watch_by(id, Instant::now() + CONTROL_COMMAND_TIMEOUT)
    }

    /// Stops the watch under the caller's original control deadline.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::stop_watch`].
    pub fn stop_watch_by(&self, id: WatchId, deadline: Instant) -> io::Result<()> {
        let context = self
            .context
            .clone()
            .ok_or_else(connection::unknown_context)?;
        let receipt = self.enqueue_until(&ControlRequest::StopWatch { context, id }, deadline)?;
        match receipt.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(ControlReply::WatchStopped {
                id: echoed,
                settled: true,
            })) if echoed == id => Ok(()),
            Ok(Ok(ControlReply::UnknownContext { .. })) => Err(connection::unknown_context()),
            Ok(Err(error)) => Err(error),
            Ok(Ok(_)) => Err(io::Error::other("native watch cleanup was not confirmed")),
            Err(_) => Err(io::ErrorKind::TimedOut.into()),
        }
    }

    /// Requests terminal revocation from the Client. Its local commits
    /// are fenced before `Revoked` is echoed. The connection owner
    /// applies the local binding fence and closes the data transport.
    ///
    /// # Errors
    ///
    /// The same error kinds as [`Self::health`]. A failed request leaves
    /// Client settlement unconfirmed, so the owner must still fence.
    pub fn request_revoke(&self) -> io::Result<()> {
        self.request_revoke_by(Instant::now() + CONTROL_COMMAND_TIMEOUT)
    }

    /// Requests revocation using one budget for both admission and settlement.
    ///
    /// # Errors
    ///
    /// Returns the same admission and receipt errors as [`Self::cancel_process_by`].
    pub fn request_revoke_by(&self, deadline: Instant) -> io::Result<()> {
        let receipt = self.enqueue_until(&ControlRequest::Revoke, deadline)?;
        match receipt.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(ControlReply::Revoked)) => Ok(()),
            Ok(Ok(_)) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "control revoke acknowledged with a foreign receipt",
            )),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "control command outlived its budget",
            )),
        }
    }

    /// Whether the lane is still delivering commands.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.shared.lock().closed.is_none()
    }

    /// Checks that two handles refer to exactly the same paired control lane.
    #[must_use]
    pub fn same_pair(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// Orderly stop: waiters resolve closed and the worker's read wakes.
    /// The pair's teardown is the connection's.
    pub(super) fn stop(&self) {
        self.shared.close(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "control lane is closed",
        ));
    }
}

/// The control worker's ownership: the handle for callers and the
/// bounded join for teardown.
pub(super) struct ControlWorker {
    pub(super) handle: ControlHandle,
    pub(super) join: JoinHandle<()>,
}

impl ControlWorker {
    /// Spawns the one bounded worker that owns the committed control
    /// channel: it reads [`ControlPoll`]s, resolves the in-flight
    /// command's waiter from each receipt, and answers with
    /// [`ControlTurn`]s carrying the next queued command. Every frame
    /// runs under a per-frame deadline. An in-flight Revoke uses its
    /// original command deadline for the receipt. The lane's own
    /// shutdown handle wakes a blocked read on stop or fence.
    pub(super) fn spawn(
        mut channel: RecordChannel,
        owner: Arc<ConnectionOwner>,
        connection: ConnectionId,
        shared: Arc<ControlShared>,
    ) -> Self {
        if let Ok(stop) = channel.shutdown_handle() {
            shared.arm_stop(stop);
        }
        let worker_shared = shared.clone();
        let worker_owner = owner;
        let join = std::thread::Builder::new()
            .name("execution-control".to_owned())
            .spawn(move || {
                let mut next_sequence = 1u64;
                let recoverable = loop {
                    let deadline = shared
                        .revoke_deadline()
                        .unwrap_or_else(|| Instant::now() + CONTROL_FRAME_TIMEOUT);
                    let deadline = worker_owner.clamp_revocation_cutoff(deadline);
                    let poll = match channel.receive::<ControlPoll>(Some(deadline)) {
                        Ok(poll) => poll,
                        Err(error) => {
                            if shared
                                .revoke_deadline()
                                .is_some_and(|limit| Instant::now() >= limit)
                            {
                                shared.reject(io::Error::new(
                                    io::ErrorKind::TimedOut,
                                    "control command outlived its budget",
                                ));
                            }
                            break rustx_execution_protocol::transport::recoverable_lane_loss(
                                &error,
                            );
                        }
                    };
                    // The client's own sequence must advance exactly:
                    // a skip or replay is a protocol violation, not a
                    // dropped frame to tolerate.
                    if poll.sequence.get() != next_sequence {
                        break false;
                    }
                    next_sequence = next_sequence.saturating_add(1);
                    let mut turn = ControlTurn {
                        sequence: poll.sequence,
                        health: poll.health,
                        request: None,
                    };
                    #[cfg(test)]
                    shared.pause_before_revocation_confirmation(poll.receipt.as_ref());
                    let mut acknowledged = None;
                    if !shared.resolve(poll.receipt, |command_deadline| {
                        if !worker_owner.confirm_revocation(&connection, command_deadline) {
                            return false;
                        }
                        let deadline = worker_owner.clamp_revocation_cutoff(
                            deadline.min(Instant::now() + CONTROL_FRAME_TIMEOUT),
                        );
                        acknowledged = Some(send_turn(&mut channel, &turn, deadline).is_ok());
                        true
                    }) {
                        break false;
                    }
                    match acknowledged {
                        Some(true) => continue,
                        Some(false) => break false,
                        None => (),
                    }
                    turn.request = shared.next_command();
                    #[cfg(test)]
                    if matches!(&turn.request, Some(ControlRequest::Revoke))
                        && let Some((entered, release)) =
                            shared.before_revoke_send.lock().unwrap().take()
                    {
                        let _ = entered.send(());
                        let _ = release.recv();
                    }
                    let frame_deadline = Instant::now() + CONTROL_FRAME_TIMEOUT;
                    let send_deadline = shared
                        .revoke_deadline()
                        .map_or(frame_deadline, |limit| frame_deadline.min(limit));
                    let send_deadline = worker_owner.clamp_revocation_cutoff(send_deadline);
                    if let Err(error) = send_turn(&mut channel, &turn, send_deadline) {
                        break rustx_execution_protocol::transport::recoverable_lane_loss(&error);
                    }
                };
                if !shared.stop_requested() {
                    // A lane that ended without an orderly stop detaches
                    // the pair: the seized data handle interrupts any
                    // blocked exchange, and no dispatch starts again.
                    worker_owner
                        .detach_control(&connection, recoverable)
                        .shutdown();
                }
                shared.terminate(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "control lane ended",
                ));
            })
            .expect("the bounded control worker spawns");
        Self {
            handle: ControlHandle {
                context: None,
                shared: worker_shared,
            },
            join,
        }
    }

    /// Orderly stop: close the lane, wake the worker, join it. The join
    /// is bounded — the worker's own frame deadline plus the shutdown
    /// it just received — and the caller never holds a global lock.
    pub(super) fn stop(self) {
        self.handle.stop();
        let _ = self.join.join();
    }
}

fn send_turn(channel: &mut RecordChannel, turn: &ControlTurn, deadline: Instant) -> io::Result<()> {
    channel.send(&encode_record(turn)?, Some(deadline))
}

/// Whether a poll receipt is the exact answer the in-flight request
/// requires — shape and echo both.
pub(super) fn receipt_matches(request: &ControlRequest, reply: &ControlReply) -> bool {
    match (request, reply) {
        (ControlRequest::Health { nonce }, ControlReply::Healthy { nonce: echoed }) => {
            nonce == echoed
        }
        (
            ControlRequest::CancelMutation { ticket, .. },
            ControlReply::MutationCancelled { ticket: echoed, .. },
        ) => ticket == echoed,
        (
            ControlRequest::CancelProcess { key },
            ControlReply::ProcessCancelled { key: echoed, .. },
        ) => key == echoed,
        (ControlRequest::Revoke, ControlReply::Revoked) => true,
        (
            ControlRequest::CancelMutation { context, .. }
            | ControlRequest::StopWatch { context, .. },
            ControlReply::UnknownContext { context: echoed },
        ) => context == echoed,
        (ControlRequest::CancelProcess { key }, ControlReply::UnknownContext { context }) => {
            ContextId::from(key) == *context
        }
        (ControlRequest::StopWatch { id, .. }, ControlReply::WatchStopped { id: echoed, .. }) => {
            id == echoed
        }
        _ => false,
    }
}
