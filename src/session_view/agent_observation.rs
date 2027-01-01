//! Per-request routing to a Child's sole native Projection. No Parent snapshot
//! mirror, observation execution state, event repair by snapshot, or retry budget.
use super::{
    checkpoint::ViewCheckpoint,
    host::ClientInner,
    types::{InspectionAnswer, InspectionQuery, InspectionReply, RequestId, ViewCursor, ViewError},
};

use crate::runtime::identity::{AgentId, ConversationId, SubagentId};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentObservationCursor {
    pub agent_id: AgentId,
    pub conversation_id: ConversationId,
    pub activation_id: SubagentId,
    pub cursor: ViewCursor,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    Live,
    DurableOnly,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentObservation {
    Checkpoint {
        agent_id: AgentId,
        conversation_id: ConversationId,
        activation_id: SubagentId,
        source: ObservationSource,
        cursor: Option<AgentObservationCursor>,
        checkpoint: Box<ViewCheckpoint>,
    },
    Unchanged {
        cursor: AgentObservationCursor,
    },
    ResyncRequired {
        agent_id: AgentId,
        conversation_id: ConversationId,
        activation_id: SubagentId,
        source: ObservationSource,
        reason: String,
    },
}
fn failed(error: impl std::fmt::Display) -> ViewError {
    let error = error.to_string();
    let mut end = error.len().min(512);
    while !error.is_char_boundary(end) {
        end -= 1;
    }
    ViewError::ObservationUnavailable {
        message: format!("child observation: {}", &error[..end]),
    }
}
struct Peer {
    stream: BufReader<UnixStream>,
    pending_record: Vec<u8>,
    id: u64,
    conversation_id: ConversationId,
    activation_id: SubagentId,
    // Declared last: the Unix stream closes before capacity becomes reusable.
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl Peer {
    async fn open(
        path: std::path::PathBuf,
        conversation_id: &ConversationId,
        expected_activation: &SubagentId,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Self, ViewError> {
        let mut peer = Self {
            stream: BufReader::new(UnixStream::connect(path).await.map_err(failed)?),
            pending_record: Vec::new(),
            id: 0,
            conversation_id: conversation_id.clone(),
            activation_id: expected_activation.clone(),
            _permit: permit,
        };
        let id = peer.next_id();
        match peer.request(InspectionQuery::Identity { id }).await? {
            InspectionAnswer::Identity {
                conversation_id: actual,
                activation_id: Some(activation),
                read_only: true,
                ..
            } if actual == *conversation_id && activation == *expected_activation => Ok(peer),
            _ => Err(failed("unexpected child inspection identity")),
        }
    }
    async fn record(&mut self) -> Result<serde_json::Value, ViewError> {
        loop {
            let bytes = self.stream.fill_buf().await.map_err(failed)?;
            if bytes.is_empty() {
                return Err(failed("observation endpoint closed"));
            }
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let count = end.map_or(bytes.len(), |position| position + 1);
            if self.pending_record.len() + count
                > super::inspection::socket::INSPECTION_MAX_RECORD_BYTES + 1
            {
                return Err(failed("observation record exceeds native bound"));
            }
            self.pending_record.extend_from_slice(&bytes[..count]);
            self.stream.consume(count);
            if end.is_some() {
                let result = serde_json::from_slice(&self.pending_record).map_err(failed);
                self.pending_record.clear();
                return result;
            }
        }
    }
    async fn request(&mut self, request: InspectionQuery) -> Result<InspectionAnswer, ViewError> {
        let expected = request.id();
        let mut bytes = rustx_observation::bounded::bounded_bytes(
            &request,
            super::inspection::socket::INSPECTION_MAX_RECORD_BYTES,
        )
        .ok_or_else(|| failed("request exceeds native bound"))?;
        bytes.push(b'\n');
        self.stream
            .get_mut()
            .write_all(&bytes)
            .await
            .map_err(failed)?;
        let record = self.record().await?;
        if record.get("id").is_none() {
            return Err(failed(
                "unexpected unsolicited native observation; continuity was not discarded",
            ));
        }
        let response: InspectionReply = serde_json::from_value(record).map_err(failed)?;
        if response.id != expected {
            return Err(failed("unexpected response identity"));
        }
        response
            .result
            .ok_or_else(|| response.error.unwrap_or_else(|| failed("missing result")))
    }
    fn next_id(&mut self) -> RequestId {
        self.id += 1;
        RequestId::new(self.id)
    }
    async fn trace_page(
        &mut self,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    ) -> Result<crate::session_view::types::TraceRead, ViewError> {
        let id = self.next_id();
        let expected = records.len();
        let result = self
            .request(InspectionQuery::TracePageGet {
                id,
                before,
                limit,
                records,
            })
            .await?;
        let bounded = rustx_observation::bounded::bounded_bytes(
            &result,
            crate::observation::bounded::CHECKPOINT_TARGET_BYTES,
        )
        .is_some();
        let InspectionAnswer::TracePage(answer) = result else {
            return Err(failed("unexpected native Trace page response"));
        };
        let crate::session_view::types::TraceRead { page, refreshed } = &answer;
        let cut = page
            .read_cut
            .as_ref()
            .ok_or_else(|| failed("native Trace page omitted its read evidence"))?;
        self.validate_cut(cut)?;
        if *refreshed != expected
            || page.records.len() > 32
            || page.updates.len() > super::trace::TRACE_RECORD_LIMIT
            || !bounded
        {
            return Err(ViewError::ObservationCapacityExceeded);
        }
        Ok(answer)
    }
    async fn trace_locate_tool(
        &mut self,
        locator: &super::trace::TraceToolLocator,
    ) -> Result<Option<crate::session_view::trace::TraceToolLocation>, ViewError> {
        let id = self.next_id();
        let result = self
            .request(InspectionQuery::TraceLocateTool {
                id,
                locator: locator.clone(),
            })
            .await?;
        let bounded = rustx_observation::bounded::bounded_bytes(
            &result,
            crate::observation::bounded::CHECKPOINT_TARGET_BYTES,
        )
        .is_some();
        let InspectionAnswer::TraceToolLocation { location } = result else {
            return Err(failed("unexpected native Tool locator response"));
        };
        if let Some(location) = &location {
            self.validate_cut(
                location
                    .page
                    .read_cut
                    .as_ref()
                    .ok_or_else(|| failed("native Tool location omitted its read evidence"))?,
            )?;
        }
        if location.as_ref().is_some_and(|location| {
            location.record_id.len() > 256
                || location.page.records.len() > 32
                || location.page.updates.len() > 32
        }) || !bounded
        {
            return Err(failed(
                "native Tool locator result exceeded bounded source contract",
            ));
        }
        Ok(location)
    }
    async fn trace_locate_workflow(
        &mut self,
        run_id: &rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<crate::session_view::trace::TraceWorkflowLocation>, ViewError> {
        let id = self.next_id();
        let result = self
            .request(InspectionQuery::TraceLocateWorkflow {
                id,
                run_id: run_id.clone(),
            })
            .await?;
        let bounded = rustx_observation::bounded::bounded_bytes(
            &result,
            crate::observation::bounded::CHECKPOINT_TARGET_BYTES,
        )
        .is_some();
        let InspectionAnswer::TraceWorkflowLocation { location } = result else {
            return Err(failed("unexpected native Workflow locator response"));
        };
        if let Some(location) = &location {
            self.validate_cut(
                location
                    .page
                    .read_cut
                    .as_ref()
                    .ok_or_else(|| failed("native Workflow location omitted its read evidence"))?,
            )?;
        }
        if location.as_ref().is_some_and(|location| {
            location.record_id.len() > 256
                || location.page.records.len() > 32
                || location.page.updates.len() > 32
        }) || !bounded
        {
            return Err(failed(
                "native Workflow locator result exceeded bounded source contract",
            ));
        }
        Ok(location)
    }
    fn validate_cut(&self, cut: &crate::observation::cut::ViewSources) -> Result<(), ViewError> {
        self.validate_scope(&cut.conversation_id, cut.activation_id.as_ref())
    }
    fn validate_scope(
        &self,
        conversation_id: &ConversationId,
        activation_id: Option<&SubagentId>,
    ) -> Result<(), ViewError> {
        if *conversation_id != self.conversation_id || activation_id != Some(&self.activation_id) {
            return Err(failed(
                "native observation read cut changed conversation or activation",
            ));
        }
        Ok(())
    }
    async fn checkpoint(&mut self) -> Result<ViewCheckpoint, ViewError> {
        let id = self.next_id();
        match self.request(InspectionQuery::CheckpointGet { id }).await? {
            InspectionAnswer::Checkpoint { checkpoint } => {
                self.validate_cut(&checkpoint.read_cut)?;
                if checkpoint.snapshot.conversation_id != self.conversation_id {
                    return Err(failed("checkpoint changed native conversation identity"));
                }
                Ok(*checkpoint)
            }
            _ => Err(failed("unexpected checkpoint response")),
        }
    }
    async fn interaction_fields(
        &mut self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::session_view::types::InteractionFields, ViewError> {
        let id = self.next_id();
        let result = self
            .request(InspectionQuery::InteractionPageGet {
                id,
                interaction: interaction.clone(),
                path: path.to_vec(),
                offset,
                limit,
            })
            .await?;
        let InspectionAnswer::InteractionFields(answer) = result else {
            return Err(failed("unexpected pending interaction fields response"));
        };
        let crate::session_view::types::InteractionFields {
            interaction: actual,
            path: actual_path,
            total,
            fields,
            next_offset,
        } = &answer;
        let end = offset
            .checked_add(fields.len() as u64)
            .ok_or_else(|| failed("pending page overflow"))?;
        if actual != interaction
            || actual_path != path
            || fields.len() > limit
            || fields.len() > 32
            || *total > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
            || end > *total
            || *next_offset != (end < *total).then_some(end)
            || (offset < *total && fields.is_empty())
            || fields.iter().enumerate().any(|(index, field)| {
                field.offset != offset + index as u64
                    || field.key.as_ref().is_some_and(|key| key.len() > 256)
                    || field.encoded_bytes > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
                    || field.children > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
                    || field.key_bytes.is_some_and(|bytes| {
                        bytes > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
                    })
                    || field.value.as_ref().is_some_and(|value| {
                        field.children > 32
                            || crate::observation::bounded::bounded_item_bytes(
                                value,
                                crate::observation::bounded::CHECKPOINT_ITEM_BYTES,
                            )
                            .is_none()
                    })
            })
        {
            return Err(failed(
                "pending interaction fields do not match admitted source bounds",
            ));
        }
        Ok(answer)
    }
    async fn interaction_value_read(
        &mut self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        path: &[String],
        offset: u64,
        max_bytes: u32,
    ) -> Result<crate::session_view::types::InteractionValueChunk, ViewError> {
        use base64::Engine as _;
        let id = self.next_id();
        let result = self
            .request(InspectionQuery::InteractionValueRead {
                id,
                interaction: interaction.clone(),
                path: path.to_vec(),
                offset,
                max_bytes,
            })
            .await?;
        let InspectionAnswer::InteractionValueChunk(answer) = result else {
            return Err(failed("unexpected pending interaction value response"));
        };
        let crate::session_view::types::InteractionValueChunk {
            interaction: actual,
            path: actual_path,
            offset: actual_offset,
            bytes_base64,
            readable_end,
            next_offset,
        } = &answer;
        if actual != interaction
            || actual_path != path
            || *actual_offset != offset
            || bytes_base64.len() > 87_384
            || bytes_base64.len() % 4 != 0
            || *readable_end > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
        {
            return Err(failed("pending interaction value source identity changed"));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(bytes_base64)
            .map_err(failed)?;
        let end = offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| failed("pending range overflow"))?;
        if bytes.len() > max_bytes as usize
            || bytes.len() > 65_536
            || end > *readable_end
            || (offset < *readable_end && bytes.is_empty())
            || *next_offset != (end < *readable_end).then_some(end)
        {
            return Err(failed(
                "pending interaction value did not advance exact bounded range",
            ));
        }
        Ok(answer)
    }
    async fn view(
        &mut self,
        after_cursor: ViewCursor,
    ) -> Result<Option<ViewCheckpoint>, ViewError> {
        let id = self.next_id();
        let InspectionAnswer::CurrentView { view } = self
            .request(InspectionQuery::ObserveView { id, after_cursor })
            .await?
        else {
            return Err(failed("expected a current view"));
        };
        let Some(view) = view else {
            return Ok(None);
        };
        self.validate_cut(&view.read_cut)?;
        if view.cursor <= after_cursor
            || view.snapshot.conversation_id != view.read_cut.conversation_id
        {
            return Err(failed("invalid child view identity or version"));
        }
        Ok(Some(std::sync::Arc::unwrap_or_clone(view)))
    }
}
async fn live_observation(
    id: &AgentId,
    conversation_id: &ConversationId,
    activation_id: &SubagentId,
    path: std::path::PathBuf,
    after: Option<AgentObservationCursor>,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<AgentObservation, ViewError> {
    let mut peer = Peer::open(path, conversation_id, activation_id, permit).await?;
    let checkpoint = if let Some(after) = after {
        let Some(view) = peer.view(after.cursor).await? else {
            return Ok(AgentObservation::Unchanged { cursor: after });
        };
        view
    } else {
        peer.checkpoint().await?
    };
    Ok(AgentObservation::Checkpoint {
        agent_id: id.clone(),
        conversation_id: conversation_id.clone(),
        activation_id: activation_id.clone(),
        source: ObservationSource::Live,
        cursor: Some(AgentObservationCursor {
            agent_id: id.clone(),
            conversation_id: conversation_id.clone(),
            activation_id: activation_id.clone(),
            cursor: checkpoint.cursor,
        }),
        checkpoint: Box::new(checkpoint),
    })
}

fn durable_host(
    registry: &crate::runtime::subagent::SubagentRegistry,
    activation: &SubagentId,
) -> Result<super::host::ViewHost, ViewError> {
    let store = registry
        .transcript_store(activation)
        .map_err(|error| failed(format!("{error:?}")))?;
    super::host::ViewHost::new_durable(&store).map_err(failed)
}

fn historical_selection(cut: &crate::observation::cut::ViewSources, domain: &str) -> bool {
    cut.source_cut.is_some() && super::trace_observation::history_domain(domain)
}

fn cold_agent_value_read(
    registry: &crate::runtime::subagent::SubagentRegistry,
    activation: &SubagentId,
    cut: &crate::observation::cut::ViewSources,
    domain: &str,
    item_offset: u64,
    path: &[String],
    range: (u64, u32),
) -> Result<super::checkpoint::CheckpointValueChunk, ViewError> {
    if historical_selection(cut, domain) {
        let store = registry
            .transcript_store(activation)
            .map_err(|_| ViewError::ContentSourceUnavailable)?;
        return super::trace_observation::history_value_read(
            &store,
            cut,
            domain,
            item_offset,
            path,
            range,
        );
    }
    let host = durable_host(registry, activation)?;
    host.inner
        .checkpoint_value_read(cut, domain, item_offset, path, range.0, range.1)
}

fn cold_agent_page(
    registry: &crate::runtime::subagent::SubagentRegistry,
    activation: &SubagentId,
    cut: &crate::observation::cut::ViewSources,
    domain: &str,
    offset: u64,
    limit: usize,
) -> Result<super::checkpoint::CheckpointPage, ViewError> {
    if historical_selection(cut, domain) {
        let store = registry
            .transcript_store(activation)
            .map_err(|_| ViewError::ContentSourceUnavailable)?;
        return super::trace_observation::history_page(&store, cut, domain, offset, limit);
    }
    let host = durable_host(registry, activation)?;
    host.inner.checkpoint_page(cut, domain, offset, limit)
}

fn bind_cold_agent_trace(
    page: &mut crate::observation::trace::TracePage,
    agent: &super::snapshot::ViewAgent,
) -> Result<(), ViewError> {
    let cut = page.read_cut.as_mut().ok_or(ViewError::ReadCutExpired)?;
    if cut.conversation_id != agent.child_conversation_id || cut.activation_id.is_some() {
        return Err(ViewError::ReadCutExpired);
    }
    cut.activation_id = Some(agent.activation_id.clone());
    super::trace::ensure_page_bound(page).map_err(ViewError::observation_store_error)
}

pub(super) async fn physical_read<T: Send + 'static>(
    permit: tokio::sync::OwnedSemaphorePermit,
    read: impl FnOnce() -> Result<T, ViewError> + Send + 'static,
) -> Result<T, ViewError> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read()
    })
    .await
    .map_err(failed)?
}

fn validate_checkpoint_bounds(domain: &str, path: &[String], offset: u64) -> Result<(), ViewError> {
    if domain.len() > 256
        || path.len() > 32
        || path.iter().any(|part| part.len() > 256)
        || offset > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
    {
        return Err(ViewError::InvalidRequest {
            message: "invalid checkpoint read bounds".into(),
        });
    }
    Ok(())
}

impl ClientInner {
    pub(crate) async fn agent_trace_via_inspection(
        self: &std::sync::Arc<Self>,
        id: &AgentId,
        before: Option<crate::observation::trace::TraceCursor>,
        limit: usize,
        records: Vec<crate::observation::trace::TraceCursor>,
    ) -> Result<crate::session_view::types::TraceRead, ViewError> {
        if !(1..=super::trace::TRACE_PAGE_LIMIT).contains(&limit)
            || records.len() > super::trace::TRACE_RECORD_LIMIT
        {
            return Err(ViewError::InvalidRequest {
                message: "invalid finite Trace page or refresh limit".into(),
            });
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            let result = if matches!(
                agent.state,
                crate::runtime::subagent::AgentState::Inactive
                    | crate::runtime::subagent::AgentState::Unavailable
            ) {
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let reading_agent = agent.clone();
                physical_read(permit, move || {
                    let store = registry
                        .transcript_store(&activation)
                        .map_err(|_| ViewError::ContentSourceUnavailable)?;
                    let projection = super::trace::TraceProjection::new(&store)
                        .map_err(ViewError::observation_store_error)?;
                    let mut page = projection
                        .page(before.as_ref(), limit)
                        .map_err(ViewError::observation_store_error)?;
                    super::trace::repair_agent_records(&mut page.records, &reading_agent);
                    page.updates = projection
                        .refresh_agent(&records, &reading_agent)
                        .map_err(ViewError::observation_store_error)?;
                    bind_cold_agent_trace(&mut page, &reading_agent)?;
                    Ok(crate::session_view::types::TraceRead {
                        page,
                        refreshed: records.len(),
                    })
                })
                .await?
            } else {
                let path = self
                    .agent_registry()?
                    .agent_inspection_path(id)
                    .ok_or(ViewError::ContentSourceUnavailable)?;
                let mut peer = Peer::open(
                    path,
                    &agent.child_conversation_id,
                    &agent.activation_id,
                    permit,
                )
                .await?;
                peer.trace_page(before, limit, records).await?
            };
            let current = self.child_view(id)?;
            if current.activation_id != agent.activation_id
                || current.child_conversation_id != agent.child_conversation_id
            {
                return Err(ViewError::ReadCutExpired);
            }
            Ok(result)
        })
        .await
        .map_err(|_| failed("total Child Trace page deadline exhausted"))?
    }

    pub(crate) async fn agent_trace_locate_via_inspection(
        self: &std::sync::Arc<Self>,
        id: &AgentId,
        locator: super::trace::TraceToolLocator,
    ) -> Result<Option<crate::session_view::trace::TraceToolLocation>, ViewError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            let result = if matches!(
                agent.state,
                crate::runtime::subagent::AgentState::Inactive
                    | crate::runtime::subagent::AgentState::Unavailable
            ) {
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let reading_agent = agent.clone();
                physical_read(permit, move || {
                    let store = registry
                        .transcript_store(&activation)
                        .map_err(|error| failed(format!("{error:?}")))?;
                    let projection = super::trace::TraceProjection::new(&store).map_err(failed)?;
                    let mut location = projection.locate_tool(&locator).map_err(failed)?;
                    if let Some(location) = &mut location {
                        bind_cold_agent_trace(&mut location.page, &reading_agent)?;
                    }
                    Ok(location)
                })
                .await?
            } else {
                let path = self
                    .agent_registry()?
                    .agent_inspection_path(id)
                    .ok_or(ViewError::ContentSourceUnavailable)?;
                let mut peer = Peer::open(
                    path,
                    &agent.child_conversation_id,
                    &agent.activation_id,
                    permit,
                )
                .await?;
                peer.trace_locate_tool(&locator).await?
            };
            let current = self.child_view(id)?;
            if current.activation_id != agent.activation_id
                || current.child_conversation_id != agent.child_conversation_id
            {
                return Err(ViewError::ReadCutExpired);
            }
            Ok(result)
        })
        .await
        .map_err(|_| failed("total Child Tool locator deadline exhausted"))?
    }

    pub(crate) async fn agent_trace_locate_workflow_via_inspection(
        self: &std::sync::Arc<Self>,
        id: &AgentId,
        run_id: rustx_transcript::runtime::workflow::WorkflowRunId,
    ) -> Result<Option<crate::session_view::trace::TraceWorkflowLocation>, ViewError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            let result = if matches!(
                agent.state,
                crate::runtime::subagent::AgentState::Inactive
                    | crate::runtime::subagent::AgentState::Unavailable
            ) {
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let reading_agent = agent.clone();
                physical_read(permit, move || {
                    let store = registry
                        .transcript_store(&activation)
                        .map_err(|error| failed(format!("{error:?}")))?;
                    let projection = super::trace::TraceProjection::new(&store).map_err(failed)?;
                    let mut location = projection.locate_workflow(&run_id).map_err(failed)?;
                    if let Some(location) = &mut location {
                        bind_cold_agent_trace(&mut location.page, &reading_agent)?;
                    }
                    Ok(location)
                })
                .await?
            } else {
                let path = self
                    .agent_registry()?
                    .agent_inspection_path(id)
                    .ok_or(ViewError::ContentSourceUnavailable)?;
                let mut peer = Peer::open(
                    path,
                    &agent.child_conversation_id,
                    &agent.activation_id,
                    permit,
                )
                .await?;
                peer.trace_locate_workflow(&run_id).await?
            };
            let current = self.child_view(id)?;
            if current.activation_id != agent.activation_id
                || current.child_conversation_id != agent.child_conversation_id
            {
                return Err(ViewError::ReadCutExpired);
            }
            Ok(result)
        })
        .await
        .map_err(|_| failed("total Child Workflow locator deadline exhausted"))?
    }

    async fn inspect_nested_interaction<T>(
        &self,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        read: impl AsyncFnOnce(&mut Peer) -> Result<T, ViewError>,
    ) -> Result<T, ViewError> {
        let registry = self.agent_registry()?;
        let source = registry
            .interaction_inspection_source(interaction)
            .ok_or(ViewError::ContentSourceUnavailable)?;
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let permit = self.reserve_inspection()?;
            let mut peer = Peer::open(source.0.clone(), &source.1, &source.2, permit).await?;
            let result = read(&mut peer).await?;
            if registry.interaction_inspection_source(interaction).as_ref() != Some(&source) {
                return Err(ViewError::ContentSourceUnavailable);
            }
            Ok(result)
        })
        .await
        .map_err(|_| failed("nested interaction read deadline exhausted"))?
    }

    pub(crate) async fn interaction_fields_async(
        self: &std::sync::Arc<Self>,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        path: &[String],
        offset: u64,
        limit: usize,
    ) -> Result<crate::session_view::types::InteractionFields, ViewError> {
        if interaction.conversation_id == self.conversation_id {
            return self.interaction_fields(interaction, path, offset, limit);
        }
        self.inspect_nested_interaction(interaction, async |peer| {
            peer.interaction_fields(interaction, path, offset, limit)
                .await
        })
        .await
    }

    pub(crate) async fn interaction_value_read_async(
        self: &std::sync::Arc<Self>,
        interaction: &rustx_events::runtime::interaction::InteractionRef,
        path: &[String],
        range: (u64, u32),
    ) -> Result<crate::session_view::types::InteractionValueChunk, ViewError> {
        if interaction.conversation_id == self.conversation_id {
            let inner = self.clone();
            let interaction = interaction.clone();
            let path = path.to_vec();
            return tokio::task::spawn_blocking(move || {
                inner.interaction_value_read(&interaction, &path, range.0, range.1)
            })
            .await
            .map_err(failed)?;
        }
        self.inspect_nested_interaction(interaction, async |peer| {
            peer.interaction_value_read(interaction, path, range.0, range.1)
                .await
        })
        .await
    }

    pub(crate) async fn checkpoint_page_async(
        self: &std::sync::Arc<Self>,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::checkpoint::CheckpointPage, ViewError> {
        validate_checkpoint_bounds(domain, &[], offset)?;
        if limit == 0 || limit > 32 {
            return Err(ViewError::InvalidRequest {
                message: "invalid checkpoint page item bound".into(),
            });
        }
        let inner = self.clone();
        let cut = cut.clone();
        let domain = domain.to_owned();
        tokio::task::spawn_blocking(move || inner.checkpoint_page(&cut, &domain, offset, limit))
            .await
            .map_err(failed)?
    }

    pub(crate) async fn checkpoint_value_read_async(
        self: &std::sync::Arc<Self>,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        item_offset: u64,
        path: &[String],
        range: (u64, u32),
    ) -> Result<super::checkpoint::CheckpointValueChunk, ViewError> {
        validate_checkpoint_bounds(domain, path, range.0)?;
        if item_offset > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX
            || range.1 == 0
            || range.1 > 65_536
            || range
                .0
                .checked_add(u64::from(range.1))
                .is_none_or(|end| end > rustx_observation::content::CONTENT_SAFE_INTEGER_MAX)
        {
            return Err(ViewError::InvalidRequest {
                message: "invalid checkpoint byte range".into(),
            });
        }
        let inner = self.clone();
        let cut = cut.clone();
        let domain = domain.to_owned();
        let path = path.to_vec();
        tokio::task::spawn_blocking(move || {
            inner.checkpoint_value_read(&cut, &domain, item_offset, &path, range.0, range.1)
        })
        .await
        .map_err(failed)?
    }

    pub(super) fn reserve_inspection(
        &self,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, ViewError> {
        self.inspection_capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| ViewError::ObservationCapacityExceeded)
    }
    async fn durable_agent_checkpoint(
        &self,
        agent: &super::snapshot::ViewAgent,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<ViewCheckpoint, ViewError> {
        let registry = self.agent_registry()?.clone();
        let captured = agent.clone();
        let checkpoint = physical_read(permit, move || {
            let host = durable_host(&registry, &captured.activation_id)?;
            let mut checkpoint = host.inner.checkpoint()?;
            if checkpoint.snapshot.conversation_id != captured.child_conversation_id
                || checkpoint.read_cut.conversation_id != captured.child_conversation_id
                || checkpoint.read_cut.activation_id.is_some()
            {
                return Err(ViewError::ReadCutExpired);
            }
            checkpoint.read_cut.activation_id = Some(captured.activation_id);
            Ok(checkpoint)
        })
        .await?;
        let current = self.child_view(&agent.agent_id)?;
        if current.activation_id != agent.activation_id
            || current.child_conversation_id != checkpoint.snapshot.conversation_id
        {
            return Err(ViewError::ReadCutExpired);
        }
        Ok(checkpoint)
    }
    pub(crate) async fn agent_content_read(
        &self,
        id: &AgentId,
        reference: &rustx_observation::content::ContentRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<rustx_observation::content::ContentChunk, ViewError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            if reference.conversation_id != agent.child_conversation_id {
                return Err(ViewError::ContentSourceUnavailable);
            }
            if !matches!(
                reference.source,
                rustx_observation::content::ContentSource::LivePublicationPrefix { .. }
            ) {
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let reference = reference.clone();
                let chunk = physical_read(permit, move || {
                    let store = registry
                        .transcript_store(&activation)
                        .map_err(|error| failed(format!("{error:?}")))?;
                    store
                        .content_read(&reference, offset, max_bytes)
                        .map_err(ViewError::content_read_error)
                })
                .await?;
                let current = self.child_view(id)?;
                if current.activation_id != agent.activation_id
                    || current.child_conversation_id != agent.child_conversation_id
                {
                    return Err(ViewError::ReadCutExpired);
                }
                return Ok(chunk);
            }
            if matches!(
                agent.state,
                crate::runtime::subagent::AgentState::Inactive
                    | crate::runtime::subagent::AgentState::Unavailable
            ) {
                return Err(ViewError::ContentSourceUnavailable);
            }
            let path = self
                .agent_registry()?
                .agent_inspection_path(id)
                .ok_or(ViewError::ContentSourceUnavailable)?;
            let mut peer = Peer::open(
                path,
                &agent.child_conversation_id,
                &agent.activation_id,
                permit,
            )
            .await?;
            let request_id = peer.next_id();
            let result = peer
                .request(InspectionQuery::ContentRead {
                    id: request_id,
                    content_ref: reference.clone(),
                    offset,
                    max_bytes,
                })
                .await?;
            if self.child_view(id)?.activation_id != agent.activation_id {
                return Err(ViewError::ReadCutExpired);
            }
            match result {
                InspectionAnswer::ContentChunk { chunk } => Ok(chunk),
                _ => Err(failed("unexpected content response")),
            }
        })
        .await
        .map_err(|_| failed("total content read deadline exhausted"))?
    }
    pub(crate) async fn agent_checkpoint_value_read(
        &self,
        id: &AgentId,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        item_offset: u64,
        path: &[String],
        range: (u64, u32),
    ) -> Result<super::checkpoint::CheckpointValueChunk, ViewError> {
        let (offset, max_bytes) = range;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            if cut.conversation_id != agent.child_conversation_id
                || cut.activation_id.as_ref() != Some(&agent.activation_id)
            {
                return Err(ViewError::ReadCutExpired);
            }
            let mut native_cut = cut.clone();
            if historical_selection(&native_cut, domain)
                || matches!(
                    agent.state,
                    crate::runtime::subagent::AgentState::Inactive
                        | crate::runtime::subagent::AgentState::Unavailable
                )
            {
                native_cut.activation_id = None;
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let domain = domain.to_owned();
                let path = path.to_vec();
                let mut chunk = physical_read(permit, move || {
                    cold_agent_value_read(
                        &registry,
                        &activation,
                        &native_cut,
                        &domain,
                        item_offset,
                        &path,
                        (offset, max_bytes),
                    )
                })
                .await?;
                let current = self.child_view(id)?;
                if current.activation_id != agent.activation_id
                    || current.child_conversation_id != agent.child_conversation_id
                {
                    return Err(ViewError::ReadCutExpired);
                }
                chunk.cut.activation_id = Some(agent.activation_id);
                return Ok(chunk);
            }
            let endpoint = self
                .agent_registry()?
                .agent_inspection_path(id)
                .ok_or_else(|| failed("live domain value source unavailable"))?;
            let mut peer = Peer::open(
                endpoint,
                &agent.child_conversation_id,
                &agent.activation_id,
                permit,
            )
            .await?;
            let request_id = peer.next_id();
            let result = peer
                .request(InspectionQuery::CheckpointValueRead {
                    id: request_id,
                    cut: native_cut,
                    domain: domain.into(),
                    item_offset,
                    path: path.to_vec(),
                    offset,
                    max_bytes,
                })
                .await?;
            if self.child_view(id)?.activation_id != agent.activation_id {
                return Err(ViewError::ReadCutExpired);
            }
            match result {
                InspectionAnswer::CheckpointValueChunk { chunk } => {
                    peer.validate_cut(&chunk.cut)?;
                    Ok(chunk)
                }
                _ => Err(failed("unexpected domain value response")),
            }
        })
        .await
        .map_err(|_| failed("total domain value deadline exhausted"))?
    }

    pub(crate) async fn agent_checkpoint_page(
        &self,
        id: &AgentId,
        cut: &crate::observation::cut::ViewSources,
        domain: &str,
        offset: u64,
        limit: usize,
    ) -> Result<super::checkpoint::CheckpointPage, ViewError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            if cut.conversation_id != agent.child_conversation_id
                || cut.activation_id.as_ref() != Some(&agent.activation_id)
            {
                return Err(ViewError::ReadCutExpired);
            }
            let mut native_cut = cut.clone();
            if historical_selection(&native_cut, domain)
                || matches!(
                    agent.state,
                    crate::runtime::subagent::AgentState::Inactive
                        | crate::runtime::subagent::AgentState::Unavailable
                )
            {
                native_cut.activation_id = None;
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let domain = domain.to_owned();
                let mut page = physical_read(permit, move || {
                    cold_agent_page(&registry, &activation, &native_cut, &domain, offset, limit)
                })
                .await?;
                let current = self.child_view(id)?;
                if current.activation_id != agent.activation_id
                    || current.child_conversation_id != agent.child_conversation_id
                {
                    return Err(ViewError::ReadCutExpired);
                }
                page.read_cut.activation_id = Some(agent.activation_id.clone());
                return Ok(page);
            }
            let path = self
                .agent_registry()?
                .agent_inspection_path(id)
                .ok_or_else(|| failed("live page source unavailable"))?;
            let mut peer = Peer::open(
                path,
                &agent.child_conversation_id,
                &agent.activation_id,
                permit,
            )
            .await?;
            let request_id = peer.next_id();
            let result = peer
                .request(InspectionQuery::CheckpointPageGet {
                    id: request_id,
                    cut: native_cut,
                    domain: domain.into(),
                    offset,
                    limit,
                })
                .await?;
            if self.child_view(id)?.activation_id != agent.activation_id {
                return Err(ViewError::ReadCutExpired);
            }
            match result {
                InspectionAnswer::CheckpointPage { page } => {
                    peer.validate_cut(&page.read_cut)?;
                    Ok(page)
                }
                _ => Err(failed("unexpected page response")),
            }
        })
        .await
        .map_err(|_| failed("total page read deadline exhausted"))?
    }

    pub(crate) async fn agent_workflow_trace_node(
        &self,
        id: &AgentId,
        cut: &crate::observation::cut::ViewSources,
        instance: rustx_transcript::runtime::workflow::WorkflowNodeInstance,
    ) -> Result<Option<rustx_session::observation::WorkflowTraceNode>, ViewError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        tokio::time::timeout_at(deadline, async {
            let permit = self.reserve_inspection()?;
            let agent = self.child_view(id)?;
            if cut.conversation_id != agent.child_conversation_id
                || cut.activation_id.as_ref() != Some(&agent.activation_id)
            {
                return Err(ViewError::ReadCutExpired);
            }
            if instance.block.run.conversation_id != agent.child_conversation_id {
                return Err(ViewError::InvalidRequest {
                    message: "workflow node belongs to another conversation".into(),
                });
            }
            let mut native_cut = cut.clone();
            let durable_trace = native_cut.source_cut.is_some();
            if durable_trace
                || matches!(
                    agent.state,
                    crate::runtime::subagent::AgentState::Inactive
                        | crate::runtime::subagent::AgentState::Unavailable
                )
            {
                native_cut.activation_id = None;
                let registry = self.agent_registry()?.clone();
                let activation = agent.activation_id.clone();
                let node = physical_read(permit, move || {
                    if durable_trace {
                        let store = registry
                            .transcript_store(&activation)
                            .map_err(|_| ViewError::ContentSourceUnavailable)?;
                        return super::trace_observation::history_workflow_node(
                            &store,
                            &native_cut,
                            &instance,
                        );
                    }
                    let host = durable_host(&registry, &activation)?;
                    host.inner.workflow_trace_node(&native_cut, &instance)
                })
                .await?;
                let current = self.child_view(id)?;
                if current.activation_id != agent.activation_id
                    || current.child_conversation_id != agent.child_conversation_id
                {
                    return Err(ViewError::ReadCutExpired);
                }
                return Ok(node);
            }
            let path = self
                .agent_registry()?
                .agent_inspection_path(id)
                .ok_or_else(|| failed("live workflow node source unavailable"))?;
            let mut peer = Peer::open(
                path,
                &agent.child_conversation_id,
                &agent.activation_id,
                permit,
            )
            .await?;
            let request_id = peer.next_id();
            let result = peer
                .request(InspectionQuery::WorkflowTraceNode {
                    id: request_id,
                    cut: native_cut,
                    instance,
                })
                .await?;
            let current = self.child_view(id)?;
            if current.activation_id != agent.activation_id
                || current.child_conversation_id != agent.child_conversation_id
            {
                return Err(ViewError::ReadCutExpired);
            }
            match result {
                InspectionAnswer::WorkflowTraceNode { node } => {
                    if node.as_ref().is_some_and(|node| {
                        node.instance.block.run.conversation_id != agent.child_conversation_id
                    }) {
                        return Err(failed("workflow node changed native conversation identity"));
                    }
                    Ok(node)
                }
                _ => Err(failed("unexpected workflow node response")),
            }
        })
        .await
        .map_err(|_| failed("total workflow node read deadline exhausted"))?
    }

    pub(crate) async fn agent_observe(
        &self,
        id: &AgentId,
        after: Option<AgentObservationCursor>,
    ) -> Result<AgentObservation, ViewError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        self.agent_observe_with_deadline(id, after, deadline).await
    }
    pub(crate) async fn agent_observe_with_deadline(
        &self,
        id: &AgentId,
        after: Option<AgentObservationCursor>,
        deadline: tokio::time::Instant,
    ) -> Result<AgentObservation, ViewError> {
        if tokio::time::Instant::now() >= deadline {
            return Err(failed("total observation deadline exhausted"));
        }
        let result =
            tokio::time::timeout_at(deadline, self.agent_observe_until(id, after, deadline))
                .await
                .map_err(|_| failed("total observation deadline exhausted"))?;
        if tokio::time::Instant::now() >= deadline {
            return Err(failed("total observation deadline exhausted"));
        }
        result
    }
    async fn agent_observe_until(
        &self,
        id: &AgentId,
        after: Option<AgentObservationCursor>,
        deadline: tokio::time::Instant,
    ) -> Result<AgentObservation, ViewError> {
        let permit = self.reserve_inspection()?;
        let registry = self.agent_registry()?;
        let mut agent = self.child_view(id)?;
        if agent.state == crate::runtime::subagent::AgentState::Admitting {
            tokio::time::timeout_at(
                deadline,
                registry.wait_for_agent_state(id, |state| {
                    state != crate::runtime::subagent::AgentState::Admitting
                }),
            )
            .await
            .map_err(|_| failed("activation admission deadline exhausted"))?
            .ok_or_else(|| ViewError::UnknownAgent {
                agent_id: id.clone(),
            })?;
            agent = self.child_view(id)?;
        }
        let activation_id = agent.activation_id.clone();
        let conversation_id = agent.child_conversation_id.clone();
        let durable = matches!(
            agent.state,
            crate::runtime::subagent::AgentState::Inactive
                | crate::runtime::subagent::AgentState::Unavailable
        );
        let source = if durable {
            ObservationSource::DurableOnly
        } else {
            ObservationSource::Live
        };
        let resync = |reason: &str| AgentObservation::ResyncRequired {
            agent_id: id.clone(),
            conversation_id: conversation_id.clone(),
            activation_id: activation_id.clone(),
            source,
            reason: reason.into(),
        };
        if let Some(cursor) = &after {
            if cursor.agent_id != *id
                || cursor.conversation_id != conversation_id
                || cursor.activation_id != activation_id
            {
                return Ok(resync("activation or observation domain changed"));
            }
            if durable {
                return Ok(resync(
                    "live source ended; reopen retained authoritative history",
                ));
            }
        }
        let observation = if durable {
            Ok(AgentObservation::Checkpoint {
                agent_id: id.clone(),
                conversation_id: conversation_id.clone(),
                activation_id: activation_id.clone(),
                source,
                cursor: None,
                checkpoint: Box::new(self.durable_agent_checkpoint(&agent, permit).await?),
            })
        } else {
            match registry.agent_inspection_path(id) {
                Some(path) => {
                    live_observation(id, &conversation_id, &activation_id, path, after, permit)
                        .await
                }
                None => Err(failed("live inspection source unavailable")),
            }
        };
        let current = self.child_view(id)?;
        if current.activation_id != activation_id {
            return Ok(resync("activation changed during observation"));
        }
        // A child may seal and close its inspection socket during an admitted
        // read. Only the Registry's actual terminal owner state authorizes the
        // switch to retained history; a transport failure alone never does.
        if !durable
            && matches!(
                current.state,
                crate::runtime::subagent::AgentState::Inactive
                    | crate::runtime::subagent::AgentState::Unavailable
            )
            && matches!(
                &observation,
                Ok(_) | Err(ViewError::ObservationUnavailable { .. })
            )
        {
            return Ok(AgentObservation::ResyncRequired {
                agent_id: id.clone(),
                conversation_id,
                activation_id,
                source: ObservationSource::DurableOnly,
                reason: "live source ended during observation".into(),
            });
        }
        observation
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn identity_response(
        id: RequestId,
        conversation_id: ConversationId,
        activation_id: SubagentId,
    ) -> Vec<u8> {
        let response = InspectionReply {
            id,
            result: Some(InspectionAnswer::Identity {
                attachment_id: super::super::types::AttachmentId::new("inspection-fixture"),
                conversation_id,
                agent_id: AgentId::new("agent-fixture"),
                activation_id: Some(activation_id),

                read_only: true,
            }),
            error: None,
        };
        let mut response = serde_json::to_vec(&response).unwrap();
        response.push(b'\n');
        assert!(response.len() < 4096);
        response
    }

    #[tokio::test(start_paused = true)]
    async fn t20_real_unix_initialize_and_checkpoint_share_one_absolute_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("deadline.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let conversation = ConversationId::new("conv_01900000-0000-7000-8000-000000000096");
        let activation = SubagentId::new("sub_01900000-0000-7000-8000-000000000096");
        let response_conversation = conversation.clone();
        let response_activation = activation.clone();
        let (initialized, initialized_rx) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let (checkpoint, checkpoint_rx) = tokio::sync::oneshot::channel();
        // Keep the test clock under explicit control while real Unix readiness
        // is pending. Scheduling never advances the deadline by itself.
        let clock_guard = tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        });
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut record = String::new();
            stream.read_line(&mut record).await.unwrap();
            let request: InspectionQuery = serde_json::from_str(&record).unwrap();
            assert!(matches!(request, InspectionQuery::Identity { .. }));
            initialized.send(()).unwrap();
            released.await.unwrap();
            stream
                .get_mut()
                .write_all(&identity_response(
                    request.id(),
                    response_conversation,
                    response_activation,
                ))
                .await
                .unwrap();
            record.clear();
            stream.read_line(&mut record).await.unwrap();
            let request: InspectionQuery = serde_json::from_str(&record).unwrap();
            assert!(matches!(request, InspectionQuery::CheckpointGet { .. }));
            checkpoint.send(()).unwrap();
            record.clear();
            assert_eq!(stream.read_line(&mut record).await.unwrap(), 0);
        });
        let capacity = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = capacity.clone().try_acquire_owned().unwrap();
        let start = tokio::time::Instant::now();
        let deadline = start + std::time::Duration::from_secs(15);
        let observing = tokio::spawn(async move {
            tokio::time::timeout_at(deadline, async {
                let mut peer = Peer::open(path, &conversation, &activation, permit).await?;
                peer.checkpoint().await
            })
            .await
        });
        initialized_rx.await.unwrap();
        tokio::time::advance(std::time::Duration::from_secs(10)).await;
        release.send(()).unwrap();
        checkpoint_rx.await.unwrap();
        assert_eq!(
            tokio::time::Instant::now(),
            start + std::time::Duration::from_secs(10)
        );
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
        assert!(observing.await.unwrap().is_err());
        server.await.unwrap();
        assert_eq!(capacity.available_permits(), 1);
        clock_guard.abort();
        assert!(clock_guard.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn t20_cancelled_physical_sql_worker_retains_inspection_capacity_until_exit() {
        let capacity = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = capacity.clone().try_acquire_owned().unwrap();
        let (entered, entered_rx) = tokio::sync::oneshot::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        let waiting = tokio::spawn(physical_read(permit, move || {
            let store = rustx_session::Session::in_memory(ConversationId::new(
                "conv_01900000-0000-7000-8000-000000000098",
            ))
            .unwrap();
            entered.send(()).unwrap();
            release_rx.recv().unwrap();
            store.observation_read_cut().map_err(failed)
        }));
        entered_rx.await.unwrap();
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert_eq!(capacity.available_permits(), 0);
        assert!(capacity.clone().try_acquire_owned().is_err());
        release.send(()).unwrap();
        let reclaimed = capacity.clone().acquire_owned().await.unwrap();
        drop(reclaimed);
        assert_eq!(capacity.available_permits(), 1);
    }

    #[tokio::test]
    async fn t18_real_unix_initialization_rejects_old_activation_and_releases_capacity() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("inspect.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let conversation = ConversationId::new("conv_01900000-0000-7000-8000-000000000099");
        let current = SubagentId::new("sub_01900000-0000-7000-8000-000000000002");
        let old = SubagentId::new("sub_01900000-0000-7000-8000-000000000001");
        let actual_conversation = conversation.clone();
        let actual_activation = current.clone();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut record = String::new();
            stream.read_line(&mut record).await.unwrap();
            let request: InspectionQuery = serde_json::from_str(&record).unwrap();
            assert!(matches!(request, InspectionQuery::Identity { .. }));
            let response = identity_response(request.id(), actual_conversation, actual_activation);
            stream.get_mut().write_all(&response).await.unwrap();
            let mut later = String::new();
            assert_eq!(
                stream.read_line(&mut later).await.unwrap(),
                0,
                "wrong activation closes before checkpoint/subscription"
            );
        });
        let capacity = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
        let permit = capacity.clone().try_acquire_owned().unwrap();
        let result = Peer::open(path, &conversation, &old, permit).await;
        assert!(matches!(
            result,
            Err(ViewError::ObservationUnavailable { .. })
        ));
        task.await.unwrap();
        assert_eq!(capacity.available_permits(), 8);
    }

    #[tokio::test]
    async fn peer_requires_bounded_complete_jsonl_records() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let mut peer = Peer {
            stream: BufReader::new(client),
            pending_record: Vec::new(),
            id: 0,
            conversation_id: ConversationId::new("conv_01900000-0000-7000-8000-000000000087"),
            activation_id: SubagentId::new("sub_01900000-0000-7000-8000-000000000002"),
            _permit: std::sync::Arc::new(tokio::sync::Semaphore::new(8))
                .try_acquire_owned()
                .unwrap(),
        };
        server.write_all(b"{\"cut\":1}\n{\"cut\":2}").await.unwrap();
        drop(server);
        assert_eq!(peer.record().await.unwrap(), serde_json::json!({"cut":1}));
        assert!(
            peer.record().await.is_err(),
            "unterminated EOF is never a cut"
        );
    }

    #[tokio::test]
    async fn t08_t12_real_unix_interaction_reads_preserve_bytes_and_fence_source_substitution() {
        use crate::runtime::identity::InteractionId;
        use base64::Engine as _;
        use rustx_events::runtime::interaction::InteractionRef;
        let (client, server) = UnixStream::pair().unwrap();
        let reference = InteractionRef::new(
            ConversationId::new("conv_01900000-0000-7000-8000-000000000087"),
            InteractionId::new("pending-source"),
        );
        let capacity = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let mut peer = Peer {
            stream: BufReader::new(client),
            pending_record: Vec::new(),
            id: 0,
            conversation_id: ConversationId::new("conv_01900000-0000-7000-8000-000000000087"),
            activation_id: SubagentId::new("sub_01900000-0000-7000-8000-000000000002"),
            _permit: capacity.clone().try_acquire_owned().unwrap(),
        };
        let task = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            for replace in [false, true] {
                let mut record = String::new();
                server.read_line(&mut record).await.unwrap();
                let request: InspectionQuery = serde_json::from_str(&record).unwrap();
                let id = request.id();
                let InspectionQuery::InteractionValueRead {
                    mut interaction,
                    path,
                    offset,
                    max_bytes,
                    ..
                } = request
                else {
                    panic!("exact interaction read")
                };
                assert_eq!(offset, 0);
                assert_eq!(max_bytes, 3);
                if replace {
                    interaction.interaction_id = InteractionId::new("different-pending-source");
                }
                let result = InspectionAnswer::InteractionValueChunk(
                    crate::session_view::types::InteractionValueChunk {
                        interaction,
                        path,
                        offset,
                        // Actual UTF-8 may cross the exact byte chunk boundary.
                        bytes_base64: base64::engine::general_purpose::STANDARD
                            .encode(b"\"\xf0\x9f"),
                        readable_end: 6,
                        next_offset: Some(3),
                    },
                );
                let response = InspectionReply {
                    id,
                    result: Some(result),
                    error: None,
                };
                let mut bytes = serde_json::to_vec(&response).unwrap();
                bytes.push(b'\n');
                server.get_mut().write_all(&bytes).await.unwrap();
            }
            let mut record = String::new();
            assert_eq!(server.read_line(&mut record).await.unwrap(), 0);
        });
        let crate::session_view::types::InteractionValueChunk { bytes_base64, .. } = peer
            .interaction_value_read(&reference, &["kind".into(), "arguments".into()], 0, 3)
            .await
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(bytes_base64)
                .unwrap(),
            b"\"\xf0\x9f"
        );
        assert!(matches!(
            peer.interaction_value_read(&reference, &[], 0, 3).await,
            Err(ViewError::ObservationUnavailable { .. })
        ));
        drop(peer);
        task.await.unwrap();
        assert_eq!(capacity.available_permits(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn peer_preserves_partial_record_when_watch_wait_expires() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let mut peer = Peer {
            stream: BufReader::new(client),
            pending_record: Vec::new(),
            id: 0,
            conversation_id: ConversationId::new("conv_01900000-0000-7000-8000-000000000087"),
            activation_id: SubagentId::new("sub_01900000-0000-7000-8000-000000000002"),
            _permit: std::sync::Arc::new(tokio::sync::Semaphore::new(8))
                .try_acquire_owned()
                .unwrap(),
        };
        server.write_all(b"{\"cut\":").await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(10), peer.record())
                .await
                .is_err()
        );
        server.write_all(b"1}\n{\"cut\":2}\n").await.unwrap();
        assert_eq!(peer.record().await.unwrap(), serde_json::json!({"cut": 1}));
        assert_eq!(peer.record().await.unwrap(), serde_json::json!({"cut": 2}));
    }

    #[tokio::test]
    async fn peer_refuses_oversized_native_records_before_deserialization() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let writing = tokio::spawn(async move {
            let bytes =
                vec![b'x'; super::super::inspection::socket::INSPECTION_MAX_RECORD_BYTES + 2];
            let _ = server.write_all(&bytes).await;
        });
        let mut peer = Peer {
            stream: BufReader::new(client),
            pending_record: Vec::new(),
            id: 0,
            conversation_id: ConversationId::new("conv_01900000-0000-7000-8000-000000000087"),
            activation_id: SubagentId::new("sub_01900000-0000-7000-8000-000000000002"),
            _permit: std::sync::Arc::new(tokio::sync::Semaphore::new(8))
                .try_acquire_owned()
                .unwrap(),
        };
        assert!(
            matches!(peer.record().await, Err(ViewError::ObservationUnavailable { message }) if message.contains("exceeds native bound"))
        );
        drop(peer);
        writing.await.unwrap();
    }
}
