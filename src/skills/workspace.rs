use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use rustx_execution_protocol::{
    EntryKind, MAX_RESOURCE_CHECK_BYTES, MAX_RESOURCE_CHECKS, ResourceRevision,
};

use crate::local_runtime::session_runtime_manager::LocalExecutionEndpoint;
use rustx_packages::skills::discovery::IGNORE_FILES;
use rustx_transcript::runtime::cancellation::CancellationSignal;
use {
    super::package::{SkillDiscoveryConfig, SkillPackage},
    rustx_packages::skills::package::SKILL_MARKDOWN_FILE,
};

#[derive(Default)]
pub(crate) struct WorkspaceSkills(Mutex<Snapshot>);

#[derive(Default)]
struct Snapshot {
    config: SkillDiscoveryConfig,
    pair: uuid::Uuid,
    markers: BTreeMap<PathBuf, Marker>,
}

pub(super) struct Marker {
    pub package: SkillPackage,
    pub warnings: Vec<String>,
    pub bytes: u64,
}

pub(super) struct Capture<'a> {
    previous: MutexGuard<'a, Snapshot>,
    pub(super) checked: BTreeMap<PathBuf, Option<EntryKind>>,
    next: RefCell<Snapshot>,
}

impl WorkspaceSkills {
    fn acquire(
        &self,
        deadline: Instant,
        signal: &CancellationSignal,
    ) -> io::Result<MutexGuard<'_, Snapshot>> {
        loop {
            rustx_packages::package_io::check_cancelled(signal)?;
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(io::ErrorKind::TimedOut)?;
            match self.0.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::WouldBlock) => {
                    std::thread::sleep(remaining.min(Duration::from_millis(5)));
                }
                Err(TryLockError::Poisoned(_)) => {
                    return Err(io::Error::other("workspace skill capture failed"));
                }
            }
        }
    }

    pub(super) fn capture<'a>(
        &'a self,
        endpoint: &LocalExecutionEndpoint,
        config: &SkillDiscoveryConfig,
        deadline: Instant,
        signal: &CancellationSignal,
    ) -> io::Result<Capture<'a>> {
        let previous = self.acquire(deadline, signal)?;
        let pair = endpoint.pair_revision();
        let mut checked = BTreeMap::new();
        if previous.pair == pair && previous.config == *config {
            let mut batch = Vec::with_capacity(MAX_RESOURCE_CHECKS);
            let mut bytes = 0;
            let mut verify =
                |batch: &mut Vec<(PathBuf, Option<ResourceRevision>)>| -> io::Result<()> {
                    rustx_packages::package_io::check_cancelled(signal)?;
                    let until = deadline.min(Instant::now() + Duration::from_secs(5));
                    let matches = endpoint.read_workspace_source(
                        endpoint.workspace(),
                        until,
                        |connection, _| {
                            connection.check_resource_revisions_until(batch.clone(), until)
                        },
                    )?;
                    for ((path, revision), matched) in batch.drain(..).zip(matches) {
                        if matched {
                            checked.insert(
                                endpoint.workspace().join(path),
                                revision.map(|_| EntryKind::RegularFile),
                            );
                        }
                    }
                    Ok(())
                };
            for (file, marker) in &previous.markers {
                let relative = file
                    .strip_prefix(endpoint.workspace())
                    .map_err(io::Error::other)?;
                let revision = marker
                    .package
                    .client_revision
                    .as_ref()
                    .expect("retained Workspace marker");
                if batch.len() + 1 + IGNORE_FILES.len() > MAX_RESOURCE_CHECKS
                    || bytes + revision.prefix_bytes > MAX_RESOURCE_CHECK_BYTES
                {
                    verify(&mut batch)?;
                    bytes = 0;
                }
                bytes += revision.prefix_bytes;
                if relative
                    .file_name()
                    .is_some_and(|name| name == SKILL_MARKDOWN_FILE)
                {
                    for name in IGNORE_FILES {
                        batch.push((relative.with_file_name(name), None));
                    }
                }
                batch.push((relative.to_owned(), Some(revision.clone())));
            }
            if !batch.is_empty() {
                verify(&mut batch)?;
            }
        }
        Ok(Capture {
            previous,
            checked,
            next: RefCell::new(Snapshot {
                config: config.clone(),
                pair,
                markers: BTreeMap::new(),
            }),
        })
    }
}

impl Capture<'_> {
    pub(super) fn marker(&self, path: &Path) -> Option<&Marker> {
        self.checked.get(path).copied().flatten()?;
        self.previous.markers.get(path)
    }

    pub(super) fn retain(&self, path: &Path, marker: Marker) {
        if marker.package.client_revision.is_some() {
            self.next
                .borrow_mut()
                .markers
                .insert(path.to_owned(), marker);
        }
    }

    pub(super) fn publish(mut self, endpoint: &LocalExecutionEndpoint) -> io::Result<()> {
        let next = self.next.into_inner();
        if next.pair != endpoint.pair_revision() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        *self.previous = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_waiter_preserves_the_active_snapshot() {
        let skills = WorkspaceSkills::default();
        let owner = CancellationSignal::new();
        let deadline = || Instant::now() + Duration::from_secs(5);
        let mut running = skills.acquire(deadline(), &owner).unwrap();
        let pair = uuid::Uuid::new_v4();
        running.pair = pair;

        let waiting = CancellationSignal::new();
        let (enter, entered) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                enter.send(()).unwrap();
                skills.acquire(deadline(), &waiting).err().unwrap().kind()
            });
            entered.recv().unwrap();
            waiting.cancel();
            assert_eq!(waiter.join().unwrap(), io::ErrorKind::Interrupted);
        });
        assert!(!owner.is_cancelled());
        assert!(matches!(
            skills.acquire(Instant::now(), &owner),
            Err(error) if error.kind() == io::ErrorKind::TimedOut
        ));
        drop(running);
        assert_eq!(skills.acquire(deadline(), &owner).unwrap().pair, pair);
    }
}
