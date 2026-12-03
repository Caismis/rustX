//! One monotonic clock per writer and the persisted recovery clock origin.
use super::{Error, sql};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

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

pub(super) struct Budget {
    pub(super) amount: u64,
    started: i64,
    spent: u64,
    owner: String,
    tick: u64,
    offset: u64,
    last_wall: i64,
}
impl Budget {
    pub(super) fn read(conn: &Connection, key: &str) -> Result<Self, Error> {
        conn.query_row(
            "SELECT phase_budget_ms, budget_started_at_utc, spent_budget_ms,
                 budget_clock_owner, budget_clock_tick, budget_clock_offset, last_wall_utc
                 FROM hook_occurrences
                 WHERE occurrence_key=?1 AND budget_started_at_utc IS NOT NULL",
            [key],
            |r| {
                Ok(Self {
                    amount: r.get(0)?,
                    started: r.get(1)?,
                    spent: r.get(2)?,
                    owner: r.get(3)?,
                    tick: r.get(4)?,
                    offset: r.get(5)?,
                    last_wall: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(sql)?
        .ok_or_else(|| Error::InvalidReference("hook phase is not runnable".into()))
    }

    fn elapsed(&self, clock: &HookClock, tick: u64, now: i64, monotonic: u64) -> u64 {
        let elapsed = if self.owner == clock.owner {
            self.offset.saturating_add(tick.saturating_sub(self.tick))
        } else if now < self.last_wall {
            self.amount
        } else {
            now.checked_sub(self.started)
                .and_then(|elapsed| u64::try_from(elapsed).ok())
                .unwrap_or(self.amount)
        };
        elapsed.max(monotonic).max(self.spent).min(self.amount)
    }

    pub(super) fn charge(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        clock: &HookClock,
        now: i64,
        monotonic: u64,
    ) -> Result<u64, Error> {
        let tick = clock.tick();
        let elapsed = self.elapsed(clock, tick, now, monotonic);
        tx.execute(
            "UPDATE hook_occurrences
                 SET spent_budget_ms=?2, last_wall_utc=MAX(last_wall_utc, ?3),
                 budget_clock_tick=CASE WHEN budget_clock_owner=?4 THEN budget_clock_tick ELSE ?5
                 END, budget_clock_offset=CASE WHEN budget_clock_owner=?4 THEN
                 budget_clock_offset ELSE ?2 END, budget_clock_owner=?4
                 WHERE occurrence_key=?1",
            params![key, elapsed, now, clock.owner, tick],
        )
        .map_err(sql)?;
        Ok(self.amount - elapsed)
    }
}
