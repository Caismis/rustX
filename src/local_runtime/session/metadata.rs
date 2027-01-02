use super::DisplayPreviewSubject;
use super::SessionCatalog;
use super::SessionError;
use super::SessionPersistentState;
use super::SessionSnapshot;
use super::catalog_commit::normalize_name;
use super::invalidations::SessionSummaryInvalidations;
use super::projection::activity_at;

use crate::runtime::identity::SessionId;
use crate::runtime::identity::SessionNodeId;
use chrono::DateTime;
use chrono::Utc;
use rustx_session::preview::preview_of;
use std::sync::Arc;

impl SessionCatalog {
    pub(crate) fn rename(
        &mut self,
        session_id: &SessionId,
        name: &str,
    ) -> Result<SessionSnapshot, SessionError> {
        let name = Some(normalize_name(name)?);
        let mut next = self.document.clone();
        let session =
            next.sessions
                .get_mut(session_id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: session_id.clone(),
                })?;
        session.name = name;
        session.updated_at = Utc::now();
        self.commit(next)?;
        self.snapshot(session_id)
    }

    pub(crate) fn publish_display_preview(
        &mut self,
        session_id: &SessionId,
        preview: &str,
    ) -> Result<bool, SessionError> {
        let mut next = self.document.clone();
        let session =
            next.sessions
                .get_mut(session_id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: session_id.clone(),
                })?;
        if session.display_preview.is_some() {
            return Ok(false);
        }
        session.display_preview = Some(preview.to_owned());
        crate::runtime::process_death::reach("before:publish_display_preview");
        let committed = self.commit(next);
        if committed.is_ok() || committed.as_ref().is_err_and(SessionError::committed) {
            self.summary_invalidations.record(session_id);
        }
        committed?;
        crate::runtime::process_death::reach("after:publish_display_preview");
        Ok(true)
    }

    pub(crate) fn publish_activity(
        &mut self,
        id: &SessionId,
        timestamp: DateTime<Utc>,
    ) -> Result<bool, SessionError> {
        let session =
            self.document
                .sessions
                .get(id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: id.clone(),
                })?;
        if timestamp <= activity_at(session) {
            return Ok(false);
        }
        self.document.sessions[id].last_prompt_at = Some(timestamp);
        self.summary_invalidations.record_change(id, true);
        Ok(true)
    }

    pub(crate) fn activity_subject(
        &self,
        id: &SessionId,
    ) -> Result<Option<DateTime<Utc>>, SessionError> {
        let session =
            self.document
                .sessions
                .get(id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: id.clone(),
                })?;
        let mut latest = None;
        for node in session.tree.nodes.values() {
            let store = self
                .inspect_store(id, node.conversation_id.clone())
                .map_err(SessionError::Store)?;
            if let Some(time) = store.latest_human_activity().map_err(SessionError::Store)? {
                latest = Some(latest.map_or(time, |previous: DateTime<Utc>| previous.max(time)));
            }
        }
        Ok(latest)
    }

    pub(crate) fn summary_invalidations(&self) -> Arc<SessionSummaryInvalidations> {
        self.summary_invalidations.clone()
    }

    pub(crate) fn display_preview_subject(
        &self,
        session_id: &SessionId,
    ) -> Result<DisplayPreviewSubject, SessionError> {
        let session =
            self.document
                .sessions
                .get(session_id)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: session_id.clone(),
                })?;
        let root = session
            .tree
            .nodes
            .values()
            .find(|node| node.parent.is_none())
            .ok_or_else(|| SessionError::Catalog {
                detail: format!("Session {} has no root node", session.id),
            })?;
        let store = self
            .inspect_store(&session.id, root.conversation_id.clone())
            .map_err(SessionError::Store)?;
        let revision = store.validate_head().map_err(SessionError::Store)?;
        let page = store
            .load_user_message_boundaries_page(revision, 0, 1)
            .map_err(SessionError::Store)?;
        Ok(match page.boundaries.first() {
            None => DisplayPreviewSubject::NoBoundary,
            Some(boundary) => match preview_of(&boundary.message) {
                Some(preview) => DisplayPreviewSubject::Derived(preview),
                None => DisplayPreviewSubject::Unrenderable,
            },
        })
    }

    #[cfg(test)]
    pub(crate) fn persist_model(
        &mut self,
        session_id: &SessionId,
        model: crate::model::session::SessionModelConfig,
    ) -> Result<(), SessionError> {
        let revision = self.settings_revision(session_id)?;
        let (_, mut settings) = self.lineage(session_id, None)?;
        settings.model = Some(model);
        self.replace_settings(session_id, revision, settings)
            .map(|_| ())
    }

    /// Revision of explicit Session selections, independent of graph/name edits.
    /// # Errors
    /// Invalid identities, revisions or storage are returned explicitly.
    pub fn settings_revision(&self, id: &SessionId) -> Result<u64, SessionError> {
        self.document
            .sessions
            .get(id)
            .map(|s| s.settings_revision)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: id.clone(),
            })
    }

    pub(crate) fn replace_settings(
        &mut self,
        id: &SessionId,
        expected: u64,
        settings: SessionPersistentState,
    ) -> Result<u64, SessionError> {
        let mut next = self.document.clone();
        let session = next
            .sessions
            .get_mut(id)
            .ok_or_else(|| SessionError::UnknownSession {
                session_id: id.clone(),
            })?;
        if session.settings_revision != expected {
            return Err(SessionError::StaleSettings {
                expected,
                actual: session.settings_revision,
            });
        }
        let revision = expected
            .checked_add(1)
            .ok_or_else(|| SessionError::Catalog {
                detail: "Session settings revision exhausted".into(),
            })?;
        settings.validate()?;
        session.settings_revision = revision;
        session.state = settings;
        session.updated_at = Utc::now();
        self.commit(next)?;
        Ok(revision)
    }

    pub(crate) fn set_current_node(
        &mut self,
        session_id: &SessionId,
        node_id: Option<&SessionNodeId>,
    ) -> Result<SessionSnapshot, SessionError> {
        self.require_unbound(session_id)?;
        if node_id.is_none_or(|node| {
            self.document
                .sessions
                .get(session_id)
                .is_some_and(|s| s.tree.active_node == *node)
        }) {
            return self.snapshot(session_id);
        }
        let next = self.build_current_node_document(session_id, node_id)?;
        self.save_selection(session_id, next, None)?;
        self.snapshot(session_id)
    }
}
