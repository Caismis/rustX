use super::{Result, ScheduleClaim, SchedulePayload, SchedulerStoreError};
use crate::scheduler::{ScheduleContentRef, content::WorkflowDescriptor};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum StoredPayload {
    Prompt {
        prompt: String,
    },
    FrozenPrompt {
        reference: ScheduleContentRef,
    },
    Workflow {
        pinned: WorkflowDescriptor,
        arguments: serde_json::Value,
    },
}

impl StoredPayload {
    pub(super) fn prompt(tx: &Connection, prompt: &str) -> Result<Self> {
        if prompt.len() <= 16 * 1024 {
            Ok(Self::Prompt {
                prompt: prompt.to_owned(),
            })
        } else {
            Ok(Self::FrozenPrompt {
                reference: ScheduleContentRef::publish(tx, "prompt", prompt.as_bytes())?,
            })
        }
    }

    pub(super) fn resolve(self, tx: &Connection) -> Result<SchedulePayload> {
        Ok(match self {
            Self::Prompt { prompt } => SchedulePayload::Prompt { prompt },
            Self::FrozenPrompt { reference } => SchedulePayload::Prompt {
                prompt: String::from_utf8(reference.read(tx, "prompt")?)
                    .map_err(|_| SchedulerStoreError::CorruptContent)?,
            },
            Self::Workflow { pinned, arguments } => SchedulePayload::Workflow {
                pinned: Box::new(pinned.load(tx, "workflow")?),
                arguments,
            },
        })
    }
}

impl ScheduleClaim<StoredPayload> {
    pub(super) fn resolve(self, tx: &Connection) -> Result<ScheduleClaim> {
        Ok(ScheduleClaim {
            trigger: self.trigger,
            target_session_id: self.target_session_id,
            target: self.target,
            context: self.context,
            payload: self.payload.resolve(tx)?,
        })
    }
}
