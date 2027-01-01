#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

pub mod capabilities {
    pub mod availability;
    pub mod selection;
    pub mod source;
}
pub mod choices;
pub mod display_icon;
pub mod model {
    pub mod catalog;
    pub mod protocol;
    pub mod request_params;
    pub mod session;
}
pub mod plugins;
pub mod runtime {
    pub mod permission {
        pub mod mode;
        pub mod resource;
    }
}
pub mod tools {
    pub mod python;
}
