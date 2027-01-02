use super::{
    PersistedSession, PreparedLineage, SESSION_NAME_LIMIT, SESSION_TITLE_BYTE_LIMIT,
    SessionCatalog, SessionError, SessionGeneratedTitle, SessionId, SessionTitleProvenance,
};
use crate::runtime::identity::{AuxiliaryCallId, ConversationId, MessageId};

pub(crate) fn accept_title(text: &str) -> Result<String, SessionError> {
    let title = text.trim();
    if title.is_empty()
        || title.len() > SESSION_TITLE_BYTE_LIMIT
        || title.chars().count() > SESSION_NAME_LIMIT
        || title.chars().any(char::is_control)
        || title.contains(['\u{2028}', '\u{2029}'])
    {
        return Err(SessionError::InvalidName);
    }
    Ok(title.to_owned())
}

pub(super) fn validate_title(
    title: &SessionGeneratedTitle,
    session: &PersistedSession,
) -> Result<(), SessionError> {
    if accept_title(&title.text)? != title.text {
        return Err(SessionError::InvalidName);
    }
    if let SessionTitleProvenance::Local {
        conversation_id, ..
    } = &title.provenance
        && !session
            .tree
            .nodes
            .values()
            .any(|node| node.parent.is_none() && &node.conversation_id == conversation_id)
    {
        return Err(SessionError::Catalog {
            detail: "generated title source does not belong to the Session root".into(),
        });
    }
    Ok(())
}

impl SessionCatalog {
    pub(crate) fn title_eligible(&self, id: &SessionId, conversation: &ConversationId) -> bool {
        !self.document.deletions.contains_key(id)
            && self.document.sessions.get(id).is_some_and(|session| {
                session.name.is_none()
                    && session.generated_title.is_none()
                    && session
                        .tree
                        .nodes
                        .values()
                        .any(|node| node.parent.is_none() && &node.conversation_id == conversation)
            })
    }

    pub(crate) fn publish_generated_title(
        &mut self,
        id: &SessionId,
        conversation_id: &ConversationId,
        message_id: &MessageId,
        call_id: &AuxiliaryCallId,
        text: &str,
    ) -> Result<bool, SessionError> {
        let candidate = SessionGeneratedTitle {
            text: accept_title(text)?,
            provenance: SessionTitleProvenance::Local {
                conversation_id: conversation_id.clone(),
                message_id: message_id.clone(),
                call_id: call_id.clone(),
            },
        };
        if self
            .document
            .sessions
            .get(id)
            .is_some_and(|session| session.generated_title.as_ref() == Some(&candidate))
        {
            self.confirm_catalog_durability()
                .map_err(|error| SessionError::CatalogCommit {
                    error: super::CatalogCommitError::CommittedButDurabilityUncertain {
                        path: self.path.clone(),
                        detail: error.to_string(),
                    },
                })?;
            return Ok(false);
        }
        if !self.title_eligible(id, conversation_id) {
            return Ok(false);
        }
        let mut next = self.document.clone();
        next.sessions
            .get_mut(id)
            .expect("eligible Session")
            .generated_title = Some(candidate);
        crate::runtime::process_death::reach("before:publish_generated_title");
        let committed = self.commit(next);
        if committed.is_ok() || committed.as_ref().is_err_and(SessionError::committed) {
            self.summary_invalidations.record_change(id, true);
        }
        committed?;
        crate::runtime::process_death::reach("after:publish_generated_title");
        Ok(true)
    }

    pub(crate) fn copy_saved_label(
        &self,
        source: &SessionId,
        prepared: &mut PreparedLineage,
    ) -> Result<(), SessionError> {
        let source_record =
            self.document
                .sessions
                .get(source)
                .ok_or_else(|| SessionError::UnknownSession {
                    session_id: source.clone(),
                })?;
        prepared.name.clone_from(&source_record.name);
        prepared.generated_title =
            source_record
                .generated_title
                .as_ref()
                .map(|title| SessionGeneratedTitle {
                    text: title.text.clone(),
                    provenance: SessionTitleProvenance::Inherited {
                        source_session: source.clone(),
                    },
                });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
