//! Request-relative presentation facts resolved by native authority.
//!
//! Two relationships a Trajectory reader needs are not facts about one
//! record in isolation: whether a request's System Prompt changed, and which
//! canonical Context a request introduced. Both are resolved here, from
//! durable authority, before anything reaches a client.
//!
//! The rule this module exists to enforce: **a presentation relationship is
//! resolved natively, never discovered downstream**. Nothing below reads the
//! current Session configuration, the current System Prompt assembly, the
//! current Surface, message text, message position, or the set of records a
//! client happens to have loaded.
//!
//! ```text
//! System Prompt   nearest preceding actual request, by durable start order
//! Context         RequestSnapshot.request_context_ids + keyed Ledger reads
//! ```
//!
//! Both are *immutable* historical facts, so both belong to the summary
//! projection alone. A lifecycle refresh carries neither and never calls
//! into this module; the counters under `#[cfg(test)]` below exist so a
//! regression can prove that as an implementation property rather than
//! infer it from timing.

use super::TraceProjection;
use crate::durable::ConversationStoreError;
use crate::durable::presentation::{FactQuery, FactScope};
use crate::events::types::RuntimeEvent as E;
use crate::model::snapshot::{ModelRequestOwner, RequestSnapshot};
use crate::observation::trace::bounds::{TracePreview, identity_fits};
use crate::observation::trace::types::{TraceSystemPromptPresentation, TraceSystemPromptState};

impl TraceProjection<'_> {
    /// One indexed predecessor seek shared by BOTH immutable comparisons.
    /// `RequestNotFound` is absence; every other durable error propagates.
    pub(super) fn original_previous_request(
        &self,
        anchor_sequence: u64,
    ) -> Result<OriginalPreviousRequest, ConversationStoreError> {
        #[cfg(test)]
        super::summary::probe::record(&super::summary::probe::SYSTEM_PREDECESSOR);
        let mut before = anchor_sequence;
        let request_id = loop {
            let Some(previous) = self
                .store
                .read_presentation_events(&FactQuery {
                    scope: FactScope::All,
                    kinds: vec!["model_request_started"],
                    before: Some(before),
                    after: 0,
                    ascending: false,
                    through: self.through,
                    limit: 1,
                })?
                .pop()
            else {
                return Ok(OriginalPreviousRequest::None);
            };
            if let E::ModelRequestStarted {
                request_id,
                owner: ModelRequestOwner::Agent { .. },
                ..
            } = previous.event
            {
                break request_id;
            }
            before = previous.sequence;
        };
        match self.store.load_request_snapshot(&request_id) {
            Ok(snapshot) => Ok(OriginalPreviousRequest::Frozen(Box::new(snapshot))),
            Err(ConversationStoreError::RequestNotFound(_)) => {
                Ok(OriginalPreviousRequest::Unavailable(request_id))
            }
            Err(error) => Err(error),
        }
    }
}

/// The full frozen snapshot is loaded once, never separately per relationship.
pub(super) enum OriginalPreviousRequest {
    None,
    Unavailable(crate::runtime::identity::RequestId),
    Frozen(Box<RequestSnapshot>),
}

impl OriginalPreviousRequest {
    pub(super) fn identity(&self) -> crate::observation::trace::types::TraceRequestPredecessor {
        use crate::observation::trace::types::TraceRequestPredecessor as P;
        match self {
            Self::None => P::NotApplicable,
            Self::Unavailable(id) => P::Unavailable {
                request_id: identity_fits(id.as_str()).then(|| id.clone()),
                request_id_source: None,
            },
            Self::Frozen(snapshot) if identity_fits(snapshot.request_id.as_str()) => P::Available {
                request_id: Some(snapshot.request_id.clone()),
                request_id_source: None,
            },
            Self::Frozen(_) => P::Unavailable {
                request_id: None,
                request_id_source: None,
            },
        }
    }

    pub(super) fn prompt(&self) -> Option<crate::observation::trace::bounds::TraceText> {
        match self {
            Self::Frozen(snapshot) => Some(crate::observation::trace::bounds::TraceText::detail(
                &snapshot.effective_system_prompt,
            )),
            _ => None,
        }
    }

    pub(super) fn presentation(
        &self,
        current: &RequestSnapshot,
    ) -> (
        TraceSystemPromptPresentation,
        crate::observation::trace::types::TraceToolCatalogState,
    ) {
        use crate::observation::trace::types::TraceToolCatalogState as T;
        use TraceSystemPromptState as S;
        #[cfg(test)]
        super::summary::probe::record(&super::summary::probe::TOOL_RELATIONSHIP);
        let (state, tools) = match self {
            Self::None => (S::Initial, T::Initial),
            Self::Unavailable(_) => (S::PreviousUnavailable, T::PreviousUnavailable),
            Self::Frozen(previous) => (
                if previous.effective_system_prompt == current.effective_system_prompt {
                    S::Unchanged
                } else {
                    S::Changed
                },
                if previous.tool_definitions == current.tool_definitions {
                    T::Unchanged
                } else {
                    T::Changed
                },
            ),
        };
        (
            TraceSystemPromptPresentation {
                state,
                preview: (state != S::Unchanged)
                    .then(|| TracePreview::of(&current.effective_system_prompt)),
            },
            tools,
        )
    }
}
