//! Boundary conformance: capability projection over a real MCP child.
//!
//! The MCP fixture server is this same test binary re-executed in fixture
//! mode as a real stdio child process. The contract under test — MCP origin
//! metadata in the capability projection — only exists once a real stdio
//! transport session to a real server process serves the catalog, so these
//! tests are boundary conformance even though the Runtime Client host side
//! is driven in-process.
//!
//! The transport-independent conformance scenarios (run over in-memory byte
//! pipes) stay in `scripted_suites::runtime_client::conformance`; the
//! managed Python package projection (Issue #174) lives in
//! [`super::python_capability`].
//!
//! The exact libtest name of each test is passed to the fixture child as its
//! re-entry point; renaming a test means updating its spawn string.

#![cfg(all(unix, feature = "mcp-fixture"))]

use super::super::support::runtime_client_conformance as conformance;

/// The MCP capability projection, driven through both transports.
mod projection_covers_mcp_origins {
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn direct() {
        super::conformance::capability_projection_covers_mcp_origins(
            &super::conformance::DirectDriverFactory,
            "boundary_suites::runtime_client::mcp_capability::projection_covers_mcp_origins::direct",
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stdio_jsonl() {
        super::conformance::capability_projection_covers_mcp_origins(
            &super::conformance::StdioJsonlDriverFactory,
            "boundary_suites::runtime_client::mcp_capability::projection_covers_mcp_origins::stdio_jsonl",
        )
        .await;
    }
}
