//! Traversal of pi-style Skill collections. A package marker ends
//! traversal before any of that package's supporting files are enumerated.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rustx_execution_protocol::EntryKind;

use super::tree::{Entry, Native, SkillTree};
use crate::runtime::CancellationSignal;
use crate::skills::package::SKILL_MARKDOWN_FILE;

pub const IGNORE_FILES: [&str; 3] = [".gitignore", ".ignore", ".fdignore"];
const MAX_COLLECTION_DEPTH: usize = 128;
const MAX_IGNORE_FILE_BYTES: u64 = rustx_bounded_file::MAX_RESOURCE_BYTES;
const MAX_IGNORE_COLLECTION_BYTES: u64 = 4 * MAX_IGNORE_FILE_BYTES;
const MAX_IGNORE_PATTERNS: usize = 8192;

pub struct Collection {
    pub files: Vec<PathBuf>,
    pub directories: Vec<PathBuf>,
    pub links: Vec<PathBuf>,
    pub error: Option<std::io::Error>,
}

#[must_use]
pub fn is_markdown(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "md")
}

#[must_use]
pub fn hidden(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".") || name == "node_modules"
}

#[must_use]
pub fn collect(root: &Path, signal: &CancellationSignal) -> Collection {
    collect_from(root, signal, &Native)
}

#[must_use]
pub fn collect_from(root: &Path, signal: &CancellationSignal, tree: &dyn SkillTree) -> Collection {
    let mut scanner = Scanner {
        signal,
        tree,
        ancestors: BTreeSet::new(),
        rules: Vec::new(),
        remaining_ignore_bytes: MAX_IGNORE_COLLECTION_BYTES,
        remaining_patterns: MAX_IGNORE_PATTERNS,
        found: Collection {
            files: Vec::new(),
            directories: Vec::new(),
            links: Vec::new(),
            error: None,
        },
    };
    scanner.found.error = scanner.visit(root, 0).err();
    // Native traversal streams raw directory entries. Only the completed
    // generation determines precedence, independent of filesystem order.
    if scanner.found.error.is_some() {
        scanner.found.files.clear();
    }
    scanner.found.files.sort_unstable();
    scanner.found.directories.sort_unstable();
    scanner.found.links.sort_unstable();
    scanner.found
}

struct Scanner<'a> {
    signal: &'a CancellationSignal,
    tree: &'a dyn SkillTree,
    ancestors: BTreeSet<PathBuf>,
    rules: Vec<Gitignore>,
    remaining_ignore_bytes: u64,
    remaining_patterns: usize,
    found: Collection,
}

impl Scanner<'_> {
    fn visit(&mut self, path: &Path, depth: usize) -> std::io::Result<()> {
        crate::package_io::check_cancelled(self.signal)?;
        let canonical = self.tree.canonical(path)?;
        // Following links must not turn an ancestor link into infinite recursion.
        if !self.ancestors.insert(canonical.clone()) {
            return Ok(());
        }
        let result = self.visit_directory(path, depth);
        self.ancestors.remove(&canonical);
        result
    }

    fn visit_directory(&mut self, path: &Path, depth: usize) -> io::Result<()> {
        if depth > MAX_COLLECTION_DEPTH {
            return Err(invalid_data(format!(
                "Skill collection exceeds {MAX_COLLECTION_DEPTH} directory levels"
            )));
        }
        self.found.directories.push(path.to_path_buf());
        let mut builder = GitignoreBuilder::new(path);
        for name in IGNORE_FILES {
            let file = path.join(name);
            self.tree.observe(&file);
            if self
                .entry(&file)?
                .is_some_and(|entry| entry.kind == EntryKind::RegularFile)
            {
                let target = self.tree.canonical(&file)?;
                self.add_ignore(&mut builder, &file, &target)?;
            }
        }
        self.rules
            .push(builder.build().map_err(std::io::Error::other)?);
        let result = self.children(path, depth);
        self.rules.pop();
        result
    }

    fn add_ignore(
        &mut self,
        builder: &mut GitignoreBuilder,
        file: &Path,
        target: &Path,
    ) -> std::io::Result<()> {
        self.tree.observe(target);
        let limit = self.remaining_ignore_bytes.min(MAX_IGNORE_FILE_BYTES);
        let bytes = self.tree.read_file(target, limit)?;
        self.remaining_ignore_bytes -= bytes.len() as u64;
        for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
            crate::package_io::check_cancelled(self.signal)?;
            let Ok(line) = std::str::from_utf8(line) else {
                break;
            };
            let line = line.strip_suffix('\r').unwrap_or(line);
            let line = if index == 0 {
                line.trim_start_matches('\u{feff}')
            } else {
                line
            };
            if line.starts_with('#') || line.trim_end().is_empty() {
                continue;
            }
            if self.remaining_patterns == 0 {
                return Err(invalid_data(format!(
                    "Skill collection exceeds {MAX_IGNORE_PATTERNS} ignore patterns"
                )));
            }
            self.remaining_patterns -= 1;
            let _ = builder.add_line(Some(file.to_path_buf()), line);
        }
        Ok(())
    }

    fn entry(&mut self, path: &Path) -> std::io::Result<Option<Entry>> {
        let entry = self.tree.entry(path)?;
        if entry.as_ref().is_some_and(|entry| entry.link) {
            self.found.links.push(path.to_path_buf());
        }
        Ok(entry)
    }

    fn ignored(&self, path: &Path, directory: bool) -> bool {
        self.rules
            .iter()
            .rev()
            .map(|rules| rules.matched(path, directory))
            .find(|result| !result.is_none())
            .is_some_and(|result| result.is_ignore())
    }

    fn children(&mut self, path: &Path, depth: usize) -> std::io::Result<()> {
        let marker = path.join(SKILL_MARKDOWN_FILE);
        let marker_kind = self.entry(&marker)?.map(|entry| entry.kind);
        if marker_kind == Some(EntryKind::RegularFile) && !self.ignored(&marker, false) {
            self.found.files.push(marker);
            return Ok(());
        }
        let tree = self.tree;
        tree.visit_children(path, &mut |entry| {
            crate::package_io::check_cancelled(self.signal)?;
            if entry.file_name().is_some_and(hidden) {
                return Ok(());
            }
            let kind = if entry == marker {
                marker_kind
            } else {
                match self.entry(&entry) {
                    Ok(entry) => entry.map(|entry| entry.kind),
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
                    Err(error) => return Err(error),
                }
            };
            let Some(kind) = kind else {
                return Ok(());
            };
            if self.ignored(&entry, kind == EntryKind::Directory) {
                return Ok(());
            }
            if kind == EntryKind::Directory {
                if let Err(error) = self.visit(&entry, depth + 1)
                    && error.kind() != io::ErrorKind::PermissionDenied
                {
                    return Err(error);
                }
            } else if kind == EntryKind::RegularFile && is_markdown(&entry) && depth == 0 {
                self.found.files.push(entry);
            }
            Ok(())
        })
    }
}

/// A collection exceeded its bounded discovery budget.
#[derive(Debug)]
pub struct CollectionLimit(String);

impl std::fmt::Display for CollectionLimit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CollectionLimit {}

fn invalid_data(message: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, CollectionLimit(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(root: &Path, message: &str) {
        let collection = collect(root, &CancellationSignal::new());
        let error = collection
            .error
            .expect("collection budget must stop discovery");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(message), "{error}");
    }

    struct DeniedDirectory<'a>(&'a Path, io::ErrorKind);

    impl SkillTree for DeniedDirectory<'_> {
        fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
            Native.canonical(path)
        }

        fn entry(&self, path: &Path) -> io::Result<Option<Entry>> {
            Native.entry(path)
        }

        fn visit_children(
            &self,
            path: &Path,
            visit: &mut dyn FnMut(PathBuf) -> io::Result<()>,
        ) -> io::Result<()> {
            if path == self.0 {
                return Err(self.1.into());
            }
            Native.visit_children(path, visit)
        }

        fn read_file(&self, path: &Path, bound: u64) -> io::Result<Vec<u8>> {
            Native.read_file(path, bound)
        }

        fn frontmatter(&self, path: &Path, signal: &CancellationSignal) -> io::Result<Vec<u8>> {
            Native.frontmatter(path, signal)
        }

        fn observe(&self, path: &Path) {
            Native.observe(path);
        }
    }

    #[test]
    fn inaccessible_descendant_keeps_readable_sibling_and_other_errors() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        let blocked = root.join("blocked");
        let package = root.join("package");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::create_dir(&package).unwrap();
        let marker = package.join(SKILL_MARKDOWN_FILE);
        std::fs::write(&marker, []).unwrap();

        let signal = CancellationSignal::new();
        let collection = collect_from(
            root,
            &signal,
            &DeniedDirectory(&blocked, io::ErrorKind::PermissionDenied),
        );
        assert_eq!(collection.files, [marker]);
        assert!(collection.error.is_none());

        for (denied, kind) in [
            (root, io::ErrorKind::PermissionDenied),
            (&blocked, io::ErrorKind::TimedOut),
        ] {
            let collection = collect_from(root, &signal, &DeniedDirectory(denied, kind));
            assert_eq!(collection.files.len(), 0);
            assert_eq!(collection.error.unwrap().kind(), kind);
        }
    }

    #[test]
    fn discovery_streams_past_both_traversal_limits() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        for index in 0..8193 {
            std::fs::write(root.join(format!(".ignored-{index}")), []).unwrap();
        }
        let marker = root.join("guide.md");
        std::fs::write(&marker, []).unwrap();
        std::os::unix::fs::symlink(root, root.join("loop")).unwrap();
        let collection = collect(root, &CancellationSignal::new());
        assert!(collection.error.is_none());
        assert_eq!(collection.files, [marker]);
    }

    #[test]
    fn large_collections_keep_all_candidates_and_enforce_depth() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("skills");
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        for index in (0..257).rev() {
            let package = nested.join(format!("skill-{index:03}"));
            std::fs::create_dir(&package).unwrap();
            std::fs::write(package.join(SKILL_MARKDOWN_FILE), []).unwrap();
        }
        let collection = collect(&root, &CancellationSignal::new());
        assert!(collection.error.is_none());
        assert_eq!(collection.files.len(), 257);
        assert_eq!(collection.files[256], nested.join("skill-256/SKILL.md"));

        std::fs::remove_dir_all(nested).unwrap();
        let mut deep = root.clone();
        for _ in 0..=MAX_COLLECTION_DEPTH {
            deep.push("nested");
        }
        std::fs::create_dir_all(deep).unwrap();
        rejected(&root, "directory levels");
    }

    #[test]
    fn ignore_reads_are_bounded_even_when_linked() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("skills");
        std::fs::create_dir(&root).unwrap();
        let target = temporary.path().join("external-ignore");
        let file = std::fs::File::create(&target).unwrap();
        file.set_len(MAX_IGNORE_FILE_BYTES + 1).unwrap();
        std::os::unix::fs::symlink(&target, root.join(".ignore")).unwrap();
        rejected(&root, "1048576");
        std::fs::write(target, "file\n".repeat(MAX_IGNORE_PATTERNS + 1)).unwrap();
        rejected(&root, "ignore patterns");
    }
}
