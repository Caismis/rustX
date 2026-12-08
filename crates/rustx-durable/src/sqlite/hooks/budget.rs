//! The durable clock origin of one hook phase.
//!
//! The budget lives in the occurrence task's record; this type is only the
//! recovered clock's view of it.
use super::Error;
use rusqlite::{Connection, Transaction};

#[derive(Debug)]
pub(in crate::sqlite) struct HookClock {
    pub(super) owner: String,
    origin: std::time::Instant,
}
impl Default for HookClock {
    fn default() -> Self {
        Self {
            owner: uuid::Uuid::now_v7().to_string(),
            origin: std::time::Instant::now(),
        }
    }
}
impl HookClock {
    pub(super) fn tick(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// The persisted budget state of one occurrence.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Budget {
    pub(super) amount: u64,
    pub(super) started: Option<i64>,
    pub(super) spent: u64,
    pub(super) owner: Option<String>,
    pub(super) tick: u64,
    pub(super) offset: u64,
    pub(super) last_wall: Option<i64>,
}

impl Budget {
    pub(super) fn new(amount: u64) -> Self {
        Self {
            amount,
            started: None,
            spent: 0,
            owner: None,
            tick: 0,
            offset: 0,
            last_wall: None,
        }
    }

    /// The runnable clock of an occurrence whose budget has started.
    pub(super) fn read(conn: &Connection, key: &str) -> Result<Self, Error> {
        let budget = super::budget_of(conn, key)?;
        if budget.started.is_none() {
            return Err(Error::InvalidReference("hook phase is not runnable".into()));
        }
        Ok(budget)
    }

    fn elapsed(&self, clock: &HookClock, tick: u64, now: i64, monotonic: u64) -> u64 {
        let elapsed = if self.owner.as_deref() == Some(clock.owner.as_str()) {
            self.offset.saturating_add(tick.saturating_sub(self.tick))
        } else if now < self.last_wall.unwrap_or(i64::MIN) {
            self.amount
        } else {
            now.checked_sub(self.started.unwrap_or(now))
                .and_then(|elapsed| u64::try_from(elapsed).ok())
                .unwrap_or(self.amount)
        };
        elapsed.max(monotonic).max(self.spent).min(self.amount)
    }

    /// Charge the elapsed time and store it back into the occurrence record.
    pub(super) fn charge(
        mut self,
        tx: &Transaction<'_>,
        key: &str,
        clock: &HookClock,
        now: i64,
        monotonic: u64,
    ) -> Result<u64, Error> {
        let tick = clock.tick();
        let elapsed = self.elapsed(clock, tick, now, monotonic);
        self.spent = elapsed;
        self.last_wall = Some(self.last_wall.map_or(now, |wall| wall.max(now)));
        if self.owner.as_deref() != Some(clock.owner.as_str()) {
            self.tick = tick;
            self.offset = elapsed;
        }
        self.owner = Some(clock.owner.clone());
        super::put_budget(tx, key, &self)?;
        Ok(self.amount - elapsed)
    }

    /// Start the clock of an occurrence that has not started yet.
    pub(super) fn start(&mut self, now: i64, clock: &HookClock) {
        self.started = Some(now);
        self.owner = Some(clock.owner.clone());
        self.tick = clock.tick();
        self.last_wall = Some(now);
    }

    /// The lossless sortable due instant of a started budget.
    pub(super) fn started_at(&self) -> Option<String> {
        self.started
            .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
            .map(crate::records::tasks::instant)
    }
}
