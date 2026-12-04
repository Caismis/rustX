//! Metadata and identity for installed Agent Plugins 1.0 packages.
mod diagnostics;
mod index;
mod loader;
mod manifest;
mod mcp;
mod reader;

pub use diagnostics::{PluginBoundary, PluginDiagnostic, PluginDiagnosticCode, PluginSeverity};
pub use index::{
    PLUGIN_COLLECTION, PLUGIN_REFRESH_STATE, PluginCacheKey, PluginCacheRelease, PluginCatalog,
    PluginIndex, PluginInstallation, PluginRefreshState, PluginWatchPaths,
    force_local_plugin_refresh,
};
pub(crate) use index::{PluginCollection, local_manifest_watch_paths};
pub use loader::{PluginDescriptor, PluginSkill, PluginSkillFrontmatter};
pub(crate) use manifest::{MANIFEST_PATH, parse_manifest};
pub use manifest::{PluginAuthor, PluginManifest};
pub use mcp::{PluginMcp, PluginMcpTransport};
pub(crate) use reader::read_retained_descriptor;
pub use rustx_types::plugins::{
    PluginBindingKey, PluginProvenance, PluginRef, PluginRelease, PluginSourceId, PluginSourceScope,
};

pub(crate) fn valid_refresh(value: &str) -> bool {
    let value = value.strip_prefix("scope-").unwrap_or(value);
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests;
