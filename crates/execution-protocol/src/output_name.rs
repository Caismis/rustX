//! Compact names of Client-allocated output files.
//!
//! Process logs are `rx-<16 hex>/e-<16 hex>.output` and saved results are
//! `rx-<16 hex>/r-<16 hex>.<extension>` under the Client's temporary root.
//! The private directory is random. The stem binds a file to its operation
//! without disclosing the operation ID or the Client binding.

use crate::process::{OperationId, ProcessOperationKey};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Identity checked by both endpoints before a path can be published.
#[derive(Clone, Copy)]
pub enum OutputOwner<'a> {
    Bash(&'a ProcessOperationKey),
    Save(OperationId),
}

impl OutputOwner<'_> {
    #[must_use]
    pub fn operation(self) -> OperationId {
        match self {
            Self::Bash(key) => key.operation,
            Self::Save(operation) => operation,
        }
    }

    /// Candidate stems in exclusive creation order. Directory randomness and
    /// the random operation ID are independent of the model's Job handle.
    ///
    /// # Panics
    /// A process key must serialize to JSON.
    pub fn stems(self, directory: &str) -> impl Iterator<Item = String> + use<> {
        let mut hash = Sha256::new();
        hash.update(directory.as_bytes());
        let prefix = match self {
            Self::Bash(key) => {
                hash.update(serde_json::to_vec(key).expect("serialize process key"));
                LOG_PREFIX
            }
            Self::Save(operation) => {
                hash.update(operation.as_u128().to_be_bytes());
                SAVE_PREFIX
            }
        };
        (0_u8..16).map(move |attempt| {
            let digest = hash.clone().chain_update([attempt]).finalize();
            let mut bytes = [0; RANDOM_HEX_DIGITS / 2];
            bytes.copy_from_slice(&digest[..RANDOM_HEX_DIGITS / 2]);
            format!("{prefix}{:016x}", u64::from_be_bytes(bytes))
        })
    }

    #[must_use]
    pub fn owns(self, path: &Path) -> bool {
        let Some(directory) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
        else {
            return false;
        };
        self.stems(directory)
            .any(|candidate| path.file_stem() == Some(candidate.as_ref()))
    }
}

/// The private Client directory prefix.
pub const DIRECTORY_PREFIX: &str = "rx-";
/// The process log filename prefix.
pub const LOG_PREFIX: &str = "e-";
/// The process log filename suffix.
pub const LOG_SUFFIX: &str = ".output";
/// The saved result filename prefix.
pub const SAVE_PREFIX: &str = "r-";
/// Lowercase hexadecimal digits in each random component.
pub const RANDOM_HEX_DIGITS: usize = 16;

/// Whether `name` is exactly `prefix` followed by one random component.
#[must_use]
pub fn is_random_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|random| {
        random.len() == RANDOM_HEX_DIGITS
            && random
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// Whether `path` names a process log inside a private Client directory.
#[must_use]
pub fn is_log_path(path: &Path) -> bool {
    crate::is_normalized_absolute_path(path)
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| is_random_name(name, DIRECTORY_PREFIX))
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(LOG_SUFFIX))
            .is_some_and(|stem| is_random_name(stem, LOG_PREFIX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_candidates_are_bound_to_one_directory_and_operation() {
        let directory = "rx-0123456789abcdef";
        let first = OperationId::new();
        let other = OperationId::new();
        let stems: Vec<_> = OutputOwner::Save(first).stems(directory).collect();
        assert!(stems.len() > 1);
        for stem in stems {
            let path = format!("/tmp/{directory}/{stem}.txt");
            let locator = crate::save::Locator::parse(&path).unwrap();
            assert!(locator.belongs_to(first));
            assert!(!locator.belongs_to(other));
            let moved = format!("/tmp/rx-fedcba9876543210/{stem}.txt");
            assert!(
                !crate::save::Locator::parse(&moved)
                    .unwrap()
                    .belongs_to(first)
            );
        }
    }

    #[test]
    fn only_compact_random_log_paths_are_process_logs() {
        assert!(is_log_path(Path::new(
            "/tmp/rx-0123456789abcdef/e-fedcba9876543210.output"
        )));
        for invalid in [
            "rx-0123456789abcdef/e-fedcba9876543210.output",
            "/tmp/rx-0123456789abcdef/e-fedcba9876543210.txt",
            "/tmp/rx-0123456789abcdef/r-fedcba9876543210.output",
            "/tmp/rx-0123456789ABCDEF/e-fedcba9876543210.output",
            "/tmp/rx-0123456789abcde/e-fedcba9876543210.output",
            "/tmp/rx-0123456789abcdef/e-fedcba98765432100.output",
            "/tmp/rx-0123456789abcdef/../e-fedcba9876543210.output",
            "/tmp//rx-0123456789abcdef/e-fedcba9876543210.output",
            "/tmp/rustx-bash-0123456789abcdef/e-fedcba9876543210.output",
            "/tmp/rx-0123456789abcdef/01900000000070008000000000000009.output",
        ] {
            assert!(!is_log_path(Path::new(invalid)), "{invalid:?}");
        }
    }
}
