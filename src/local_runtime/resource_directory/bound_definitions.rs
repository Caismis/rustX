//! Bounded resource definition collections read through the admitted Client.
use super::{MAX_DIRECTORY_ENTRIES, MAX_RESOURCE_FILES};
use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use crate::runtime::resources::RuntimeResourceLoadError;
use rustx_execution_protocol::{EntryKind, EntryStamp, MAX_DIRECTORY_PAGE_ENTRIES, PageEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CAPTURE_BUDGET: Duration = Duration::from_secs(5);

pub(in crate::local_runtime) struct BoundDefinitions<'a> {
    endpoint: &'a LocalExecutionEndpoint,
    collections: Vec<CapturedCollection>,
    deadline: Instant,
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
        let deadline = Instant::now() + CAPTURE_BUDGET;
        let mut collections = Vec::with_capacity(descriptors.len());
        for &(name, extension) in descriptors {
            let root = endpoint.workspace().join(name);
            let observation = list(endpoint, &root, extension, deadline)?;
            collections.push(CapturedCollection {
                root,
                observation,
                extension,
            });
        }
        Ok(Self {
            endpoint,
            collections,
            deadline,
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
            collection.entries.iter().find(|entry| entry.name == name)
        });
        let Some(entry) = stamp.filter(|entry| entry.metadata.kind == EntryKind::RegularFile)
        else {
            return Err(failure(
                path,
                "resource must be a regular file, not a symlink",
            ));
        };
        let (bytes, actual) = self
            .endpoint
            .read_workspace_source(path, self.deadline, |connection, relative| {
                connection.read_bounded_file(relative, byte_limit, self.deadline, || Ok(()))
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
        // Verification follows unrelated resource preparation. Bound this
        // complete pass independently of the earlier discovery/read pass.
        let deadline = Instant::now() + CAPTURE_BUDGET;
        for captured in &self.collections {
            if list(self.endpoint, &captured.root, captured.extension, deadline)?
                != captured.observation
            {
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
    deadline: Instant,
) -> Result<Observation, RuntimeResourceLoadError> {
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
    let mut offset = 0;
    let mut count = 0;
    loop {
        // Count every authored entry even when its extension is unused. Allow
        // one excluded lock directory and one entry to prove overflow.
        let limit = (MAX_DIRECTORY_ENTRIES + 2 - usize::try_from(offset).unwrap_or(usize::MAX))
            .min(MAX_DIRECTORY_PAGE_ENTRIES);
        let limit = u32::try_from(limit).expect("bounded directory page");
        let page = endpoint.read_workspace_source(root, deadline, |connection, relative| {
            connection.directory_page_until(
                relative,
                offset,
                limit,
                Some(&directory.stamp.revision),
                deadline,
            )
        });
        let page = page.map_err(|error| io_failure(root, error))?;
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
            count += 1;
            if count > MAX_DIRECTORY_ENTRIES {
                return Ok(Observation::Invalid {
                    entry: directory,
                    reason: "canonical resource root exceeds 1024 entries",
                });
            }
            if Path::new(&entry.name)
                .extension()
                .is_some_and(|value| value == extension)
            {
                entries.push(entry);
                if entries.len() > MAX_RESOURCE_FILES {
                    return Ok(Observation::Invalid {
                        entry: directory,
                        reason: "canonical catalog exceeds 128 resources",
                    });
                }
            }
        }
        let Some(next) = page.next_offset else {
            return Ok(Observation::Directory(Collection {
                identity: directory.stamp.identity,
                entries,
            }));
        };
        offset = next;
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
