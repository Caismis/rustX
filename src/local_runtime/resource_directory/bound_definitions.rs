//! Bounded resource definition collections read through the admitted Client.

use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::runtime::resources::RuntimeResourceLoadError;
use rustx_execution_protocol::{EntryKind, EntryStamp, MAX_DIRECTORY_PAGE_ENTRIES, PageEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const READ_BUDGET: Duration = Duration::from_secs(5);

pub(in crate::local_runtime) struct BoundDefinitions<'a> {
    endpoint: &'a LocalExecutionEndpoint,
    collections: Vec<CapturedCollection>,
}

struct CapturedCollection {
    root: PathBuf,
    observation: Observation,
    extension: &'static str,
}

#[derive(PartialEq, Eq, serde::Serialize)]
enum Observation {
    Missing,
    Invalid {
        entry: EntryStamp,
        reason: &'static str,
    },
    Directory(Collection),
}

#[derive(PartialEq, Eq, serde::Serialize)]
struct Collection {
    identity: String,
    entries: Vec<PageEntry>,
}

impl<'a> BoundDefinitions<'a> {
    pub(in crate::local_runtime) fn capture(
        endpoint: &'a LocalExecutionEndpoint,
    ) -> Result<Self, RuntimeResourceLoadError> {
        Self::capture_selected(
            endpoint,
            &[(".agents/agents", "toml"), (".agents/workflows", "yaml")],
        )
    }

    pub(in crate::local_runtime) fn capture_agents(
        endpoint: &'a LocalExecutionEndpoint,
    ) -> Result<Self, RuntimeResourceLoadError> {
        Self::capture_selected(endpoint, &[(".agents/agents", "toml")])
    }

    pub(in crate::local_runtime) fn capture_workflows(
        endpoint: &'a LocalExecutionEndpoint,
    ) -> Result<Self, RuntimeResourceLoadError> {
        Self::capture_selected(endpoint, &[(".agents/workflows", "yaml")])
    }

    pub(in crate::local_runtime) fn capture_hooks(
        endpoint: &'a LocalExecutionEndpoint,
    ) -> Result<Self, RuntimeResourceLoadError> {
        Self::capture_selected(endpoint, &[(".agents/hooks", "toml")])
    }

    fn capture_selected(
        endpoint: &'a LocalExecutionEndpoint,
        descriptors: &[(&str, &'static str)],
    ) -> Result<Self, RuntimeResourceLoadError> {
        let mut collections = Vec::with_capacity(descriptors.len());
        for &(name, extension) in descriptors {
            let root = endpoint.workspace().join(name);
            let observation = list(endpoint, &root, extension)?;
            collections.push(CapturedCollection {
                root,
                observation,
                extension,
            });
        }
        Ok(Self {
            endpoint,
            collections,
        })
    }

    pub(in crate::local_runtime) fn files(
        &self,
        root: &Path,
    ) -> Result<Vec<PathBuf>, RuntimeResourceLoadError> {
        match self
            .collections
            .iter()
            .find(|collection| collection.root == root)
            .map(|collection| &collection.observation)
        {
            Some(Observation::Directory(collection)) => Ok(collection
                .entries
                .iter()
                .map(|entry| root.join(&entry.name))
                .collect()),
            Some(Observation::Invalid { reason, .. }) => Err(failure(root, reason)),
            Some(Observation::Missing) => Ok(Vec::new()),
            None => Err(failure(
                root,
                "resource collection is outside the bound catalog",
            )),
        }
    }

    pub(in crate::local_runtime) fn read(
        &self,
        path: &Path,
        byte_limit: u64,
    ) -> Result<Vec<u8>, RuntimeResourceLoadError> {
        self.read_stamped(path, byte_limit).map(|(bytes, _)| bytes)
    }

    pub(in crate::local_runtime) fn read_stamped(
        &self,
        path: &Path,
        byte_limit: u64,
    ) -> Result<(Vec<u8>, rustx_execution_protocol::FileStamp), RuntimeResourceLoadError> {
        let stamp = self.collections.iter().find_map(|captured| {
            let name = path.strip_prefix(&captured.root).ok()?.to_str()?;
            let Observation::Directory(collection) = &captured.observation else {
                return None;
            };
            let index = collection
                .entries
                .binary_search_by(|entry| entry.name.as_str().cmp(name))
                .ok()?;
            collection.entries.get(index)
        });
        let Some(entry) = stamp.filter(|entry| entry.metadata.kind == EntryKind::RegularFile)
        else {
            return Err(failure(
                path,
                "resource must be a regular file, not a symlink",
            ));
        };
        let deadline = Instant::now() + READ_BUDGET;
        let (bytes, actual) = self
            .endpoint
            .read_workspace_source(path, deadline, |connection, relative| {
                connection.read_bounded_file(relative, byte_limit, deadline, || Ok(()))
            })
            .map_err(|error| io_failure(path, error))?;
        if actual != entry.metadata.stamp {
            return Err(failure(
                path,
                "resource changed during capture; rescan to retry",
            ));
        }
        Ok((bytes, actual))
    }

    pub(in crate::local_runtime) fn verify(&self) -> Result<(), RuntimeResourceLoadError> {
        for captured in &self.collections {
            if list(self.endpoint, &captured.root, captured.extension)? != captured.observation {
                return Err(failure(
                    &captured.root,
                    "resource definitions changed during capture; rescan to retry",
                ));
            }
        }
        Ok(())
    }

    pub(in crate::local_runtime) fn revisions(
        &self,
    ) -> impl Iterator<Item = (PathBuf, String)> + '_ {
        self.collections.iter().map(|captured| {
            let bytes = serde_json::to_vec(&captured.observation)
                .expect("bounded Client directory records serialize");
            (
                captured.root.clone(),
                crate::local_runtime::settings::revision(Some(&bytes)),
            )
        })
    }

    pub(in crate::local_runtime) fn owns_revision(&self, path: &Path) -> bool {
        self.collections.iter().any(|captured| {
            let root = &captured.root;
            let collection = &captured.observation;
            path == root
                || (path.parent() == Some(root)
                    && matches!(collection, Observation::Directory(collection) if {
                        path.file_name().is_some_and(|name| {
                            collection
                                .entries
                                .iter()
                                .any(|entry| name == entry.name.as_str())
                        })
                    }))
        })
    }
}

fn list(
    endpoint: &LocalExecutionEndpoint,
    root: &Path,
    extension: &str,
) -> Result<Observation, RuntimeResourceLoadError> {
    let deadline = Instant::now() + READ_BUDGET;
    let directory = match endpoint.read_workspace_source(root, deadline, |connection, relative| {
        connection.entry_metadata_until(relative, deadline)
    }) {
        Ok(directory) if directory.kind == EntryKind::Directory => directory,
        Ok(entry) => {
            return Ok(Observation::Invalid {
                entry,
                reason: "canonical resource root must be a directory, not a symlink",
            });
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Observation::Missing),
        Err(error) => return Err(io_failure(root, error)),
    };
    let mut entries = Vec::new();
    let mut previous = None::<String>;
    loop {
        let deadline = Instant::now() + READ_BUDGET;
        let page = endpoint.read_workspace_source(root, deadline, |connection, relative| {
            connection.resource_directory_page_until(
                relative,
                Some(extension),
                previous.as_deref(),
                Some(&directory.stamp.revision),
                deadline,
            )
        });
        let page = page.map_err(|error| io_failure(root, error))?;
        let complete = page.entries.len() < MAX_DIRECTORY_PAGE_ENTRIES;
        for entry in page.entries {
            if previous.as_ref().is_some_and(|name| name >= &entry.name) {
                return Err(failure(
                    root,
                    "Client resource directory pages are out of order",
                ));
            }
            previous = Some(entry.name.clone());
            if crate::local_runtime::settings::is_lock_directory(entry.name.as_ref()) {
                continue;
            }

            if Path::new(&entry.name)
                .extension()
                .is_some_and(|value| value == extension)
            {
                entries.push(entry);
            }
        }
        if complete {
            return Ok(Observation::Directory(Collection {
                identity: directory.stamp.identity,
                entries,
            }));
        }
    }
}

fn failure(path: &Path, reason: impl std::fmt::Display) -> RuntimeResourceLoadError {
    let mut error = RuntimeResourceLoadError::new(reason.to_string()).at(path, "resources");
    error.inspection.category = Some("workspace_resources");
    error.inspection.correction = Some("check the bound Workspace definitions, then rescan");
    error.inspection.detail = Some(error.message.clone());
    error
}

fn io_failure(path: &Path, error: io::Error) -> RuntimeResourceLoadError {
    let unavailable = matches!(
        error.kind(),
        io::ErrorKind::NotConnected
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::TimedOut
    );
    let mut diagnostic = failure(path, error);
    if unavailable {
        diagnostic.inspection.category = Some("execution_unavailable");
    }
    diagnostic
}
