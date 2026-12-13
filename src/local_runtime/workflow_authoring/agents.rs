//! Project the compiler's Agent overrides against the same offline metadata as
//! admission. Structural addresses distinguish repeated names in nested bodies.
use super::super::diagnostics::ProfileMetadata;
use crate::runtime::capability_inspection::{AgentInspection, PermissionOrigin};
use crate::runtime::permission::ResourcePermissionSet;
use crate::runtime::subagent::SubagentName;
use crate::runtime::workflow::{
    WorkflowBlock, WorkflowBlockStep, WorkflowNodeAddress, WorkflowNodeDefinition, WorkflowProgram,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowAgentInspection {
    pub address: WorkflowNodeAddress,
    pub profile: SubagentName,
    pub inspection: Option<AgentInspection>,
    /// Entry into this Agent is authorized separately from its own Tools.
    pub permissions: Option<ResourcePermissionSet>,
    pub permission_origin: Option<PermissionOrigin>,
}

impl ProfileMetadata {
    pub(super) fn workflow_agents(
        &self,
        program: &WorkflowProgram,
    ) -> Vec<WorkflowAgentInspection> {
        // agent_nodes visits the compiled BTreeMaps depth-first. Keep the
        // addresses from that exact revision's authored tree in the same order.
        fn addresses(
            block: &WorkflowBlock,
            path: &mut Vec<WorkflowBlockStep>,
            result: &mut Vec<WorkflowNodeAddress>,
        ) {
            for (node, definition) in &block.nodes {
                match definition {
                    WorkflowNodeDefinition::Agent { .. } => result.push(WorkflowNodeAddress {
                        block: path.clone(),
                        node: node.clone(),
                    }),
                    WorkflowNodeDefinition::Iteration { body, .. }
                    | WorkflowNodeDefinition::Loop { body, .. } => {
                        path.push(WorkflowBlockStep { node: node.clone() });
                        addresses(body, path, result);
                        path.pop();
                    }
                    _ => {}
                }
            }
        }
        let mut paths = Vec::new();
        addresses(
            &program.run_snapshot().document.definition.block,
            &mut Vec::new(),
            &mut paths,
        );
        paths
            .into_iter()
            .zip(program.agent_nodes())
            .map(|(address, node)| {
                let entry = self.agents().get(&node.profile).map(|definition| {
                    if let Some(value) = node.resource_permissions {
                        (value, PermissionOrigin::WorkflowNode)
                    } else if let Some(value) = definition.profile().permissions {
                        (value, PermissionOrigin::Profile)
                    } else {
                        (
                            ResourcePermissionSet::default(),
                            PermissionOrigin::ModeDefault,
                        )
                    }
                });
                WorkflowAgentInspection {
                    address,
                    profile: node.profile.clone(),
                    inspection: self.inspect_child(&node.profile, &node.selection),
                    permissions: entry.map(|(value, _)| value),
                    permission_origin: entry.map(|(_, origin)| origin),
                }
            })
            .collect()
    }
}
