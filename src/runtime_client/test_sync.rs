#![cfg(test)]

use std::sync::{Arc, Condvar, Mutex};

#[derive(Debug, Default)]
struct Gate {
    state: Mutex<GateState>,
    condvar: Condvar,
}

#[derive(Debug, Default)]
struct GateState {
    armed: bool,
    entered: bool,
    proceed: bool,
}

impl Gate {
    /// Signals that the boundary was entered (the projection lock is
    /// held); when armed, parks until [`Gate::release`]. An unarmed gate
    /// never blocks.
    fn enter(&self) {
        let mut state = self.state.lock().expect("projection probe lock poisoned");
        if !state.armed {
            return;
        }
        state.entered = true;
        self.condvar.notify_all();
        while !state.proceed {
            state = self
                .condvar
                .wait(state)
                .expect("projection probe wait poisoned");
        }
        state.armed = false;
    }

    fn arm(&self) {
        let mut state = self.state.lock().expect("projection probe lock poisoned");
        state.armed = true;
        state.entered = false;
        state.proceed = false;
    }

    fn wait_entered(&self) {
        let mut state = self.state.lock().expect("projection probe lock poisoned");
        while !state.entered {
            state = self
                .condvar
                .wait(state)
                .expect("projection probe wait poisoned");
        }
    }

    fn release(&self) {
        let mut state = self.state.lock().expect("projection probe lock poisoned");
        state.proceed = true;
        self.condvar.notify_all();
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ProjectionProbe {
    snapshot_gate: Arc<Gate>,
    publish_gate: Arc<Gate>,
}

impl ProjectionProbe {
    pub(crate) fn snapshot_enter(&self) {
        self.snapshot_gate.enter();
    }

    pub(crate) fn publish_enter(&self) {
        self.publish_gate.enter();
    }

    pub(crate) fn arm_snapshot(&self) {
        self.snapshot_gate.arm();
    }

    pub(crate) fn arm_publish(&self) {
        self.publish_gate.arm();
    }

    pub(crate) fn wait_snapshot_entered(&self) {
        self.snapshot_gate.wait_entered();
    }

    pub(crate) fn wait_publish_entered(&self) {
        self.publish_gate.wait_entered();
    }

    pub(crate) fn release_snapshot(&self) {
        self.snapshot_gate.release();
    }

    pub(crate) fn release_publish(&self) {
        self.publish_gate.release();
    }
}
