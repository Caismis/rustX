use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::machine::WorkspaceResult;
use sha2::{Digest as _, Sha256};

use super::{optional, require};

const PRIVATE_KEY: &[u8] = b"PRIVATE KEY-----";

fn private_asset(leaf: &str) -> bool {
    let name = leaf.to_ascii_lowercase();
    let (stem, _) = name.split_once('.').unwrap_or((&name, ""));
    name.starts_with('.')
        || matches!(
            stem,
            "credentials"
                | "credential"
                | "secrets"
                | "secret"
                | "token"
                | "tokens"
                | "auth"
                | "client_secret"
                | "application_default_credentials"
                | "service-account"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "id_ecdsa_sk"
                | "id_ed25519_sk"
        )
        || name.starts_with("client_secret_")
        || name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext,
                "pem" | "key" | "p12" | "pfx" | "ppk" | "jks" | "keystore" | "env"
            )
        })
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub(super) files: BTreeMap<String, (bool, Vec<u8>)>,
    python_omitted: bool,
    physical_revisions: BTreeMap<String, String>,
    bytes: usize,
    entries: usize,
    paths: usize,
}

#[derive(Clone, Copy)]
enum Collection {
    Skills,
    Bundle,
    Definitions(&'static str),
    Plugins,
    Staged,
}

impl Snapshot {
    pub(super) fn inspect(root: &PackageDirectory) -> io::Result<Self> {
        let mut snapshot = Self {
            python_omitted: optional(root.entry_metadata(Path::new(".agents/tools")))?.is_some(),
            ..Self::default()
        };
        for file in ["AGENTS.md", "rustx.toml", ".agents/mcp.toml"] {
            snapshot.include(root, Path::new(file))?;
        }
        for (name, kind) in [
            ("agents", Collection::Definitions("md")),
            ("hooks", Collection::Definitions("toml")),
            ("workflows", Collection::Definitions("yaml")),
            ("skills", Collection::Skills),
            ("plugins", Collection::Plugins),
        ] {
            let path = Path::new(".agents").join(name);
            if let Some(directory) = optional(root.descend(&path))? {
                snapshot.scan(root, &directory, &path, kind)?;
            }
        }
        root.verify()?;
        Ok(snapshot)
    }

    pub(super) fn staged(root: &PackageDirectory) -> io::Result<Self> {
        let mut snapshot = Self::default();
        snapshot.scan(root, root, Path::new(""), Collection::Staged)?;
        Ok(snapshot)
    }

    fn scan(
        &mut self,
        root: &PackageDirectory,
        dir: &PackageDirectory,
        path: &Path,
        mut kind: Collection,
    ) -> io::Result<()> {
        require(path.components().count() <= 48)?;
        let names = dir.names(4096 - self.entries)?;
        self.entries += names.len();
        if matches!(kind, Collection::Skills)
            && path != Path::new(".agents/skills")
            && names.iter().any(|name| name == Path::new("SKILL.md"))
        {
            kind = Collection::Bundle;
        }
        for name in names {
            let leaf = name.to_str().ok_or(io::ErrorKind::InvalidInput)?;
            let child = path.join(&name);
            let meta = dir.entry_metadata(&name)?;
            require(meta.is_directory || meta.is_file)?;
            if !matches!(kind, Collection::Staged)
                && (matches!(kind, Collection::Bundle) && private_asset(leaf)
                    || matches!(
                        leaf,
                        ".git" | "node_modules" | "__pycache__" | ".venv" | ".cache" | ".DS_Store"
                    )
                    || name.extension().is_some_and(|ext| ext == "pyc"))
            {
                continue;
            }
            if matches!(kind, Collection::Skills | Collection::Definitions(_))
                && leaf.starts_with('.')
            {
                continue;
            }
            if path == Path::new(".agents/agents") {
                require(
                    !matches!(leaf, "explore.md" | "general-purpose.md")
                        && name.extension().is_none_or(|ext| ext != "toml"),
                )?;
            }
            if meta.is_directory {
                match kind {
                    Collection::Plugins => self.include(root, &child.join("plugin.json"))?,
                    _ => self.scan(root, &dir.child(name.as_os_str())?, &child, kind)?,
                }
            } else {
                let allowed = match kind {
                    Collection::Skills => {
                        path == Path::new(".agents/skills")
                            && name.extension().is_some_and(|ext| ext == "md")
                    }
                    Collection::Bundle | Collection::Staged => true,
                    Collection::Definitions(ext) => name.extension().is_some_and(|x| x == ext),
                    Collection::Plugins => false,
                };
                if allowed {
                    self.include(root, &child)?;
                }
            }
        }
        dir.verify()
    }

    fn include(&mut self, root: &PackageDirectory, path: &Path) -> io::Result<()> {
        let Some(meta) = optional(root.entry_metadata(path))? else {
            return Ok(());
        };
        let key = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        self.paths += key.len();
        require(
            meta.is_file
                && self.paths <= 96 * 1024
                && !key.contains(['\\', '"'])
                && !key.contains(char::is_control),
        )?;
        let mut file = root.file(path)?;
        let mut bytes = Vec::new();
        let remaining = 32 * 1024 * 1024 - self.bytes;
        require(meta.size <= remaining as u64 && file.metadata()?.nlink() == 1)?;
        (&mut file)
            .take(remaining as u64 + 1)
            .read_to_end(&mut bytes)?;
        require(
            bytes.len() as u64 == meta.size
                && FileMetadata::of(&file)?.revision == meta.revision
                && root.entry_metadata(path)?.revision == meta.revision,
        )?;
        self.bytes += bytes.len();
        require(
            !bytes
                .windows(PRIVATE_KEY.len())
                .any(|part| part == PRIVATE_KEY),
        )?;
        if !key.starts_with(".agents/skills/") {
            let text = std::str::from_utf8(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            require(!text.contains('\0'))?;
            if key.starts_with(".agents/agents/") {
                let normalized = text.replace("\r\n", "\n");
                let (header, body) = normalized
                    .strip_prefix("---\n")
                    .and_then(|text| text.split_once("\n---\n"))
                    .ok_or(io::ErrorKind::InvalidData)?;
                let declaration: serde_json::Value =
                    serde_yaml_ng::from_str(header).map_err(|_| io::ErrorKind::InvalidData)?;
                require(
                    !body.trim().is_empty()
                        && declaration["description"]
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty()),
                )?;
                validate_declaration(&declaration)?;
            } else if path.extension().is_some_and(|ext| ext == "toml") {
                let doc = text
                    .parse::<toml_edit::DocumentMut>()
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                validate_table(doc.as_table(), false)?;
                if key == "rustx.toml" {
                    require(
                        doc.get("agent")
                            .and_then(toml_edit::Item::as_table_like)
                            .is_none_or(|agent| !agent.contains_key("agents")),
                    )?;
                }
            } else if path.extension().is_some_and(|ext| ext == "json") {
                let declaration: serde_json::Value =
                    serde_json::from_str(text).map_err(|_| io::ErrorKind::InvalidData)?;
                require(declaration.is_object())?;
                validate_declaration(&declaration)?;
            } else if path.extension().is_some_and(|ext| ext == "yaml") {
                let workflow: serde_json::Value =
                    serde_yaml_ng::from_str(text).map_err(|_| io::ErrorKind::InvalidData)?;
                require(workflow.is_object())?;
                validate_declaration(&workflow)?;
            }
        }
        if key == "rustx.toml" {
            require(bytes.len() <= 128 * 1024)?;
        }
        self.physical_revisions
            .insert(key.to_owned(), meta.revision);
        self.files
            .insert(key.to_owned(), (meta.mode & 0o111 != 0, bytes));
        Ok(())
    }

    pub(super) fn digest(&self) -> String {
        self.digest_with_omission(self.python_omitted)
    }

    pub(super) fn matches_staged_digest(&self, digest: &str) -> bool {
        [false, true]
            .into_iter()
            .any(|omitted| self.digest_with_omission(omitted) == digest)
    }

    fn digest_with_omission(&self, omitted: bool) -> String {
        let mut hash = Sha256::new();
        hash.update([u8::from(omitted)]);
        for (name, (executable, bytes)) in &self.files {
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name);
            hash.update([u8::from(*executable)]);
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
        format!("{:x}", hash.finalize())
    }

    pub(super) fn result(&self) -> WorkspaceResult {
        WorkspaceResult {
            files: self.files.keys().cloned().collect(),
            digest: self.digest(),
            python_omitted: self.python_omitted,
            config: self
                .files
                .get("rustx.toml")
                .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned()),
            directory: None,
            user_sources: Vec::new(),
        }
    }
}

fn validate_declaration(value: &serde_json::Value) -> io::Result<()> {
    match value {
        serde_json::Value::String(text) => safe_reference(text)?,
        serde_json::Value::Array(items) => {
            for item in items {
                validate_declaration(item)?;
            }
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                let name = key.to_ascii_lowercase().replace('-', "_");
                require(!secret_field(&name) && !secret_table(&name))?;
                validate_declaration(item)?;
            }
        }
        _ => (),
    }
    Ok(())
}

fn secret_table(name: &str) -> bool {
    matches!(name, "environment" | "env" | "headers")
}

fn secret_field(name: &str) -> bool {
    [
        "api_key",
        "apikey",
        "authorization",
        "password",
        "secret",
        "token",
        "cookie",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
}

fn safe_reference(text: &str) -> io::Result<()> {
    for word in text.split([' ', '\t', '\n', '\r', '"', '\'', '=', '(', '[', ',']) {
        require(
            !word.starts_with(['/', '~', '\\'])
                && !word.starts_with("file:")
                && !word.contains("../")
                && !word.contains("..\\")
                && word != ".."
                && !word.ends_with("/..")
                && !(word.contains("://") && word.contains(['?', '#']))
                && !word.split_once("://").is_some_and(|(_, rest)| {
                    rest.split('/')
                        .next()
                        .is_some_and(|host| host.contains('@'))
                }),
        )?;
    }
    Ok(())
}

fn validate_table(table: &dyn toml_edit::TableLike, sensitive: bool) -> io::Result<()> {
    for (key, item) in table.iter() {
        let name = key.to_ascii_lowercase().replace('-', "_");
        if matches!(name.as_str(), "env" | "environment") {
            require(
                item.as_table_like()
                    .is_some_and(toml_edit::TableLike::is_empty),
            )?;
        }
        if sensitive || secret_field(&name) {
            require(
                item.as_str()
                    .and_then(|s| s.strip_prefix('$'))
                    .is_some_and(|s| {
                        s.as_bytes()
                            .first()
                            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    }),
            )?;
        }
        if let Some(child) = item.as_table_like() {
            validate_table(child, name == "headers" || name.starts_with("sensitive_"))?;
        } else if let Some(tables) = item.as_array_of_tables() {
            for child in tables {
                validate_table(child, false)?;
            }
        } else if let Some(value) = item.as_value() {
            validate_value(value)?;
        }
    }
    Ok(())
}

fn validate_value(value: &toml_edit::Value) -> io::Result<()> {
    if let Some(text) = value.as_str() {
        safe_reference(text)?;
    }
    if let Some(array) = value.as_array() {
        for child in array {
            validate_value(child)?;
        }
    }
    if let Some(table) = value.as_inline_table() {
        validate_table(table, false)?;
    }
    Ok(())
}
