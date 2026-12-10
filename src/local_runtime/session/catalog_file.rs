//! A published catalog can be reused only after checking the current file bytes.
use std::{collections::BTreeMap, fs, path::Path};

use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::Value;

use super::uploads::{UploadAllocation, UploadWorkspace};

use super::{CatalogDocument, SessionCatalog, SessionError, validate_document};

#[derive(Debug)]
pub(super) struct PublishedCatalog {
    pub generation: u64,
    pub bytes: Vec<u8>,
}

pub(super) fn decode(bytes: &[u8], path: &Path) -> Result<CatalogDocument, SessionError> {
    let document = serde_json::from_slice(bytes).map_err(|error| SessionError::Catalog {
        detail: format!("cannot decode {}: {error}", path.display()),
    })?;
    validate_document(&document)?;
    Ok(document)
}

// A path alone cannot authorize cleanup on the Client. Drop only those obsolete
// claims. All other records still pass through their strict typed decoders.
pub(super) fn upload_allocations<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, UploadAllocation>, D::Error> {
    let mut claims = BTreeMap::<String, Value>::deserialize(input)?;
    let before = claims.len();
    claims.retain(|_, claim| !claim.get("workspace").is_some_and(Value::is_string));
    if before != claims.len() {
        tracing::info!(
            discarded = before - claims.len(),
            "Discarding path-only upload allocations"
        );
    }
    claims
        .into_iter()
        .map(|(id, claim)| Ok((id, serde_json::from_value(claim).map_err(D::Error::custom)?)))
        .collect()
}

fn workspace_claims(mut roots: Vec<Value>) -> serde_json::Result<Vec<UploadWorkspace>> {
    let before = roots.len();
    roots.retain(|root| !root.is_string());
    if before != roots.len() {
        tracing::info!(
            discarded = before - roots.len(),
            "Discarding path-only upload cleanup claims"
        );
    }
    roots.into_iter().map(serde_json::from_value).collect()
}

pub(super) fn upload_preparations<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<super::SessionId, Vec<UploadWorkspace>>, D::Error> {
    BTreeMap::<super::SessionId, Vec<Value>>::deserialize(input)?
        .into_iter()
        .map(|(id, roots)| Ok((id, workspace_claims(roots).map_err(D::Error::custom)?)))
        .collect()
}

pub(super) fn deletion_workspaces<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Vec<UploadWorkspace>, D::Error> {
    workspace_claims(Vec::deserialize(input)?).map_err(D::Error::custom)
}

impl SessionCatalog {
    pub(super) fn stored_generation(&self) -> Result<Option<u64>, SessionError> {
        let path = self
            .product
            .confined(&self.path)
            .map_err(|error| SessionError::Io {
                path: self.root.clone(),
                detail: error.to_string(),
            })?;
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path).map_err(|error| SessionError::Io {
            path: path.clone(),
            detail: error.to_string(),
        })?;
        if let Some(published) = &self.published
            && published.bytes == bytes
        {
            return Ok(Some(published.generation));
        }
        decode(&bytes, &path).map(|document| Some(document.generation))
    }
}
