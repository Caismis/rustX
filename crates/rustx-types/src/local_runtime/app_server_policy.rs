//! User-process resource policy. Never part of durable Session selections.
use rustx_execution_protocol::Seconds;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AppServerPolicy {
    /// Instance-wide native roots for standalone commands and filesystem RPCs.
    /// Empty denies these operations. Only User/Host configuration owns grants.
    #[schemars(length(max = 32))]
    pub environment_roots: Vec<std::path::PathBuf>,
    /// Optional explicit cap on concurrently resident runtimes (`Loading`,
    /// `Loaded`, `Unloading`, and reserved creations). `None` leaves residency
    /// uncapped while idle reaping and host/transport limits continue to apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 256))]
    pub max_resident_runtimes: Option<usize>,
    #[schemars(range(min = 1, max = 1024))]
    pub max_connections: usize,
    #[schemars(range(min = 1, max = 4096))]
    pub max_external_attachments: usize,
    #[schemars(with = "f64", range(min = 0.001, max = 86400), extend("multipleOf" = 0.001))]
    pub idle_grace_seconds: Seconds,
    #[schemars(with = "f64", range(min = 0.001, max = 3600), extend("multipleOf" = 0.001))]
    pub shutdown_deadline_seconds: Seconds,
}
impl Default for AppServerPolicy {
    fn default() -> Self {
        Self {
            environment_roots: Vec::new(),
            max_resident_runtimes: None,
            max_connections: 32,
            max_external_attachments: 64,
            idle_grace_seconds: Seconds::from_secs(300),
            shutdown_deadline_seconds: Seconds::from_secs(30),
        }
    }
}
impl AppServerPolicy {
    /// # Errors
    /// Rejects zero and operationally unreasonable process budgets.
    pub fn validate(&self) -> Result<(), String> {
        if self.environment_roots.len() > 32
            || self.environment_roots.iter().any(|path| {
                !path.is_absolute()
                    || path
                        .to_str()
                        .is_none_or(|path| path.len() > 4096 || path.contains('\0'))
                    || path
                        .components()
                        .any(|part| matches!(part, std::path::Component::ParentDir))
            })
            || self
                .max_resident_runtimes
                .is_some_and(|limit| !(1..=256).contains(&limit))
            || !(1..=1024).contains(&self.max_connections)
            || !(1..=4096).contains(&self.max_external_attachments)
        {
            return Err("invalid app_server policy: positive bounded resource limits and deadlines required".into());
        }
        if !(1..=86_400_000).contains(&self.idle_grace_seconds.as_millis()) {
            return Err("app_server.idle_grace_seconds must be between 0.001 and 86400".into());
        }
        if !(1..=3_600_000).contains(&self.shutdown_deadline_seconds.as_millis()) {
            return Err(
                "app_server.shutdown_deadline_seconds must be between 0.001 and 3600".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn process_budgets_are_positive_bounded_and_strict() {
        let default = AppServerPolicy::default();
        assert_eq!(default.max_resident_runtimes, None);
        assert!(default.validate().is_ok());
        assert_eq!(toml::from_str::<AppServerPolicy>("").unwrap(), default);
        assert!(toml::Value::try_from(&default).is_ok());
        assert_eq!(
            serde_json::from_str::<AppServerPolicy>(r#"{"max_resident_runtimes":null}"#).unwrap(),
            default
        );
        for field in [
            "max_resident_runtimes",
            "max_connections",
            "max_external_attachments",
            "idle_grace_seconds",
            "shutdown_deadline_seconds",
        ] {
            let mut value = serde_json::to_value(AppServerPolicy::default()).unwrap();
            value[field] = 0.into();
            assert!(
                serde_json::from_value::<AppServerPolicy>(value)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        assert!(toml::from_str::<AppServerPolicy>("unknown = 1").is_err());
        let impossible = AppServerPolicy {
            max_resident_runtimes: Some(usize::MAX),
            ..AppServerPolicy::default()
        };
        assert!(impossible.validate().is_err());
    }
    #[test]
    fn schema_and_startup_accept_the_same_policy_bounds() {
        let schema = serde_json::to_value(schemars::schema_for!(AppServerPolicy)).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&serde_json::json!({})));
        assert!(validator.is_valid(&serde_json::json!({"max_resident_runtimes": null})));
        for (field, max) in [
            ("max_resident_runtimes", 256_u64),
            ("max_connections", 1024),
            ("max_external_attachments", 4096),
            ("idle_grace_seconds", 86_400),
            ("shutdown_deadline_seconds", 3_600),
        ] {
            assert_eq!(
                schema["properties"][field]["minimum"].as_f64(),
                Some(if field.ends_with("_seconds") {
                    0.001
                } else {
                    1.0
                })
            );
            assert_eq!(schema["properties"][field]["maximum"], max);
            for (number, valid) in [(0, false), (1, true), (max, true), (max + 1, false)] {
                let mut value = serde_json::to_value(AppServerPolicy::default()).unwrap();
                value[field] = number.into();
                assert_eq!(validator.is_valid(&value), valid, "{field}={number}");
                assert_eq!(
                    serde_json::from_value::<AppServerPolicy>(value)
                        .unwrap()
                        .validate()
                        .is_ok(),
                    valid
                );
            }
        }
    }
}
