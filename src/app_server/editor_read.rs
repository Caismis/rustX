//! Bounded editor recovery from an immutable fork origin. The source canonical
//! message serves same-session branches. Independent forks own a paged draft.
use super::{
    protocol::{ErrorData, MethodResult, RpcError},
    rpc_error::{client_error, domain},
};

use crate::local_runtime::session::{LineageSide, SessionId, SessionNodeId};
use crate::local_runtime::session_controller::SessionController;
use base64::Engine;
use rustx_observation::content::{ContentChunk, ContentRepresentation, ContentSource};
use rustx_session::sqlite::canonical::EditorBlock;
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorLocator {
    pub session_id: SessionId,
    pub node_id: SessionNodeId,
    pub source_session: SessionId,
    pub source_node: SessionNodeId,
    pub source_surface_revision: rustx_session::working_set::SurfaceRevision,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorPage {
    pub locator: EditorLocator,
    pub block_index: u32,
    pub chunk: Option<ContentChunk>,
    pub upload: Option<crate::local_runtime::session::uploads::UploadReceipt>,
    pub next_block: Option<u32>,
}
pub(super) fn locator(
    session_id: SessionId,
    node: &crate::local_runtime::session::observation::SessionNodeObservation,
) -> Option<EditorLocator> {
    let crate::local_runtime::session::observation::SessionNodeOriginObservation::Fork {
        source_session,
        source_node,
        source_surface_revision,
        side: LineageSide::Before,
        ..
    } = &node.origin
    else {
        return None;
    };
    Some(EditorLocator {
        session_id,
        node_id: node.id.clone(),
        source_session: source_session.clone(),
        source_node: source_node.clone(),
        source_surface_revision: *source_surface_revision,
    })
}
pub(super) async fn read(
    sessions: SessionController,
    requested: EditorLocator,
    block_index: u32,
    offset: u64,
    max_bytes: u32,
) -> Result<MethodResult, RpcError> {
    if max_bytes == 0
        || max_bytes > rustx_observation::content::CONTENT_READ_MAX_BYTES
        || offset > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(domain(ErrorData::InvalidParams));
    }
    let (destination, origin) = sessions
        .acquire_read_origin(&requested.session_id, &requested.node_id)
        .await
        .map_err(super::rpc_error::session_error)?;
    if origin.side != LineageSide::Before
        || origin.source_session != requested.source_session
        || origin.source_node != requested.source_node
        || origin.source_surface_revision != requested.source_surface_revision
    {
        return Err(domain(ErrorData::InvalidParams));
    }
    let source_locator = origin.source_locator;
    if !matches!(
        source_locator,
        rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { .. }
    ) {
        return Err(domain(ErrorData::InvalidParams));
    }
    let _lease = destination.allocation.clone();
    let independent = requested.session_id != requested.source_session;
    let source = if independent {
        destination
    } else {
        sessions
            .acquire_read(&requested.source_session, Some(&requested.source_node))
            .await
            .map_err(super::rpc_error::session_error)?
    };
    let (mut page, upload_block) = tokio::task::spawn_blocking(move || {
        let store = rustx_session::SessionReader::open(
            source.conversation_id.clone(),
            &source.database_path,
        )
        .map_err(store_error)?
        .with_allocation(source.allocation);
        let (block, next_block) = if independent {
            store
                .fork_editor_block(source_locator, block_index, offset, max_bytes)
                .map_err(store_error)?
        } else {
            branch_block(&store, &source_locator, block_index, offset, max_bytes)?
        };
        let (chunk, upload_block) = match block {
            EditorBlock::Text(chunk) => (Some(chunk), None),
            EditorBlock::Upload(file) => (None, Some(file)),
        };
        Ok((
            EditorPage {
                locator: requested,
                block_index,
                chunk,
                upload: None,
                next_block,
            },
            upload_block,
        ))
    })
    .await
    .map_err(|_| domain(ErrorData::OperationFailed))?
    .map_err(client_error)?;
    if let Some(block) = upload_block {
        page.upload = Some(
            sessions
                .catalog
                .lock()
                .await
                .editor_upload_receipt(&page.locator.session_id, &block)
                .map_err(super::rpc_error::session_error)?,
        );
    }
    Ok(MethodResult::EditorPage { page })
}

fn branch_block(
    store: &rustx_session::SessionReader,
    source_locator: &rustx_observation::content::CanonicalContentLocator,
    block_index: u32,
    offset: u64,
    max_bytes: u32,
) -> Result<(EditorBlock, Option<u32>), crate::session_view::ViewError> {
    let index = rustx_transcript::message::types::ContentBlockIndex::new(block_index);
    let content_source = ContentSource::CanonicalMessageBlock {
        component: rustx_observation::content::CanonicalContentComponent::Payload,
        locator: source_locator.clone(),
        block_index: index,
    };
    let text = store
        .content_descriptor(&content_source, ContentRepresentation::Utf8Text)
        .map_err(store_error)?;
    let block = if let Some(reference) = text {
        EditorBlock::Text(
            store
                .content_read(&reference, offset, max_bytes)
                .map_err(store_error)?,
        )
    } else {
        if offset != 0 {
            return Err(crate::session_view::types::ViewError::InvalidRequest {
                message: "upload descriptors do not have byte offsets".into(),
            });
        }
        EditorBlock::Upload(read_upload(store, &content_source)?)
    };
    Ok((block, next_block(store, source_locator, block_index)?))
}

fn next_block(
    store: &rustx_session::SessionReader,
    locator: &rustx_observation::content::CanonicalContentLocator,
    block_index: u32,
) -> Result<Option<u32>, crate::session_view::ViewError> {
    let Some(index) = block_index.checked_add(1) else {
        return Ok(None);
    };
    let source = ContentSource::CanonicalMessageBlock {
        component: rustx_observation::content::CanonicalContentComponent::Payload,
        locator: locator.clone(),
        block_index: rustx_transcript::message::types::ContentBlockIndex::new(index),
    };
    for representation in [
        ContentRepresentation::Utf8Text,
        ContentRepresentation::CanonicalJsonV1,
    ] {
        if store
            .content_descriptor(&source, representation)
            .map_err(store_error)?
            .is_some()
        {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

fn read_upload(
    store: &rustx_session::SessionReader,
    content_source: &ContentSource,
) -> Result<
    rustx_transcript::message::content::UploadedFileRef,
    crate::session_view::types::ViewError,
> {
    let reference = store
        .content_descriptor(content_source, ContentRepresentation::CanonicalJsonV1)
        .map_err(store_error)?
        .ok_or_else(|| crate::session_view::types::ViewError::InvalidRequest {
            message: "editor block unavailable".into(),
        })?;
    if reference.readable_end > u64::from(rustx_observation::content::CONTENT_READ_MAX_BYTES) {
        return Err(
            crate::session_view::types::ViewError::ObservationUnavailable {
                message: "editor upload descriptor exceeds bounded read".into(),
            },
        );
    }
    let bytes = store
        .content_read(
            &reference,
            0,
            rustx_observation::content::CONTENT_READ_MAX_BYTES,
        )
        .map_err(store_error)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(bytes.data_base64)
        .map_err(
            |_| crate::session_view::types::ViewError::ObservationUnavailable {
                message: "invalid canonical editor bytes".into(),
            },
        )?;
    let block: rustx_transcript::message::types::UserContentBlock = serde_json::from_slice(&bytes)
        .map_err(
            |_| crate::session_view::types::ViewError::ObservationUnavailable {
                message: "invalid canonical editor block".into(),
            },
        )?;
    let rustx_transcript::message::types::UserContentBlock::UploadedFile(reference) = block else {
        return Err(crate::session_view::types::ViewError::InvalidRequest {
            message: "editor block is not an upload".into(),
        });
    };
    Ok(reference)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "Error conversion consumes the native Result carrier"
)]
fn store_error(error: rustx_session::StoreError) -> crate::session_view::types::ViewError {
    crate::session_view::types::ViewError::ObservationUnavailable {
        message: format!("editor canonical source unavailable: {error}"),
    }
}
