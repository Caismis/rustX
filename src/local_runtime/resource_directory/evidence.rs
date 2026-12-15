//! A finite discovery-domain fence when arbitrary unused trees cannot be walked.
//! Uses the existing domain readers, including their candidate/shadowing rules.
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::runtime::CancellationSignal;

struct HashWriter<'a>(&'a mut Sha256);
impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn include(hash: &mut Sha256, value: &impl serde::Serialize) -> Result<(), String> {
    serde_json::to_writer(HashWriter(hash), value).map_err(|error| error.to_string())?;
    hash.update(b"\n");
    Ok(())
}

fn include_diagnostics(
    hash: &mut Sha256,
    diagnostics: &[crate::runtime::resources::RuntimeResourceLoadError],
) -> Result<(), String> {
    include(
        hash,
        &diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
    )
}

pub(super) fn capture(
    root: &Path,
    scope: crate::runtime::resources::SourceScope,
    signal: &CancellationSignal,
    workflow_revision: Option<&mut super::WorkflowRevision>,
) -> Result<String, String> {
    crate::package_io::check_cancelled(signal).map_err(|error| error.to_string())?;
    let mut hash = Sha256::new();
    hash.update(b"rustx-accepted-resource-domain-v1\n");
    include_python(&mut hash, root, signal)?;
    let workspace = (scope == crate::runtime::resources::SourceScope::Workspace)
        .then(|| root.parent())
        .flatten();
    let agent_root = root.join("agents");
    let (catalog, agents) = super::super::agent_resources::load_authorized(workspace, &agent_root)
        .map_err(|error| error.to_string())?;
    include(&mut hash, &agents)?;
    include_diagnostics(&mut hash, &catalog.discovery_diagnostics)?;
    include(
        &mut hash,
        &catalog
            .invalid()
            .iter()
            .map(|(id, error)| (id, error.to_string()))
            .collect::<Vec<_>>(),
    )?;
    include_source(
        &mut hash,
        root,
        &root.join("AGENTS.md"),
        rustx_bounded_file::MAX_RESOURCE_BYTES,
    )?;
    if let Some(digest) = workflow_revision {
        if matches!(digest, super::WorkflowRevision::Unobserved) {
            let mut workflow_hash = Sha256::new();
            include_workflows(&mut workflow_hash, root)?;
            *digest = super::WorkflowRevision::Domain(workflow_hash.finalize().into());
        }
        include(&mut hash, digest)?;
    } else {
        include_workflows(&mut hash, root)?;
    }
    include_source(
        &mut hash,
        root,
        &root.join("mcp.toml"),
        rustx_bounded_file::MAX_RESOURCE_BYTES,
    )?;
    let hooks = root.join("hooks");
    match super::files(root, &hooks, "toml") {
        Ok(files) => {
            for file in files.iter() {
                let file = file.map_err(|error| error.to_string())?;
                include_source(
                    &mut hash,
                    root,
                    &file,
                    rustx_bounded_file::MAX_RESOURCE_BYTES,
                )?;
            }
        }
        Err(error) => include(&mut hash, &error.to_string())?,
    }
    crate::package_io::check_cancelled(signal).map_err(|error| error.to_string())?;
    Ok(format!("accepted-{:x}", hash.finalize()))
}

fn include_workflows(hash: &mut Sha256, root: &Path) -> Result<(), String> {
    let workflows =
        super::super::workflow_resources::load(None, root).map_err(|error| error.to_string())?;
    include(hash, &workflows.locations)?;
    include_diagnostics(hash, &workflows.discovery_diagnostics)?;
    include(
        hash,
        &workflows
            .invalid()
            .iter()
            .map(|(id, error)| (id, error.to_string()))
            .collect::<Vec<_>>(),
    )?;
    // A Workflow's source also includes presentation/formatting bytes. Read it
    // under its actual source policy, rather than hashing only compiled nodes.
    for location in workflows.locations.values() {
        include_source(
            hash,
            root,
            &location.path,
            crate::workflow_file::MAX_WORKFLOW_FILE_BYTES as u64,
        )?;
    }
    Ok(())
}

pub(super) fn include_python(
    hash: &mut Sha256,
    root: &Path,
    signal: &CancellationSignal,
) -> Result<(), String> {
    let python = super::super::managed_python_resources::discover_controlled(None, root, signal)
        .map_err(|error| error.to_string())?;
    include(hash, &python.locations)?;
    include_diagnostics(hash, &python.discovery_diagnostics)?;
    for (id, package) in python.packages() {
        include(
            hash,
            &(
                id,
                package
                    .as_ref()
                    .map(|package| {
                        (
                            package.source_digest(),
                            package.permissions(),
                            package.tool_permissions(),
                        )
                    })
                    .map_err(ToString::to_string),
            ),
        )?;
    }
    Ok(())
}

fn include_source(hash: &mut Sha256, root: &Path, path: &Path, limit: u64) -> Result<(), String> {
    // The source owner bounds malformed/oversized files before allocation.
    // Invalid candidates still contribute their location and diagnostic; a
    // transition into an admitted source contributes all actual content bytes.
    let source = super::read_resource(root, path, limit);
    match source {
        Ok(bytes) => include(hash, &(path, format!("{:x}", Sha256::digest(&bytes)))),
        Err(error) => include(hash, &(path, error.to_string())),
    }
}
