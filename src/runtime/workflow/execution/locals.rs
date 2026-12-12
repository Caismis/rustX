//! A scope snapshot shares both the payload and its lease. Replacing a Loop
//! variable cannot retire the old version while a sibling still reads it.
use super::{
    BTreeMap, MAX_VALUE_BYTES, RunBudgets, Value, WorkflowBlockProgram, WorkflowRun,
    WorkflowRunError,
};
use std::sync::Arc;

pub(in crate::runtime::workflow) type Variables = imbl::OrdMap<String, Arc<Local>>;

#[derive(Debug)]
pub(in crate::runtime::workflow) struct Local {
    pub(in crate::runtime::workflow) value: Value,
    pub(super) reservation: LocalReservation,
}

#[cfg(test)]
pub(in crate::runtime::workflow) fn test_variables(entries: Vec<(String, Value)>) -> Variables {
    let budgets = Arc::new(std::sync::Mutex::new(RunBudgets::reserved(
        super::super::MAX_LOCAL_BYTES,
    )));
    entries
        .into_iter()
        .map(|(name, value)| {
            let mut reservation = LocalReservation {
                budgets: budgets.clone(),
                bytes: 0,
            };
            reservation.retain(&value).unwrap();
            (name, Arc::new(Local { value, reservation }))
        })
        .collect()
}

pub(super) fn capacity() -> WorkflowRunError {
    WorkflowRunError::LimitExceeded(super::super::WorkflowLimit::RetainedData)
}

/// Accounting follows the actual lifetime of private state and exported values.
#[derive(Debug)]
pub(super) struct LocalReservation {
    budgets: Arc<std::sync::Mutex<RunBudgets>>,
    pub(super) bytes: usize,
}

impl LocalReservation {
    pub(super) fn new(run: &WorkflowRun) -> Self {
        Self {
            budgets: run.budgets.clone(),
            bytes: 0,
        }
    }
    pub(super) fn take(&mut self) -> Self {
        Self {
            budgets: self.budgets.clone(),
            bytes: std::mem::take(&mut self.bytes),
        }
    }
    pub(super) fn absorb(&mut self, mut other: Self) {
        self.bytes += other.bytes;
        other.bytes = 0;
    }
    pub(super) fn release(&mut self, bytes: usize) {
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .expect("owned reservation release");
        self.budgets.lock().expect("run budgets").retained_bytes -= bytes;
    }
    pub(super) fn shrink_to(&mut self, bytes: usize) {
        self.release(
            self.bytes
                .checked_sub(bytes)
                .expect("reservation only shrinks"),
        );
    }
    pub(super) fn reserve(run: &WorkflowRun, bytes: usize) -> Result<Self, WorkflowRunError> {
        let mut lease = Self::new(run);
        lease.retain_bytes(bytes)?;
        Ok(lease)
    }
    pub(super) fn commit(&mut self, value: &Value) -> Result<(), WorkflowRunError> {
        let bytes = super::super::expressions::bounded_value_bytes(value)?;
        if bytes > self.bytes {
            return Err(capacity());
        }
        self.shrink_to(bytes);
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn retain(&mut self, value: &Value) -> Result<(), WorkflowRunError> {
        let bytes = super::super::expressions::bounded_value_bytes(value)?;
        self.retain_bytes(bytes)
    }
    pub(super) fn retain_bytes(&mut self, bytes: usize) -> Result<(), WorkflowRunError> {
        let mut budgets = self.budgets.lock().expect("run budgets");
        if bytes > MAX_VALUE_BYTES || bytes > budgets.reserved_bytes - budgets.retained_bytes {
            return Err(capacity());
        }
        budgets.retained_bytes += bytes;
        self.bytes += bytes;
        Ok(())
    }
}

impl Drop for LocalReservation {
    fn drop(&mut self) {
        self.budgets.lock().expect("run budgets").retained_bytes -= self.bytes;
    }
}

/// Every consumer counts once, including a container reading an outer binding
/// from any number of rounds. Edges resolve skipped consumers just like completed
/// ones. A body's exit expression is a final, implicit consumer.
pub(super) struct Liveness<'a> {
    block: &'a WorkflowBlockProgram,
    remaining: BTreeMap<&'a str, usize>,
}

impl<'a> Liveness<'a> {
    pub(super) fn new(block: &'a WorkflowBlockProgram, values: &mut Variables) -> Self {
        let mut remaining = BTreeMap::new();
        for name in block.reads.values().flatten().chain(&block.exports) {
            *remaining.entry(name.as_str()).or_default() += 1;
        }
        *values = std::mem::take(values)
            .into_iter()
            .filter(|(name, _)| remaining.contains_key(name.as_str()))
            .collect();
        Self { block, remaining }
    }

    pub(super) fn scope(&self, id: &str, values: &Variables) -> Variables {
        self.block.reads[id]
            .iter()
            .filter_map(|name| values.get(name).map(|local| (name.clone(), local.clone())))
            .collect()
    }

    pub(super) fn resolve(&mut self, id: &str, values: &mut Variables) {
        for name in &self.block.reads[id] {
            let readers = self
                .remaining
                .get_mut(name.as_str())
                .expect("unresolved consumer");
            *readers -= 1;
            if *readers == 0 {
                values.remove(name);
            }
        }
        // A producer with no readers (or whose readers were all skipped).
        if self.remaining.get(id).copied().unwrap_or_default() == 0 {
            values.remove(id);
        }
    }
}
