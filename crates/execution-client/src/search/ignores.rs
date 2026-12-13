//! Load ignore rules through the same no-follow handles as the files they filter.

use std::io::Read;
use std::path::Path;
use std::time::Instant;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rustx_confined_fs::PackageDirectory;
use rustx_execution_protocol::{MAX_SEARCH_BUFFER_BYTES, ReadError};

use super::{check_deadline, read_error};

/// One set per directory on the active traversal chain. A nested repository
/// stops inheritance of Git rules, but not .ignore or tool-specific rules.
pub(super) struct Rules {
    repository: bool,
    custom: Gitignore,
    ignore: Gitignore,
    git: Gitignore,
    exclude: Gitignore,
}

impl Rules {
    pub(super) fn load(
        dir: &PackageDirectory,
        base: &Path,
        find: bool,
        deadline: Instant,
    ) -> Result<Self, ReadError> {
        let git = metadata(dir, Path::new(".git"))?;
        let exclude = if git.as_ref().is_some_and(|m| m.is_directory) {
            load_file(dir, base, ".git/info/exclude", deadline)?
        } else {
            Gitignore::empty()
        };
        Ok(Self {
            repository: git.is_some(),
            custom: load_file(
                dir,
                base,
                if find { ".fdignore" } else { ".rgignore" },
                deadline,
            )?,
            ignore: load_file(dir, base, ".ignore", deadline)?,
            git: load_file(dir, base, ".gitignore", deadline)?,
            exclude,
        })
    }

    pub(super) fn ignored(chain: &[Self], path: &Path, directory: bool) -> bool {
        let mut custom = None;
        let mut ignore = None;
        let mut git = None;
        let mut exclude = None;
        let mut inside_repo = false;
        for rules in chain.iter().rev() {
            let decision = |matcher: &Gitignore| {
                let matched = matcher.matched(path, directory);
                (!matched.is_none()).then(|| matched.is_ignore())
            };
            custom = custom.or_else(|| decision(&rules.custom));
            ignore = ignore.or_else(|| decision(&rules.ignore));
            if !inside_repo {
                git = git.or_else(|| decision(&rules.git));
                exclude = exclude.or_else(|| decision(&rules.exclude));
                inside_repo = rules.repository;
            }
        }
        custom.or(ignore).or(git).or(exclude).unwrap_or(false)
    }
}

fn metadata(
    dir: &PackageDirectory,
    name: &Path,
) -> Result<Option<rustx_confined_fs::FileMetadata>, ReadError> {
    match dir.entry_metadata(name) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(read_error(&error)),
    }
}

fn load_file(
    dir: &PackageDirectory,
    base: &Path,
    name: &str,
    deadline: Instant,
) -> Result<Gitignore, ReadError> {
    check_deadline(deadline)?;
    let path = Path::new(name);
    let Some(stamp) = metadata(dir, path)?.filter(|stamp| stamp.is_file) else {
        return Ok(Gitignore::empty());
    };
    if stamp.size > MAX_SEARCH_BUFFER_BYTES as u64 {
        return Err(ReadError::SearchBudgetExceeded);
    }
    let file = dir.file(path).map_err(|error| read_error(&error))?;
    let mut bytes = Vec::new();
    (&file)
        .take(stamp.size)
        .read_to_end(&mut bytes)
        .map_err(|error| read_error(&error))?;
    if bytes.len() as u64 != stamp.size {
        return Err(ReadError::Conflict);
    }
    super::recheck(dir, &file, &stamp, path)?;
    let mut builder = GitignoreBuilder::new(base);
    let contents = String::from_utf8_lossy(&bytes);
    for line in contents.trim_start_matches('\u{feff}').lines() {
        check_deadline(deadline)?;
        builder
            .add_line(None, line)
            .map_err(|_| ReadError::Invalid)?;
    }
    builder.build().map_err(|_| ReadError::SearchBudgetExceeded)
}
