use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::skills::{ClientPluginRef, PLUGIN_DATA, PluginRead};

use super::{ClientReply, get_metadata, read_directory, read_error, read_range};

pub(super) fn workspace_root(workspace: &Path, authority: &str) -> io::Result<PackageDirectory> {
    let root = PackageDirectory::open(workspace)?;
    if super::plugin_sources::authority(&root, workspace)? != authority {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(root)
}

pub(super) fn resolve_import_entry(
    workspace: &Path,
    directory: &Path,
    path: &Path,
    authority: &str,
) -> ClientReply {
    if !rustx_execution_protocol::skills::valid_package_path(directory) {
        return ClientReply::Error {
            kind: rustx_execution_protocol::ReadError::Invalid,
        };
    }
    match workspace_root(workspace, authority).and_then(|root| root.descend(directory)) {
        Ok(root) => super::resolve_resource_entry(&root, &workspace.join(directory), path),
        Err(error) => ClientReply::Error {
            kind: read_error(&error),
        },
    }
}

pub(super) fn workspace_file_mode(
    workspace: &Path,
    authority: &str,
    path: &Path,
    revision: &str,
) -> io::Result<rustx_execution_protocol::skills::Reply> {
    use std::os::unix::fs::PermissionsExt as _;

    if !rustx_execution_protocol::skills::valid_package_path(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file = workspace_root(workspace, authority)?.file(path)?;
    if FileMetadata::of(&file)?.revision != revision {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(rustx_execution_protocol::skills::Reply::PluginFileMode {
        executable: file.metadata()?.permissions().mode() & 0o111 != 0,
    })
}

pub(super) fn validate_binding(binding: &str) -> io::Result<()> {
    let path = Path::new(binding);
    if !rustx_execution_protocol::skills::valid_package_path(path)
        || binding.len() > 255
        || path.file_name() != Some(path.as_os_str())
        || binding.to_ascii_lowercase().starts_with(".rustx-")
        || binding.contains('\\')
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

pub(super) fn manifest_digest(root: &PackageDirectory) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let limit = 1024 * 1024;
    root.file(Path::new("plugin.json"))?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

pub(super) fn workspace_package(
    workspace: &Path,
    installation: &str,
    authority: &str,
) -> io::Result<(PackageDirectory, PathBuf)> {
    let name = Path::new(installation);
    if !rustx_execution_protocol::skills::valid_package_path(name)
        || name.file_name() != Some(name.as_os_str())
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = workspace_root(workspace, authority)?;
    let relative = Path::new(".agents/plugins").join(name);
    Ok((root.descend(&relative)?, workspace.join(relative)))
}

#[derive(PartialEq, Eq)]
pub(super) struct Entry {
    pub relative_path: PathBuf,
    pub metadata: FileMetadata,
}

pub(super) fn resolve(root: &PackageDirectory, path: &Path, relative: &Path) -> io::Result<Entry> {
    resolve_copy_entry(root, path, relative)?.ok_or(io::ErrorKind::PermissionDenied.into())
}

pub(super) fn resolve_copy_entry(
    root: &PackageDirectory,
    path: &Path,
    relative: &Path,
) -> io::Result<Option<Entry>> {
    let resolved = root.resolve_resource(path, relative)?;
    let Some(entry) = resolved.entry else {
        return if resolved.link_paths.is_empty() {
            Err(io::ErrorKind::AlreadyExists.into())
        } else {
            Ok(None)
        };
    };
    if !entry.metadata.is_directory && !entry.metadata.is_file {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(Entry {
        relative_path: entry.relative_path,
        metadata: entry.metadata,
    }))
}

pub(super) fn verify_manifest(
    root: &PackageDirectory,
    name: &str,
    version: Option<&str>,
) -> io::Result<()> {
    use std::io::Read as _;

    let file = root.file(Path::new("plugin.json"))?;
    let limit = 1024 * 1024;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let manifest: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if manifest.get("name").and_then(serde_json::Value::as_str) != Some(name)
        || manifest.get("version")
            != version
                .map(|value| serde_json::Value::String(value.to_owned()))
                .as_ref()
    {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(())
}

pub(super) fn read(root: &PackageDirectory, request: PluginRead) -> ClientReply {
    match request {
        PluginRead::Metadata { path } => get_metadata(root, &path),
        PluginRead::Directory {
            path,
            offset,
            limit,
            revision,
        } => read_directory(root, &path, offset, limit, revision.as_deref(), false),
        PluginRead::Range {
            path,
            offset,
            max_bytes,
            revision,
        } => read_range(root, &path, offset, max_bytes, revision.as_deref()),
    }
}

pub(super) fn error_reply(error: &io::Error) -> ClientReply {
    ClientReply::Error {
        kind: read_error(error),
    }
}

pub(super) struct LaunchBinding {
    pub root: PackageDirectory,
    pub root_path: PathBuf,
    pub data: PackageDirectory,
    pub data_path: PathBuf,
    _lease: Arc<File>,
}

pub(super) fn launch_binding(
    product: &Path,
    reference: &ClientPluginRef,
    (root, root_path, lease): (PackageDirectory, PathBuf, Arc<File>),
) -> io::Result<LaunchBinding> {
    use super::skill_transfer::ensure_directory;

    let product_root = PackageDirectory::open(product)?;
    let (data_parent, _) = ensure_directory(&product_root, OsStr::new(PLUGIN_DATA))?;
    let (data, _) = ensure_directory(&data_parent, OsStr::new(&reference.authority))?;
    let data_path = product.join(PLUGIN_DATA).join(&reference.authority);
    nix::unistd::access(
        &data_path,
        nix::unistd::AccessFlags::W_OK | nix::unistd::AccessFlags::X_OK,
    )?;
    Ok(LaunchBinding {
        root,
        root_path,
        data,
        data_path,
        _lease: lease,
    })
}

pub(super) fn launch_spec(
    package: &LaunchBinding,
    launch: rustx_execution_protocol::mcp::Launch,
) -> Result<
    rustx_process_supervisor::interactive_process::InteractiveProcessSpec,
    rustx_execution_protocol::mcp::Failure,
> {
    use rustx_execution_protocol::mcp::Failure;
    use rustx_process_supervisor::interactive_process::InteractiveProcessSpec;

    let root = package.root_path.to_str().ok_or(Failure::Invalid)?;
    let data = package.data_path.to_str().ok_or(Failure::Invalid)?;
    let expand = |input: &str| expand_placeholders(input, root, data);
    let program = launch.program.to_str().ok_or(Failure::Invalid)?;
    let program = if let Some(path) = program.strip_prefix("./") {
        let entry = launch_entry(&package.root, &package.root_path, Path::new(path))
            .filter(|entry| entry.metadata.is_file)
            .ok_or(Failure::Spawn)?;
        package.root_path.join(entry.relative_path)
    } else if program.is_empty()
        || matches!(program, "." | "..")
        || program.contains(['/', '\\', ':', '\0'])
        || program.chars().any(char::is_whitespace)
    {
        return Err(Failure::Invalid);
    } else {
        launch.program
    };
    let raw_cwd = launch.cwd.to_str().ok_or(Failure::Invalid)?;
    let expanded_cwd = expand(raw_cwd);
    let (base, base_path, relative) =
        if raw_cwd == "${PLUGIN_DATA}" || raw_cwd.starts_with("${PLUGIN_DATA}/") {
            (
                &package.data,
                &package.data_path,
                Path::new(&expanded_cwd)
                    .strip_prefix(&package.data_path)
                    .map_err(|_| Failure::Invalid)?,
            )
        } else if raw_cwd == "${PLUGIN_ROOT}" || raw_cwd.starts_with("${PLUGIN_ROOT}/") {
            (
                &package.root,
                &package.root_path,
                Path::new(&expanded_cwd)
                    .strip_prefix(&package.root_path)
                    .map_err(|_| Failure::Invalid)?,
            )
        } else if raw_cwd.is_empty() || raw_cwd.starts_with("./") {
            (&package.root, &package.root_path, Path::new(&expanded_cwd))
        } else {
            return Err(Failure::Invalid);
        };
    let cwd = launch_entry(base, base_path, relative)
        .filter(|entry| entry.metadata.is_directory)
        .ok_or(Failure::Invalid)?;
    let mut environment = launch
        .environment
        .into_iter()
        .map(|(key, value)| (key, expand(&value)))
        .collect::<std::collections::BTreeMap<_, _>>();
    if environment.contains_key("PLUGIN_ROOT") || environment.contains_key("PLUGIN_DATA") {
        return Err(Failure::Invalid);
    }
    environment.insert("PLUGIN_ROOT".to_owned(), root.to_owned());
    environment.insert("PLUGIN_DATA".to_owned(), data.to_owned());
    Ok(InteractiveProcessSpec {
        cwd: base_path.join(cwd.relative_path),
        program,
        args: launch
            .args
            .iter()
            .map(|argument| expand(argument))
            .collect(),
        environment: environment.into_iter().collect(),
    })
}

fn launch_entry(root: &PackageDirectory, base: &Path, relative: &Path) -> Option<Entry> {
    use std::path::Component;

    let mut path = PathBuf::new();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::Normal(name) => {
                path.push(name);
                let entry = resolve(root, base, &path).ok()?;
                if parts.peek().is_some() && !entry.metadata.is_directory {
                    return None;
                }
                path = entry.relative_path;
            }
            Component::CurDir => (),
            Component::ParentDir if path.pop() => (),
            _ => return None,
        }
    }
    resolve(root, base, &path).ok()
}

fn expand_placeholders(mut input: &str, root: &str, data: &str) -> String {
    let mut output = String::with_capacity(input.len());
    while let Some(index) = input.find('$') {
        output.push_str(&input[..index]);
        let suffix = &input[index..];
        if let Some(rest) = suffix.strip_prefix("${PLUGIN_ROOT}") {
            output.push_str(root);
            input = rest;
        } else if let Some(rest) = suffix.strip_prefix("${PLUGIN_DATA}") {
            output.push_str(data);
            input = rest;
        } else {
            output.push('$');
            input = &suffix[1..];
        }
    }
    output.push_str(input);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustx_execution_protocol::mcp::{Launch, McpLaunchRoot};

    fn package(product: &Path, authority: char, release: char) -> (ClientPluginRef, LaunchBinding) {
        let reference = ClientPluginRef {
            authority: authority.to_string().repeat(64),
            cache_key: release.to_string().repeat(64),
            lease: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let path = product
            .join("${PLUGIN_DATA}")
            .join(&reference.authority)
            .join(&reference.cache_key);
        std::fs::create_dir_all(path.join("bin")).unwrap();
        let program = path.join("bin/peer");
        std::fs::write(program, "fixture").unwrap();
        let directory = PackageDirectory::open(&path).unwrap();
        let lease = Arc::new(File::open(&path).unwrap());
        let binding = launch_binding(product, &reference, (directory, path, lease)).unwrap();
        (reference, binding)
    }

    #[tokio::test]
    async fn plugin_python_rejects_paths_and_package_authored_permissions_before_build() {
        use crate::managed_python::{Catalog, PythonToolError};
        use rustx_process_supervisor::signal::ProcessSignal;

        let temp = tempfile::tempdir().unwrap();
        let (reference, binding) = package(temp.path(), 'a', 'b');
        let catalog = Catalog::new(temp.path());
        let package = binding.root_path.join("tools/geometry");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("server.py"), "").unwrap();
        std::fs::write(package.join("requirements.txt"), "").unwrap();
        std::fs::write(package.join("permissions.toml"), "").unwrap();

        for (name, message) in [
            ("../geometry", "invalid package name"),
            ("geometry", "permissions.toml"),
        ] {
            let result = catalog
                .plugin_launch(
                    &binding,
                    &reference.authority,
                    name.into(),
                    ProcessSignal::default(),
                )
                .await;
            assert!(
                matches!(result, Err(PythonToolError::InvalidPackage(reason)) if reason.contains(message))
            );
        }
    }

    #[test]
    fn plug641_p3_plugin_root_data_cwd_single_pass_and_opaque_args() {
        let temp = tempfile::tempdir().unwrap();
        let (reference, binding) = package(temp.path(), 'a', 'b');
        let mut launch = Launch {
            program: "./bin/peer".into(),
            args: vec![
                "${PLUGIN_ROOT}/${PLUGIN_DATA}/${OTHER}".into(),
                "--input=missing/path".into(),
            ],
            cwd: "${PLUGIN_DATA}".into(),
            environment: [("MESSAGE".into(), "${PLUGIN_ROOT}${PLUGIN_ROOT}".into())].into(),
            root: McpLaunchRoot::Plugin(Box::new(reference)),
        };
        let spec = launch_spec(&binding, launch.clone()).unwrap();
        assert_eq!(spec.program, binding.root_path.join("bin/peer"));
        assert_eq!(spec.cwd, binding.data_path);
        assert_eq!(
            spec.args,
            [
                format!(
                    "{}/{}/${{OTHER}}",
                    binding.root_path.display(),
                    binding.data_path.display()
                ),
                "--input=missing/path".into()
            ]
        );
        let environment: std::collections::BTreeMap<_, _> = spec.environment.into_iter().collect();
        assert_eq!(
            environment["PLUGIN_ROOT"],
            binding.root_path.to_str().unwrap()
        );
        assert_eq!(
            environment["PLUGIN_DATA"],
            binding.data_path.to_str().unwrap()
        );
        assert_eq!(
            environment["MESSAGE"],
            binding.root_path.to_str().unwrap().repeat(2)
        );
        assert!(environment["MESSAGE"].contains("${PLUGIN_DATA}"));
        for cwd in [
            "${PLUGIN_DATA}/..",
            "${PLUGIN_ROOT}/bin/peer/..",
            "./../escape",
        ] {
            launch.cwd = cwd.into();
            assert!(launch_spec(&binding, launch.clone()).is_err());
        }
        launch.cwd = "${PLUGIN_ROOT}/bin/..".into();
        assert_eq!(
            launch_spec(&binding, launch.clone()).unwrap().cwd,
            binding.root_path
        );
        launch
            .environment
            .insert("PLUGIN_DATA".into(), "override".into());
        assert!(launch_spec(&binding, launch).is_err());
    }

    #[test]
    fn plug641_p3_same_basename_resolves_inside_each_package() {
        let temp = tempfile::tempdir().unwrap();
        for authority in ['a', 'b'] {
            let (reference, binding) = package(temp.path(), authority, 'c');
            let program = binding.root_path.join("bin/peer");
            std::fs::write(&program, authority.to_string()).unwrap();
            let spec = launch_spec(
                &binding,
                Launch {
                    program: "./bin/peer".into(),
                    args: Vec::new(),
                    cwd: PathBuf::new(),
                    environment: std::collections::BTreeMap::new(),
                    root: McpLaunchRoot::Plugin(Box::new(reference)),
                },
            )
            .unwrap();
            assert_eq!(spec.cwd, binding.root_path);
            assert_eq!(spec.program, program);
            assert_eq!(
                std::fs::read_to_string(spec.program).unwrap(),
                authority.to_string()
            );
        }
    }

    #[test]
    fn plug641_p3_data_survives_update_and_separates_origins() {
        let temp = tempfile::tempdir().unwrap();
        let (_, old) = package(temp.path(), 'a', 'b');
        std::fs::write(old.data_path.join("state"), "saved").unwrap();
        let (_, updated) = package(temp.path(), 'a', 'c');
        let (_, other) = package(temp.path(), 'd', 'c');
        assert_ne!(old.root_path, updated.root_path);
        assert_eq!(old.data_path, updated.data_path);
        assert_eq!(
            std::fs::read(updated.data_path.join("state")).unwrap(),
            b"saved"
        );
        assert_ne!(updated.data_path, other.data_path);
        assert!(!other.data_path.join("state").exists());
    }
}
