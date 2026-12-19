//! One sandboxed conversion at a time. Each range still requires a fresh,
//! authorized open of the original, even when its PDF is already cached.
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use rustx_confined_fs::{FileChunk, FileMetadata, PackageDirectory};
use rustx_execution_protocol::MAX_OFFICE_PREVIEW_CHUNK_BYTES;

use crate::mutation::Arbitration;

const MIB: u64 = 1024 * 1024;
const POLL: Duration = Duration::from_millis(10);

struct Preview {
    key: String,
    pdf: File,
    size: u64,
    identity: String,
}

static CACHE: Mutex<VecDeque<Preview>> = Mutex::new(VecDeque::new());
static CONVERSION: Mutex<()> = Mutex::new(());

fn render(
    source: &File,
    extension: &str,
    key: String,
    deadline: Instant,
    arbitration: &Arbitration,
) -> io::Result<Preview> {
    #[cfg(debug_assertions)]
    let (node, script) = (
        std::path::PathBuf::from("node"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web-console/scripts/client-office.ts"),
    );
    #[cfg(not(debug_assertions))]
    let (node, script) = {
        let assets = std::env::current_exe()?.with_file_name("../share/rustx");
        (
            assets.join("node/bin/node"),
            assets.join("web-console/scripts/client-office.mjs"),
        )
    };
    let pdf = tempfile::tempfile()?;
    let mut command = Command::new(node);
    command.env_clear();
    // Local sibling Clients have a minimal environment. systemd-run needs
    // the per-user runtime directory to reach the user manager.
    #[cfg(target_os = "linux")]
    command.env(
        "XDG_RUNTIME_DIR",
        format!("/run/user/{}", nix::unistd::geteuid()),
    );
    for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "TMPDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(debug_assertions)]
    command.env("PATH", std::env::var_os("PATH").unwrap_or_default());
    let mut child = command
        .arg(script)
        .arg(extension)
        .stdin(source.try_clone()?)
        .stdout(pdf.try_clone()?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ErrorKind::Unsupported)?;
    loop {
        if let Some(status) = child.try_wait()? {
            match status.code() {
                Some(0) => break,
                Some(2) => return Err(ErrorKind::FileTooLarge.into()),
                Some(3) => return Err(ErrorKind::Unsupported.into()),
                _ => return Err(ErrorKind::InvalidData.into()),
            }
        }
        if arbitration.is_revoked() || Instant::now() >= deadline {
            // Let OfficeDocuments retire the sandbox before forcing Node down.
            if let Ok(pid) = i32::try_from(child.id()) {
                let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
            }
            let grace = Instant::now() + Duration::from_secs(2);
            while Instant::now() < grace && child.try_wait()?.is_none() {
                std::thread::sleep(POLL);
            }
            let _ = child.kill();
            child.wait()?;
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::sleep(POLL);
    }
    let size = pdf.metadata()?.len();
    if size > 100 * MIB {
        return Err(ErrorKind::FileTooLarge.into());
    }
    let mut header = [0; 5];
    pdf.read_exact_at(&mut header, 0)?;
    if &header != b"%PDF-" {
        return Err(ErrorKind::InvalidData.into());
    }
    // Re-rendering the same revision after eviction can produce different PDF bytes.
    let identity = format!(
        "{}:{}",
        getrandom::u64().map_err(io::Error::other)?,
        getrandom::u64().map_err(io::Error::other)?
    );
    Ok(Preview {
        key,
        pdf,
        size,
        identity,
    })
}

pub(super) fn read_range(
    root: &PackageDirectory,
    path: &Path,
    offset: u64,
    expected_revision: Option<&str>,
    arbitration: &Arbitration,
) -> io::Result<FileChunk> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .ok_or(ErrorKind::InvalidInput)?
        .to_ascii_lowercase();
    if !matches!(extension.as_str(), "docx" | "pptx") {
        return Err(ErrorKind::InvalidInput.into());
    }
    let source = root.file(path)?;
    let mut metadata = FileMetadata::of(&source)?;
    if expected_revision.is_some_and(|expected| metadata.revision != expected) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    if metadata.size > 50 * MIB {
        return Err(ErrorKind::FileTooLarge.into());
    }
    let check = || -> io::Result<()> {
        if arbitration.is_revoked() {
            return Err(ErrorKind::Interrupted.into());
        }
        if FileMetadata::of(&source)? != metadata
            || FileMetadata::of(&root.file(path)?)? != metadata
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(())
    };
    let key = format!("{extension}:{}", metadata.revision);
    let deadline = Instant::now() + Duration::from_secs(55);
    let mut cache = CACHE.lock().expect("Office cache");
    loop {
        if let Some(index) = cache.iter().position(|entry| entry.key == key) {
            let hit = cache.remove(index).expect("cached preview");
            cache.push_front(hit);
            break;
        }
        if offset != 0 {
            return Err(ErrorKind::AlreadyExists.into());
        }
        if let Ok(_permit) = CONVERSION.try_lock() {
            drop(cache);
            check()?;
            let preview = render(&source, &extension, key, deadline, arbitration)?;
            check()?;
            cache = CACHE.lock().expect("Office cache");
            while cache.len() >= 8
                || cache.iter().map(|entry| entry.size).sum::<u64>() + preview.size > 128 * MIB
            {
                cache.pop_back();
            }
            cache.push_front(preview);
            break;
        }
        drop(cache);
        if arbitration.is_revoked() || Instant::now() >= deadline {
            return Err(ErrorKind::ResourceBusy.into());
        }
        std::thread::sleep(POLL);
        cache = CACHE.lock().expect("Office cache");
    }
    let preview = &cache[0];
    let remaining = preview
        .size
        .checked_sub(offset)
        .ok_or(ErrorKind::InvalidInput)?;
    let size = usize::try_from(remaining)
        .map_err(|_| ErrorKind::InvalidInput)?
        .min(MAX_OFFICE_PREVIEW_CHUNK_BYTES);
    let mut bytes = vec![0; size];
    preview.pdf.read_exact_at(&mut bytes, offset)?;
    let end = offset + size as u64;
    let identity = preview.identity.clone();
    let pdf_size = preview.size;
    drop(cache);
    check()?;
    metadata.size = pdf_size;
    metadata.identity = identity;
    Ok(FileChunk {
        data_base64: STANDARD.encode(bytes),
        offset,
        next_offset: (end < pdf_size).then_some(end),
        metadata,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_ranges_require_the_current_source_and_live_grant() {
        let directory = tempfile::tempdir().unwrap();
        let root = PackageDirectory::open(&directory.path().canonicalize().unwrap()).unwrap();
        let name = Path::new("report.DOCX");
        let path = directory.path().join(name);
        std::fs::write(&path, "source").unwrap();
        let revision = FileMetadata::of(&root.file(name).unwrap())
            .unwrap()
            .revision;
        let pdf = tempfile::tempfile().unwrap();
        pdf.write_all_at(b"abc", 0).unwrap();
        CACHE.lock().unwrap().push_front(Preview {
            key: format!("docx:{revision}"),
            pdf,
            size: 3,
            identity: "1:2".into(),
        });
        let arbitration = Arbitration::new();
        let read = || read_range(&root, name, 1, Some(&revision), &arbitration);
        let page = read().unwrap();
        assert_eq!(page.data_base64, STANDARD.encode(b"bc"));
        assert_eq!(page.metadata.size, 3);
        assert_eq!(page.metadata.identity, "1:2");
        assert_eq!(page.metadata.revision, revision);
        arbitration.revoke();
        assert_eq!(read().unwrap_err().kind(), ErrorKind::Interrupted);
        std::fs::write(&path, "replacement").unwrap();
        assert_eq!(
            read_range(&root, name, 1, Some(&revision), &Arbitration::new())
                .unwrap_err()
                .kind(),
            ErrorKind::AlreadyExists
        );
    }

    #[test]
    #[ignore = "requires the Office sandbox and installed web-console dependencies"]
    fn simultaneous_previews_share_one_render_per_revision() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web-console/test/fixtures/documents")
            .canonicalize()
            .unwrap();
        let root = PackageDirectory::open(&fixtures).unwrap();
        let arbitration = Arbitration::new();
        for name in ["sample.docx", "sample.pptx"] {
            let read = || read_range(&root, Path::new(name), 0, None, &arbitration).unwrap();
            std::thread::scope(|scope| {
                let concurrent = scope.spawn(read);
                let page = read();
                assert_eq!(page, concurrent.join().unwrap());
                assert!(
                    STANDARD
                        .decode(page.data_base64)
                        .unwrap()
                        .starts_with(b"%PDF-")
                );
            });
        }
    }
}
