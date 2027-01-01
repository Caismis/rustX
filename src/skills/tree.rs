use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustx_execution_protocol::{FileStamp, MAX_DIRECTORY_PAGE_ENTRIES};
use sha2::{Digest, Sha256};

use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use rustx_transcript::runtime::cancellation::CancellationSignal;

use rustx_packages::skills::tree::{Entry, SkillTree};

pub(crate) type ObservedSkillDirectories =
    std::collections::BTreeMap<PathBuf, Option<std::collections::BTreeSet<std::ffi::OsString>>>;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SkillWatchObservation {
    pub(crate) paths: Arc<ObservedSkillDirectories>,
    pub(crate) complete: bool,
}

pub(super) struct Client<'a> {
    pub(super) capture: Option<super::workspace::Capture<'a>>,
    listed: std::cell::RefCell<Option<(PathBuf, rustx_execution_protocol::EntryKind)>>,
    observations: std::cell::RefCell<ObservedSkillDirectories>,
    resolved_links: std::cell::RefCell<std::collections::BTreeMap<PathBuf, PathBuf>>,
    endpoint: &'a LocalExecutionEndpoint,
    deadline: Instant,
    signal: &'a CancellationSignal,
}

impl<'a> Client<'a> {
    pub(super) fn new(
        endpoint: &'a LocalExecutionEndpoint,
        config: &super::SkillDiscoveryConfig,
        signal: &'a CancellationSignal,
        deadline: Instant,
    ) -> io::Result<Self> {
        let capture = endpoint
            .workspace_skills()
            .map(|skills| skills.capture(endpoint, config, deadline, signal))
            .transpose()?;
        Ok(Self {
            capture,
            listed: std::cell::RefCell::default(),
            observations: std::cell::RefCell::default(),
            resolved_links: std::cell::RefCell::default(),
            endpoint,
            deadline,
            signal,
        })
    }

    pub(super) fn user_skill_collection(&self) -> io::Result<PathBuf> {
        Ok(self.endpoint.client_user_root()?.join(".agents/skills"))
    }

    fn read_deadline(&self) -> Instant {
        self.deadline.min(Instant::now() + Duration::from_secs(5))
    }

    pub(super) fn finish(self, complete: bool) -> io::Result<Arc<ObservedSkillDirectories>> {
        if complete && let Some(capture) = self.capture {
            rustx_packages::package_io::check_cancelled(self.signal)?;
            capture.publish(self.endpoint)?;
        }
        Ok(Arc::new(self.observations.into_inner()))
    }
}

impl SkillTree for Client<'_> {
    fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(self
            .resolved_links
            .borrow()
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_path_buf()))
    }

    fn entry(&self, path: &Path) -> io::Result<Option<Entry>> {
        rustx_packages::package_io::check_cancelled(self.signal)?;
        if let Some((listed, kind)) = self.listed.take()
            && listed == path
        {
            return Ok(Some(Entry { kind, link: false }));
        }
        if let Some(kind) = self
            .capture
            .as_ref()
            .and_then(|capture| capture.checked.get(path))
        {
            return Ok(kind.map(|kind| Entry { kind, link: false }));
        }
        let deadline = self.read_deadline();
        match self
            .endpoint
            .read_workspace_source(path, deadline, |channel, relative| {
                channel.resolve_resource_entry_until(relative, deadline)
            }) {
            Ok(resolution) => {
                let link = !resolution.dependencies.is_empty();
                for dependency in resolution.dependencies {
                    self.observe(&self.endpoint.workspace().join(dependency));
                }
                let Some((relative, metadata)) = resolution.entry else {
                    return Ok(None);
                };
                if link {
                    self.resolved_links
                        .borrow_mut()
                        .insert(path.to_path_buf(), self.endpoint.workspace().join(relative));
                }
                Ok(Some(Entry {
                    kind: metadata.kind,
                    link,
                }))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn visit_children(
        &self,
        path: &Path,
        visit: &mut dyn FnMut(PathBuf) -> io::Result<()>,
    ) -> io::Result<()> {
        let physical = self.canonical(path)?;
        self.observations
            .borrow_mut()
            .insert(physical.clone(), None);
        let mut after = None::<String>;
        let mut revision = None::<String>;
        loop {
            rustx_packages::package_io::check_cancelled(self.signal)?;
            let deadline = self.read_deadline();
            let page =
                self.endpoint
                    .read_workspace_source(&physical, deadline, |channel, relative| {
                        channel.resource_directory_page_until(
                            relative,
                            None,
                            after.as_deref(),
                            revision.as_deref(),
                            deadline,
                        )
                    })?;
            let complete = page.entries.len() < MAX_DIRECTORY_PAGE_ENTRIES;
            for entry in page.entries {
                let child = path.join(&entry.name);
                if physical == path
                    && entry.metadata.kind != rustx_execution_protocol::EntryKind::Symlink
                {
                    self.listed
                        .replace(Some((child.clone(), entry.metadata.kind)));
                }
                visit(child)?;
                self.listed.take();
                after = Some(entry.name);
            }
            if complete {
                return Ok(());
            }
            revision = Some(page.revision);
        }
    }

    fn read_file(&self, path: &Path, bound: u64) -> io::Result<Vec<u8>> {
        let deadline = self.read_deadline();
        self.endpoint
            .read_workspace_source(path, deadline, |channel, relative| {
                channel
                    .read_bounded_file(relative, bound, deadline, || {
                        rustx_packages::package_io::check_cancelled(self.signal)
                    })
                    .map(|(bytes, _stamp)| bytes)
            })
    }

    fn frontmatter(
        &self,
        path: &Path,
        signal: &CancellationSignal,
        revision: &mut Option<rustx_execution_protocol::ResourceRevision>,
    ) -> io::Result<Vec<u8>> {
        let reader = ClientFile {
            source: self,
            path,
            stamp: None,
            offset: Some(0),
            digest: Sha256::new(),
            prefix_bytes: 0,
        };
        let mut reader =
            BufReader::with_capacity(rustx_packages::skills::frontmatter::BUFFER_BYTES, reader);
        let result = rustx_packages::skills::frontmatter::prefix(&mut reader, signal);
        let read = reader.into_inner();
        *revision = read
            .stamp
            .map(|stamp| rustx_execution_protocol::ResourceRevision {
                revision: stamp.revision,
                prefix_bytes: read.prefix_bytes,
                prefix_sha256: read.digest.finalize().into(),
            });
        result.map(|(bytes, _)| bytes)
    }

    fn observe(&self, path: &Path) {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return;
        };
        if !parent.starts_with(self.endpoint.workspace()) {
            return;
        }
        let physical = self.canonical(parent).expect("cached Client path");
        if let Some(names) = self
            .observations
            .borrow_mut()
            .entry(physical)
            .or_insert_with(|| Some(std::collections::BTreeSet::new()))
        {
            names.insert(name.to_owned());
        }
    }
}

struct ClientFile<'a> {
    source: &'a Client<'a>,
    path: &'a Path,
    stamp: Option<FileStamp>,
    offset: Option<u64>,
    digest: Sha256,
    prefix_bytes: u32,
}

impl Read for ClientFile<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(offset) = self.offset else {
            return Ok(0);
        };
        let count = u32::try_from(
            buffer
                .len()
                .min(rustx_packages::skills::frontmatter::BUFFER_BYTES),
        )
        .expect("bounded read-ahead");
        if count == 0 {
            return Ok(0);
        }
        let revision = self.stamp.as_ref().map(|stamp| stamp.revision.as_str());
        let deadline = self.source.read_deadline();
        let page = self
            .source
            .endpoint
            .read_workspace_source(self.path, deadline, |channel, relative| {
                channel.read_range_admitted(
                    relative,
                    offset,
                    count,
                    revision,
                    deadline,
                    || rustx_packages::package_io::check_cancelled(self.source.signal),
                    || (),
                )
            })
            .map_err(|error| {
                if error.kind() == io::ErrorKind::InvalidData {
                    io::Error::other(error)
                } else {
                    error
                }
            })?;
        if self
            .stamp
            .as_ref()
            .is_some_and(|stamp| stamp != &page.metadata)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Client Skill changed while reading its definition",
            ));
        }
        self.digest.update(&page.bytes);
        self.prefix_bytes += u32::try_from(page.bytes.len()).expect("bounded read-ahead");
        self.stamp = Some(page.metadata);
        self.offset = page.next_offset;
        buffer[..page.bytes.len()].copy_from_slice(&page.bytes);
        Ok(page.bytes.len())
    }
}
