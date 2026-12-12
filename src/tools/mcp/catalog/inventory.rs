//! One native traversal, then local pages. Only redacted descriptors enter the
//! private temporary index. A failed scan drops it before it can be published.
use super::{
    CatalogKind, CatalogPage, ResourceDescriptor, TOOL_PAGE_BYTES, TemplateDescriptor,
    ToolCatalogCursor,
};
use crate::tools::mcp::McpServerRuntime;
use rusqlite::Connection;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::atomic::Ordering};

#[derive(Debug)]
pub(crate) enum InventoryError {
    ListFailed,
    ItemTooLarge,
    Incomplete,
}

pub(crate) struct Inventory {
    pub(crate) first: CatalogPage,
    pub(crate) tail: Option<Connection>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Descriptor {
    Resource(ResourceDescriptor),
    Template(TemplateDescriptor),
}

struct Builder {
    first: Option<CatalogPage>,
    tail: Option<Connection>,
    page: CatalogPage,
    offset: u32,
    envelope: usize,
    bytes: usize,
}

impl Builder {
    fn new(page: CatalogPage) -> Self {
        // The cursor reserves the largest possible offset until the page closes.
        let envelope = serde_json::to_vec(&page)
            .expect("inventory envelope encodes")
            .len();
        Self {
            first: None,
            tail: None,
            page,
            offset: 0,
            envelope,
            bytes: envelope,
        }
    }

    async fn push(&mut self, descriptor: Descriptor) -> Result<(), InventoryError> {
        // Like tools, one indivisible descriptor may occupy a frame by itself.
        // Redaction and JSON escaping can expand a small peer response.
        let frame = crate::app_server::transport::MAX_MESSAGE_BYTES - 1024;
        let mut encoded =
            rustx_bounded_file::LimitedWriter::new(Vec::new(), frame.saturating_sub(self.envelope));
        serde_json::to_writer(&mut encoded, &descriptor)
            .map_err(|_| InventoryError::ItemTooLarge)?;
        let size = encoded.inner.len();
        drop(encoded);
        let count = self.page.resources.len() + self.page.templates.len();
        if count > 0 && self.bytes + 1 + size > TOOL_PAGE_BYTES {
            let next = self
                .offset
                .checked_add(u32::try_from(count).map_err(|_| InventoryError::Incomplete)?)
                .ok_or(InventoryError::Incomplete)?;
            self.page
                .next
                .as_mut()
                .ok_or(InventoryError::Incomplete)?
                .offset = next;
            let mut full = CatalogPage {
                tools: Vec::new(),
                resources: Vec::new(),
                templates: Vec::new(),
                capabilities: self.page.capabilities,
                kind: self.page.kind,
                server: self.page.server.clone(),
                next: self.page.next,
            };
            std::mem::swap(&mut full, &mut self.page);
            if self.first.is_none() {
                self.first = Some(full);
            } else {
                self.tail = Some(write_page(self.tail.take(), self.offset, full).await?);
            }
            self.offset = next;
            self.bytes = self.envelope;
            tokio::task::yield_now().await;
        }
        self.bytes += size + usize::from(self.bytes != self.envelope);
        match descriptor {
            Descriptor::Resource(resource) => self.page.resources.push(resource),
            Descriptor::Template(template) => self.page.templates.push(template),
        }
        Ok(())
    }

    async fn finish(mut self) -> Result<Inventory, InventoryError> {
        self.page.next = None;
        match self.first {
            None => Ok(Inventory {
                first: self.page,
                tail: None,
            }),
            Some(first) => Ok(Inventory {
                first,
                tail: Some(write_page(self.tail, self.offset, self.page).await?),
            }),
        }
    }
}

async fn write_page(
    db: Option<Connection>,
    offset: u32,
    page: CatalogPage,
) -> Result<Connection, InventoryError> {
    tokio::task::spawn_blocking(move || {
        let db = if let Some(db) = db {
            db
        } else {
            let db = Connection::open("")?;
            db.execute_batch(
                "CREATE TABLE pages (offset INTEGER PRIMARY KEY, page BLOB NOT NULL)",
            )?;
            db
        };
        let bytes = serde_json::to_vec(&page).expect("inventory page encodes");
        db.execute(
            "INSERT INTO pages VALUES (?1, ?2)",
            rusqlite::params![offset, bytes],
        )?;
        Ok::<_, rusqlite::Error>(db)
    })
    .await
    .map_err(|_| InventoryError::ListFailed)?
    .map_err(|_| InventoryError::ListFailed)
}

fn check_page(
    page: &impl Serialize,
    next: Option<&str>,
    seen: &mut BTreeSet<[u8; 32]>,
) -> Result<(), InventoryError> {
    // Bound a single peer response, including metadata omitted by the projection.
    // An empty opaque cursor is legal and participates in cycle detection.
    if !rustx_bounded_file::json_fits(page, rustx_execution_protocol::mcp::MAX_RECORD_BYTES)
        || next.is_some_and(|value| {
            value.len() > 4096 || !seen.insert(Sha256::digest(value.as_bytes()).into())
        })
    {
        return Err(InventoryError::ListFailed);
    }
    Ok(())
}

impl McpServerRuntime {
    pub(crate) async fn catalog_inventory(
        &self,
        kind: CatalogKind,
        continuation: Option<ToolCatalogCursor>,
    ) -> Result<Inventory, InventoryError> {
        let _gate = self.call_gate.read().await;
        if self.closed.load(Ordering::Acquire)
            || self.unusable_reason().is_some()
            || !self.capabilities.resources
        {
            return Err(InventoryError::ListFailed);
        }
        let scan = self.scan_inventory(kind, continuation);
        if crate::tools::mcp::uses_inline_lifecycle(self.protocol_version())
            && self.peer.peer_info().is_some_and(|info| {
                info.capabilities
                    .resources
                    .as_ref()
                    .is_some_and(|resources| resources.list_changed == Some(true))
            })
        {
            // The modern stream is scoped to this scan. Its only requested
            // notification invalidates the observation, as does losing the stream.
            let mut changes = self
                .peer
                .listen(
                    rmcp::model::SubscriptionFilter::builder()
                        .resources_list_changed()
                        .build(),
                )
                .await
                .map_err(|_| InventoryError::ListFailed)?;
            if changes.acknowledged().resources_list_changed != Some(true) {
                return Err(InventoryError::Incomplete);
            }
            tokio::select! {
                biased;
                _ = changes.next() => Err(InventoryError::Incomplete),
                result = scan => result,
            }
        } else {
            tokio::select! {
                biased;
                () = self.handler.resource_list_changed.cancelled() => Err(InventoryError::Incomplete),
                result = scan => result,
            }
        }
    }

    pub(crate) fn inventory_invalidated(&self) -> bool {
        self.handler.resource_list_changed.is_cancelled()
    }

    async fn scan_inventory(
        &self,
        kind: CatalogKind,
        continuation: Option<ToolCatalogCursor>,
    ) -> Result<Inventory, InventoryError> {
        let mut builder = Builder::new(CatalogPage {
            capabilities: self.capabilities,
            kind,
            server: Some(self.server_display.clone()),
            tools: Vec::new(),
            resources: Vec::new(),
            templates: Vec::new(),
            next: continuation,
        });
        let mut cursor = None;
        let mut seen = BTreeSet::new();
        let redact = |text: String| self.credentials.redact(&text);
        loop {
            let mut params = rmcp::model::PaginatedRequestParams::default();
            params.cursor = cursor;
            cursor = match kind {
                CatalogKind::Resources => {
                    let result = self
                        .peer
                        .list_resources(Some(params))
                        .await
                        .map_err(|_| InventoryError::ListFailed)?;
                    check_page(&result, result.next_cursor.as_deref(), &mut seen)?;
                    for resource in result.resources {
                        builder
                            .push(Descriptor::Resource(ResourceDescriptor {
                                uri: redact(resource.uri),
                                name: redact(resource.name),
                                description: resource.description.map(redact),
                                mime_type: resource.mime_type.map(redact),
                            }))
                            .await?;
                    }
                    result.next_cursor
                }
                CatalogKind::Templates => {
                    let result = self
                        .peer
                        .list_resource_templates(Some(params))
                        .await
                        .map_err(|_| InventoryError::ListFailed)?;
                    check_page(&result, result.next_cursor.as_deref(), &mut seen)?;
                    for template in result.resource_templates {
                        builder
                            .push(Descriptor::Template(TemplateDescriptor {
                                uri_template: redact(template.uri_template),
                                name: redact(template.name),
                                description: template.description.map(redact),
                                mime_type: template.mime_type.map(redact),
                            }))
                            .await?;
                    }
                    result.next_cursor
                }
                _ => return Err(InventoryError::ListFailed),
            };
            if self.unusable_reason().is_some() {
                return Err(InventoryError::ListFailed);
            }
            if cursor.is_none() {
                return builder.finish().await;
            }
            tokio::task::yield_now().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builder() -> Builder {
        Builder::new(CatalogPage {
            capabilities: crate::tools::mcp::McpNegotiatedCapabilities {
                tools: false,
                resources: true,
            },
            kind: CatalogKind::Templates,
            server: None,
            tools: Vec::new(),
            resources: Vec::new(),
            templates: Vec::new(),
            next: None,
        })
    }

    fn template(description: String) -> Descriptor {
        Descriptor::Template(TemplateDescriptor {
            uri_template: "fixture://{name}".into(),
            name: "template".into(),
            description: Some(description),
            mime_type: None,
        })
    }

    #[tokio::test]
    async fn missing_continuation_authority_never_returns_a_partial_inventory() {
        let mut builder = builder();
        builder
            .push(template("x".repeat(TOOL_PAGE_BYTES)))
            .await
            .unwrap();
        assert!(matches!(
            builder.push(template(String::new())).await,
            Err(InventoryError::Incomplete)
        ));
    }

    #[tokio::test]
    async fn indivisible_entry_must_fit_the_frame_after_json_escaping() {
        let description = "\"".repeat(crate::app_server::transport::MAX_MESSAGE_BYTES / 2);
        assert!(matches!(
            builder().push(template(description)).await,
            Err(InventoryError::ItemTooLarge)
        ));
    }
}
