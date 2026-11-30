//! Explicit Client grants for values used by Workspace HTTP MCP sources.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

use rustx_execution_protocol::mcp_environment::{MAX_VALUE_BYTES, Reply, Request, valid_name};

enum ValueSource {
    Environment,
    Configured(String),
}

#[derive(Default)]
pub(crate) struct Grants(BTreeMap<(String, String, String), ValueSource>);

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfiguredGrant {
    service: String,
    origin: String,
    name: String,
    value: String,
}

impl Grants {
    pub(crate) fn insert(&mut self, service: String, origin: String, name: String) -> bool {
        self.add(service, origin, name, ValueSource::Environment)
    }

    fn add(&mut self, service: String, origin: String, name: String, source: ValueSource) -> bool {
        if service.is_empty()
            || service.len() > 256
            || origin.is_empty()
            || origin.len() > 2048
            || !valid_name(&name)
            || self.0.len() >= 1024
            || self
                .0
                .contains_key(&(service.clone(), origin.clone(), name.clone()))
        {
            return false;
        }
        self.0.insert((service, origin, name), source);
        true
    }

    pub(crate) fn load_file(&mut self, path: &Path) -> Result<(), String> {
        const MAX_FILE_BYTES: u64 = 256 * 1024;
        let invalid = || "invalid private MCP grants file".to_owned();
        let parent = crate::require_private_parent(path).map_err(|_| invalid())?;
        let file =
            crate::open_private_file(&parent, crate::file_name(path).map_err(|_| invalid())?)
                .map_err(|_| invalid())?;
        let mut bytes = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(invalid());
        }
        let grants: Vec<ConfiguredGrant> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        for grant in grants {
            if grant.value.is_empty()
                || grant.value.contains('\0')
                || grant.value.len() > MAX_VALUE_BYTES
                || !self.add(
                    grant.service,
                    grant.origin,
                    grant.name,
                    ValueSource::Configured(grant.value),
                )
            {
                return Err("invalid or duplicate MCP credential grant".into());
            }
        }
        Ok(())
    }

    pub(crate) fn resolve(&self, request: &Request) -> Option<Reply> {
        self.resolve_with(request, |name| std::env::var(name).ok())
    }

    fn resolve_with(
        &self,
        request: &Request,
        get: impl Fn(&str) -> Option<String>,
    ) -> Option<Reply> {
        if !request.valid()
            || request.names.iter().any(|name| {
                !self.0.contains_key(&(
                    request.service.clone(),
                    request.origin.clone(),
                    name.clone(),
                ))
            })
        {
            return None;
        }
        let mut values = BTreeMap::new();
        let mut total = 0usize;
        for name in &request.names {
            let source = self.0.get(&(
                request.service.clone(),
                request.origin.clone(),
                name.clone(),
            ))?;
            let value = match source {
                ValueSource::Environment => get(name)?,
                ValueSource::Configured(value) => value.clone(),
            };
            total = total.checked_add(value.len())?;
            if value.is_empty() || value.contains('\0') || total > MAX_VALUE_BYTES {
                return None;
            }
            values.insert(name.clone(), value);
        }
        Some(Reply { values })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn private_file_grants_resolve_only_exact_authorized_names_without_environment() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().canonicalize().unwrap().join("grants.json");
        let document = serde_json::json!([
            {"service":"search", "origin":"https://example.test", "name":"TOKEN", "value":"configured-fixture-token"},
            {"service":"search", "origin":"https://example.test", "name":"UNUSED", "value":"unselected-fixture-value"},
            {"service":"other", "origin":"https://example.test", "name":"TOKEN", "value":"other-source-value"}
        ]);
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut grants = Grants::default();
        grants.load_file(&path).unwrap();
        let mut request = Request {
            service: "search".into(),
            origin: "https://example.test".into(),
            names: ["TOKEN".into()].into(),
        };
        assert_eq!(
            grants
                .resolve_with(&request, |_| panic!(
                    "file grants must not read process environment"
                ))
                .unwrap()
                .values,
            [("TOKEN".into(), "configured-fixture-token".into())].into()
        );
        request.origin = "https://other.test".into();
        assert!(
            grants
                .resolve_with(&request, |_| panic!("wrong origin must not resolve values"))
                .is_none()
        );
        request.origin = "https://example.test".into();
        request.names.insert("AMBIENT_TOKEN".into());
        assert!(
            grants
                .resolve_with(&request, |_| panic!(
                    "ungranted names must not resolve values"
                ))
                .is_none()
        );
        let mut duplicate = Grants::default();
        assert!(duplicate.insert(
            "search".into(),
            "https://example.test".into(),
            "TOKEN".into()
        ));
        let failure = duplicate.load_file(&path).unwrap_err();
        assert!(failure.contains("duplicate"));
        assert!(!failure.contains("configured-fixture-token"));
        for document in [
            serde_json::json!([{"service":"search", "origin":"https://example.test", "name":"TOKEN", "value":"private-fixture-value", "unknown":"private-fixture-value"}]),
            serde_json::json!([
                {"service":"search", "origin":"https://example.test", "name":"TOKEN", "value":"private-fixture-value"},
                {"service":"search", "origin":"https://example.test", "name":"TOKEN", "value":"conflicting-private-value"}
            ]),
        ] {
            std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            let failure = Grants::default().load_file(&path).unwrap_err();
            assert!(!failure.contains("private-fixture-value"));
            assert!(!failure.contains("conflicting-private-value"));
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Grants::default().load_file(&path).is_err());
    }

    #[test]
    fn grants_are_scoped_to_source_origin_and_requested_names() {
        let mut grants = Grants::default();
        assert!(grants.insert(
            "search".into(),
            "https://example.test".into(),
            "TOKEN".into()
        ));
        let mut request = Request {
            service: "search".into(),
            origin: "https://example.test".into(),
            names: BTreeSet::from(["TOKEN".into()]),
        };
        let reply = grants
            .resolve_with(&request, |_| Some("secret".into()))
            .unwrap();
        assert_eq!(reply.values.len(), 1);
        assert!(!format!("{reply:?}").contains("secret"));
        request.origin = "https://other.test".into();
        assert!(
            grants
                .resolve_with(&request, |_| Some("secret".into()))
                .is_none()
        );
        request.origin = "https://example.test".into();
        request.names.insert("UNGRANTED".into());
        assert!(
            grants
                .resolve_with(&request, |_| Some("secret".into()))
                .is_none()
        );
    }
}
