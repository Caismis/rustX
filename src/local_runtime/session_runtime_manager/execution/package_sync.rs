use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rustx_execution_protocol::skills::{
    CACHE_DIRECTORY, ClientPluginRef, PLUGIN_CACHE, PackageCollection, Reply, Request,
};
use rustx_execution_server::{LocalConnection, WriteOutcomeUnknown};

use super::{LocalExecutionEndpoint, UserSkillLease, skill_sync};
use crate::plugins::{
    PluginCacheKey, PluginDescriptor, PluginRef, PluginRelease, PluginSourceScope,
};
use crate::runtime::CancellationSignal;

#[derive(Debug)]
pub(crate) struct RetainedPlugin {
    pub(crate) root: PathBuf,
    pub(crate) reference: ClientPluginRef,
    pub(crate) lease: Arc<UserSkillLease>,
    pub(crate) descriptor: Arc<PluginDescriptor>,
    pub(crate) pair: uuid::Uuid,
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct PluginIo {
    pub(crate) marker_reads: std::sync::atomic::AtomicU64,
    pub(crate) asset_opens: std::sync::atomic::AtomicU64,
    pub(crate) transferred_bytes: std::sync::atomic::AtomicU64,
    pub(crate) workspace_copies: std::sync::atomic::AtomicU64,
}

impl LocalExecutionEndpoint {
    pub(crate) fn import_plugin_installation(
        self: &Arc<Self>,
        source: &crate::local_runtime::plugin_management::directory::ImportSource,
        binding: &crate::plugins::PluginBindingKey,
        authority: &str,
    ) -> Result<(), crate::local_runtime::configuration::settings::SettingsError> {
        use crate::local_runtime::plugin_management::directory::{deadline, source_io};
        let digest = source.manifest_digest()?;
        let end = deadline();
        let signal = CancellationSignal::default();
        self.with_bounded_data_connection_cancellable(end, Some(&signal), |connection| {
            if exchange(
                connection,
                &Request::BeginPluginInstallation {
                    workspace_authority: authority.into(),
                },
                end,
            )? != Reply::SyncStarted
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let result = (|| {
                let version =
                    crate::local_runtime::plugin_management::evidence(&uuid::Uuid::new_v4());
                if exchange(connection, &Request::BeginPackage { version }, end)? != Reply::Accepted
                {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                let denied_paths = if let Some(path) = source.server_path() {
                    skill_sync::copy_plugin_package(
                        connection,
                        path,
                        &signal,
                        end,
                        #[cfg(test)]
                        &self.plugin_io,
                    )?
                } else if let Some((path, endpoint)) = source.client_path() {
                    if !Arc::ptr_eq(self, endpoint) {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    let relative_directory = super::workspace_entry(self.workspace(), path)?;
                    let Reply::PluginCaptured { denied_paths } = exchange(
                        connection,
                        &Request::CapturePluginImport {
                            relative_directory,
                            workspace_authority: authority.into(),
                        },
                        end,
                    )?
                    else {
                        return Err(io::ErrorKind::InvalidData.into());
                    };
                    denied_paths
                } else {
                    return Err(io::ErrorKind::InvalidInput.into());
                };
                for path in denied_paths {
                    crate::local_runtime::plugin_management::directory::log_denied_path(&path);
                }
                source.verify()?;
                let request = Request::PublishPluginInstallation {
                    binding: binding.as_str().into(),
                    workspace_authority: authority.into(),
                    manifest_digest: digest.clone(),
                };
                if exchange(connection, &request, end)? != Reply::PluginInstallationChanged {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(())
            })();
            if connection.is_current() {
                let finished = exchange(
                    connection,
                    &Request::EndSync { lease: None },
                    Instant::now() + Duration::from_secs(4),
                );
                if !matches!(finished, Ok(Reply::SyncEnded)) {
                    connection.close();
                }
            }
            result
        })
        .map_err(source_io)
    }

    pub(crate) fn retain_plugin(
        self: &Arc<Self>,
        reference: &PluginRef,
        key: &PluginCacheKey,
        source: Option<&Path>,
        signal: &CancellationSignal,
        deadline: Instant,
    ) -> io::Result<Arc<RetainedPlugin>> {
        let key_id = key.storage_key();
        let authority = key.installation_key();
        let relative = Path::new(CACHE_DIRECTORY)
            .join(&authority)
            .join(&key_id)
            .join("data");
        let root = self.client_user_root()?.join(PLUGIN_CACHE).join(&relative);
        self.with_bounded_data_connection_cancellable(deadline, Some(signal), |connection| {
            let pair = self.plugin_pair_revision();
            if let Some(retained) = self
                .plugins
                .lock()
                .expect("Plugin package cache")
                .get(&key_id)
                .and_then(Weak::upgrade)
                .filter(|retained| retained.pair == pair)
            {
                return Ok(retained);
            }
            let package = ClientPluginRef {
                authority: authority.clone(),
                cache_key: key_id.clone(),
                lease: uuid::Uuid::new_v4(),
            };
            begin(connection, &authority, signal, deadline)?;
            let result = retain_or_copy(
                connection,
                reference,
                &package,
                &relative,
                source,
                signal,
                deadline,
                #[cfg(test)]
                &self.plugin_io,
            );
            if result.as_ref().is_err_and(|error| {
                error
                    .get_ref()
                    .is_some_and(<dyn std::error::Error + Send + Sync>::is::<WriteOutcomeUnknown>)
            }) {
                return result.map(|_| unreachable!());
            }
            let cleanup_deadline = Instant::now() + Duration::from_secs(3);
            let ended = exchange(
                connection,
                &Request::EndSync {
                    lease: result.is_ok().then_some(package.lease),
                },
                cleanup_deadline,
            );
            let denied_paths = match ended {
                Ok(Reply::SyncEnded) => result?,
                Err(error) if connection.is_current() => {
                    connection.close();
                    return Err(error);
                }
                Err(error) => return Err(error),
                Ok(_) => {
                    connection.close();
                    return Err(io::Error::other(WriteOutcomeUnknown));
                }
            };
            let lease = Arc::new(UserSkillLease {
                endpoint: self.clone(),
                runtime: tokio::runtime::Handle::current(),
                id: package.lease,
                collection: PackageCollection::Plugin,
            });
            let mut descriptor = crate::plugins::read_retained_descriptor(
                connection,
                &package,
                reference,
                signal,
                deadline,
                #[cfg(test)]
                &self.plugin_io.marker_reads,
            )?;
            descriptor
                .diagnostics
                .extend(denied_paths.into_iter().map(|path| {
                    crate::plugins::PluginDiagnostic::new(
                        crate::plugins::PluginBoundary::PackagePath,
                        crate::plugins::PluginDiagnosticCode::Invalid,
                        path.to_string_lossy(),
                        "Skipped a broken link or a link outside the plugin package",
                    )
                }));
            let retained = Arc::new(RetainedPlugin {
                root: root.clone(),
                reference: package,
                lease,
                descriptor: Arc::new(descriptor),
                pair,
            });
            let mut plugins = self.plugins.lock().expect("Plugin package cache");
            plugins.retain(|_, entry| entry.strong_count() != 0);
            plugins.insert(key_id.clone(), Arc::downgrade(&retained));
            Ok(retained)
        })
    }
}

fn exchange(
    connection: &mut LocalConnection,
    request: &Request,
    deadline: Instant,
) -> io::Result<Reply> {
    connection.package_transfer_until(PackageCollection::Plugin, request, deadline)
}

fn begin(
    connection: &mut LocalConnection,
    authority: &str,
    signal: &CancellationSignal,
    deadline: Instant,
) -> io::Result<()> {
    let request = Request::BeginSync {
        authority: authority.to_owned(),
    };
    loop {
        crate::package_io::check_cancelled(signal)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match exchange(connection, &request, deadline)? {
            Reply::SyncStarted => return Ok(()),
            Reply::Busy => std::thread::sleep(Duration::from_millis(25)),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

#[cfg_attr(
    test,
    allow(clippy::too_many_arguments, reason = "test-only transfer counters")
)]
fn retain_or_copy(
    connection: &mut LocalConnection,
    reference: &PluginRef,
    package: &ClientPluginRef,
    relative: &Path,
    source: Option<&Path>,
    signal: &CancellationSignal,
    deadline: Instant,
    #[cfg(test)] plugin_io: &PluginIo,
) -> io::Result<Vec<PathBuf>> {
    let version = &package.cache_key;
    let retain = Request::Retain {
        version: version.clone(),
    };
    match exchange(connection, &retain, deadline) {
        Ok(Reply::Retained {
            package,
            denied_paths,
            ..
        }) if package == relative => return Ok(denied_paths),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
    }
    let source = source.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "exact retained plugin release is unavailable",
        )
    })?;
    match exchange(
        connection,
        &Request::BeginPackage {
            version: version.clone(),
        },
        deadline,
    )? {
        Reply::Accepted => (),
        Reply::VersionExists => {
            return match exchange(connection, &retain, deadline)? {
                Reply::Retained {
                    package,
                    denied_paths,
                    ..
                } if package == relative => Ok(denied_paths),
                _ => Err(io::ErrorKind::InvalidData.into()),
            };
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let denied_paths = match reference.source.scope {
        PluginSourceScope::User => skill_sync::copy_plugin_package(
            connection,
            source,
            signal,
            deadline,
            #[cfg(test)]
            plugin_io,
        )?,
        PluginSourceScope::Workspace => {
            let request = Request::CaptureWorkspace {
                installation: reference.source.binding.as_str().to_owned(),
                workspace_authority: reference.source.authority.clone(),
            };
            let Reply::PluginCaptured { denied_paths } = exchange(connection, &request, deadline)?
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            #[cfg(test)]
            plugin_io
                .workspace_copies
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            denied_paths
        }
    };
    crate::package_io::check_cancelled(signal)?;
    let publish = Request::PublishPlugin {
        name: reference.name.clone(),
        version: match &reference.release {
            PluginRelease::Version(version) => Some(version.clone()),
            PluginRelease::Unversioned => None,
        },
        denied_paths: denied_paths.clone(),
    };
    match exchange(connection, &publish, deadline)? {
        Reply::Published { package } if package == relative => Ok(denied_paths),
        Reply::VersionExists => match exchange(connection, &retain, deadline)? {
            Reply::Retained {
                package,
                denied_paths,
                ..
            } if package == relative => Ok(denied_paths),
            _ => Err(io::ErrorKind::InvalidData.into()),
        },
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}
