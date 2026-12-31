use super::sync::Mutex;

/// The result of the reserved `workflow_output` terminal protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowOutputSubmission {
    /// The value passed the frozen Agent contract and was committed.
    Committed,
    /// The value was rejected without changing terminal state.
    Invalid(String),
    /// A valid output arrived after output or cancellation had already won.
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum State<V, R> {
    Pending,
    Committed(V),
    Cancelled(R),
}

pub(super) struct OutputState<V, R>(Mutex<State<V, R>>);

impl<V, R> OutputState<V, R> {
    pub(super) fn pending() -> Self {
        Self(Mutex::new(State::Pending))
    }

    pub(super) fn submit(
        &self,
        value: V,
        validate: impl FnOnce(&V) -> Result<(), String>,
    ) -> WorkflowOutputSubmission {
        let mut state = self.0.lock().expect("workflow output latch lock");
        if !matches!(*state, State::Pending) {
            return WorkflowOutputSubmission::Stale;
        }
        if let Err(message) = validate(&value) {
            return WorkflowOutputSubmission::Invalid(message);
        }
        *state = State::Committed(value);
        WorkflowOutputSubmission::Committed
    }

    pub(super) fn cancel(&self, reason: R) -> bool {
        let mut state = self.0.lock().expect("workflow output latch lock");
        if !matches!(*state, State::Pending) {
            return false;
        }
        *state = State::Cancelled(reason);
        true
    }

    pub(super) fn snapshot(&self) -> State<V, R>
    where
        V: Clone,
        R: Clone,
    {
        self.0.lock().expect("workflow output latch lock").clone()
    }
}

impl<V: std::fmt::Debug, R: std::fmt::Debug> std::fmt::Debug for OutputState<V, R> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.lock() {
            Ok(state) => format!("{:?}", *state).fmt(formatter),
            Err(_) => "poisoned".fmt(formatter),
        }
    }
}
