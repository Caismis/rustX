#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod accepted;
pub mod adapter {
    pub mod correlation;
    #[cfg(feature = "issue-387-profile")]
    pub mod profile;
}
pub mod agent {
    pub mod execution {
        #[cfg(any(test, feature = "test-fixtures"))]
        pub mod attribution;
    }
}
pub mod auxiliary;
pub mod capabilities;
pub mod context {
    pub mod checkpoint;
    pub mod compaction_metadata;
    pub mod contribution;
    pub mod coverage;
    pub mod engine;
    pub mod error;
    pub mod resources;
    pub mod system_prompt;
    pub mod tokens;
}
pub mod deadline;
pub mod error;
pub mod event;
pub mod generation;
pub mod generation_evidence;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod hash_work;
pub mod images;
pub mod input;
pub mod inspection;
pub mod invocation_config;
pub mod modalities;
pub mod projected;
pub mod selected_input;
pub mod snapshot;
pub mod stream;
pub mod structured;
pub mod transformations;
pub mod types;
pub mod uploads;
