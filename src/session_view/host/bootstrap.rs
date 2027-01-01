use super::sources::source_value;
use super::{
    Arc, HostConstructionError, LiveProjection, PendingObservations, RuntimeBootstrapError,
    SessionDriver, durable_bootstrap,
};
use crate::runtime::driver::ClientBootstrapError;
use crate::session_view::types::ViewError;

pub(super) fn durable_projection(
    store: &rustx_session::SessionReader,
) -> Result<LiveProjection, HostConstructionError> {
    let conversation_id = store.conversation_id().clone();
    let source_cut = store
        .observation_read_cut()
        .map_err(|error| HostConstructionError::Durable(error.to_string()))?;
    let through = source_cut.read.journal;
    let auxiliary_total = store
        .auxiliary_audit_total(rustx_model::auxiliary::AuxiliaryAuditCut { journal: through })
        .map_err(|error| HostConstructionError::Durable(error.to_string()))?;
    if auxiliary_total > 9_007_199_254_740_991 {
        return Err(HostConstructionError::Durable(
            "auxiliary audit total exceeds the protocol integer domain".into(),
        ));
    }
    let capabilities = crate::observation::capability_source::CapabilityView {
        revision: crate::runtime::identity::CapabilityRevision::new(0),
        tools: Vec::new(),
        available_tools: Vec::new(),
        skills: Vec::new(),
        sources: Vec::new(),
    };
    let mut projection = LiveProjection::new(conversation_id, Vec::new(), capabilities, None);
    projection.set_auxiliary_audit_total(auxiliary_total);
    projection.set_settings_evidence(super::super::settings::SettingsEvidence::HistoricalPartial);
    projection
        .initialize_descriptor_heads(store, source_cut.clone())
        .map_err(|error| HostConstructionError::Durable(format!("{error:?}")))?;
    let reading = durable_bootstrap::read(store, &source_cut)
        .map_err(|error| HostConstructionError::Durable(error.to_string()))?;
    projection.bootstrap_durable_reading(reading.attempt, reading.context, reading.tool_content);

    projection.set_inspection_frontier(through);
    projection.initialize_read_domains(store);
    let references = projection
        .base_snapshot()
        .messages
        .iter()
        .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
        .flat_map(|message| super::super::checkpoint::message_metadata(store, message))
        .collect();
    projection.install_content_metadata(references);
    Ok(projection)
}
pub(super) fn bootstrap_live_projection(
    seed: &crate::runtime::driver::RuntimeBootstrapSnapshot,
    store: &rustx_session::SessionReader,
) -> LiveProjection {
    seed.model.prepare();
    let resource_source =
        crate::observation::resource_source::ResourceReadSource::new(Arc::clone(&seed.resources));
    resource_source.prepare();
    let capability_source = crate::observation::capability_source::CapabilityReadSource::new(
        Arc::clone(&seed.capabilities),
        seed.capability_availability.clone(),
    );

    let mut projection = LiveProjection::new(
        seed.conversation_id.clone(),
        {
            let mut capture = crate::observation::capture::Capture::new(0);
            capture.message_page("messages", &seed.messages, &seed.conversation_id)
        },
        capability_source.clone(),
        seed.model.inline(),
    );
    let auxiliary_journal = seed
        .observation_cut
        .as_ref()
        .map_or(seed.journal_through, |cut| cut.read.journal);
    match store.auxiliary_audit_total(rustx_model::auxiliary::AuxiliaryAuditCut {
        journal: auxiliary_journal,
    }) {
        Ok(total) if total <= 9_007_199_254_740_991 => projection.set_auxiliary_audit_total(total),
        Ok(_) => projection.mark_observation_unavailable(
            "auxiliary audit total exceeds the protocol integer domain".into(),
        ),
        Err(error) => projection.mark_observation_unavailable(error.to_string()),
    }
    install_bootstrap_sources(&mut projection, seed, &resource_source, &capability_source);
    projection.bootstrap(seed);
    install_bootstrap_frontiers(&mut projection, seed, &resource_source);
    if seed.source_failure.is_none()
        && let Some(cut) = seed.observation_cut.clone()
    {
        let initialized = durable_bootstrap::read_latest_compaction(store, &cut)
            .and_then(|compaction| {
                let operations = store.latest_compaction_operations(cut.read.journal)?;
                Ok((compaction.map(|(_, view)| view), operations))
            })
            .map_err(ViewError::observation_store_error)
            .and_then(|(compaction, operations)| {
                projection.bootstrap_compaction(compaction, operations);
                projection.initialize_descriptor_heads(store, cut)
            });
        if let Err(error) = initialized {
            projection.mark_observation_unavailable(format!("{error:?}"));
        } else {
            projection.initialize_read_domains(store);
        }
    }
    if let Ok(checkpoint) = projection.checkpoint_candidate() {
        projection.install_domain_sources(vec![Arc::new(
            super::super::domain::DomainSource::Context(source_value(checkpoint.snapshot.context)),
        )]);
    }
    let references = seed
        .messages
        .iter()
        .take(crate::observation::bounded::CHECKPOINT_PAGE_ITEMS)
        .flat_map(|message| super::super::checkpoint::message_metadata(store, message))
        .collect();
    projection.install_content_metadata(references);
    projection
}
pub(super) fn install_bootstrap_sources(
    projection: &mut LiveProjection,
    seed: &crate::runtime::driver::RuntimeBootstrapSnapshot,
    resource_source: &crate::observation::resource_source::ResourceReadSource,
    capability_source: &crate::observation::capability_source::CapabilityReadSource,
) {
    projection.install_domain_sources(vec![
        Arc::new(super::super::domain::DomainSource::Resources(source_value(
            resource_source.clone(),
        ))),
        Arc::new(super::super::domain::DomainSource::Catalog(source_value(
            seed.model.catalog_source(),
        ))),
        Arc::new(super::super::domain::DomainSource::Model(source_value(
            seed.model.clone(),
        ))),
        Arc::new(super::super::domain::DomainSource::Capability(
            source_value(capability_source.clone()),
        )),
    ]);
    if let Some(goal) = &seed.goal {
        projection.install_domain_sources(vec![Arc::new(
            super::super::domain::DomainSource::Goal(source_value(goal.clone())),
        )]);
    }
    if let Some(todos) = &seed.todos {
        projection.install_domain_sources(vec![Arc::new(
            super::super::domain::DomainSource::Todo(source_value(todos.clone())),
        )]);
    }
}
pub(super) fn install_bootstrap_frontiers(
    projection: &mut LiveProjection,
    seed: &crate::runtime::driver::RuntimeBootstrapSnapshot,
    resource_source: &crate::observation::resource_source::ResourceReadSource,
) {
    projection.install_source_frontiers(vec![crate::observation::cut::CollectionFrontier {
        domain: "model_catalog.models".into(),
        revision: 0,
        total: seed.model.catalog_source().model_count() as u64,
        loaded: 0,
        next_offset: (seed.model.catalog_source().model_count() > 0).then_some(0),
    }]);
    projection.install_source_frontiers(resource_source.frontiers());
    projection.install_source_frontiers(vec![crate::observation::cut::CollectionFrontier {
        domain: "model".into(),
        revision: 0,
        total: 1,
        loaded: u64::from(seed.model.inline().is_some()),
        next_offset: seed.model.inline().is_none().then_some(0),
    }]);
    projection.install_resource_header(resource_source.header());
}
pub(super) fn install_bootstrap_bridge(
    runtime: &SessionDriver,
    pending: &Arc<PendingObservations>,
) -> Result<crate::runtime::driver::RuntimeBootstrapSnapshot, HostConstructionError> {
    runtime
        .install_client_observation_bridge(Arc::clone(pending))
        .map_err(|error| match error {
            ClientBootstrapError::AlreadyBound => HostConstructionError::ViewAlreadyBound {
                conversation_id: runtime.conversation_id().clone(),
            },
            ClientBootstrapError::Bridge(error) => match error {
                RuntimeBootstrapError::BridgeAlreadyInstalled { conversation_id } => {
                    HostConstructionError::ObservationBridgeAlreadyInstalled { conversation_id }
                }
                RuntimeBootstrapError::RuntimeAlreadyActivated { conversation_id } => {
                    HostConstructionError::RuntimeAlreadyActivated { conversation_id }
                }
                RuntimeBootstrapError::Durable(message) => HostConstructionError::Durable(message),
            },
        })
}
