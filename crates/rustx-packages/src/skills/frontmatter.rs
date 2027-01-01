//! Bounded prefix I/O. Bodies and assets are runtime files, never discovery inputs.
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use rustx_transcript::runtime::cancellation::CancellationSignal;

/// Bound the metadata read independently of the size of the body.
pub const MAX_FRONTMATTER_BYTES: usize =
    rustx_execution_protocol::MAX_RESOURCE_CHECK_BYTES as usize;
pub const DEFAULT_DISABLED_KEY: &str = "rustx-default-disabled";
pub const BUFFER_BYTES: usize = 4096;

#[cfg(any(test, feature = "test-fixtures"))]
thread_local! {
    pub static ON_CHUNK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    pub static AFTER_PREFIX: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    pub static READ_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn read(path: &Path, signal: &CancellationSignal) -> Result<Vec<u8>, String> {
    verified_prefix(path, signal).map(|(header, _)| header)
}

fn verified_prefix(path: &Path, signal: &CancellationSignal) -> Result<(Vec<u8>, usize), String> {
    let parent = path.parent().ok_or("Skill file has no parent directory")?;
    let name = path.file_name().ok_or("Skill file has no name")?;
    let directory = crate::package_io::PackageDirectory::open(parent).map_err(|e| e.to_string())?;
    let read = || {
        let file = directory.file(Path::new(name))?;
        // Bounded read-ahead, independent of the body size. Never validate body UTF-8.
        let mut reader = BufReader::with_capacity(BUFFER_BYTES, file);
        prefix(&mut reader, signal)
    };
    let header = read().map_err(|e| e.to_string())?;
    #[cfg(any(test, feature = "test-fixtures"))]
    AFTER_PREFIX.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
    if read().map_err(|e| e.to_string())? != header {
        return Err("Skill definition changed during inspection".into());
    }
    crate::package_io::check_cancelled(signal).map_err(|e| e.to_string())?;
    Ok(header)
}

pub fn prefix(
    reader: &mut impl BufRead,
    signal: &CancellationSignal,
) -> io::Result<(Vec<u8>, usize)> {
    read_prefix(reader, signal, false)
}

/// Read only an Agent Skills frontmatter block with whole-line delimiters.
pub fn plugin_prefix(
    reader: &mut impl BufRead,
    signal: &CancellationSignal,
) -> io::Result<(Vec<u8>, usize)> {
    read_prefix(reader, signal, true)
}

fn read_prefix(
    reader: &mut impl BufRead,
    signal: &CancellationSignal,
    strict: bool,
) -> io::Result<(Vec<u8>, usize)> {
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
    let mut header = Vec::new();
    let mut first = true;
    let mut previous_cr = false;
    let mut remaining = MAX_FRONTMATTER_BYTES;
    loop {
        crate::package_io::check_cancelled(signal)?;
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Err(invalid(
                "SKILL.md frontmatter is missing its closing delimiter",
            ));
        }
        #[cfg(any(test, feature = "test-fixtures"))]
        READ_BYTES.with(|count| count.set(count.get() + bytes.len() as u64));
        #[cfg(any(test, feature = "test-fixtures"))]
        ON_CHUNK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        let used = bytes.len();
        let bytes = if first {
            first = false;
            let prefix = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
            remaining -= bytes.len() - prefix.len();
            prefix
        } else {
            bytes
        };
        let skipped = used - bytes.len();
        for (index, &byte) in bytes.iter().enumerate() {
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| invalid("SKILL.md frontmatter exceeds 2 MiB"))?;
            let skip = previous_cr && byte == b'\n';
            previous_cr = byte == b'\r';
            if skip {
                continue;
            }
            header.push(if previous_cr { b'\n' } else { byte });
            if header.len() <= 3 && !b"---".starts_with(&header) {
                return Err(invalid(
                    "SKILL.md must start with a YAML frontmatter delimiter",
                ));
            }
            if strict && header.len() == 4 && !header.ends_with(b"\n") {
                return Err(invalid(
                    "SKILL.md frontmatter delimiter must be on its own line",
                ));
            }
            if header.len() >= 7 && header.ends_with(b"\n---") {
                let consumed = MAX_FRONTMATTER_BYTES - remaining;
                if strict {
                    reader.consume(skipped + index + 1);
                    if reader
                        .fill_buf()?
                        .first()
                        .is_some_and(|byte| !matches!(byte, b'\r' | b'\n'))
                    {
                        return Err(invalid(
                            "SKILL.md frontmatter delimiter must be on its own line",
                        ));
                    }
                }
                return Ok((header, consumed));
            }
        }
        reader.consume(used);
    }
}

/// Rewrite only package identity and the copy's default selection. The closing
/// delimiter and instruction body after it retain their original bytes.
pub fn rewrite(path: &Path, name: &str, copy: bool, signal: &CancellationSignal) -> io::Result<()> {
    let (header, end) = verified_prefix(path, signal).map_err(io::Error::other)?;
    let yaml = &header[3..header.len() - 3];
    let mut fields: serde_yaml_ng::Mapping =
        serde_yaml_ng::from_slice(yaml).map_err(io::Error::other)?;
    fields.insert("name".into(), name.into());
    if copy {
        let metadata = fields
            .entry("metadata".into())
            .or_insert_with(|| serde_yaml_ng::Value::Mapping(serde_yaml_ng::Mapping::new()));
        if !metadata.is_mapping() {
            *metadata = serde_yaml_ng::Value::Mapping(serde_yaml_ng::Mapping::new());
        }
        metadata
            .as_mapping_mut()
            .expect("metadata is a mapping")
            .insert(DEFAULT_DISABLED_KEY.into(), true.into());
    }
    let yaml = serde_yaml_ng::to_string(&fields).map_err(io::Error::other)?;
    if yaml.len() + 7 > MAX_FRONTMATTER_BYTES {
        return Err(io::Error::other("Skill frontmatter exceeds 2 MiB"));
    }
    let mut original = std::fs::File::open(path)?;
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| io::Error::other("no package parent"))?,
    )?;
    file.write_all(b"---\n")?;
    file.write_all(yaml.as_bytes())?;
    file.write_all(b"---")?;
    io::Seek::seek(&mut original, io::SeekFrom::Start(end as u64))?;
    io::copy(&mut original, &mut file)?;
    file.as_file()
        .set_permissions(original.metadata()?.permissions())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
