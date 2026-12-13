//! Deterministic no-follow traversal with one bounded name window per active
//! directory. Refill after the previous window, checking revisions on both sides.

use std::borrow::Cow;
use std::collections::BinaryHeap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::{ReadError, SearchSpec};

use super::ignores::Rules;
use super::{check_deadline, read_error};

const NAME_WINDOW: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Find,
    List,
    Grep,
}

pub(super) struct Filter {
    matcher: Option<globset::GlobSet>,
    basename: bool,
    negated: bool,
    insensitive: bool,
    // Literal leading components and known depth let us skip unrelated subtrees.
    prefix: Vec<String>,
    last_depth: Option<usize>,
    operation: Operation,
}

impl Filter {
    pub(super) fn new(spec: &SearchSpec) -> Result<Self, ReadError> {
        Self::for_platform(spec, cfg!(windows))
    }

    fn for_platform(spec: &SearchSpec, windows: bool) -> Result<Self, ReadError> {
        let operation = match spec {
            SearchSpec::Find { .. } => Operation::Find,
            SearchSpec::Ls { .. } => Operation::List,
            SearchSpec::Grep { .. } => Operation::Grep,
        };
        let find = operation == Operation::Find;
        let pattern = match spec {
            SearchSpec::Find { pattern, .. } => Some(pattern.as_str()),
            SearchSpec::Grep { glob, .. } => glob.as_deref().filter(|glob| !glob.is_empty()),
            SearchSpec::Ls { .. } => None,
        };
        let Some(pattern) = pattern else {
            return Ok(Self {
                matcher: None,
                basename: false,
                negated: false,
                insensitive: false,
                prefix: Vec::new(),
                last_depth: (operation == Operation::List).then_some(0),
                operation,
            });
        };
        let negated = !find && pattern.starts_with('!');
        let pattern = if negated { &pattern[1..] } else { pattern };
        let normalized = if find && windows {
            Cow::Owned(pattern.replace('\\', "/"))
        } else {
            Cow::Borrowed(pattern)
        };
        let pattern = normalized.trim_start_matches("./");
        let basename = !pattern.contains('/');
        let insensitive = find && !pattern.chars().any(char::is_uppercase);
        let pattern = if pattern.ends_with("/**") {
            Cow::Owned(format!("{pattern}/*"))
        } else {
            Cow::Borrowed(pattern)
        };
        let glob = globset::GlobBuilder::new(&pattern)
            .literal_separator(true)
            .case_insensitive(insensitive)
            .build()
            .map_err(|_| ReadError::Invalid)?;
        let matcher = globset::GlobSetBuilder::new()
            .add(glob)
            .build()
            .map_err(|_| ReadError::Invalid)?;
        let mut prefix = Vec::new();
        let mut last_depth = None;
        if !basename && !negated {
            prefix = pattern
                .split('/')
                .take_while(|part| !part.contains(['*', '?', '[', '{', '\\']))
                .map(str::to_owned)
                .collect();
            if !pattern.contains(['[', '{', '\\']) && !pattern.contains("**") {
                last_depth = Some(pattern.matches('/').count());
            }
        }
        Ok(Self {
            matcher: Some(matcher),
            basename,
            negated,
            insensitive,
            prefix,
            last_depth,
            operation,
        })
    }

    pub(super) fn matches(&self, display: &str) -> bool {
        let candidate = if self.basename {
            display.rsplit('/').next().unwrap_or(display)
        } else {
            display
        };
        self.matcher
            .as_ref()
            .is_none_or(|matcher| matcher.is_match(candidate) != self.negated)
    }

    fn accepts_component(&self, depth: usize, name: &OsStr) -> bool {
        self.prefix.get(depth).is_none_or(|part| {
            let name = name.to_string_lossy();
            if self.insensitive {
                name.eq_ignore_ascii_case(part)
            } else {
                *part == name
            }
        })
    }
}

// Listing sorts by the folded name. Raw bytes break ties, including lossy
// Unicode collisions, so that advancing the window never skips an entry.
type Name = (String, OsString);

struct Directory {
    handle: PackageDirectory,
    revision: String,
    names: std::vec::IntoIter<Name>,
    after: Option<Name>,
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
        filter: &Filter,
        depth: usize,
        deadline: Instant,
    ) -> Result<Option<OsString>, ReadError> {
        if let Some((_, name)) = self.names.next() {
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
            if name == "." || name == ".." || !filter.accepts_component(depth, name) {
                continue;
            }
            let folded = if filter.operation == Operation::List {
                name.to_string_lossy().to_lowercase()
            } else {
                String::new()
            };
            let key = (folded, name.to_owned());
            if self.after.as_ref().is_some_and(|after| &key <= after) {
                continue;
            }
            if names.len() == NAME_WINDOW {
                self.more = true;
                if names.peek().is_some_and(|largest| &key >= largest) {
                    continue;
                }
                names.pop();
            }
            names.push(key);
        }
        self.verify()?;
        self.after = names.peek().cloned();
        self.names = names.into_sorted_vec().into_iter();
        Ok(self.names.next().map(|(_, name)| name))
    }
}

/// Only selected entries reach the visitor. Directory and symlink names are
/// results for find and ls, but never inputs to the grep reader.
pub(super) fn walk(
    root: &PackageDirectory,
    relative: &Path,
    revision: String,
    filter: &Filter,
    deadline: Instant,
    mut visit: impl FnMut(&Path, &str, &FileMetadata) -> Result<bool, ReadError>,
) -> Result<(), ReadError> {
    let mut rules = Vec::new();
    let mut dir = root
        .descend(Path::new(""))
        .map_err(|error| read_error(&error))?;
    let mut base = PathBuf::new();
    for component in relative {
        if filter.operation != Operation::List {
            rules.push(Rules::load(
                &dir,
                &base,
                filter.operation == Operation::Find,
                deadline,
            )?);
        }
        dir = dir.child(component).map_err(|error| read_error(&error))?;
        base.push(component);
    }
    if filter.operation != Operation::List {
        rules.push(Rules::load(
            &dir,
            relative,
            filter.operation == Operation::Find,
            deadline,
        )?);
    }
    let mut stack = vec![Directory::new(dir, revision)];
    let mut prefix = PathBuf::new();
    while !stack.is_empty() {
        check_deadline(deadline)?;
        let depth = stack.len() - 1;
        let directory = &mut stack[depth];
        let Some(name) = directory.next(filter, depth, deadline)? else {
            stack.pop();
            rules.pop();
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
        let path = relative.join(&suffix);
        if Rules::ignored(&rules, &path, metadata.is_directory) {
            continue;
        }
        if selected
            && (metadata.is_file
                || filter.operation == Operation::Find
                || filter.operation == Operation::List)
            && !visit(&suffix, &display, &metadata)?
        {
            break;
        }
        if metadata.is_directory && descend {
            let child = directory
                .handle
                .child(&name)
                .map_err(|error| read_error(&error))?;
            rules.push(Rules::load(
                &child,
                &path,
                filter.operation == Operation::Find,
                deadline,
            )?);
            stack.push(Directory::new(child, metadata.revision));
            prefix.push(name);
        }
    }
    for directory in stack.iter().rev() {
        directory.verify()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_separator_and_posix_escape_rules_are_distinct() {
        let spec = SearchSpec::Find {
            conversation: rustx_execution_protocol::save::ConversationId::parse("conv-1").unwrap(),
            pattern: r"src\**\*.ts".into(),
            limit: 10.into(),
        };
        let windows = Filter::for_platform(&spec, true).unwrap();
        assert!(windows.matches("SRC/nested/.hidden.TS"));
        assert!(!windows.matches("pkg/src/nested/foo.ts"));
        assert!(
            !Filter::for_platform(&spec, false)
                .unwrap()
                .matches("src/nested/foo.ts")
        );
    }
}
