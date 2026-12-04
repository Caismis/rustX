//! One shared raw-to-exposed mapping for plugin-generated MCP tool names.
//!
//! A plugin registration deliberately keeps three identities apart:
//!
//! ```text
//! plugin:<plugin>:<raw-server>   registration identity (routing, ToolId)
//! mcp__<plugin>__<server>__<tool> model-visible exposed name
//! <raw-tool>                      what tools/call and permissions use
//! ```
//!
//! No consumer may parse an exposed alias back into a registration or a raw
//! name. Every seam that needs the raw name reads
//! [`ToolDefinition::source_local_name`](crate::tools::types::ToolDefinition::source_local_name).
//!
//! Allocation is a pure function of the reserved name set and the ordered
//! plugin tool identities, so the same assembled catalog always produces the
//! same exposed names regardless of the order identities were discovered in.

use crate::runtime::identity::McpServerId;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// The registration namespace prefix of a generated plugin MCP server.
pub const PLUGIN_MCP_NAMESPACE: &str = "plugin:";

/// The provider-visible cap of one tool name, in ASCII bytes, including the
/// `mcp__` prefix and any identity suffix.
pub const MAX_EXPOSED_TOOL_NAME_BYTES: usize = 64;

/// The identity-suffix length, in lowercase hex digits, of a disambiguated name.
const SUFFIX_HEX: usize = 10;

/// The plugin-qualified registration identity of one raw server name.
///
/// Manifest names cannot contain `:`, so the entire remaining string belongs
/// to exactly one server. This key is stable across package versions and
/// reloads; version and refresh identity live in the package cache key.
#[must_use]
pub fn plugin_registration(plugin: &str, raw_server: &str) -> McpServerId {
    McpServerId::new(format!("{PLUGIN_MCP_NAMESPACE}{plugin}:{raw_server}"))
}

/// Whether an MCP registration ID has the generated plugin form.
pub(crate) fn is_plugin_registration(id: &McpServerId) -> bool {
    id.as_str()
        .strip_prefix(PLUGIN_MCP_NAMESPACE)
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(plugin, server)| !plugin.is_empty() && !server.is_empty())
}

/// One plugin tool identity an exposed name must be allocated for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PluginToolIdentity {
    /// The plugin-qualified registration identity.
    pub registration: McpServerId,
    /// The manifest name of the owning package.
    pub plugin: String,
    /// The original server name declared by the package.
    pub raw_server: String,
    /// The original tool name the peer publishes.
    pub raw_tool: String,
}

impl PluginToolIdentity {
    fn key(&self) -> (McpServerId, String) {
        (self.registration.clone(), self.raw_tool.clone())
    }
}

/// The allocated exposed names, keyed by registration identity and raw tool.
pub type PluginAliasTable = BTreeMap<(McpServerId, String), String>;

/// One plugin tool identity no legal exposed name could be allocated for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginAliasExhausted {
    /// The registration identity that could not be disambiguated.
    pub registration: McpServerId,
    /// The raw tool name that could not be disambiguated.
    pub raw_tool: String,
}

/// Replace every Unicode scalar outside `[A-Za-z0-9_-]` with `_`.
///
/// Permitted bytes keep their case, including `-`, so an unsanitized name is
/// never rewritten unnecessarily.
#[must_use]
pub fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// The unsuffixed exposed-name candidate of one plugin tool identity.
#[must_use]
pub fn base_exposed_name(identity: &PluginToolIdentity) -> String {
    sanitize(&format!(
        "mcp__{}__{}__{}",
        identity.plugin, identity.raw_server, identity.raw_tool
    ))
}

fn framed(registration: &McpServerId, raw_tool: &str, attempt: usize) -> Sha256 {
    let mut digest = Sha256::new();
    digest.update(b"rustx:plugin-tool-alias:v1\0");
    for field in [registration.as_str().as_bytes(), raw_tool.as_bytes()] {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field);
    }
    digest.update((attempt as u64).to_be_bytes());
    digest
}

fn suffixed(base: &str, digest: Sha256) -> String {
    let budget = MAX_EXPOSED_TOOL_NAME_BYTES - SUFFIX_HEX - 2;
    let mut name = base[..base.len().min(budget)].to_owned();
    name.push_str("__");
    for byte in digest.finalize().iter().take(SUFFIX_HEX / 2) {
        write!(name, "{byte:02x}").expect("writing a String cannot fail");
    }
    name
}

/// Allocate one exposed name per plugin tool identity.
///
/// `reserved` holds every model-facing name the generation already owns:
/// built-in, extension, host, native MCP, Managed Python and generated
/// resource-helper names. Only plugin names that actually collide or exceed
/// the provider cap receive an identity suffix.
///
/// # Errors
/// Returns the first identity for which no legal exposed name could be
/// allocated within a bound larger than the admitted catalog.
pub fn allocate(
    reserved: &BTreeSet<String>,
    identities: &[PluginToolIdentity],
) -> Result<PluginAliasTable, PluginAliasExhausted> {
    let mut ordered: Vec<&PluginToolIdentity> = identities.iter().collect();
    ordered.sort();
    ordered.dedup();
    let bases: BTreeMap<(McpServerId, String), String> = ordered
        .iter()
        .map(|identity| (identity.key(), base_exposed_name(identity)))
        .collect();
    let mut occurrences: BTreeMap<&str, usize> = BTreeMap::new();
    for base in bases.values() {
        *occurrences.entry(base.as_str()).or_default() += 1;
    }
    let mut taken: BTreeSet<String> = reserved.clone();
    let mut table = PluginAliasTable::new();
    for (key, base) in &bases {
        if base.len() <= MAX_EXPOSED_TOOL_NAME_BYTES
            && occurrences[base.as_str()] == 1
            && taken.insert(base.clone())
        {
            table.insert(key.clone(), base.clone());
        }
    }
    let bound = reserved.len() + ordered.len() + 8;
    for identity in ordered {
        let key = identity.key();
        if table.contains_key(&key) {
            continue;
        }
        let base = &bases[&key];
        let attempt = (0..=bound).find_map(|attempt| {
            let candidate = suffixed(
                base,
                framed(&identity.registration, &identity.raw_tool, attempt),
            );
            (!taken.contains(&candidate)).then_some(candidate)
        });
        match attempt {
            Some(candidate) => {
                taken.insert(candidate.clone());
                table.insert(key, candidate);
            }
            None => {
                return Err(PluginAliasExhausted {
                    registration: identity.registration.clone(),
                    raw_tool: identity.raw_tool.clone(),
                });
            }
        }
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(plugin: &str, server: &str, tool: &str) -> PluginToolIdentity {
        PluginToolIdentity {
            registration: plugin_registration(plugin, server),
            plugin: plugin.to_owned(),
            raw_server: server.to_owned(),
            raw_tool: tool.to_owned(),
        }
    }

    #[test]
    fn plug641_p2_model_alias_collision_and_length_are_order_independent() {
        let reserved: BTreeSet<String> = ["mcp__cad__tools__search".to_owned()].into();
        let long = "x".repeat(80);
        let identities = vec![
            identity("cad", "tools", "search"),
            identity("docs", "tools", "search"),
            identity("cad", "tools", &long),
            // Two distinct raw names that sanitize to one candidate.
            identity("cad", "tools", "a b"),
            identity("cad", "tools", "a/b"),
        ];
        let forward = allocate(&reserved, &identities).expect("allocation");
        let mut reversed = identities.clone();
        reversed.reverse();
        let backward = allocate(&reserved, &reversed).expect("allocation");
        assert_eq!(
            forward, backward,
            "allocation must not depend on input order"
        );

        for exposed in forward.values() {
            assert!(
                exposed.len() <= MAX_EXPOSED_TOOL_NAME_BYTES,
                "{exposed} exceeds the provider cap"
            );
            assert!(
                exposed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{exposed} is not sanitized"
            );
            assert!(
                !reserved.contains(exposed),
                "{exposed} collides with a reserved native name"
            );
        }
        let distinct: BTreeSet<&String> = forward.values().collect();
        assert_eq!(
            distinct.len(),
            forward.len(),
            "exposed names must be unique"
        );
        assert_eq!(
            forward[&(plugin_registration("docs", "tools"), "search".to_owned())],
            "mcp__docs__tools__search",
            "an unsuffixed name is used whenever it is free and unambiguous"
        );
        let cad = &forward[&(plugin_registration("cad", "tools"), "search".to_owned())];
        assert_ne!(cad, "mcp__cad__tools__search");
        assert!(cad.starts_with("mcp__cad__tools__search__"));
        // The two sanitizing-colliding raw names must not share one exposed name.
        assert_ne!(
            forward[&(plugin_registration("cad", "tools"), "a b".to_owned())],
            forward[&(plugin_registration("cad", "tools"), "a/b".to_owned())]
        );
        let suffixed_raw_tool = cad.strip_prefix("mcp__cad__tools__").unwrap();
        let unsuffixed = identity("cad", "tools", suffixed_raw_tool);
        let mut identities = identities;
        identities.push(unsuffixed.clone());
        let with_conflict = allocate(&reserved, &identities).unwrap();
        assert_eq!(&with_conflict[&unsuffixed.key()], cad);
        assert_ne!(
            &with_conflict[&identity("cad", "tools", "search").key()],
            cad
        );
    }

    #[test]
    fn plug641_p2_unsuffixed_alias_is_preferred_when_free() {
        let table =
            allocate(&BTreeSet::new(), &[identity("cad", "tools", "search")]).expect("allocation");
        assert_eq!(
            table[&(plugin_registration("cad", "tools"), "search".to_owned())],
            "mcp__cad__tools__search"
        );
    }

    #[test]
    fn sanitization_keeps_permitted_bytes_and_case() {
        assert_eq!(sanitize("Ab-9_é"), "Ab-9__");
        assert_eq!(
            base_exposed_name(&identity("cad", "tools", "Search-1")),
            "mcp__cad__tools__Search-1"
        );
    }
}
