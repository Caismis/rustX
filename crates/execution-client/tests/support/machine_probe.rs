//! Phase A only. Runs the physical Client against a private stdio harness
//! using the production record codec, with no Session or bootstrap bundle.

use std::collections::BinaryHeap;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;
use std::{env, fs};

use rustx_execution_protocol::transport::{encode_record, read_optional_record, write_record};
use rustx_execution_protocol::{MAX_RAW_CHUNK_BYTES, is_normalized_absolute_path};
use serde::{Deserialize, Serialize};

const PAGE_LIMIT: usize = 1_000;

#[derive(Serialize)]
struct Hello {
    home: PathBuf,
    user_root: PathBuf,
    cwd: PathBuf,
    roots: [&'static str; 1],
    capabilities: [&'static str; 3],
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List {
        path: PathBuf,
        candidate: Candidate,
        filter: Option<String>,
        #[serde(default)]
        canonicalize: bool,
        root: Option<RootIdentity>,
    },
    Mkdir {
        parent: PathBuf,
        name: String,
    },
    Read {
        path: PathBuf,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Candidate {
    Heap1000,
    Heap4096,
    Batched,
}

#[derive(Deserialize)]
struct RootIdentity {
    path: PathBuf,
    device: u64,
    inode: u64,
}

#[derive(Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Entry {
    name: String,
    hidden: bool,
    symlink: bool,
}

#[derive(Serialize)]
struct Listing<'a> {
    path: &'a Path,
    home: &'a Path,
    breadcrumbs: Vec<&'a Path>,
    entries: Vec<Entry>,
    truncated: bool,
    scanned: usize,
    matched: usize,
    scan_ns: u128,
    path_ns: u128,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Error {
    Invalid,
    NotFound,
    NotADirectory,
    AlreadyExists,
    PermissionDenied,
    StaleRoot,
    Unavailable,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => Self::Invalid,
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::NotADirectory => Self::NotADirectory,
            io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            _ => Self::Unavailable,
        }
    }
}

fn scan(
    path: &Path,
    filter: Option<&str>,
    candidate: Candidate,
) -> io::Result<(Vec<Entry>, usize, usize)> {
    let cap = match candidate {
        Candidate::Heap1000 | Candidate::Batched => PAGE_LIMIT,
        Candidate::Heap4096 => 4096,
    };
    let filter = filter.map(str::to_lowercase);
    let mut scanned = 0;
    let mut matched = 0;
    let mut heap = BinaryHeap::new();
    let mut batch = Vec::new();
    for item in fs::read_dir(path)? {
        scanned += 1;
        let Ok(item) = item else { continue };
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if filter
            .as_ref()
            .is_some_and(|wanted| !name.to_lowercase().contains(wanted))
        {
            continue;
        }
        let Ok(kind) = item.file_type() else { continue };
        let symlink = kind.is_symlink();
        let is_directory = kind.is_dir()
            || symlink && fs::metadata(item.path()).is_ok_and(|target| target.is_dir());
        if !is_directory {
            continue;
        }
        matched += 1;
        let entry = Entry {
            hidden: name.starts_with('.'),
            name,
            symlink,
        };
        match candidate {
            Candidate::Heap1000 | Candidate::Heap4096 => {
                if heap.len() < cap {
                    heap.push(entry);
                } else if let Some(mut largest) = heap.peek_mut()
                    && entry < *largest
                {
                    *largest = entry;
                }
            }
            Candidate::Batched => {
                batch.push(entry);
                if batch.len() == 2 * cap {
                    batch.select_nth_unstable(cap);
                    batch.truncate(cap);
                }
            }
        }
    }
    let entries = match candidate {
        Candidate::Heap1000 | Candidate::Heap4096 => heap.into_sorted_vec(),
        Candidate::Batched => {
            batch.sort_unstable();
            batch.truncate(cap);
            batch
        }
    };
    Ok((entries, scanned, matched))
}

fn list<'a>(
    path: &'a Path,
    home: &'a Path,
    candidate: Candidate,
    filter: Option<&str>,
    canonicalize: bool,
    root: Option<RootIdentity>,
) -> Result<Listing<'a>, Error> {
    let started = Instant::now();
    absolute(path)?;
    let physical = canonicalize.then(|| fs::canonicalize(path)).transpose()?;
    if let Some(root) = root {
        absolute(&root.path)?;
        let metadata = fs::metadata(root.path)?;
        if (metadata.dev(), metadata.ino()) != (root.device, root.inode) {
            return Err(Error::StaleRoot);
        }
    }
    let path_ns = started.elapsed().as_nanos();
    let started = Instant::now();
    let (entries, scanned, matched) = scan(physical.as_deref().unwrap_or(path), filter, candidate)?;
    let mut breadcrumbs: Vec<_> = path.ancestors().collect();
    breadcrumbs.reverse();
    Ok(Listing {
        path,
        home,
        breadcrumbs,
        truncated: matched > entries.len(),
        entries,
        scanned,
        matched,
        scan_ns: started.elapsed().as_nanos(),
        path_ns,
    })
}

fn absolute(path: &Path) -> Result<(), Error> {
    if !is_normalized_absolute_path(path) {
        return Err(Error::Invalid);
    }
    Ok(())
}

fn mkdir(parent: &Path, name: String) -> Result<PathBuf, Error> {
    absolute(parent)?;
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(Error::Invalid);
    }
    let path = parent.join(name);
    fs::create_dir(&path)?;
    Ok(path)
}

fn read(path: &Path) -> Result<String, Error> {
    absolute(path)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Invalid);
    }
    let mut contents = String::new();
    file.take(MAX_RAW_CHUNK_BYTES as u64 + 1)
        .read_to_string(&mut contents)?;
    if contents.len() > MAX_RAW_CHUNK_BYTES {
        return Err(Error::Invalid);
    }
    Ok(contents)
}

fn write_listing(output: &mut impl Write, mut listing: Listing<'_>) -> io::Result<()> {
    loop {
        match encode_record(&Ok::<_, Error>(&listing)) {
            Ok(record) => return record.write_to(output),
            Err(error) if listing.entries.is_empty() => return Err(error),
            Err(_) => {
                listing.truncated = true;
                listing.entries.truncate(listing.entries.len() / 2);
            }
        }
    }
}

fn serve(input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    let home = super::client_home_directory().ok_or_else(|| io::Error::other("missing HOME"))?;
    write_record(
        output,
        &Hello {
            user_root: super::resolve_user_root(&home)?,
            home: home.clone(),
            cwd: env::current_dir()?,
            roots: ["/"],
            capabilities: ["list", "mkdir", "read"],
        },
    )?;
    output.flush()?;
    while let Some(request) = read_optional_record(input)? {
        match request {
            Request::List {
                path,
                candidate,
                filter,
                canonicalize,
                root,
            } => {
                match list(
                    &path,
                    &home,
                    candidate,
                    filter.as_deref(),
                    canonicalize,
                    root,
                ) {
                    Ok(listing) => write_listing(output, listing)?,
                    Err(error) => write_record(output, &Err::<(), _>(error))?,
                }
            }
            Request::Mkdir { parent, name } => write_record(output, &mkdir(&parent, name))?,
            Request::Read { path } => write_record(output, &read(&path))?,
        }
        output.flush()?;
    }
    Ok(())
}

pub(super) fn run() -> ExitCode {
    match serve(&mut io::stdin().lock(), &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("machine Client probe: {error}");
            ExitCode::FAILURE
        }
    }
}
