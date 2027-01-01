use super::CatalogDocument;
use rustx_session::sqlite::canonical::ForkEditor;

#[derive(Default)]
pub(super) struct LineageFiles<'a> {
    pub artifacts: Option<&'a crate::tools::artifacts::ArtifactStore>,
    pub editor: Option<ForkEditor>,
}

use rustx_session::lineage_remap;

pub(crate) fn remap_seed(
    destination: &ConversationId,
    canonical: &[MessageBlock],
    completed_responses: &[rustx_session::response::CompletedResponseProvenance],
    turns: &[rustx_session::reading::TurnReadingProvenance],
    raw_tool_arguments: &[rustx_session::CanonicalRawToolArguments],
) -> Result<LineageSeed, SessionError> {
    lineage_remap::remap_seed(
        destination,
        canonical,
        completed_responses,
        turns,
        raw_tool_arguments,
    )
    .map_err(|error| SessionError::Seed {
        detail: error.to_string(),
    })
}

use super::LineageSide;
use super::SessionCatalog;
use super::SessionError;
use super::SessionNode;
use super::SessionNodeOrigin;
use super::SessionPersistentState;
use super::SessionSnapshot;
use super::creation::{create_fork_allocation, initialize_database};
use super::projection::seed_preview;
use super::uploads;
use crate::runtime::identity::ConversationId;
use crate::runtime::identity::MessageId;
use crate::runtime::identity::SessionId;
use crate::runtime::identity::SessionNodeId;
use rustx_session::LineageSeed;
use rustx_session::reading::LineageReadCut;
use rustx_transcript::message::types::InboundKind;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::message::types::UserContentBlock;
use rustx_transcript::message::types::UserMessageBlock;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub(super) enum Creation {
    Spawn(Box<super::super::fleet::SpawnOrigin>),
    Fork(uuid::Uuid, Box<super::ForkSource>),
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedLineage {
    pub(super) creation: Option<Creation>,
    pub(super) fork_marker: Option<PathBuf>,
    pub(crate) start_hooks: bool,
    pub(crate) dynamic_tools: Vec<crate::tools::host::HostToolDefinition>,
    pub(crate) uploads: uploads::UploadRegistry,
    pub(crate) session_id: SessionId,
    pub(crate) node_id: SessionNodeId,
    pub(crate) conversation_id: ConversationId,
    pub(crate) state: SessionPersistentState,
    pub(crate) workspace_id: Option<uuid::Uuid>,
    pub(crate) name: Option<String>,
    pub(crate) generated_title: Option<super::SessionGeneratedTitle>,
    pub(crate) display_preview: Option<String>,
    pub(crate) database_path: PathBuf,
    pub(crate) allocation_path: PathBuf,
}

pub(super) fn lineage_of(
    document: &CatalogDocument,
    session_id: &SessionId,
    node_id: &SessionNodeId,
) -> Result<(SessionId, SessionNode, SessionPersistentState), SessionError> {
    let session =
        document
            .sessions
            .get(session_id)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: session_id.clone(),
            })?;
    let node = session
        .tree
        .nodes
        .get(node_id)
        .ok_or_else(|| SessionError::UnknownNode {
            session_id: session.id.clone(),
            node_id: node_id.clone(),
        })?;
    Ok((session.id.clone(), node.clone(), session.state.clone()))
}

impl SessionCatalog {
    pub(crate) fn prepare_session(
        &self,
        template: &SessionPersistentState,
        seed: &[MessageBlock],
    ) -> Result<PreparedLineage, SessionError> {
        self.prepare_session_for(template, seed, None)
    }

    pub(crate) fn prepare_session_for(
        &self,
        template: &SessionPersistentState,
        seed: &[MessageBlock],
        session: Option<&SessionId>,
    ) -> Result<PreparedLineage, SessionError> {
        let (session_id, node_id, conversation_id) = self.allocate_ids_for(session)?;
        self.prepare_session_with_ids(
            template,
            session_id,
            node_id,
            conversation_id,
            LineageSeed::history(seed.to_vec()),
            None,
        )
    }

    pub(crate) fn prepare_projection_fork(
        &self,
        template: &SessionPersistentState,
        source: &LineageReadCut,
    ) -> Result<PreparedLineage, SessionError> {
        self.prepare_copy(template, source, None, LineageSide::Before, &[])
    }

    fn prepare_copy(
        &self,
        template: &SessionPersistentState,
        source: &LineageReadCut,
        boundary: Option<&MessageId>,
        side: LineageSide,
        editor: &[UserContentBlock],
    ) -> Result<PreparedLineage, SessionError> {
        let (session_id, node_id, conversation_id) = self.allocate_ids()?;
        let seed = lineage_cut(&conversation_id, source, boundary, side)?;
        let (artifacts, uploads) = self.lineage_files(source, &seed, editor)?;
        let mut prepared = self.prepare_session_with_ids(
            template,
            session_id,
            node_id,
            conversation_id,
            seed,
            Some(LineageFiles {
                artifacts: artifacts.as_ref(),
                editor: (!editor.is_empty()).then(|| ForkEditor {
                    source: source.conversation_id.clone(),
                    blocks: editor.to_vec(),
                }),
            }),
        )?;
        prepared.uploads = uploads;
        Ok(prepared)
    }

    pub(crate) fn prepare_fork_session(
        &self,
        template: &SessionPersistentState,
        source: &LineageReadCut,
        message_id: &MessageId,
        side: LineageSide,
    ) -> Result<
        (
            PreparedLineage,
            Vec<rustx_transcript::message::types::UserContentBlock>,
        ),
        SessionError,
    > {
        let (_, editor_content) = editor_at_boundary(source, message_id, side)?;
        let prepared =
            self.prepare_copy(template, source, Some(message_id), side, &editor_content)?;
        Ok((prepared, editor_content))
    }

    #[cfg(test)]
    pub(crate) fn prepare_tree_node(
        &self,
        session_id: &SessionId,
        template: &SessionPersistentState,
        source: &LineageReadCut,
        message_id: &MessageId,
        side: LineageSide,
    ) -> Result<
        (
            PreparedLineage,
            Vec<rustx_transcript::message::types::UserContentBlock>,
        ),
        SessionError,
    > {
        self.snapshot(session_id)?;
        let (selected, _) = editor_at_boundary(source, message_id, side)?;
        let anchor = source.branch_anchor(selected, side == LineageSide::After);
        let (prepared, editor) = self.prepare_branch(session_id, template, &anchor, side)?;
        rustx_session::Session::commit_branch(
            &prepared.database_path,
            &prepared.conversation_id,
            &anchor,
            rustx_session::sqlite::tree::BranchCommit::Fixture(None),
        )
        .map_err(SessionError::Store)?;
        Ok((prepared, editor))
    }

    pub(crate) fn branch_draft(
        source: &rustx_session::reading::BranchAnchor,
        correlation: String,
        replacement: Option<String>,
    ) -> Result<rustx_session::InboundDraft, SessionError> {
        let mut content = editor_for(&source.message, LineageSide::Before)?;
        if let Some(text) = replacement {
            let index = content
                .iter()
                .position(|block| matches!(block, UserContentBlock::Text(_)))
                .unwrap_or(0);
            content.retain(|block| !matches!(block, UserContentBlock::Text(_)));
            if !text.trim().is_empty() {
                content.insert(
                    index,
                    UserContentBlock::Text(rustx_transcript::message::content::TextBlock { text }),
                );
            }
        }
        if content.is_empty() {
            return Err(SessionError::Store(rustx_session::StoreError::EmptyContent));
        }
        Ok(rustx_session::InboundDraft {
            message_id: None,
            source: rustx_transcript::message::types::UserSource::Human,
            kind: InboundKind::Message,
            content,
            timestamp: chrono::Utc::now(),
            correlation: Some(correlation),
        })
    }

    pub(crate) fn prepare_branch(
        &self,
        session_id: &SessionId,
        template: &SessionPersistentState,
        source: &rustx_session::reading::BranchAnchor,
        side: LineageSide,
    ) -> Result<(PreparedLineage, Vec<UserContentBlock>), SessionError> {
        self.snapshot(session_id)?;
        let editor_content = editor_for(&source.message, side)?;
        let mut chosen = None;
        for _ in 0..16 {
            let node_id = SessionNodeId::from_uuid(self.identities.next_uuid())
                .map_err(|detail| SessionError::Catalog { detail })?;
            let uuid = self.identities.next_uuid();
            if !crate::runtime::identity::is_uuid_v7(uuid) {
                return Err(SessionError::Catalog {
                    detail: "expected UUIDv7".into(),
                });
            }
            let conversation_id = ConversationId::from_uuid(uuid)
                .map_err(|detail| SessionError::Catalog { detail })?;
            let allocation_path = self.allocation_path(session_id, &conversation_id);
            if self
                .validate_new_node_identity(&node_id, &conversation_id)
                .is_ok()
                && self
                    .reject_pending_identity(session_id, &node_id, &conversation_id)
                    .is_ok()
                && !allocation_path.exists()
            {
                let reservation = self.product.reserve_conversation(&conversation_id);
                match reservation {
                    Ok(_reservation) => {
                        chosen = Some((node_id, conversation_id, allocation_path));
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(SessionError::Io {
                            path: self.product.root().join("conversation-reservations"),
                            detail: error.to_string(),
                        });
                    }
                }
            }
        }
        let (node_id, conversation_id, allocation_path) =
            chosen.ok_or_else(|| SessionError::Catalog {
                detail: "identity reservation exhausted".into(),
            })?;
        let prepared = PreparedLineage {
            creation: None,
            fork_marker: None,
            start_hooks: false,
            dynamic_tools: Vec::new(),
            uploads: uploads::UploadRegistry::default(),
            session_id: session_id.clone(),
            node_id,
            conversation_id,
            state: template.clone(),
            workspace_id: None,
            name: None,
            generated_title: None,
            display_preview: None,
            database_path: self.database_path(session_id),
            allocation_path,
        };
        create_fork_allocation(
            &self.product,
            &prepared.database_path,
            &prepared.allocation_path,
        )?;
        Ok((prepared, editor_content))
    }

    pub(super) fn prepare_session_with_ids(
        &self,
        template: &SessionPersistentState,
        session_id: SessionId,
        node_id: SessionNodeId,
        conversation_id: ConversationId,
        seed: LineageSeed,
        files: Option<LineageFiles<'_>>,
    ) -> Result<PreparedLineage, SessionError> {
        self.reject_pending_identity(&session_id, &node_id, &conversation_id)?;
        self.validate_new_session_identity(&session_id, &node_id, &conversation_id)?;
        crate::runtime::local_storage::logical_operations::record_session_allocation_mkdir();
        fs::create_dir(self.root.join(session_id.as_str())).map_err(|error| {
            SessionError::Catalog {
                detail: format!("cannot reserve Session identity: {error}"),
            }
        })?;
        let database_path = self.database_path(&session_id);
        let allocation_path = self.allocation_path(&session_id, &conversation_id);
        let mut prepared = PreparedLineage {
            creation: None,
            fork_marker: None,
            start_hooks: false,
            dynamic_tools: Vec::new(),
            uploads: uploads::UploadRegistry::default(),
            session_id,
            node_id,
            conversation_id,
            state: template.clone(),
            workspace_id: None,
            name: None,
            generated_title: None,
            display_preview: seed_preview(&seed),
            database_path,
            allocation_path,
        };
        if files.is_some() {
            match self.begin_copy(&prepared.session_id) {
                Ok(path) => prepared.fork_marker = Some(path),
                Err(error) => {
                    self.discard_private_session_id(&prepared.session_id)?;
                    return Err(error);
                }
            }
            crate::runtime::process_death::reach("after:reserve_fork");
        }
        if let Err(error) = initialize_database(
            &self.product,
            &prepared.database_path,
            &prepared.allocation_path,
            &prepared.conversation_id,
            seed,
            files.unwrap_or_default(),
        ) {
            self.discard_prepared_session(&prepared)?;
            return Err(error);
        }
        Ok(prepared)
    }

    /// Publishes a prepared independent Session and makes it active.
    ///
    /// The `publish_session` process-death boundaries bracket the **catalog
    /// visibility commit** — the atomic rename inside [`Self::commit`] — and
    /// nothing else. The destination database was already seeded by
    /// `prepare_*`, so the two sides are exactly the two durable worlds a
    /// crash can leave: a seeded destination the catalog does not name (the
    /// source lineage is still active and the seed is an inert orphan), or a
    /// catalog that names the complete new lineage. There is no third state.
    pub(crate) fn publish_session(
        &mut self,
        prepared: &PreparedLineage,
        origin: SessionNodeOrigin,
    ) -> Result<SessionSnapshot, SessionError> {
        let session_id = prepared.session_id.clone();
        let mut next = self.build_session_document(prepared, origin)?;
        match &prepared.creation {
            Some(Creation::Spawn(spawn)) => next.record_spawn(spawn, prepared)?,
            Some(Creation::Fork(operation, source)) => {
                if let Some(name) = source.child_name(&self.document) {
                    next.sessions.get_mut(&session_id).expect("new fork").name = Some(name);
                }
                let existing = next.forks.insert(
                    *operation,
                    super::fork::ForkReceipt {
                        source: source.as_ref().clone(),
                        target: session_id.clone(),
                    },
                );
                if existing.is_some() {
                    return Err(SessionError::Catalog {
                        detail: "Fork already committed".into(),
                    });
                }
            }
            None => {}
        }
        crate::runtime::process_death::reach("before:publish_session");
        self.commit(next)?;
        crate::runtime::process_death::reach("after:publish_session");
        if let Err(error) = prepared.finish_copy() {
            tracing::warn!(%session_id, %error, "Committed fork marker awaits cleanup");
        }
        self.snapshot(&session_id)
    }

    #[cfg(test)]
    pub(crate) fn publish_node(
        &mut self,
        session_id: &SessionId,
        prepared: &PreparedLineage,
        parent: SessionNodeId,
        origin: SessionNodeOrigin,
    ) -> Result<SessionSnapshot, SessionError> {
        let child = rustx_session::Session::open_bound_existing(
            prepared.conversation_id.clone(),
            &prepared.database_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .map_err(SessionError::Store)?;
        self.commit_node(
            session_id,
            prepared,
            parent,
            origin,
            None,
            BranchWrite::Reserved {
                child: std::sync::Arc::new(child),
                input: None,
            },
        )
        .map(|(session, _)| session)
    }

    pub(crate) fn commit_node(
        &mut self,
        session_id: &SessionId,
        prepared: &PreparedLineage,
        parent: SessionNodeId,
        origin: SessionNodeOrigin,
        ownership_generation: Option<&str>,
        write: BranchWrite,
    ) -> Result<(SessionSnapshot, Option<rustx_session::AcceptedInbound>), SessionError> {
        self.require_unbound(session_id)?;
        if let Some(expected) = ownership_generation {
            self.check_branch_source(session_id, &parent, expected)?;
        }
        let next = self.build_node_document(session_id, prepared, parent, origin)?;
        crate::runtime::process_death::reach("before:publish_node");
        let accepted = self.commit_tree(session_id, next, Some(&prepared.node_id), |tree| {
            match write {
                BranchWrite::New { anchor, input } => rustx_session::Session::commit_branch(
                    &prepared.database_path,
                    &prepared.conversation_id,
                    &anchor,
                    rustx_session::sqlite::tree::BranchCommit::Publish {
                        update: tree,
                        input: input.map(Box::new),
                    },
                ),
                BranchWrite::Reserved { child, input } => child.publish_tree(tree, input),
            }
            .map_err(SessionError::Store)
        })?;
        crate::runtime::process_death::reach("after:publish_node");
        Ok((self.snapshot(session_id)?, accepted))
    }
}

pub(crate) enum BranchWrite {
    New {
        anchor: Box<rustx_session::reading::BranchAnchor>,
        input: Option<rustx_session::InboundDraft>,
    },
    Reserved {
        child: std::sync::Arc<rustx_session::Session>,
        input: Option<rustx_session::InboundDraft>,
    },
}

fn editor_at_boundary(
    source: &LineageReadCut,
    id: &MessageId,
    side: LineageSide,
) -> Result<(usize, Vec<UserContentBlock>), SessionError> {
    let unknown = || SessionError::UnknownBoundary {
        message_id: id.clone(),
    };
    let index = source
        .canonical
        .iter()
        .rposition(|message| message.id() == id)
        .ok_or_else(unknown)?;
    Ok((index, editor_for(&source.canonical[index], side)?))
}

fn editor_for(
    message: &MessageBlock,
    side: LineageSide,
) -> Result<Vec<UserContentBlock>, SessionError> {
    let editor = match (side, message) {
        (LineageSide::Before, MessageBlock::User(user)) if user.kind == InboundKind::Message => {
            restorable_editor_content(user)?
        }
        (LineageSide::After, MessageBlock::Assistant(_)) => Vec::new(),
        _ => {
            return Err(SessionError::UnknownBoundary {
                message_id: message.id().clone(),
            });
        }
    };
    Ok(editor)
}

fn restorable_editor_content(
    user: &UserMessageBlock,
) -> Result<Vec<UserContentBlock>, SessionError> {
    if user.content.iter().any(|content| {
        !matches!(
            content,
            UserContentBlock::Text(_) | UserContentBlock::UploadedFile(_)
        )
    }) {
        return Err(SessionError::Seed {
            detail: "fork/tree editor restoration supports human text and Session uploads only"
                .to_owned(),
        });
    }
    Ok(user.content.clone())
}

pub(crate) fn lineage_cut(
    destination: &ConversationId,
    source: &LineageReadCut,
    boundary: Option<&MessageId>,
    side: LineageSide,
) -> Result<LineageSeed, SessionError> {
    let position = |id: &MessageId| {
        source
            .canonical
            .iter()
            .rposition(|message| message.id() == id)
            .ok_or_else(|| SessionError::Seed {
                detail: format!(
                    "the source Surface history names {id}, which its Ledger does not carry"
                ),
            })
    };
    let cut_at = match boundary {
        Some(id) => source.whole_prefix(position(id)? + usize::from(side == LineageSide::After)),
        None => source.canonical.len(),
    };

    let canonical = &source.canonical[..cut_at];
    let referenced: BTreeSet<_> = canonical.iter().map(MessageBlock::id).collect();
    let seed = remap_seed(
        destination,
        canonical,
        &source.completed_responses,
        &source
            .turns
            .iter()
            .filter(|turn| {
                !turn.process_message_ids.is_empty()
                    || boundary.is_none()
                    || turn
                        .preceding_message_id
                        .as_ref()
                        .is_some_and(|id| referenced.contains(id))
            })
            .cloned()
            .collect::<Vec<_>>(),
        &source.raw_tool_arguments,
    )?;
    let projections = inherit_projections(
        destination,
        canonical,
        seed.canonical(),
        &source.projections,
    )?;
    let batches = source
        .adopted_batches
        .iter()
        .take_while(|batch| *batch.end() <= cut_at)
        .cloned()
        .collect();
    seed.with_projections(projections)
        .map(|seed| seed.with_addresses(&source.addresses))
        .and_then(|seed| seed.with_inbound_receipts(&source.inbound_receipts))
        .and_then(|seed| seed.with_child_reports(&source.child_reports))
        .and_then(|seed| seed.with_code_mode_history(&source.code_mode_history))
        .and_then(|seed| seed.with_adopted_batches(batches))
        .map_err(|error| SessionError::Seed {
            detail: error.to_string(),
        })
}

#[allow(clippy::too_many_lines)]
fn inherit_projections(
    destination: &ConversationId,
    originals: &[MessageBlock],
    mapped: &[MessageBlock],
    projections: &rustx_session::projection::LineageProjections,
) -> Result<rustx_session::projection::LineageProjections, SessionError> {
    use rustx_model::context::checkpoint::CheckpointMessage;
    use rustx_model::projected::CanonicalMessageRef;
    let fail = |detail: &str| SessionError::Seed {
        detail: detail.into(),
    };
    let messages: BTreeMap<_, _> = originals
        .iter()
        .zip(mapped)
        .map(|(original, destination)| (original.id(), (original, destination)))
        .collect();
    let mut ids = BTreeMap::new();
    let installation =
        crate::runtime::identity::LineageInstallationId::new(format!("installation:{destination}"));
    let mut fingerprints = BTreeMap::new();
    let mut copied = rustx_session::projection::LineageProjections::default();
    let remap_ref = |reference: &mut CanonicalMessageRef| -> Result<(), SessionError> {
        let (original, message) = messages
            .get(&reference.message_id)
            .ok_or_else(|| fail("missing inherited Original"))?;
        if !reference.matches(original) {
            return Err(fail("changed inherited Original"));
        }
        *reference = CanonicalMessageRef::of(destination, message);
        Ok(())
    };
    for source in projections.iter() {
        let mut checkpoint = source.map_err(|error| fail(&error.to_string()))?;
        if checkpoint.activation.ledger.0 > mapped.len() as u64 {
            continue;
        }
        let original_id = checkpoint.candidate.checkpoint_id.clone();
        ids.entry(original_id.clone()).or_insert_with(|| {
            crate::runtime::identity::CheckpointId::new(format!(
                "{destination}-checkpoint-{}",
                checkpoint.activation.activation.0
            ))
        });
        checkpoint.candidate.prefix_coverage = None;
        checkpoint.candidate.checkpoint_id = ids[&original_id].clone();
        checkpoint.candidate.expected_head = checkpoint
            .candidate
            .expected_head
            .as_ref()
            .map(|id| {
                ids.get(id)
                    .cloned()
                    .ok_or_else(|| fail("missing inherited preceding checkpoint"))
            })
            .transpose()?;
        checkpoint.candidate.read_cut.conversation_id = destination.clone();
        checkpoint.candidate.read_cut.journal = rustx_model::context::resources::JournalFrontier(0);
        checkpoint.candidate.read_cut.transcript =
            rustx_transcript::durable::canonical::TranscriptCursor::new(0);
        checkpoint.candidate.items.remap(
            |item| {
                match &mut item.message {
                    CheckpointMessage::Original(reference) => remap_ref(reference)?,
                    CheckpointMessage::Derived(derived) => {
                        let io = |e: std::io::Error| fail(&e.to_string());
                        derived.sources.remap(remap_ref, io)?;
                        derived.checkpoint_sources.remap(
                            |reference| {
                                let old = reference.checkpoint_id.clone();
                                reference.checkpoint_id =
                                    ids.get(&old).cloned().ok_or_else(|| {
                                        fail("missing inherited checkpoint dependency")
                                    })?;
                                reference.content_digest =
                                    fingerprints.get(&old).cloned().ok_or_else(|| {
                                        fail("out-of-order inherited checkpoint dependency")
                                    })?;
                                reference.conversation_id = destination.clone();
                                Ok(())
                            },
                            io,
                        )?;
                    }
                }
                for source in &mut item.call_sources {
                    remap_ref(&mut source.assistant)?;
                }
                if let Some(call) = &mut item.result_call {
                    call.message.checkpoint_id = checkpoint.candidate.checkpoint_id.clone();
                }
                Ok(())
            },
            |error| fail(&error.to_string()),
        )?;
        checkpoint.fingerprint = checkpoint.candidate.fingerprint();
        fingerprints.insert(original_id, checkpoint.fingerprint.clone());
        checkpoint.activation.checkpoint_id = checkpoint.candidate.checkpoint_id.clone();
        checkpoint.activation.destination_installation = Some(installation.clone());
        copied
            .push(&checkpoint)
            .map_err(|error| fail(&error.to_string()))?;
    }
    Ok(copied)
}
