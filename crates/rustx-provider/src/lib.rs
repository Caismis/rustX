#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod anthropic {
    pub mod config;
    pub mod wire;
}
pub mod block_index;
pub mod openai {
    pub mod config;
    pub mod qwen_xml;
}
pub mod response_budget;
pub mod retry;
pub mod transport;
