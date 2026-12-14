//! One mutable head atomically publishes a complete refresh generation. Overflow
//! pages are immutable and addressed by the digest of their exact bytes.
use super::index::{PLUGIN_COLLECTION, PLUGIN_REFRESH_STATE, evidence};
use super::reader::{CollectionAccess, ReadBudget};
use super::{PluginBindingKey, PluginRef, PluginRelease};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::runtime::CancellationSignal;
use rustx_bounded_file::MAX_RESOURCE_BYTES;
use rustx_confined_fs::{Expectation, PackageDirectory, WriteTarget};
use rustx_execution_protocol::EntryKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Host-owned refresh metadata. Workspace publication uses the Client's source writer.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRefreshState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<String>,
    #[serde(deserialize_with = "crate::runtime::workflow::deserialize_unique_map")]
    revisions: BTreeMap<PluginBindingKey, Vec<(String, String)>>,
}

mod index;
pub(crate) use index::PluginRefreshHistory;
use index::RefreshIndex;

fn release_key(name: &str, release: &PluginRelease) -> String {
    evidence(b"rustx plugin refresh release v1\0", &(name, release))
}

const PAGE_DIRECTORY: &str = ".rustx-plugin-pages";

fn page_path(agents: &Path, digest: &str) -> PathBuf {
    agents.join(PAGE_DIRECTORY).join(format!("{digest}.json"))
}

impl PluginRefreshState {
    /// Decode one closed page, validating all identities before following links.
    /// # Errors
    /// Rejects malformed, oversized or invalid refresh metadata.
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() as u64 > MAX_RESOURCE_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let state: Self = serde_json::from_slice(bytes).map_err(io::Error::other)?;
        if state
            .previous
            .as_deref()
            .is_some_and(|id| !rustx_execution_protocol::skills::valid_cache_id(id))
            || state.revisions.values().any(|history| {
                history.is_empty()
                    || history.iter().any(|(key, revision)| {
                        !rustx_execution_protocol::skills::valid_cache_id(key)
                            || !super::valid_refresh(revision)
                    })
            })
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        state.validate_unique()?;
        Ok(state)
    }

    pub(super) fn load(
        head: Option<&[u8]>,
        agents: &Path,
        access: CollectionAccess<'_>,
        budget: &ReadBudget<'_>,
    ) -> io::Result<RefreshIndex> {
        budget.check()?;
        let state = RefreshIndex::new()?;
        let Some(head) = head else { return Ok(state) };
        let mut page = Self::decode(head)?;
        loop {
            budget.check()?;
            let previous = page.previous.clone();
            state.append(page, budget)?;
            let Some(digest) = previous else { break };
            let bytes = access
                .read_host_state(
                    &page_path(agents, &digest),
                    &budget.for_package(),
                    MAX_RESOURCE_BYTES,
                )?
                .ok_or(io::ErrorKind::InvalidData)?;
            if format!("{:x}", Sha256::digest(&bytes)) != digest {
                return Err(io::ErrorKind::InvalidData.into());
            }
            page = Self::decode(&bytes)?;
        }
        Ok(state)
    }

    fn validate_unique(&self) -> io::Result<()> {
        for history in self.revisions.values() {
            let mut keys = BTreeSet::new();
            if history.iter().any(|(key, _)| !keys.insert(key)) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(())
    }

    pub(crate) fn prepare_refresh(
        head: Option<&[u8]>,
        agents: &Path,
        endpoint: Option<&LocalExecutionEndpoint>,
        reference: &PluginRef,
        expected: Option<&str>,
    ) -> io::Result<(String, Vec<u8>)> {
        let signal = CancellationSignal::default();
        let access = endpoint.map_or(CollectionAccess::Local, CollectionAccess::Workspace);
        let state = Self::load(head, agents, access, &ReadBudget::new(&signal))?;
        let revision = state.advance(
            reference,
            expected,
            &agents.join(PLUGIN_COLLECTION),
            endpoint,
        )?;
        let bytes = state.encode(|digest, bytes| {
            store_refresh_page(agents, endpoint, reference, digest, bytes)
        })?;
        Ok((revision, bytes))
    }
}

fn store_refresh_page(
    agents: &Path,
    endpoint: Option<&LocalExecutionEndpoint>,
    reference: &PluginRef,
    digest: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let path = page_path(agents, digest);
    let signal = CancellationSignal::default();
    let budget = ReadBudget::new(&signal);
    let access = endpoint.map_or(CollectionAccess::Local, CollectionAccess::Workspace);
    if let Some(existing) = access.read_host_state(&path, &budget, MAX_RESOURCE_BYTES)? {
        return if existing == bytes {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        };
    }
    if let Some(endpoint) = endpoint {
        endpoint.read_workspace_source(&path, budget.deadline, |connection, relative| {
            if connection.plugin_source_authority(budget.deadline)? != reference.source.authority {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            connection
                .write_file(relative, bytes, None, |_| Ok(()))
                .map(|_| ())
        })
    } else {
        let (parent, missing) =
            PackageDirectory::open(agents)?.descend_deepest(Path::new(PAGE_DIRECTORY))?;
        WriteTarget::prepare(
            parent,
            path.file_name().expect("page name"),
            missing,
            Expectation::Absent,
        )?
        .stage(|file| file.write_all(bytes))?
        .publish()?
        .finish()
        .map(|_| ())
    }
}

/// Atomically advance the host-owned refresh revision for a local collection.
/// The source transaction owns the surrounding collection revision check.
/// # Errors
/// Rejects invalid state and concurrent replacement of the refresh document.
pub fn force_local_plugin_refresh(
    agents: &Path,
    reference: &PluginRef,
    expected: Option<&str>,
) -> io::Result<String> {
    let directory = PackageDirectory::open(agents)?;
    let target = WriteTarget::prepare(
        directory,
        OsStr::new(PLUGIN_REFRESH_STATE),
        Vec::new(),
        Expectation::Current,
    )?;
    let bytes = target
        .original()
        .map(|_| target.read_original_bounded(MAX_RESOURCE_BYTES))
        .transpose()?;
    let (revision, bytes) =
        PluginRefreshState::prepare_refresh(bytes.as_deref(), agents, None, reference, expected)?;
    target
        .stage(|file| file.write_all(&bytes))?
        .publish()?
        .finish()?;
    Ok(revision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{PluginSourceId, PluginSourceScope};
    use std::fs;

    #[test]
    fn plugin_scale_refresh_history_spills_and_reopens_at_a_fixed_window() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().canonicalize().unwrap();
        fs::create_dir(agents.join(PAGE_DIRECTORY)).unwrap();
        let signal = CancellationSignal::new();
        let binding = PluginBindingKey::try_from("cad".to_owned()).unwrap();
        let release = |i: usize| PluginRelease::Version(i.to_string());
        let mut previous = None;
        for page in 0..32 {
            let pairs: Vec<_> = (page * 512..(page + 1) * 512)
                .map(|i| (release_key("cad", &release(i)), format!("{i:032x}")))
                .collect();
            let head = serde_json::to_vec(&serde_json::json!({
                "previous": previous, "revisions": {"cad": pairs}
            }))
            .unwrap();
            if matches!(page, 7 | 31) {
                let index = PluginRefreshState::load(
                    Some(&head),
                    &agents,
                    CollectionAccess::Local,
                    &ReadBudget::new(&signal),
                )
                .unwrap();
                let history = index.history(&binding).unwrap();
                assert_eq!(
                    history.latest(),
                    Some(format!("{:032x}", (page + 1) * 512 - 1).as_str())
                );
                for i in 0..(page + 1) * 512 {
                    assert_eq!(
                        history.lookup("cad", &release(i)).unwrap(),
                        Some(format!("{i:032x}"))
                    );
                }
                let (cache, disk) = index.storage_bytes();
                assert_eq!(cache, 256 * 1024);
                assert!(disk > cache && disk < (page + 1) * 512 * 512);
            }
            let digest = format!("{:x}", Sha256::digest(&head));
            fs::write(page_path(&agents, &digest), head).unwrap();
            previous = Some(digest);
        }
        let duplicate = serde_json::to_vec(&serde_json::json!({
            "previous": previous, "revisions": {"cad": [[release_key("cad", &release(0)), "a".repeat(32)]]}
        })).unwrap();
        let load = || {
            PluginRefreshState::load(
                Some(&duplicate),
                &agents,
                CollectionAccess::Local,
                &ReadBudget::new(&signal),
            )
        };
        assert_eq!(load().unwrap_err().kind(), io::ErrorKind::InvalidData);
        signal.cancel();
        assert_eq!(load().unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn plugin_scale_decode_enforces_page_bytes_and_link_identity() {
        let mut bytes = br#"{"revisions":{}}"#.to_vec();
        bytes.resize(usize::try_from(MAX_RESOURCE_BYTES).unwrap(), b' ');
        assert_eq!(
            PluginRefreshState::decode(&bytes).unwrap(),
            PluginRefreshState::default()
        );
        bytes.push(b' ');
        assert_eq!(
            PluginRefreshState::decode(&bytes).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert!(PluginRefreshState::decode(br#"{"previous":"../other","revisions":{}}"#).is_err());
        let pair = serde_json::json!(["a".repeat(64), "b".repeat(32)]);
        let duplicate = serde_json::json!({"revisions": {"cad": [pair, pair]}});
        assert!(PluginRefreshState::decode(&serde_json::to_vec(&duplicate).unwrap()).is_err());
    }

    #[test]
    fn plugin_scale_refresh_pages_publish_atomically_and_reject_missing_or_corrupt_data() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().canonicalize().unwrap();
        let reference = PluginRef {
            source: PluginSourceId {
                scope: PluginSourceScope::User,
                authority: "a".repeat(64),
                binding: PluginBindingKey::try_from("cad".to_owned()).unwrap(),
            },
            name: "cad".into(),
            release: PluginRelease::Version("next".into()),
            refresh: None,
        };
        fs::create_dir_all(agents.join(PLUGIN_COLLECTION).join("cad")).unwrap();
        let mut original = PluginRefreshState::default();
        let history = original
            .revisions
            .entry(reference.source.binding.clone())
            .or_default();
        for index in 0..11_000 {
            history.push((format!("{index:064x}"), format!("{index:032x}")));
        }
        let expected = history.last().unwrap().1.clone();
        let index = RefreshIndex::new().unwrap();
        index
            .append(original, &ReadBudget::new(&CancellationSignal::new()))
            .unwrap();
        let head = index
            .encode(|digest, bytes| {
                assert!(bytes.len() as u64 <= MAX_RESOURCE_BYTES);
                store_refresh_page(&agents, None, &reference, digest, bytes)
            })
            .unwrap();
        let page = PluginRefreshState::decode(&head).unwrap().previous.unwrap();
        let path = agents.join(PLUGIN_REFRESH_STATE);
        fs::write(&path, &head).unwrap();
        let signal = CancellationSignal::default();
        let load = |bytes: &[u8]| {
            PluginRefreshState::load(
                Some(bytes),
                &agents,
                CollectionAccess::Local,
                &ReadBudget::new(&signal),
            )
        };
        assert_eq!(
            load(&head)
                .unwrap()
                .history(&reference.source.binding)
                .unwrap()
                .latest(),
            Some(expected.as_str())
        );
        let stale = WriteTarget::prepare(
            PackageDirectory::open(&agents).unwrap(),
            OsStr::new(PLUGIN_REFRESH_STATE),
            Vec::new(),
            Expectation::Current,
        )
        .unwrap()
        .stage(|file| file.write_all(&head))
        .unwrap();
        let revision = force_local_plugin_refresh(&agents, &reference, Some(&expected)).unwrap();
        assert!(stale.publish().is_err());
        let published = fs::read(&path).unwrap();
        assert_eq!(
            load(&published)
                .unwrap()
                .history(&reference.source.binding)
                .unwrap()
                .latest(),
            Some(revision.as_str())
        );
        assert_eq!(
            load(&head)
                .unwrap()
                .history(&reference.source.binding)
                .unwrap()
                .latest(),
            Some(expected.as_str())
        );
        let segment = page_path(&agents, &page);
        fs::write(&segment, b"{}").unwrap();
        assert!(load(&published).is_err());
        assert!(force_local_plugin_refresh(&agents, &reference, Some(&revision)).is_err());
        assert_eq!(fs::read(path).unwrap(), published);
        fs::remove_file(segment).unwrap();
        assert!(load(&published).is_err());
    }
}
