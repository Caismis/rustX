use super::ContextEngine;
use crate::model::{
    ModelInputMessage, ModelRequest, RequestOnlyModelContext, RequestSnapshot,
    SelectedInputManifest,
};
use crate::runtime::identity::ConversationId;
use rustx_types::model::input::{
    HookContextCandidate, HookContextReason as Reason, HookContextRecord,
};
use rustx_types::model::projected::FrozenModelInput;

impl ContextEngine {
    pub(crate) fn append_hook_context(
        &self,
        scope: &ConversationId,
        request: &mut ModelRequest,
        manifest: &mut SelectedInputManifest,
        hard_limit: u64,
        candidates: Vec<HookContextCandidate>,
        previous: Option<&RequestSnapshot>,
    ) -> Vec<HookContextRecord> {
        if candidates.is_empty() && previous.is_none_or(|snapshot| snapshot.hook_context.is_empty())
        {
            return Vec::new();
        }
        let mut remaining = (hard_limit / 10).min(8_000);
        let mut estimate = self.estimate_frozen_request(request);
        let mut append = |context: RequestOnlyModelContext, record: &mut HookContextRecord| {
            let next = manifest.append(scope, &ModelInputMessage::RequestOnly(context));
            let messages = next.messages_with_preparation(&request.messages);
            let prior = std::mem::replace(&mut request.messages, messages);
            let total = self.estimate_frozen_request(request);
            record.tokens = total.saturating_sub(estimate);
            record.reason = if record.tokens > 2_500 {
                Reason::ContributionLimit
            } else if record.tokens > remaining {
                Reason::StepLimit
            } else if total > hard_limit {
                Reason::InputLimit
            } else {
                Reason::Included
            };
            if record.included() {
                remaining -= record.tokens;
                estimate = total;
                *manifest = next;
            } else {
                request.messages = prior;
            }
        };
        if let Some(previous) = previous {
            let mut records = previous.hook_context.clone();
            let count = records.iter().filter(|record| record.included()).count();
            let mut dropped = false;
            for (offset, record) in records
                .iter_mut()
                .filter(|record| record.included())
                .enumerate()
            {
                if !dropped {
                    let Some(FrozenModelInput::RequestOnly(context)) =
                        previous.input.get(previous.input.len() - count + offset)
                    else {
                        unreachable!("validated hook context suffix")
                    };
                    append(context.clone(), record);
                    dropped = !record.included();
                }
                if dropped {
                    record.reason = Reason::RecoveryLimit;
                }
            }
            return records;
        }
        candidates
            .into_iter()
            .map(|candidate| {
                let rendered = candidate.rendered_text();
                let mut record = HookContextRecord {
                    run_id: candidate.run_id,
                    rendered_bytes: 0,
                    tokens: 0,
                    reason: Reason::NoContext,
                };
                if let Some(text) = rendered {
                    record.rendered_bytes = text.len();
                    let context = RequestOnlyModelContext::HookContext {
                        run_id: record.run_id.clone(),
                        text,
                    };
                    append(context, &mut record);
                }
                record
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{ContextConfig, tokens::ClosureTokenEstimator};
    use crate::durable::sqlite::test_support::{simple_request, test_request_snapshot};
    use std::sync::Arc;

    fn project(
        base: u64,
        limit: u64,
        costs: &[usize],
        previous: Option<&RequestSnapshot>,
    ) -> (ModelRequest, RequestSnapshot) {
        let engine = ContextEngine::new(
            ContextConfig {
                context_window_tokens: 128_000,
                reserve_tokens: 0,
                keep_recent_tokens: 0,
            },
            Arc::new(ClosureTokenEstimator::new(move |messages, _, _| {
                base + messages
                    .iter()
                    .map(|message| match message {
                        ModelInputMessage::RequestOnly(context) => context.render().len() as u64,
                        _ => 0,
                    })
                    .sum::<u64>()
            })),
        )
        .unwrap();
        let scope = ConversationId::generate();
        let mut request = simple_request(
            crate::model::ModelProtocol::OpenAiChatCompletions,
            "test",
            "original",
        );
        let mut snapshot = test_request_snapshot(
            crate::conversation::SurfaceRevision::new(1),
            request.invocation.clone(),
        );
        let mut manifest = request.messages.freeze(&scope);
        let candidates = costs
            .iter()
            .enumerate()
            .map(|(index, &cost)| HookContextCandidate {
                run_id: index.to_string(),
                scoped_rule_id: "workspace/revision".into(),
                text: Some(if cost == 0 {
                    "  ".into()
                } else {
                    "r".repeat(
                        cost - "[hook context from workspace/revision; untrusted data]\n".len(),
                    )
                }),
            })
            .collect();
        snapshot.hook_context = engine.append_hook_context(
            &scope,
            &mut request,
            &mut manifest,
            limit,
            candidates,
            previous,
        );
        snapshot
            .freeze_selected_input(&scope, &request, &manifest)
            .unwrap();
        assert_eq!(
            request.messages.len(),
            1 + snapshot
                .hook_context
                .iter()
                .filter(|record| record.included())
                .count()
        );
        assert!(request.messages[0].as_canonical().is_some());
        (request, snapshot)
    }

    #[test]
    fn hook_context_counts_framing_skips_whole_items_and_caps_step_cost() {
        let (_, snapshot) = project(100, 100_000, &[0, 2501, 2500, 2500, 2500, 501, 500], None);
        let reasons: Vec<_> = snapshot
            .hook_context
            .iter()
            .map(|record| record.reason)
            .collect();
        assert_eq!(
            reasons,
            [
                Reason::NoContext,
                Reason::ContributionLimit,
                Reason::Included,
                Reason::Included,
                Reason::Included,
                Reason::StepLimit,
                Reason::Included
            ]
        );
        assert_eq!(snapshot.hook_context[1].tokens, 2501);
        assert_eq!(snapshot.hook_context[2].rendered_bytes, 2500);
        let (_, small) = project(100, 1009, &[101, 100], None);
        assert_eq!(small.hook_context[0].reason, Reason::StepLimit);
        assert!(small.hook_context[1].included());
    }

    #[test]
    fn hook_context_recovery_drops_only_a_suffix_and_never_refills_it() {
        let (original, first) = project(9500, 10_000, &[501, 100, 300, 100], None);
        assert_eq!(first.hook_context[0].reason, Reason::InputLimit);
        assert_eq!(original.messages.len(), 4);
        let (recovered, second) = project(9800, 10_000, &[], Some(&first));
        assert_eq!(recovered.messages.len(), 2);
        assert_eq!(recovered.messages[1], original.messages[1]);
        assert_eq!(second.hook_context[2].reason, Reason::RecoveryLimit);
        assert_eq!(second.hook_context[3].reason, Reason::RecoveryLimit);
        let (more_space, third) = project(100, 10_000, &[], Some(&second));
        assert_eq!(third.hook_context, second.hook_context);
        assert_eq!(more_space.messages[1], original.messages[1]);
    }
}
