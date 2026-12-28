#![allow(clippy::too_many_lines)]

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/launch.rs"]
mod launch_fixture;

mod capabilities;
mod definitions;
mod end_to_end;
mod parent;
mod process_conformance;

#[path = "../common/agent_authority.rs"]
mod agent_authority;
