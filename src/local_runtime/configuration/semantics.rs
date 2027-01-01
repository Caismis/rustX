use super::{BTreeMap, LaunchFailure, ModelCatalog, Origin, PathBuf, RuntimeLayer, Value};

#[derive(Debug, Clone)]
pub(in crate::local_runtime) struct SemanticFailure {
    pub(crate) field: &'static str,
    pub(crate) reason: &'static str,
    detail: String,
}

impl SemanticFailure {
    pub(in crate::local_runtime) fn new(
        field: &'static str,
        reason: &'static str,
        detail: String,
    ) -> Self {
        Self {
            field,
            reason,
            detail,
        }
    }

    pub(in crate::local_runtime) fn catalog(
        error: &rustx_declarations::model::catalog::ModelCatalogError,
    ) -> Self {
        let (field, reason) = error.classification();
        Self::new(field, reason, error.to_string())
    }

    pub(crate) fn summary(&self) -> String {
        format!("{} at {}", self.reason, self.field)
    }

    pub(in crate::local_runtime) fn owner(
        &self,
        provenance: &BTreeMap<String, Origin>,
    ) -> Option<PathBuf> {
        fn overlaps(field: &[&str], unit: &[&str]) -> bool {
            match (field.split_first(), unit.split_first()) {
                (None, _) | (_, None) => true,
                (Some((&"*", field)), Some((_, _))) => {
                    (1..=unit.len()).any(|taken| overlaps(field, &unit[taken..]))
                }
                (Some((segment, field)), Some((name, unit))) => {
                    segment == name && overlaps(field, unit)
                }
            }
        }
        let field: Vec<_> = self.field.split('.').collect();
        let mut owners = provenance.iter().filter_map(|(unit, origin)| {
            let unit: Vec<_> = unit.split('.').collect();
            overlaps(&field, &unit).then_some(origin)
        });
        let first = owners.next()?;
        let document = match first {
            Origin::User { document, .. }
            | Origin::Workspace { document, .. }
            | Origin::Session { document, .. } => document,
            Origin::Builtin | Origin::Process { .. } => return None,
        };
        owners
            .all(|origin| origin == first)
            .then(|| document.clone())
    }

    pub(in crate::local_runtime) fn launch(self, document: Option<PathBuf>) -> LaunchFailure {
        LaunchFailure::at(
            document,
            self.field,
            self.reason,
            "correct this value in User or Workspace rustx.toml",
            self.detail,
        )
    }
}

impl From<super::super::config::ConstraintFailure> for SemanticFailure {
    fn from(failure: super::super::config::ConstraintFailure) -> Self {
        Self::new(failure.field, failure.reason, failure.error.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Composition {
    Complete,
    NoDefaultModel,
}

pub(in crate::local_runtime) fn catalog_document(
    layer: &RuntimeLayer,
) -> crate::model::catalog::ModelCatalogDocument {
    authored_catalog(layer).into()
}

pub(in crate::local_runtime) fn authored_catalog(
    layer: &RuntimeLayer,
) -> crate::model::authoring::Catalog {
    crate::model::authoring::Catalog {
        providers: layer.providers.clone().unwrap_or_default(),
        models: layer.models.clone().unwrap_or_default(),
    }
}

/// A model can reference a Provider owned by another source. If that Provider
/// is removed, keep recoverable orphan entries editable outside the live catalog.
pub(in crate::local_runtime) fn available_catalog(
    layer: &RuntimeLayer,
    may_omit_orphan: impl Fn(&str) -> bool,
) -> crate::model::authoring::Catalog {
    let mut catalog = authored_catalog(layer);
    catalog.models.retain(|name, model| {
        catalog.providers.contains_key(&model.provider) || !may_omit_orphan(name)
    });
    catalog
}

pub(in crate::local_runtime) fn source_semantics(
    layer: &RuntimeLayer,
) -> Result<(), SemanticFailure> {
    for provider in layer
        .providers
        .iter()
        .flat_map(|providers| providers.values())
    {
        if let Some(name) = &provider.display_name
            && (name.is_empty()
                || name.trim() != name
                || name.chars().count() > 100
                || name.chars().any(char::is_control)
                || name.contains(['\u{2028}', '\u{2029}']))
        {
            return Err(SemanticFailure::new(
                "providers.*.display_name",
                "invalid provider display name",
                "use a single line of 1–100 characters without leading or trailing spaces".into(),
            ));
        }
        if let Some(icon) = &provider.icon
            && (icon.is_empty()
                || icon.len() > 64
                || !icon
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || icon.starts_with('-')
                || icon.ends_with('-'))
        {
            return Err(SemanticFailure::new(
                "providers.*.icon",
                "invalid provider icon",
                "use a LobeHub icon slug of 1–64 lowercase letters, digits or internal hyphens"
                    .into(),
            ));
        }
    }
    if let Some(policy) = &layer.app_server {
        policy.validate().map_err(|detail| {
            SemanticFailure::new("app_server", "invalid App Server process policy", detail)
        })?;
    }
    ModelCatalog::validate_entries(catalog_document(layer))
        .map_err(|error| SemanticFailure::catalog(&error))?;
    let config = layer
        .clone()
        .resolve()
        .map_err(|detail| SemanticFailure::new("agent.model", "invalid model selection", detail))?;
    config.validate_authored()?;
    Ok(())
}

pub(in crate::local_runtime) fn composition_semantics(
    merged: &RuntimeLayer,
) -> Result<Composition, SemanticFailure> {
    source_semantics(merged)?;
    let catalog = ModelCatalog::from_document(catalog_document(merged));
    let config = merged
        .clone()
        .resolve()
        .map_err(|detail| SemanticFailure::new("agent.model", "invalid model selection", detail))?;
    let Some(model) = &config.agent.model else {
        return match catalog {
            Ok(_) | Err(rustx_declarations::model::catalog::ModelCatalogError::EmptyCatalog) => {
                Ok(Composition::NoDefaultModel)
            }
            Err(error) => Err(SemanticFailure::catalog(&error)),
        };
    };
    let models = catalog.map_err(|error| SemanticFailure::catalog(&error))?;
    crate::model::session::analyze_session_model_config(&models, model).map_err(|error| {
        let (field, reason) = error.classification();
        SemanticFailure::new(field, reason, error.to_string())
    })?;
    Ok(Composition::Complete)
}

pub(in crate::local_runtime) fn authoring_schema() -> Value {
    serde_json::to_value(crate::toml_authoring::source_schema::<RuntimeLayer>())
        .expect("schema serializes")
}
