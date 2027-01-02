use super::outcome::{McpPhysicalOutcome, McpResponseOutcome};
use super::request::McpRequestOwnership;
use super::runtime::McpServerRuntime;
use crate::tools::executor::ToolExecutionContext;
use base64::Engine as _;
use rmcp::model::{
    CallToolResult, ClientCapabilities, ClientRequest, MetaObject, ReadResourceRequest,
    ReadResourceRequestParams, ResourceContents, ServerResult,
};
use rustx_transcript::message::content::FileReference;
use serde_json::json;

const APP_RESOURCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const MIME: &str = "text/html;profile=mcp-app";

pub(super) fn capabilities() -> ClientCapabilities {
    let mut capabilities = ClientCapabilities::default();
    capabilities.extensions = Some(
        [(
            "io.modelcontextprotocol/ui".to_owned(),
            [("mimeTypes".to_owned(), json!([MIME]))]
                .into_iter()
                .collect(),
        )]
        .into(),
    );
    capabilities
}

pub(super) fn model_visible(meta: Option<&MetaObject>) -> bool {
    meta.and_then(|m| m.0.get("ui")?.get("visibility"))
        .is_none_or(|value| {
            value
                .as_array()
                .is_some_and(|items| items.iter().any(|v| v == "model"))
        })
}

pub(super) fn resource_uri(meta: Option<&MetaObject>) -> Option<String> {
    let uri = meta?.0.get("ui")?.get("resourceUri")?.as_str()?;
    (uri.starts_with("ui://") && uri.len() <= 4096 && url::Url::parse(uri).ok()?.has_host())
        .then(|| uri.to_owned())
}

fn html(uri: &str, content: ResourceContents) -> Option<String> {
    match content {
        ResourceContents::TextResourceContents {
            uri: actual,
            mime_type,
            text,
            ..
        } if actual == uri && mime_type.as_deref() == Some(MIME) => Some(text),
        ResourceContents::BlobResourceContents {
            uri: actual,
            mime_type,
            blob,
            ..
        } if actual == uri && mime_type.as_deref() == Some(MIME) => String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(blob)
                .ok()?,
        )
        .ok(),
        _ => None,
    }
}

impl McpServerRuntime {
    pub(super) async fn app_artifact(
        &self,
        uri: &str,
        arguments: serde_json::Value,
        reply: &CallToolResult,
        context: &ToolExecutionContext<'_>,
        (generation, catalog_epoch): (u64, Option<u64>),
    ) -> Option<FileReference> {
        use {
            rustx_transcript::runtime::cancellation::ExecutionCancellation,
            rustx_transcript::runtime::types::CancellationReason,
        };
        let signal = context.cancellation.child_signal();
        let cancellation =
            ExecutionCancellation::detached(signal.clone(), CancellationReason::ParentCancelled);
        let read = self.dispatch_owned_request(
            ClientRequest::ReadResourceRequest(ReadResourceRequest::new(
                ReadResourceRequestParams::new(uri.to_owned()),
            )),
            McpRequestOwnership::tool_call("resources/read", catalog_epoch),
            &cancellation,
            generation,
            std::time::Instant::now(),
        );
        tokio::pin!(read);
        let outcome = tokio::select! {
            outcome = &mut read => outcome,
            () = tokio::time::sleep(APP_RESOURCE_TIMEOUT) => {
                signal.cancel();
                read.await;
                return None;
            }
        };
        let McpPhysicalOutcome::Observed {
            response: McpResponseOutcome::Answered(answer),
            ..
        } = outcome
        else {
            return None;
        };
        let Ok(ServerResult::ReadResourceResult(mut page)) = *answer else {
            return None;
        };
        if page.contents.len() != 1
            || context.cancellation.is_cancelled()
            || self.activation_revoked()
            || catalog_epoch
                .is_some_and(|expected| self.invalidation.lock().epoch(&self.server_id) != expected)
        {
            return None;
        }
        let html = html(uri, page.contents.pop()?)?;
        let credentials = self.credentials.clone();
        let artifacts = context.artifacts.clone();
        let reply = reply.clone();
        tokio::task::spawn_blocking(move || {
            let mut bundle = json!({"html": html, "arguments": arguments, "result": reply});
            super::diagnostics::peer_json(&mut bundle, &credentials);
            if !rustx_bounded_file::json_fits(&bundle, super::resources::MAX_RESOURCE_BYTES) {
                return None;
            }
            let mut reference =
                crate::tools::artifacts::result_json(&artifacts, "mcp-app.json", |writer| {
                    serde_json::to_writer(writer, &bundle).map_err(std::io::Error::other)
                })
                .ok()?;
            reference.mime_type = Some("application/vnd.rustx.mcp-app+json".into());
            Some(reference)
        })
        .await
        .ok()
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_expected_ui_resource_can_supply_an_app() {
        let uri = "ui://server/view";
        let text = |name: &str, mime: &str| {
            ResourceContents::text("app", name.to_owned()).with_mime_type(mime.to_owned())
        };
        assert_eq!(html(uri, text(uri, MIME)).as_deref(), Some("app"));
        assert_eq!(html(uri, text("ui://other/view", MIME)), None);
        assert_eq!(html(uri, text(uri, "text/html")), None);
        let blob = |data: &str| ResourceContents::blob(data.to_owned(), uri).with_mime_type(MIME);
        assert_eq!(html(uri, blob("YXBw")).as_deref(), Some("app"));
        assert_eq!(html(uri, blob("not base64")), None);
    }
}
