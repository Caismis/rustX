//! Deterministic, no-follow depth-first traversal. Only a bounded name window
//! is retained per active directory. Refill by selecting the smallest names
//! strictly after the previous window, with revision checks around each scan.

use std::collections::BinaryHeap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::ReadError;

use super::{check_deadline, read_error};

const NAME_WINDOW: usize = 512;

pub(super) struct Filter<'a> {
    matcher: Option<globset::GlobSet>,
    // Only literal leading components are mandatory. Never interpret a
    // wildcard, escape, class or alternation as a path to open.
    prefix: Vec<&'a str>,
    // Without recursive or compound syntax each slash fixes one level.
    last_depth: Option<usize>,
}

impl<'a> Filter<'a> {
    pub(super) fn new(pattern: Option<&'a str>) -> Result<Self, ReadError> {
        let Some(pattern) = pattern else {
            return Ok(Self {
                matcher: None,
                prefix: vec![],
                last_depth: None,
            });
        };
        let glob = globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|_| ReadError::Invalid)?;
        let matcher = globset::GlobSetBuilder::new()
            .add(glob)
            .build()
            .map_err(|_| ReadError::Invalid)?;
        let prefix = pattern
            .split('/')
            .take_while(|part| !part.contains(['*', '?', '[', '{', '\\']))
            .collect();
        let last_depth = (!pattern.contains(['[', '{', '\\']) && !pattern.contains("**"))
            .then(|| pattern.matches('/').count());
        Ok(Self {
            matcher: Some(matcher),
            prefix,
            last_depth,
        })
    }

    pub(super) fn matches(&self, display: &str) -> bool {
        self.matcher
            .as_ref()
            .is_none_or(|matcher| matcher.is_match(display))
    }
}

struct Directory {
    handle: PackageDirectory,
    revision: String,
    names: std::vec::IntoIter<OsString>,
    after: Option<OsString>,
    more: bool,
}

impl Directory {
    fn new(handle: PackageDirectory, revision: String) -> Self {
        Self {
            handle,
            revision,
            names: Vec::new().into_iter(),
            after: None,
            more: true,
        }
    }

    fn verify(&self) -> Result<(), ReadError> {
        let current = self
            .handle
            .entry_metadata(Path::new(""))
            .map_err(|error| read_error(&error))?;
        if current.revision != self.revision {
            return Err(ReadError::Conflict);
        }
        Ok(())
    }

    fn next(
        &mut self,
        required: Option<&str>,
        deadline: Instant,
    ) -> Result<Option<OsString>, ReadError> {
        if let Some(name) = self.names.next() {
            return Ok(Some(name));
        }
        self.verify()?;
        if !self.more {
            return Ok(None);
        }
        self.more = false;
        let mut names = BinaryHeap::with_capacity(NAME_WINDOW);
        let entries = rustix::fs::Dir::read_from(self.handle.descriptor())
            .map_err(|error| read_error(&error.into()))?;
        for entry in entries {
            check_deadline(deadline)?;
            let entry = entry.map_err(|error| read_error(&error.into()))?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "."
                || name == ".."
                || self.after.as_deref().is_some_and(|after| name <= after)
                || required.is_some_and(|part| part != name.to_string_lossy())
            {
                continue;
            }
            if names.len() == NAME_WINDOW {
                self.more = true;
                if names
                    .peek()
                    .is_some_and(|largest: &OsString| name >= largest.as_os_str())
                {
                    continue;
                }
                names.pop();
            }
            names.push(name.to_owned());
        }
        self.verify()?;
        self.after = names.peek().cloned();
        self.names = names.into_sorted_vec().into_iter();
        Ok(self.names.next())
    }
}

/// The visitor sees directory stamps and selected files in traversal order.
/// Returning false stops before any more directories or files are opened.
pub(super) fn walk(
    root: PackageDirectory,
    revision: String,
    filter: &Filter<'_>,
    deadline: Instant,
    mut visit: impl FnMut(&Path, &str, &FileMetadata) -> Result<bool, ReadError>,
) -> Result<(), ReadError> {
    let mut stack = vec![Directory::new(root, revision)];
    let mut prefix = PathBuf::new();
    while !stack.is_empty() {
        check_deadline(deadline)?;
        let depth = stack.len() - 1;
        let directory = &mut stack[depth];
        let Some(name) = directory.next(filter.prefix.get(depth).copied(), deadline)? else {
            stack.pop();
            prefix.pop();
            continue;
        };
        let suffix = prefix.join(&name);
        let display = suffix.to_string_lossy();
        let selected = filter.matches(&display);
        let descend = filter.last_depth.is_none_or(|last| depth < last);
        if !selected && !descend {
            continue;
        }
        let metadata = directory
            .handle
            .entry_metadata(Path::new(&name))
            .map_err(|error| read_error(&error))?;
        if metadata.is_directory && descend {
            let child = directory
                .handle
                .child(&name)
                .map_err(|error| read_error(&error))?;
            visit(&suffix, &display, &metadata)?;
            stack.push(Directory::new(child, metadata.revision));
            prefix.push(name);
        } else if metadata.is_file && selected && !visit(&suffix, &display, &metadata)? {
            break;
        }
    }
    // Even an early limit must verify every active chain before publication.
    for directory in stack.iter().rev() {
        directory.verify()?;
    }
    Ok(())
}
