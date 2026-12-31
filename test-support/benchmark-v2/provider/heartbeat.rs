#[path = "../tests/common/mod.rs"]
mod common;

use rustx::model::adapter::ModelStreamProgress;
use rustx::model::{
    AnthropicAdapterConfig, AnthropicMessagesAdapter, ModelEvent, ModelProtocol, ModelStreamItem,
};

async fn observe(heartbeat: &str) -> usize {
    let body = include_str!("../tests/fixtures/m2/anthropic/text.sse")
        .replace("event: ping\ndata: {\"type\":\"ping\"}", heartbeat);
    let server = common::FixtureServer::start(move |_, _| {
        common::FixtureReply::body(200, "OK", "text/event-stream", body.clone())
    })
    .await;
    let adapter =
        AnthropicMessagesAdapter::new(AnthropicAdapterConfig::new("test", server.url("")));
    let request = common::simple_request(ModelProtocol::AnthropicMessages, "claude-test", "hi");
    let items = common::collect_items(&adapter, request).await;
    assert_eq!(server.attempt_count(), 1);
    assert!(matches!(
        items.last(),
        Some(ModelStreamItem::Event(ModelEvent::Completed { .. }))
    ));
    let mut text = String::new();
    let mut live = 0;
    for item in items {
        match item {
            ModelStreamItem::Progress(ModelStreamProgress::Liveness) => live += 1,
            ModelStreamItem::Event(ModelEvent::TextDelta { text: delta, .. }) => {
                text.push_str(&delta)
            }
            _ => {}
        }
    }
    assert_eq!(text, "Hello world");
    live
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    println!(
        "OBS comment={} ping={} text=Hello world",
        observe(": still here").await,
        observe("event: ping\ndata: {\"type\":\"ping\"}").await
    );
}
