use super::{ForegroundToolState, RuntimeClientProjection};
use crate::durable::observation::MessageHeader;
use crate::observation::content::CanonicalContentLocator;
use crate::runtime::identity::AttemptId;

impl RuntimeClientProjection {
    pub(super) fn install_canonical_tool_proposals(
        &mut self,
        attempt_id: Option<&AttemptId>,
        header: &MessageHeader,
        changed: &mut bool,
    ) {
        let Some(attempt_id) = attempt_id else { return };
        if header.kind != "assistant" {
            return;
        }
        let Some(attempt) = self
            .snapshot
            .attempt
            .as_mut()
            .filter(|attempt| attempt.attempt_id.as_ref() == Some(attempt_id))
        else {
            return;
        };
        for source in header.tool_calls.iter().take(32) {
            let existing = attempt.foreground.iter().position(|slot| {
                slot.occurrence == source.occurrence
                    || (slot.block_index == source.block_index
                        && header
                            .identity
                            .as_ref()
                            .is_some_and(|identity| slot.message_id.as_ref() == Some(identity)))
            });
            if existing.is_some_and(|index| attempt.foreground[index].assembly_complete) {
                continue;
            }
            let arguments = match &source.state {
                ForegroundToolState::Assembled { arguments }
                | ForegroundToolState::Running { arguments, .. }
                | ForegroundToolState::Settled { arguments, .. } => arguments.clone(),
            };
            if let Some(index) = existing {
                let slot = &mut attempt.foreground[index];
                slot.assembly_complete = true;
                if let ForegroundToolState::Assembled { arguments: current } = &mut slot.state {
                    current.clone_from(&arguments);
                }
            } else {
                if attempt.foreground.len() >= 32 {
                    break;
                }
                let mut slot = source.clone();
                if let Some(message_id) = &header.identity {
                    slot.message_id = Some(message_id.clone());
                    slot.occurrence.locator = CanonicalContentLocator::ByMessageId {
                        message_id: message_id.clone(),
                    };
                }
                attempt.foreground.push(slot);
            }
            if let Some(call_id) = &source.call_id {
                self.native_tool_occurrences
                    .insert(call_id.clone(), source.occurrence.clone());
            }
            *changed = true;
        }
    }
}
