//! Destination ownership for the managed references in an exact lineage cut.
use super::{
    Arc, BTreeMap, ConversationId, LineageReadCut, LineageSeed, MessageBlock, Path, SessionCatalog,
    SessionError, UserContentBlock,
};
use crate::message::types::AssistantContentBlock;
use crate::runtime::ArtifactId;
use crate::tools::ArtifactStore;
use crate::tools::ToolResultContent;

use crate::tools::{capture, types::ManagedOutputContinuation};

fn bash_capture(message: &MessageBlock) -> Option<(&Path, bool)> {
    let MessageBlock::Tool(tool) = message else {
        return None;
    };
    if tool.tool_id.as_str() != "tool-bash" {
        return None;
    }
    match tool.result.managed_output.as_deref()? {
        ManagedOutputContinuation::Complete { locator } => Some((locator, true)),
        ManagedOutputContinuation::Partial { locator, .. } => Some((locator, false)),
        ManagedOutputContinuation::Unavailable { .. } => None,
    }
}

type CopyResult = Result<(), Box<dyn std::error::Error>>;

fn references(
    messages: &mut [MessageBlock],
    mut visit: impl FnMut(&mut ArtifactId) -> CopyResult,
) -> CopyResult {
    for message in messages {
        match message {
            MessageBlock::User(user) => {
                for block in &mut user.content {
                    match block {
                        UserContentBlock::File(r) => visit(&mut r.artifact_id)?,
                        UserContentBlock::Image(r) => visit(&mut r.artifact_id)?,
                        _ => {}
                    }
                }
            }
            MessageBlock::Assistant(assistant) => {
                for block in &mut assistant.content {
                    if let AssistantContentBlock::Image(r) = block {
                        visit(&mut r.artifact_id)?;
                    }
                }
            }
            MessageBlock::Tool(tool) => {
                if tool.result.artifacts.is_empty()
                    && !tool.result.content.iter().any(|block| {
                        matches!(
                            block,
                            ToolResultContent::File(_) | ToolResultContent::Image(_)
                        )
                    })
                {
                    continue;
                }
                let result = std::sync::Arc::make_mut(&mut tool.result);
                for r in &mut result.artifacts {
                    visit(&mut r.artifact_id)?;
                }
                for block in &mut result.content {
                    match block {
                        ToolResultContent::File(r) => visit(&mut r.artifact_id)?,
                        ToolResultContent::Image(r) => visit(&mut r.artifact_id)?,
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(())
}

fn projected_references(
    checkpoints: &mut [crate::durable::projection::ProjectionCheckpoint],
    mut visit: impl FnMut(&mut ArtifactId) -> CopyResult,
) -> CopyResult {
    use crate::context::checkpoint::CheckpointMessage;
    use crate::model::projected::ProjectedMessage;
    for checkpoint in checkpoints {
        checkpoint.candidate.items.remap(
            |item| -> CopyResult {
                let CheckpointMessage::Derived(derived) = &mut item.message else {
                    return Ok(());
                };
                match &mut derived.message {
                    ProjectedMessage::User { content, .. } => {
                        for block in content {
                            match block {
                                UserContentBlock::File(r) => visit(&mut r.artifact_id)?,
                                UserContentBlock::Image(r) => visit(&mut r.artifact_id)?,
                                _ => {}
                            }
                        }
                    }
                    ProjectedMessage::Assistant { content } => {
                        for block in content {
                            if let AssistantContentBlock::Image(r) = block {
                                visit(&mut r.artifact_id)?;
                            }
                        }
                    }
                    ProjectedMessage::Tool { result, .. } => {
                        for r in &mut result.artifacts {
                            visit(&mut r.artifact_id)?;
                        }
                        for block in &mut result.content {
                            match block {
                                ToolResultContent::File(r) => visit(&mut r.artifact_id)?,
                                ToolResultContent::Image(r) => visit(&mut r.artifact_id)?,
                                _ => {}
                            }
                        }
                    }
                }
                Ok(())
            },
            Into::into,
        )?;
    }
    Ok(())
}

impl SessionCatalog {
    pub(super) fn lineage_artifacts(
        &self,
        source: &LineageReadCut,
        seed: &LineageSeed,
    ) -> Result<Option<ArtifactStore>, SessionError> {
        // Check one frozen record at a time, without duplicating the entire seed.
        let found = |_: &mut ArtifactId| -> CopyResult { Err("artifact reference".into()) };
        if seed.child_reports().is_empty()
            && !seed
                .canonical()
                .iter()
                .any(|message| bash_capture(message).is_some())
            && !seed
                .canonical()
                .iter()
                .any(|message| references(&mut [message.clone()], found).is_err())
            && !seed.projections().iter().any(|checkpoint| {
                checkpoint.map_or(true, |checkpoint| {
                    projected_references(&mut [checkpoint], found).is_err()
                })
            })
        {
            return Ok(None);
        }
        let session = self
            .document
            .sessions
            .values()
            .find(|session| {
                session
                    .nodes
                    .values()
                    .any(|node| node.conversation_id == source.conversation_id)
            })
            .ok_or_else(|| SessionError::Catalog {
                detail: "lineage artifact source is not owned by this catalog".into(),
            })?;
        let allocation = self.allocation_path(&session.id, &source.conversation_id);
        let root = ArtifactStore::session_root(&self.database_path(&session.id));
        let access =
            crate::runtime::local_storage::ConversationAccess::existing(&self.product, &allocation)
                .map_err(|e| SessionError::Io {
                    path: allocation,
                    detail: e.to_string(),
                })?;
        ArtifactStore::new(source.conversation_id.clone(), &root)
            .map(|store| Some(store.with_lifecycle(Some(Arc::new(access)))))
            .map_err(|e| SessionError::Io {
                path: root,
                detail: e.to_string(),
            })
    }
}

pub(super) fn materialize(
    source: &ArtifactStore,
    conversation: &ConversationId,
    root: &Path,
    access: Arc<crate::runtime::local_storage::ConversationAccess>,
    seed: &LineageSeed,
) -> Result<LineageSeed, SessionError> {
    let copy = || -> Result<LineageSeed, Box<dyn std::error::Error>> {
        let destination =
            ArtifactStore::new(conversation.clone(), root)?.with_lifecycle(Some(access));
        let mut canonical = seed.canonical().to_vec();
        let mut projections = crate::durable::projection::LineageProjections::default();
        // Index the frozen seed on disk. Preserve lexical allocation order across
        // canonical and projected references without retaining the ID set in RAM.
        let index = copy_index()?;
        let mut reports = seed.child_reports().clone();
        index_references(&index, seed, &mut canonical)?;
        copy_artifacts(&index, source, &destination)?;
        let mut lookup = index.prepare("SELECT destination FROM copies WHERE source=?1")?;
        let mut remap = |id: &mut ArtifactId| -> CopyResult {
            *id = ArtifactId::new(lookup.query_row([id.as_str()], |row| row.get::<_, String>(0))?);
            Ok(())
        };
        references(&mut canonical, &mut remap)?;
        for report in reports.values_mut() {
            let archive = report.archive.as_mut().ok_or("missing child archive")?;
            remap(&mut archive.artifact_id)?;
            capture::bind(
                &destination,
                archive.artifact_id.clone(),
                archive.client_path.as_deref(),
                report.source.bytes,
                &report.source.sha256,
                true,
            )?;
        }
        for (locator, complete) in canonical.iter().filter_map(bash_capture) {
            capture::copy_bash(source, &destination, locator, complete)?;
        }
        let messages: BTreeMap<_, _> = canonical.iter().map(|m| (m.id().clone(), m)).collect();
        let mut fingerprints = BTreeMap::new();
        for checkpoint in seed.projections().iter() {
            let mut checkpoint = checkpoint?;
            projected_references(std::slice::from_mut(&mut checkpoint), &mut remap)?;
            // Artifact remapping changes the immutable source bodies. Never
            // carry an old native coverage proof into the materialized seed.
            checkpoint.candidate.prefix_coverage = None;
            let remap = |reference: &mut crate::model::projected::CanonicalMessageRef| -> Result<(),Box<dyn std::error::Error>> {
                let message = messages.get(&reference.message_id).ok_or("missing destination-owned Original after artifact copy")?;
                *reference = crate::model::projected::CanonicalMessageRef::of(conversation,message);
                Ok(())
            };
            checkpoint.candidate.items.remap(
                |item| -> CopyResult {
                    match &mut item.message {
                        crate::context::checkpoint::CheckpointMessage::Original(reference) => {
                            remap(reference)?;
                        }
                        crate::context::checkpoint::CheckpointMessage::Derived(derived) => {
                            derived.sources.remap(remap, Into::into)?;
                            derived.checkpoint_sources.remap(
                                |source| -> Result<(), Box<dyn std::error::Error>> {
                                    source.content_digest = fingerprints
                                        .get(&source.checkpoint_id)
                                        .cloned()
                                        .ok_or("missing copied checkpoint dependency")?;
                                    Ok(())
                                },
                                Into::into,
                            )?;
                        }
                    }
                    for source in &mut item.call_sources {
                        remap(&mut source.assistant)?;
                    }
                    Ok(())
                },
                Into::into,
            )?;
            checkpoint.fingerprint = checkpoint.candidate.fingerprint();
            fingerprints.insert(
                checkpoint.candidate.checkpoint_id.clone(),
                checkpoint.fingerprint.clone(),
            );
            projections.push(&checkpoint)?;
        }
        Ok(
            LineageSeed::replayed(canonical, seed.surface_history().to_vec())?
                .with_completed_responses(seed.completed_responses().to_vec())?
                // Message identities were remapped before materialization. Artifact IDs
                // are content references, so copying them cannot change native ownership.
                .with_turns(seed.turns().to_vec())?
                .with_adopted_batches(seed.adopted_batches().to_vec())?
                .with_projections(projections)?
                .with_addresses(seed.addresses())
                .with_child_reports(&reports)?
                .with_code_mode_history(seed.code_mode_history())?
                .with_raw_tool_arguments(seed.raw_tool_arguments().to_vec())?,
        )
    };
    copy().map_err(|e| SessionError::Io {
        path: root.into(),
        detail: e.to_string(),
    })
}

fn index_references(
    index: &rusqlite::Connection,
    seed: &LineageSeed,
    canonical: &mut [MessageBlock],
) -> CopyResult {
    let mut insert = index.prepare("INSERT OR IGNORE INTO refs VALUES (?1)")?;
    let mut remember = |id: &mut ArtifactId| -> CopyResult {
        insert.execute([id.as_str()])?;
        Ok(())
    };
    references(canonical, &mut remember)?;
    for report in seed.child_reports().values() {
        let archive = report.archive.as_ref().ok_or("missing child archive")?;
        remember(&mut archive.artifact_id.clone())?;
    }
    for checkpoint in seed.projections().iter() {
        projected_references(&mut [checkpoint?], &mut remember)?;
    }
    Ok(())
}

fn copy_artifacts(
    index: &rusqlite::Connection,
    source: &ArtifactStore,
    destination: &ArtifactStore,
) -> CopyResult {
    let mut ordered = index.prepare("SELECT id FROM refs ORDER BY id")?;
    let mut record = index.prepare("INSERT INTO copies VALUES (?1, ?2)")?;
    for row in ordered.query_map([], |row| row.get::<_, String>(0))? {
        let id = ArtifactId::new(row?);
        let copied = destination.copy_from(source, &id)?;
        record.execute([id.as_str(), copied.as_str()])?;
    }
    index.execute_batch("COMMIT")?;
    Ok(())
}

fn copy_index() -> rusqlite::Result<rusqlite::Connection> {
    let index = rusqlite::Connection::open("")?;
    index.execute_batch(
        "CREATE TABLE refs (id TEXT PRIMARY KEY) WITHOUT ROWID;
            CREATE TABLE copies (source TEXT PRIMARY KEY, destination TEXT NOT NULL) WITHOUT ROWID;
            BEGIN",
    )?;
    Ok(index)
}
