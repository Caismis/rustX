//! Pure decisions over committed phase facts. The host owns effects and clocks.
#![no_std]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelAction {
    Retry,
    Poll,
    Interrupt,
    CancelAndInterrupt,
}

/// Attempts start at one. Pass zero retries when disabled.
/// Poll reuses the checkpoint's handle. Preserve a committed partial in all cases.
#[must_use]
pub fn model_interruption(attempt: u32, max_retries: u32, deferred: bool) -> ModelAction {
    match (attempt != 0 && attempt <= max_retries, deferred) {
        (true, false) => ModelAction::Retry,
        (true, true) => ModelAction::Poll,
        (false, false) => ModelAction::Interrupt,
        (false, true) => ModelAction::CancelAndInterrupt,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAction {
    Reuse,
    Replay,
    Interrupt,
}

/// For a committed execution intent. A result ends recovery before any new execution.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "four independent checkpoint and authorization facts mirror the verified relation"
)]
pub fn tool_recovery(
    result: bool,
    recorded_safe: bool,
    current_safe: bool,
    permitted: bool,
) -> ToolAction {
    if result {
        ToolAction::Reuse
    } else if recorded_safe && current_safe && permitted {
        ToolAction::Replay
    } else {
        ToolAction::Interrupt
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    Resume(u32),
    Stop,
}

/// Count one interrupted phase. Clear the counter on durable progress.
#[must_use]
pub fn restart(previous: u32, limit: u32) -> Restart {
    let next = previous.saturating_add(1);
    if next >= limit {
        Restart::Stop
    } else {
        Restart::Resume(next)
    }
}

/// Reserve a due checkpoint. Only prior claims were interrupted.
#[must_use]
pub fn claim_due(previous_claims: u32, limit: u32) -> Restart {
    if previous_claims < limit {
        Restart::Resume(previous_claims + 1)
    } else {
        Restart::Stop
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Idle,
    Wait,
    SleepUntil(i64),
    Run,
}

/// Pass the earliest deadline and a clock sample in the same units.
#[must_use]
pub fn wake(ready: bool, waiting: bool, due: Option<i64>, now: i64) -> Wake {
    match due {
        _ if ready => Wake::Run,
        Some(at) if at <= now => Wake::Run,
        Some(at) => Wake::SleepUntil(at),
        None if waiting => Wake::Wait,
        None => Wake::Idle,
    }
}

/// Exponential backoff across physical requests, including process restarts.
#[must_use]
pub fn retry_delay(retry: u32, provider_delay: Option<u64>) -> u64 {
    provider_delay
        .unwrap_or_else(|| 2_000_u64 << retry.saturating_sub(1).min(2))
        .min(60_000)
}

/// Committed admission facts. Passive context alone cannot open a new turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admission {
    pub stopped: bool,
    pub inbox: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Foreground {
    Vacant,
    Runnable,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schedule {
    None,
    Ready,
    Claimed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dispatch {
    Idle,
    Schedule,
    Run,
    Cleanup,
    Inbox,
    Goal,
}

/// Select the next owner of a free foreground slot. A claimed schedule must
/// finish settlement before any new work can use the slot.
#[must_use]
pub fn dispatch(input: Admission, task: Foreground, schedule: Schedule) -> Dispatch {
    if schedule == Schedule::Claimed {
        Dispatch::Schedule
    } else if task == Foreground::Cancelled || (input.stopped && task != Foreground::Vacant) {
        Dispatch::Cleanup
    } else if input.stopped {
        Dispatch::Idle
    } else if task != Foreground::Vacant {
        Dispatch::Run
    } else if input.inbox {
        Dispatch::Inbox
    } else if schedule == Schedule::Ready {
        Dispatch::Schedule
    } else {
        Dispatch::Goal
    }
}
