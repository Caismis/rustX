use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::skills::{ClientPluginRef, PLUGIN_DATA, PluginRead};

use super::{ClientReply, get_metadata, read_directory, read_error, read_range};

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
    let root = PackageDirectory::open(workspace)?;
    if super::plugin_sources::authority(&root, workspace)? != authority {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let relative = Path::new(".agents/plugins").join(name);
    Ok((root.descend(&relative)?, workspace.join(relative)))
}

#[derive(PartialEq, Eq)]
pub(super) struct Entry {
    pub relative_path: PathBuf,
    pub metadata: FileMetadata,
}

pub(super) fn resolve(root: &PackageDirectory, path: &Path, relative: &Path) -> io::Result<Entry> {
    let entry = root
        .resolve_resource(path, relative)?
        .entry
        .ok_or(io::ErrorKind::PermissionDenied)?;
    if !entry.metadata.is_directory && !entry.metadata.is_file {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Entry {
        relative_path: entry.relative_path,
        metadata: entry.metadata,
    })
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
) -> Option<rustx_process_supervisor::interactive_process::InteractiveProcessSpec> {
    use rustx_process_supervisor::interactive_process::InteractiveProcessSpec;

    let root = package.root_path.to_str()?;
    let data = package.data_path.to_str()?;
    let expand = |input: &str| expand_placeholders(input, root, data);
    let program = launch.program.to_str()?;
    let program = if let Some(path) = program.strip_prefix("./") {
        let entry = launch_entry(&package.root, &package.root_path, Path::new(path))?;
        if !entry.metadata.is_file {
            return None;
        }
        package.root_path.join(entry.relative_path)
    } else if program.is_empty()
        || matches!(program, "." | "..")
        || program.contains(['/', '\\', ':', '\0'])
        || program.chars().any(char::is_whitespace)
    {
        return None;
    } else {
        launch.program
    };
    let raw_cwd = launch.cwd.to_str()?;
    let expanded_cwd = expand(raw_cwd);
    let (base, base_path, relative) =
        if raw_cwd == "${PLUGIN_DATA}" || raw_cwd.starts_with("${PLUGIN_DATA}/") {
            (
                &package.data,
                &package.data_path,
                Path::new(&expanded_cwd)
                    .strip_prefix(&package.data_path)
                    .ok()?,
            )
        } else if raw_cwd == "${PLUGIN_ROOT}" || raw_cwd.starts_with("${PLUGIN_ROOT}/") {
            (
                &package.root,
                &package.root_path,
                Path::new(&expanded_cwd)
                    .strip_prefix(&package.root_path)
                    .ok()?,
            )
        } else if raw_cwd.is_empty() || raw_cwd.starts_with("./") {
            (&package.root, &package.root_path, Path::new(&expanded_cwd))
        } else {
            return None;
        };
    let cwd = launch_entry(base, base_path, relative)?;
    if !cwd.metadata.is_directory {
        return None;
    }
    let mut environment = launch
        .environment
        .into_iter()
        .map(|(key, value)| (key, expand(&value)))
        .collect::<std::collections::BTreeMap<_, _>>();
    if environment.contains_key("PLUGIN_ROOT") || environment.contains_key("PLUGIN_DATA") {
        return None;
    }
    environment.insert("PLUGIN_ROOT".to_owned(), root.to_owned());
    environment.insert("PLUGIN_DATA".to_owned(), data.to_owned());
    Some(InteractiveProcessSpec {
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
    for part in relative.components() {
        match part {
            Component::Normal(name) => {
                path.push(name);
                path = resolve(root, base, &path).ok()?.relative_path;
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
