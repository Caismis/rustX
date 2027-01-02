//! Native bounded observation contracts.
//!
//! The descriptor record vocabulary is owned by the durable journal plane
//! (`rustx_session::observation`); this module re-exports it so existing
//! `crate::observation::*` paths keep resolving. The read sources that prepare
//! one bounded display head over a live native generation remain here.

pub mod capability_source;
#[cfg(test)]
mod content_tests;
pub mod resource_source;
pub(crate) mod workflow_source;

pub use rustx_session::observation::{
    bounded, capture, cut, delivery, failure, head, interaction, metadata, model_recovery,
    occupancy, statistics, status, tool, trace, transcript, turn,
};
