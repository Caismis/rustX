#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod capabilities {
    pub mod error;
    pub mod selected;
}
pub mod context {
    pub mod assembly;
    pub mod code_mode;
    pub mod occupancy;
    pub mod status;
}
pub mod durable {
    pub mod canonical;
}
pub mod goal;
pub mod hooks;
pub mod message {
    pub mod content;
    pub mod types;
}
pub mod model {
    pub mod finish;
    pub mod replay;
}
pub mod runtime {
    pub mod auxiliary {
        pub mod capacity;
        pub mod observer;
    }
    pub mod cancellation;
    pub mod configuration_commit;
    pub mod continuation;
    pub mod monotonic;
    pub mod permission {
        pub mod reminder;
    }
    pub mod types;
    pub mod workflow;
}
#[cfg(any(test, feature = "test-fixtures"))]
pub mod static_effects;
pub mod tools {
    pub mod background;
    pub mod deadline;
    pub mod invocation;
    pub mod limits;
    pub mod native {
        pub mod file_ops;
    }
    pub mod output {
        pub mod stdout;
    }
    pub mod session_files;
    pub mod todo;
    pub mod types;
}
