//! Native-owned bounded auxiliary execution.
pub(crate) mod authority;
mod execution;
pub(crate) mod executor;

pub(crate) const PROVIDER_BODY_BYTES: usize = 64 * 1024 * 1024;
pub(crate) mod output;

mod summary;
pub mod writer;

pub mod delivery;
pub mod submission;

pub mod external;
