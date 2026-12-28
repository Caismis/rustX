use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum PermissionTaskEvidence {
    /// Canonical input retains its source. Delegation never grants Human authority.
    CanonicalInput {
        message: crate::message::UserMessageBlock,
    },
    /// The admitted scheduler Claim is the execution authority of this task.
    ScheduledClaim { claim: serde_json::Value },
}

impl PermissionTaskEvidence {
    pub(crate) fn message_id(&self) -> Option<&crate::runtime::identity::MessageId> {
        match self {
            Self::CanonicalInput { message } => Some(&message.id),
            Self::ScheduledClaim { .. } => None,
        }
    }

    pub(crate) fn select(
        messages: &[crate::message::MessageBlock],
        has_task: bool,
        verified_fleet: impl Fn(
            &crate::runtime::identity::MessageId,
        ) -> Result<bool, crate::durable::ConversationStoreError>,
    ) -> Result<Option<Self>, crate::durable::ConversationStoreError> {
        Ok(
            crate::durable::recovery_frontier::batch_task(messages, has_task, verified_fleet)?
                .cloned()
                .map(|message| Self::CanonicalInput { message }),
        )
    }

    #[cfg(test)]
    pub(crate) fn canonical(message: &crate::message::MessageBlock) -> Option<Self> {
        Self::select(std::slice::from_ref(message), false, |_| Ok(false)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{InboundKind, MessageBlock, UserMessageBlock, UserSource};
    use crate::runtime::identity::{AgentId, MessageId};

    #[test]
    fn fleet_task_skips_unverified_copies_and_keeps_an_existing_task() {
        let post = |id: &str| {
            MessageBlock::User(UserMessageBlock {
                id: MessageId::new(id),
                source: UserSource::Fleet,
                kind: InboundKind::Message,
                timestamp: None,
                content: Vec::new(),
            })
        };
        let messages = [post("copy"), post("first"), post("last")];
        let verified = |id: &MessageId| Ok(id.as_str() != "copy");
        let winner = PermissionTaskEvidence::select(&messages, false, verified)
            .unwrap()
            .unwrap();
        assert_eq!(winner.message_id(), Some(&MessageId::new("first")));
        assert!(
            PermissionTaskEvidence::select(&messages, true, verified)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn task_evidence_requires_ordinary_human_or_delegated_input() {
        for (source, authorized) in [
            (UserSource::Human, true),
            (
                UserSource::Agent {
                    agent_id: AgentId::new("parent"),
                },
                true,
            ),
            (
                UserSource::Session {
                    session_id: "ses_A".into(),
                    name: "A".into(),
                },
                true,
            ),
            (UserSource::Runtime, false),
            (UserSource::Fleet, false),
            (UserSource::ExternalSystem, false),
        ] {
            let mut message = UserMessageBlock {
                id: MessageId::new("task-source"),
                source,
                kind: InboundKind::Message,
                timestamp: None,
                content: Vec::new(),
            };
            let evidence = PermissionTaskEvidence::canonical(&MessageBlock::User(message.clone()));
            assert_eq!(evidence.is_some(), authorized, "{:?}", message.source);
            if let Some(PermissionTaskEvidence::CanonicalInput { message: actual }) = evidence {
                assert_eq!(actual, message);
            }
            message.kind = InboundKind::QueuedMessage;
            assert!(PermissionTaskEvidence::canonical(&MessageBlock::User(message)).is_none());
        }
    }
}
