//! Canonical Python identities and metadata. Only activation retains frozen source bytes.
use crate::runtime::resources::SourceScope;
use crate::runtime::resources::{
    ManagedPythonCatalog, RuntimeResourceLoadError, validate_project_resource_path,
};
use rustx_declarations::capabilities::source::ToolSourceId;
use rustx_execution_protocol::mcp::{
    PythonSourceReply as Reply, PythonSourceRequest as Request, PythonSourceScope,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Captures package metadata and exact source identities through the admitted Client.
///
/// # Errors
/// Returns the typed source observation or authority failure.
#[doc(hidden)]
pub fn discover_bound(
    endpoint: &std::sync::Arc<super::session_runtime_manager::LocalExecutionEndpoint>,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> Result<ManagedPythonCatalog, RuntimeResourceLoadError> {
    discover_bound_for(endpoint, true, cancellation)
}

pub(super) fn discover_bound_for(
    endpoint: &std::sync::Arc<super::session_runtime_manager::LocalExecutionEndpoint>,
    include_workspace: bool,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> Result<ManagedPythonCatalog, RuntimeResourceLoadError> {
    use crate::runtime::resources::ResourceLocation;

    let user_root = endpoint
        .client_user_root()
        .map_err(|_| RuntimeResourceLoadError::new("Client User resource root is unavailable"))?;
    let mut candidates = BTreeMap::new();
    let mut locations = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut generations = Vec::new();
    for (scope, physical, root) in [
        (
            SourceScope::User,
            PythonSourceScope::User,
            user_root.join(".agents/tools"),
        ),
        (
            SourceScope::Workspace,
            PythonSourceScope::Workspace,
            endpoint.workspace().join(".agents/tools"),
        ),
    ] {
        if scope == SourceScope::Workspace && !include_workspace {
            continue;
        }
        let generation = list_bound_scope(endpoint, physical, &root, cancellation, |name| {
            let source = ToolSourceId::ManagedPython(name.clone());
            let path = root.join(&name);
            let shadowed = locations
                .remove(&source)
                .map(|owner: ResourceLocation| owner.path);
            locations.insert(
                source.clone(),
                ResourceLocation {
                    scope,
                    path: path.clone(),
                    shadowed,
                },
            );
            candidates.insert(source, (name, physical, path));
        })?;
        let Some(generation) = generation else {
            return Ok(ManagedPythonCatalog::default());
        };
        if matches!(generation, Generation::Invalid) {
            candidates.clear();
            locations.clear();
            diagnostics.push(
                RuntimeResourceLoadError::new(
                    "Client Managed Python collection must be a directory",
                )
                .at(&root, "tools"),
            );
        }
        generations.push((physical, root, generation));
    }
    let mut packages = BTreeMap::new();
    for (source, (name, physical, path)) in candidates {
        let result = inspect_bound_package(
            endpoint,
            physical,
            name,
            path.clone(),
            Instant::now() + Duration::from_secs(20),
            cancellation,
        );
        if cancellation.is_cancelled()
            || matches!(
                result,
                Err(rustx_declarations::tools::python::PythonToolError::Storage(
                    _
                ))
            )
        {
            return Err(RuntimeResourceLoadError::new(
                "Client Managed Python package inspection incomplete",
            )
            .at(&path, "tools"));
        }
        packages.insert(source, result);
    }
    for (scope, root, generation) in generations {
        verify_bound_generation(endpoint, scope, &root, generation, cancellation)?;
    }
    let mut catalog = ManagedPythonCatalog::new(packages);
    catalog.locations = locations;
    catalog.discovery_diagnostics = diagnostics;
    Ok(catalog)
}

enum Generation {
    Directory(Option<String>),
    Invalid,
}

fn list_bound_scope(
    endpoint: &super::session_runtime_manager::LocalExecutionEndpoint,
    scope: PythonSourceScope,
    root: &Path,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
    mut visit: impl FnMut(String),
) -> Result<Option<Generation>, RuntimeResourceLoadError> {
    use rustx_execution_protocol::MAX_DIRECTORY_PAGE_ENTRIES;

    let mut after = None::<String>;
    let mut revision = None::<String>;
    let incomplete = || {
        RuntimeResourceLoadError::new("cannot observe complete Client Managed Python collection")
            .at(root, "tools")
    };
    loop {
        if cancellation.is_cancelled() {
            return Err(incomplete());
        }
        let request = Request::List {
            scope,
            after: after.clone(),
            expected_revision: revision.clone(),
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let (names, observed) = match endpoint.managed_python_source(&request, deadline) {
            Ok(Reply::Names { names, revision }) => (names, revision),
            Ok(Reply::CollectionInvalid) if after.is_none() => {
                return Ok(Some(Generation::Invalid));
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::Unsupported
                    && scope == PythonSourceScope::User
                    && after.is_none() =>
            {
                return Ok(None);
            }
            _ => return Err(incomplete()),
        };
        if names.len() > MAX_DIRECTORY_PAGE_ENTRIES
            || (revision.is_some() && observed != revision)
            || observed
                .as_ref()
                .is_some_and(|value| !rustx_execution_protocol::skills::valid_cache_id(value))
            || (observed.is_none() && !names.is_empty())
        {
            return Err(incomplete());
        }
        revision = observed;
        let complete = names.len() < MAX_DIRECTORY_PAGE_ENTRIES;
        for name in names {
            if name.len() > 128
                || rustx_declarations::tools::python::validate_identifier(&name).is_err()
                || after.as_ref().is_some_and(|key| key >= &name)
            {
                return Err(incomplete());
            }
            after = Some(name.clone());
            visit(name);
        }
        if complete {
            return Ok(Some(Generation::Directory(revision)));
        }
    }
}

fn verify_bound_generation(
    endpoint: &super::session_runtime_manager::LocalExecutionEndpoint,
    scope: PythonSourceScope,
    root: &Path,
    generation: Generation,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> Result<(), RuntimeResourceLoadError> {
    let request = Request::List {
        scope,
        after: None,
        expected_revision: None,
    };
    if cancellation.is_cancelled()
        || match (
            generation,
            endpoint.managed_python_source(&request, Instant::now() + Duration::from_secs(20)),
        ) {
            (Generation::Directory(expected), Ok(Reply::Names { revision, .. })) => {
                revision != expected
            }
            (Generation::Invalid, Ok(Reply::CollectionInvalid)) => false,
            _ => true,
        }
    {
        return Err(RuntimeResourceLoadError::new(
            "Client Managed Python collection changed during discovery",
        )
        .at(root, "tools"));
    }
    Ok(())
}

pub(super) fn recapture_bound_subset(
    endpoint: &std::sync::Arc<super::session_runtime_manager::LocalExecutionEndpoint>,
    retained: &ManagedPythonCatalog,
    targets: &std::collections::BTreeSet<ToolSourceId>,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> Option<ManagedPythonCatalog> {
    let mut updated = None;
    for source in targets {
        let Some(location) = retained.locations.get(source) else {
            continue;
        };
        if location.scope != SourceScope::Workspace {
            continue;
        }
        let ToolSourceId::ManagedPython(name) = source else {
            continue;
        };
        let next = inspect_bound_package(
            endpoint,
            PythonSourceScope::Workspace,
            name.clone(),
            location.path.clone(),
            Instant::now() + Duration::from_secs(20),
            cancellation,
        );
        if cancellation.is_cancelled()
            || matches!(
                next,
                Err(rustx_declarations::tools::python::PythonToolError::Storage(
                    _
                ))
            )
        {
            return None;
        }
        if retained.packages().get(source) != Some(&next) {
            updated
                .get_or_insert_with(|| retained.packages().clone())
                .insert(source.clone(), next);
        }
    }
    updated.map(|packages| {
        let mut catalog = ManagedPythonCatalog::new(packages);
        catalog.locations = retained.locations.clone();
        catalog
            .discovery_diagnostics
            .clone_from(&retained.discovery_diagnostics);
        catalog
    })
}

fn inspect_bound_package(
    endpoint: &std::sync::Arc<super::session_runtime_manager::LocalExecutionEndpoint>,
    scope: rustx_execution_protocol::mcp::PythonSourceScope,
    name: String,
    path: std::path::PathBuf,
    deadline: std::time::Instant,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> Result<
    crate::tools::python::PythonToolPackage,
    rustx_declarations::tools::python::PythonToolError,
> {
    use crate::tools::python::ClientSource;
    let inspection = ClientSource::new(endpoint, scope)?;
    let mut package = read_bound_package(inspection, name, path, deadline, cancellation, true)?;
    package.defer_client_source(ClientSource::new(endpoint, scope)?);
    Ok(package)
}

pub(crate) fn read_bound_package(
    owner: std::sync::Arc<crate::tools::python::ClientSource>,
    name: String,
    path: std::path::PathBuf,
    deadline: std::time::Instant,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
    inspect: bool,
) -> Result<
    crate::tools::python::PythonToolPackage,
    rustx_declarations::tools::python::PythonToolError,
> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use {
        crate::tools::python::PythonToolPackage, rustx_declarations::tools::python::PythonToolError,
    };
    let unavailable =
        || PythonToolError::Storage("the admitted Client could not capture the package".into());
    let key = owner.key.clone();
    owner
        .started
        .store(true, std::sync::atomic::Ordering::Release);
    let mut request = if inspect {
        Request::Inspect {
            key: key.clone(),
            scope: owner.scope,
            name: name.clone(),
        }
    } else {
        Request::Capture {
            key: key.clone(),
            scope: owner.scope,
            name: name.clone(),
        }
    };
    loop {
        if cancellation.is_cancelled() || std::time::Instant::now() >= deadline {
            return Err(unavailable());
        }
        match owner
            .endpoint
            .managed_python_source(&request, deadline)
            .map_err(|_| unavailable())?
        {
            Reply::Capturing => {
                request = Request::State { key: key.clone() };
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Reply::Captured {
                digest,
                permissions_base64,
                watch_directories,
            } => {
                if inspect {
                    owner
                        .started
                        .store(false, std::sync::atomic::Ordering::Release);
                }
                let valid = digest.strip_prefix("sha256:").is_some_and(|hash| {
                    hash.len() == 64
                        && hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                });
                if !valid || !valid_watch_directories(watch_directories.as_deref()) {
                    return Err(unavailable());
                }
                let permissions = permissions_base64
                    .as_deref()
                    .map(|encoded| STANDARD.decode(encoded))
                    .transpose()
                    .map_err(|_| unavailable())?;
                if permissions
                    .as_ref()
                    .is_some_and(|bytes| bytes.len() > 512 * 1024)
                {
                    return Err(unavailable());
                }
                return PythonToolPackage::from_client(
                    name,
                    path,
                    digest,
                    permissions.as_deref(),
                    owner,
                    watch_directories,
                );
            }
            Reply::Refused(rustx_execution_protocol::ReadError::Invalid) => {
                if inspect {
                    owner
                        .started
                        .store(false, std::sync::atomic::Ordering::Release);
                }
                return Err(PythonToolError::InvalidPackage(format!(
                    "the admitted Client rejected package {name:?}"
                )));
            }
            _ => return Err(unavailable()),
        }
    }
}

fn valid_watch_directories(directories: Option<&[std::path::PathBuf]>) -> bool {
    use rustx_execution_protocol::mcp::{MAX_SOURCE_WATCH_BYTES, MAX_SOURCE_WATCH_DIRECTORIES};
    directories.is_none_or(|paths| {
        paths
            .first()
            .is_some_and(|root| root.as_os_str().is_empty())
            && paths.len() <= MAX_SOURCE_WATCH_DIRECTORIES
            && paths.windows(2).all(|pair| pair[0] < pair[1])
            && paths.iter().all(|path| {
                path.to_str().is_some_and(|value| {
                    value.is_empty() || {
                        !value.contains('\0')
                            && value
                                .split('/')
                                .all(|part| !matches!(part, "" | "." | ".."))
                    }
                })
            })
            && paths
                .iter()
                .map(|path| path.as_os_str().len().saturating_mul(6) + 8)
                .sum::<usize>()
                <= MAX_SOURCE_WATCH_BYTES
    })
}

/// Discovers the declarations of the selected scopes without starting Python.
///
/// # Errors
/// Returns a bounded resource error when discovery cannot produce a catalog.
pub fn discover(
    workspace: Option<&Path>,
    user_root: &Path,
) -> Result<ManagedPythonCatalog, RuntimeResourceLoadError> {
    let cancellation = rustx_transcript::runtime::cancellation::CancellationSignal::new();
    #[cfg(any(test, feature = "test-support"))]
    return discover_authoring(workspace, user_root, &cancellation, |path, name| {
        crate::tools::python::discover_package(path, name, &cancellation)
    });
    #[cfg(not(any(test, feature = "test-support")))]
    discover_controlled(workspace, user_root, &cancellation)
}

pub(crate) fn discover_controlled(
    workspace: Option<&Path>,
    user_root: &Path,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
) -> Result<ManagedPythonCatalog, RuntimeResourceLoadError> {
    #[cfg(test)]
    let read =
        |path: &Path, name: &str| crate::tools::python::discover_package(path, name, cancellation);
    #[cfg(not(test))]
    let read = crate::tools::python::PythonToolPackage::inspect_authoring;
    discover_authoring(workspace, user_root, cancellation, read)
}

fn discover_authoring(
    workspace: Option<&Path>,
    user_root: &Path,
    cancellation: &rustx_transcript::runtime::cancellation::CancellationSignal,
    read_package: impl Fn(
        &Path,
        &str,
    ) -> Result<
        crate::tools::python::PythonToolPackage,
        rustx_declarations::tools::python::PythonToolError,
    >,
) -> Result<ManagedPythonCatalog, RuntimeResourceLoadError> {
    rustx_packages::package_io::check_cancelled(cancellation)
        .map_err(|error| RuntimeResourceLoadError::new(error.to_string()).at(user_root, "tools"))?;
    let mut candidates = BTreeMap::new();
    let mut locations = BTreeMap::new();
    let mut diagnostics = Vec::new();
    for (boundary, root, scope) in
        std::iter::once((user_root, user_root.join("tools"), SourceScope::User)).chain(
            workspace.map(|workspace| {
                (
                    workspace,
                    workspace.join(".agents/tools"),
                    SourceScope::Workspace,
                )
            }),
        )
    {
        let paths = match super::resource_directory::matching_entries(boundary, &root, |name| {
            name.to_str().is_none_or(|name| {
                name.len() <= 128
                    && rustx_declarations::tools::python::validate_identifier(name).is_ok()
            })
        }) {
            Ok(paths) => paths,
            Err(error) => {
                candidates.clear();
                locations.clear();
                diagnostics.push(error);
                continue;
            }
        };
        for path in paths.iter() {
            let path = match path {
                Ok(path) => path,
                Err(e) => {
                    locations.clear();
                    diagnostics
                        .push(RuntimeResourceLoadError::new(e.to_string()).at(&root, "resources"));
                    break;
                }
            };
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                diagnostics.push(
                    RuntimeResourceLoadError::new("invalid Managed Python filename identity")
                        .at(&path, "tools"),
                );
                continue;
            };
            let shadowed = locations
                .remove(&ToolSourceId::ManagedPython(name.into()))
                .map(|lower: crate::runtime::resources::ResourceLocation| lower.path);
            locations.insert(
                ToolSourceId::ManagedPython(name.into()),
                crate::runtime::resources::ResourceLocation {
                    scope,
                    path: path.clone(),
                    shadowed,
                },
            );
            candidates.insert(name.to_owned(), (path, boundary.to_path_buf()));
        }
    }
    let packages = candidates
        .into_iter()
        .map(|(name, (path, boundary))| {
            let package = validate_project_resource_path(&boundary, &path)
                .map_err(|error| {
                    rustx_declarations::tools::python::PythonToolError::InvalidPackage(
                        error.to_string(),
                    )
                })
                .and_then(|()| read_package(&path, &name));
            (ToolSourceId::ManagedPython(name), package)
        })
        .collect();
    let mut catalog = ManagedPythonCatalog::new(packages);
    catalog.locations = locations;
    catalog.discovery_diagnostics = diagnostics;
    rustx_packages::package_io::check_cancelled(cancellation)
        .map_err(|error| RuntimeResourceLoadError::new(error.to_string()).at(user_root, "tools"))?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_python_scopes_merge_before_the_winning_package_is_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let user = workspace.join("user");
        for index in 0..129 {
            std::fs::create_dir_all(user.join(format!("tools/tool-{index}"))).unwrap();
        }
        for name in ["tool-128", "extra"] {
            let package = workspace.join(".agents/tools").join(name);
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(package.join("server.py"), "mcp = None\n").unwrap();
            std::fs::write(package.join("requirements.txt"), []).unwrap();
        }
        let catalog = discover(Some(&workspace), &user).unwrap();
        assert_eq!(catalog.packages().len(), 130);
        let key = ToolSourceId::ManagedPython("tool-128".into());
        assert!(catalog.packages()[&key].is_ok());
        assert_eq!(
            catalog.locations[&key].shadowed,
            Some(user.join("tools/tool-128"))
        );
        assert_eq!(catalog.discovery_diagnostics.len(), 0);
    }

    #[test]
    fn user_discovery_does_not_read_workspace_packages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let user = root.join("user");
        std::fs::create_dir_all(user.join("tools/user-package")).unwrap();
        std::fs::create_dir_all(root.join(".agents/tools/workspace-package")).unwrap();
        crate::tools::python::PACKAGE_PARSE_COUNT.with(|count| count.set(0));
        let (catalog, effects) =
            rustx_transcript::static_effects::measure(|| discover(None, &user).unwrap());
        assert_eq!(
            catalog
                .packages()
                .keys()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["python:user-package"]
        );
        assert!(catalog.packages().values().all(Result::is_err));
        assert!(
            catalog
                .locations
                .values()
                .all(|location| location.scope == SourceScope::User)
        );
        crate::tools::python::PACKAGE_PARSE_COUNT.with(|count| assert_eq!(count.get(), 1));
        assert_eq!(effects, [0; 11]);
        assert_eq!(discover(Some(&root), &user).unwrap().packages().len(), 2);
    }

    #[test]
    fn discovery_is_inert_even_for_unprepared_packages() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        assert!(
            discover(Some(&workspace), &workspace.join("user/.agents"))
                .unwrap()
                .packages()
                .is_empty()
        );
        let root = workspace.join(".agents/tools");
        std::fs::create_dir_all(&root).unwrap();
        assert!(
            discover(Some(&workspace), &workspace.join("user/.agents"))
                .unwrap()
                .packages()
                .is_empty()
        );
        for name in ["zeta", "alpha"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::write(root.join("README.md"), "incidental").unwrap();
        crate::tools::python::PACKAGE_PARSE_COUNT.with(|count| count.set(0));
        let (catalog, effects) = rustx_transcript::static_effects::measure(|| {
            discover(Some(&workspace), &workspace.join("user/.agents")).unwrap()
        });
        assert_eq!(effects, [0; 11]);
        crate::tools::python::PACKAGE_PARSE_COUNT.with(|count| assert_eq!(count.get(), 2));
        assert_eq!(
            catalog
                .packages()
                .keys()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["python:alpha", "python:zeta"]
        );
        std::fs::remove_dir(root.join("alpha")).unwrap();
        assert_eq!(catalog.packages().len(), 2);
        assert_eq!(
            discover(Some(&workspace), &workspace.join("user/.agents"))
                .unwrap()
                .packages()
                .len(),
            1
        );
    }

    #[test]
    fn managed_fastmcp_policy_applies_to_user_and_workspace_discovery() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().canonicalize().unwrap();
        let user = workspace.join("user/.agents");
        for (root, name, declaration) in [
            (&user, "user-tool", "FastMCP[cli]>=2"),
            (
                &workspace.join(".agents"),
                "workspace-tool",
                "fastmcp; python_version < '0'",
            ),
        ] {
            let package = root.join("tools").join(name);
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(package.join("server.py"), "mcp = None\n").unwrap();
            std::fs::write(package.join("requirements.txt"), declaration).unwrap();
        }
        let catalog = discover(Some(&workspace), &user).unwrap();
        for source in ["user-tool", "workspace-tool"] {
            assert!(
                matches!(
                    &catalog.packages()[&ToolSourceId::ManagedPython(source.into())],
                    Err(rustx_declarations::tools::python::PythonToolError::InvalidPackage(message))
                        if message.contains("managed by rustX")
                ),
                "{source} applies the same normalized managed-dependency policy"
            );
        }
    }
    #[test]
    fn python_catalog_order_does_not_depend_on_creation_order() {
        for names in [["zeta", "alpha"], ["alpha", "zeta"]] {
            let dir = tempfile::tempdir().unwrap();
            let workspace = dir.path().canonicalize().unwrap();
            for name in names {
                std::fs::create_dir_all(workspace.join(".agents/tools").join(name)).unwrap();
            }
            assert_eq!(
                discover(Some(&workspace), &workspace.join("user/.agents"))
                    .unwrap()
                    .packages()
                    .keys()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
                ["python:alpha", "python:zeta"]
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn redirected_packages_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(workspace.join(".agents/tools")).unwrap();
        std::os::unix::fs::symlink("/tmp", workspace.join(".agents/tools/escape")).unwrap();
        let catalog = discover(Some(&workspace), &workspace.join("user/.agents")).unwrap();
        assert!(catalog.packages()[&ToolSourceId::ManagedPython("escape".into())].is_err());
    }
}
