#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod package_io;
pub mod skills {
    pub mod discovery;
    pub mod frontmatter;
    pub mod identity;
    pub mod package;
    pub mod source;
    pub mod tree;
}
