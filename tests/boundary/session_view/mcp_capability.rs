//! Boundary conformance: capability projection over a real MCP child.
//!
//! The MCP fixture server is this same test binary re-executed in fixture
//! mode as a real stdio child process. The contract under test — MCP origin
//! metadata in the capability projection — only exists once a real stdio
//! transport session to a real server process serves the catalog, so these
//! tests are boundary conformance even though the session view host side
//! is driven in-process.
//!
//! The native attachment scenarios stay in `scripted_suites::session_view::conformance`; the
//! managed Python package projection (Issue #174) lives in
//! [`super::python_capability`].
//!
//! The exact libtest name of each test is passed to the fixture child as its
//! re-entry point; renaming a test means updating its spawn string.

#![cfg(all(unix, feature = "mcp-fixture"))]

use super::super::support::session_view_conformance as conformance;

mod projection_covers_mcp_origins {
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn direct() {
        super::conformance::capability_projection_covers_mcp_origins(
            "boundary_suites::session_view::mcp_capability::projection_covers_mcp_origins::direct",
        )
        .await;
    }
}
