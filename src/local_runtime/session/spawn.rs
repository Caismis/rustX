use super::{
    ConversationId, SessionCatalog, SessionId, SessionPersistentState, SpawnEnvironment,
    catalog_commit::normalize_name,
};
use crate::local_runtime::{
    configuration::{ProspectiveSessionConfig, SessionConfigInput},
    fleet::SpawnOrigin,
    session_inputs::SessionConfigContent,
};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use uuid::Uuid;
use {
    crate::model::session::SessionModelConfig,
    rustx_declarations::model::catalog::{ModelProfileId, ModelRef},
};

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpawnSettings {
    pub name: String,
    pub model: Option<String>,
    pub profile: Option<String>,
    pub reasoning: Option<String>,
    pub approval_mode: Option<ApprovalMode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct SpawnReceipt {
    origin: SpawnOrigin,
    session: SessionId,
    conversation: ConversationId,
}

impl SpawnSettings {
    pub(crate) fn resolve(
        &self,
        workspace: &Path,
        capture: impl FnOnce(&SessionConfigInput) -> Result<ProspectiveSessionConfig, String>,
    ) -> Result<(SpawnEnvironment, SessionPersistentState, String), String> {
        let name = normalize_name(&self.name).map_err(|e| e.to_string())?;
        let mut input = SessionConfigInput::new(workspace.to_owned());
        if let Some(mode) = self.approval_mode {
            input.authoring.session_config = Some(SessionConfigContent(format!(
                "approval_mode = \"{mode}\"\n"
            )));
        }
        if let Some(model) = &self.model {
            input.model = Some(SessionModelConfig::of(
                ModelRef::parse(model).map_err(|e| e.to_string())?,
            ));
        }
        let resolved = capture(&input)?;
        let model = input
            .model
            .get_or_insert_with(|| resolved.config.initial_model().clone());
        if let Some(profile) = self.profile.as_ref().or(self.reasoning.as_ref()) {
            let profile = ModelProfileId::parse(profile).map_err(|e| e.to_string())?;
            if let Some(reasoning) = &self.reasoning {
                let definition = resolved
                    .models
                    .model(&model.model)
                    .map_err(|e| e.to_string())?;
                if reasoning != profile.as_str()
                    || !definition
                        .reasoning_profile_order
                        .as_ref()
                        .is_some_and(|order| order.contains(&profile))
                {
                    return Err(
                        "Reasoning must select a matching reasoning profile on the Root model"
                            .into(),
                    );
                }
            }
            model.profile = Some(profile);
        }
        let (primary, auxiliary) =
            crate::model::session::analyze_session_model_config(&resolved.models, model)
                .map_err(|e| e.to_string())?;
        crate::context::policy::CompactionPolicy::for_invocations(&primary, &auxiliary)
            .map_err(|e| e.message)?;
        let environment = SpawnEnvironment::capture(&resolved, model)?;
        Ok((
            environment,
            SessionPersistentState::from_input(&input),
            name,
        ))
    }
}

impl SpawnEnvironment {
    pub(crate) fn capture(
        resolved: &ProspectiveSessionConfig,
        model: &SessionModelConfig,
    ) -> Result<Self, String> {
        let mode = resolved.config.approval_mode;
        let bytes =
            serde_json::to_vec(&(&resolved.effective, model, mode)).map_err(|e| e.to_string())?;
        let fingerprint = format!("{:x}", Sha256::digest(bytes));
        Ok(Self { mode, fingerprint })
    }
}

impl SessionCatalog {
    pub(crate) fn spawn_origin(&self, session: &SessionId) -> Option<&SpawnOrigin> {
        self.document
            .spawns
            .values()
            .find(|receipt| &receipt.session == session)
            .map(|receipt| &receipt.origin)
    }

    pub(crate) fn lookup_spawn(&self, id: Uuid) -> Option<(SessionId, ConversationId)> {
        let receipt = self.document.spawns.get(&id)?;
        Some((receipt.session.clone(), receipt.conversation.clone()))
    }
}

impl super::PreparedLineage {
    pub(crate) fn with_spawn(mut self, origin: Box<SpawnOrigin>, name: String) -> Self {
        self.creation = Some(super::lineage::Creation::Spawn(origin));
        self.name = Some(name);
        self
    }
}

impl super::CatalogDocument {
    pub(super) fn record_spawn(
        &mut self,
        origin: &SpawnOrigin,
        prepared: &super::PreparedLineage,
    ) -> Result<(), super::SessionError> {
        if self.spawns.contains_key(&origin.id) {
            return Err(super::SessionError::Catalog {
                detail: "Spawn already committed".into(),
            });
        }
        self.spawns.insert(
            origin.id,
            SpawnReceipt {
                origin: origin.clone(),
                session: prepared.session_id.clone(),
                conversation: prepared.conversation_id.clone(),
            },
        );
        Ok(())
    }
}
