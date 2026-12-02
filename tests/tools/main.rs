//! Tool-plane boundary tests.
//!
//! Native tool contracts (Bash process supervision, the
//! Read/Write/Edit/Grep/Glob filesystem boundary), Skill discovery and
//! packaging, the MCP configuration/runtime boundary, and the uv package
//! backend. These suites own tool-facing contracts; the Agent Loop's
//! scheduling, ordering, and cancellation of tool calls is owned by the
//! in-crate scripted agent suites and is not re-proven here.
//!
//! Bash is Unix-first: those tests are `#[cfg(unix)]` and use controlled
//! temporary workspaces with deterministic subprocess fixtures.

#![allow(clippy::too_many_lines)] // deterministic scenario bodies stay linear

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/launch.rs"]
mod launch_fixture;

#[cfg(feature = "test-support")]
mod bash;
mod mcp;
#[cfg(feature = "test-support")]
mod mcp_managed;
mod mcp_runtime;
mod skill_discovery_edges;
mod skills;
#[cfg(feature = "test-support")]
mod tool_packages;
mod tool_plane;
#[cfg(feature = "test-support")]
mod uv;
