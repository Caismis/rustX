use super::{LineageSide, SessionCatalog, SessionError, SessionId, SessionNodeId, SessionSnapshot};
use rustx_observation::content::CanonicalContentLocator;
use rustx_session::working_set::SurfaceRevision;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ForkPoint {
    Message {
        numbered_title: bool,
        revision: SurfaceRevision,
        boundary: CanonicalContentLocator,
        side: LineageSide,
    },
    Projection {
        ledger: rustx_model::context::resources::LedgerFrontier,
        activation: rustx_model::context::checkpoint::ProjectionActivationId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ForkSource {
    pub session_id: SessionId,
    pub node_id: Option<SessionNodeId>,
    pub point: ForkPoint,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ForkReceipt {
    pub source: ForkSource,
    pub target: SessionId,
}

impl SessionCatalog {
    /// Find a committed independent fork without opening either session database.
    /// # Errors
    /// Rejects a mismatched source or a retired destination.
    pub fn fork_receipt(
        &self,
        operation: Uuid,
        source: &SessionId,
    ) -> Result<Option<SessionSnapshot>, SessionError> {
        self.lookup_fork(operation, source, None)
    }

    pub(crate) fn lookup_fork(
        &self,
        operation: Uuid,
        source: &SessionId,
        expected: Option<&ForkSource>,
    ) -> Result<Option<SessionSnapshot>, SessionError> {
        let Some(receipt) = self.document.forks.get(&operation) else {
            return Ok(None);
        };
        if &receipt.source.session_id != source
            || expected.is_some_and(|request| request != &receipt.source)
        {
            return Err(SessionError::Store(
                rustx_session::StoreError::CorrelationConflict {
                    correlation: operation.to_string(),
                },
            ));
        }
        self.snapshot(&receipt.target).map(Some)
    }
}

impl super::PreparedLineage {
    pub(crate) fn with_fork(mut self, operation: Uuid, source: ForkSource) -> Self {
        self.creation = Some(super::lineage::Creation::Fork(operation, Box::new(source)));
        self
    }
}

impl SessionCatalog {
    fn pending_forks(&self) -> PathBuf {
        self.product.root().join("pending-forks")
    }

    pub(super) fn fork_marker(&self, id: &SessionId) -> PathBuf {
        self.pending_forks().join(id.as_str())
    }

    pub(super) fn begin_copy(&self, id: &SessionId) -> Result<PathBuf, SessionError> {
        let path = self.fork_marker(id);
        self.product
            .confined(&path)
            .and_then(|_| fs::create_dir_all(self.pending_forks()))
            .and_then(|()| fs::File::create_new(&path))
            .map_err(|error| SessionError::Io {
                path: path.clone(),
                detail: error.to_string(),
            })?;
        Ok(path)
    }

    pub(super) fn pending_copies(&self) -> Result<Vec<SessionId>, SessionError> {
        let dir = self.pending_forks();
        let fail = |error: io::Error| SessionError::Io {
            path: dir.clone(),
            detail: error.to_string(),
        };
        let entries = match self.product.confined(&dir).and_then(fs::read_dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            result => result.map_err(fail)?,
        };
        entries
            .map(|entry| {
                let entry = entry.map_err(fail)?;
                if !entry.file_type().map_err(fail)?.is_file() {
                    return Err(SessionError::Catalog {
                        detail: "expected a private fork marker".into(),
                    });
                }
                SessionId::parse(entry.file_name().to_string_lossy())
                    .map_err(|detail| SessionError::Catalog { detail })
            })
            .collect()
    }

    pub(crate) fn recover_private_sessions(&self) -> Result<(), SessionError> {
        for id in self.pending_copies()? {
            if !self.document.sessions.contains_key(&id) && !self.is_session_deleted_or_retired(&id)
            {
                self.discard_private_session_id(&id)?;
            }
            remove_marker(self.fork_marker(&id))?;
        }
        Ok(())
    }
}

fn remove_marker(path: PathBuf) -> Result<(), SessionError> {
    fs::remove_file(&path).map_err(|e| SessionError::Io {
        path,
        detail: e.to_string(),
    })
}

impl super::PreparedLineage {
    pub(super) fn finish_copy(&self) -> Result<(), SessionError> {
        if let Some(marker) = &self.fork_marker {
            remove_marker(marker.clone())?;
        }
        Ok(())
    }
}

impl ForkSource {
    pub(super) fn child_name(&self, catalog: &super::CatalogDocument) -> Option<String> {
        fn title(session: &super::PersistedSession) -> Option<&str> {
            session
                .name
                .as_deref()
                .or_else(|| {
                    session
                        .generated_title
                        .as_ref()
                        .map(|title| title.text.as_str())
                })
                .or(session.display_preview.as_deref())
        }
        if !matches!(
            self.point,
            ForkPoint::Message {
                numbered_title: true,
                ..
            }
        ) {
            return None;
        }
        let source = title(catalog.sessions.get(&self.session_id)?)?;
        let taken: std::collections::HashSet<_> =
            catalog.sessions.values().filter_map(title).collect();
        let mut name = super::catalog_commit::normalize_name(&increment_title(source)).ok()?;
        while taken.contains(name.as_str()) {
            name = increment_title(&name);
        }
        Some(name)
    }
}

// Copyright (c) 2026 DeepSeek. MIT. Fork title policy adapted from Harness.
// See web-console/PROVENANCE.md and web-console/public/LICENSE-DeepSeek-Harness.txt.
fn increment_title(title: &str) -> String {
    use super::SESSION_NAME_LIMIT;
    for (open, close) in [('(', ')'), ('（', '）')] {
        let Some((stem, digits)) = title.strip_suffix(close).and_then(|s| s.rsplit_once(open))
        else {
            continue;
        };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let digits = digits.trim_start_matches('0');
        let prefix = digits.trim_end_matches('9');
        let zeros = digits.len() - prefix.len();
        if prefix.len().max(1) + zeros + 2 > SESSION_NAME_LIMIT {
            break;
        }
        let mut next = prefix.to_owned();
        let last = next.pop().unwrap_or('0');
        next.push(char::from_u32(u32::from(last) + 1).expect("ASCII digit"));
        next.push_str(&"0".repeat(zeros));
        let mut name: String = stem
            .chars()
            .take(SESSION_NAME_LIMIT - next.len() - 2)
            .collect();
        name.push(open);
        name.push_str(&next);
        name.push(close);
        return name;
    }
    let mut name: String = title.chars().take(SESSION_NAME_LIMIT - 4).collect();
    name.push_str(" (1)");
    name
}

#[test]
fn fork_suffix_handles_width_carry_and_scalar_limits() {
    assert_eq!(increment_title("Roadmap"), "Roadmap (1)");
    assert_eq!(increment_title("(9)"), "(10)");
    assert_eq!(increment_title("计划 （009）"), "计划 （10）");
    assert_eq!(
        increment_title(&format!("({})", "9".repeat(100))),
        format!("(1{})", "0".repeat(100))
    );
    assert_eq!(
        increment_title(&"🙂".repeat(120)),
        format!("{} (1)", "🙂".repeat(116))
    );
    assert_eq!(
        increment_title(&format!("({})", "9".repeat(118))),
        format!("({} (1)", "9".repeat(115))
    );
}
