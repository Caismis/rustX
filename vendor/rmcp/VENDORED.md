# Vendored rmcp

This is the `rmcp` library from [Caismis/rust-sdk `53f7aae`](https://github.com/Caismis/rust-sdk/tree/53f7aaef44d40d769ab1c274819019c6c457eead/crates/rmcp). That revision carries rustX's stdio admission, Streamable HTTP response limits, and queued SSE response ordering fixes.

`src/model.rs` backports the decoder from [upstream `90516bf`](https://github.com/modelcontextprotocol/rust-sdk/commit/90516bf48d25eb96f54c5d374c79766775d7b920). It preserves a present `structuredContent: null` in `CallToolResult` for every transport. The manifest resolves the pinned workspace metadata and declares the library dependencies. rustX tests the decoder over real Streamable HTTP.
