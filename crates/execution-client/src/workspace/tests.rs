use super::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};

const ID: &str = "018bcfe5-6800-7000-8000-000000000001";

fn source(path: &Path) -> ResolvedDirectory {
    let path = path.canonicalize().unwrap();
    ResolvedDirectory {
        identity: identity(&PackageDirectory::open(&path).unwrap()).unwrap(),
        path,
    }
}

fn stage(
    root: &Path,
    source: Option<ResolvedDirectory>,
    digest: &str,
) -> io::Result<ResolvedDirectory> {
    Ok(run(
        root,
        WorkspaceOperation::Stage {
            id: ID.into(),
            source,
            digest: digest.into(),
        },
    )?
    .directory
    .unwrap())
}

fn template_files() -> [(&'static str, &'static str); 9] {
    [
        ("rustx.toml", "[providers.test]\napi_key='$TEST_KEY'"),
        ("AGENTS.md", "review"),
        (
            ".agents/skills/g/test/SKILL.md",
            "---\ndescription: test\n---",
        ),
        (".agents/skills/g/test/scripts/run", "#!/bin/sh"),
        (".agents/agents/test.toml", "description='review'"),
        (".agents/hooks/run.toml", "command='test'"),
        (".agents/workflows/test.yaml", "# /example\nversion: 1"),
        (".agents/plugins/cad/plugin.json", "{}"),
        (
            ".agents/mcp.toml",
            "[mcp_servers.test]\nsensitive_env={ KEY='$AUTH' }\nheaders={ Authorization='$SEARCH_AUTHORIZATION' }",
        ),
    ]
}

#[test]
fn reviewed_copy_publishes_once_and_removes_only_selected_identity() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("rustx");
    let project = home.join("project");
    let files = template_files();
    for (key, text) in files.into_iter().chain([
        (".git/config", "private"),
        (".agents/tools/test.toml", "private"),
        (".agents/plugins/cad/private", "private"),
        ("project.txt", "private"),
    ]) {
        let path = project.join(key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fs::set_permissions(project.join(files[3].0), fs::Permissions::from_mode(0o755)).unwrap();
    let asset = ".agents/skills/g/test/icon.png";
    let binary = b"\x89PNG\r\n\x1a\n\0";
    fs::write(project.join(asset), binary).unwrap();
    let src = source(&project);
    let review = run(
        &root,
        WorkspaceOperation::Inspect {
            source: src.clone(),
        },
    )
    .unwrap();
    assert_eq!(review.files.len(), files.len() + 1);
    assert_eq!(review.config.as_deref(), Some(files[0].1));
    let digest = review.digest;
    let lost = stage(&root, Some(src.clone()), &digest).unwrap();
    fs::write(lost.path.join("unexpected"), "unreviewed").unwrap();
    assert!(
        run(
            &root,
            WorkspaceOperation::Publish {
                id: ID.into(),
                identity: lost.identity,
                digest: digest.clone()
            }
        )
        .is_err()
    );
    let staged = stage(&root, Some(src), &digest).unwrap();
    fs::remove_dir_all(project).unwrap();
    let publish = WorkspaceOperation::Publish {
        id: ID.into(),
        identity: staged.identity,
        digest,
    };
    let result = run(&root, publish.clone()).unwrap();
    assert_eq!(result, run(&root, publish).unwrap());
    let published = result.directory.unwrap();
    assert_eq!(fs::read(published.path.join(asset)).unwrap(), binary);
    for (key, text) in files {
        assert_eq!(fs::read_to_string(published.path.join(key)).unwrap(), text);
    }
    assert_ne!(
        fs::metadata(published.path.join(files[3].0))
            .unwrap()
            .permissions()
            .mode()
            & 0o100,
        0
    );
    assert!(!published.path.join(".agents/tools").exists());
    assert!(!published.path.join(".agents/plugins/cad/private").exists());
    let outside = home.join("outside");
    fs::write(&outside, "ok").unwrap();
    symlink(&outside, published.path.join("link")).unwrap();
    let delete = WorkspaceOperation::Delete {
        id: ID.into(),
        identity: published.identity,
    };
    fs::rename(&published.path, home.join("saved")).unwrap();
    fs::create_dir(&published.path).unwrap();
    assert!(run(&root, delete.clone()).is_err());
    let replacement = WorkspaceOperation::Delete {
        id: ID.into(),
        identity: source(&published.path).identity,
    };
    assert!(run(&root, replacement).is_err());
    fs::remove_dir(&published.path).unwrap();
    fs::rename(home.join("saved"), &published.path).unwrap();
    run(&root, delete.clone()).unwrap();
    run(&root, delete).unwrap();
    assert!(outside.exists() && !published.path.exists());
}

#[test]
fn unsafe_sources_are_redacted_and_changes_invalidate_review() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let root = dir.join("rustx");
    let src = source(&dir);
    let file = dir.join("rustx.toml");
    for text in [
        "api_key='private'",
        "env={MODE='private'}",
        "headers={Other='private'}",
        "[environment]\nNAME='private'",
        "sensitive_headers={other='private'}",
        "command='/private/path'",
        "args=['../private']",
        "url='https://user:private@example.org'",
    ] {
        fs::write(&file, text).unwrap();
        assert_eq!(
            reply(
                &root,
                WorkspaceOperation::Inspect {
                    source: src.clone()
                }
            ),
            ClientReply::DirectoryError(DirectoryError::Invalid)
        );
    }
    fs::write(&file, "").unwrap();
    let digest = inspect(&root, &src).unwrap().digest();
    fs::write(&file, "# changed").unwrap();
    assert!(stage(&root, Some(src.clone()), &digest).is_err());
    fs::remove_file(&file).unwrap();
    symlink("/dev/null", &file).unwrap();
    assert!(inspect(&root, &src).is_err());
    fs::remove_file(&file).unwrap();
    symlink(&dir, dir.join(".agents")).unwrap();
    assert!(inspect(&root, &src).is_err());
    fs::remove_dir_all(&root).unwrap();
    symlink(&dir, &root).unwrap();
    assert!(stage(&root, None, "").is_err());
}

#[test]
fn blank_rejects_substituted_private_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let root = home.join("rustx");
    let staged = stage(&root, None, "").unwrap();
    assert!(fs::read_dir(&staged.path).unwrap().next().is_none());
    fs::rename(&staged.path, home.join("saved")).unwrap();
    fs::create_dir(&staged.path).unwrap();
    let unrelated = staged.path.join("keep");
    fs::write(&unrelated, "keep").unwrap();
    assert!(stage(&root, None, "").is_err());
    assert!(unrelated.exists());
}

#[test]
fn byte_identical_source_substitution_fails_the_copy_recheck() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let user = dir.join("user");
    let project = dir.join("project");
    fs::create_dir(&project).unwrap();
    let src = source(&project);
    let instructions = project.join("AGENTS.md");
    fs::write(&instructions, "instructions").unwrap();
    let before = inspect(&user, &src).unwrap();
    fs::rename(&instructions, dir.join("old")).unwrap();
    fs::write(&instructions, "instructions").unwrap();
    let after = inspect(&user, &src).unwrap();
    assert_eq!(before.digest(), after.digest());
    assert!(before != after);
    fs::rename(&project, dir.join("original")).unwrap();
    fs::create_dir(&project).unwrap();
    assert!(inspect(&user, &src).is_err());
}

#[test]
fn reject_encoded_escaping_declarations_and_linked_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let user = dir.join("user");
    let src = source(&dir);
    for (path, contents) in [
        (
            ".agents/plugins/name/plugin.json",
            r#"{"config":"\u002e\u002e/secret"}"#,
        ),
        (".agents/workflows/run.yaml", r#"path: "\u002fprivate""#),
        (
            ".agents/mcp.toml",
            "[mcp_servers.test]\nurl='https://example.org?token=secret'",
        ),
    ] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, contents).unwrap();
        assert!(inspect(&user, &src).is_err());
        fs::remove_file(file).unwrap();
    }
    fs::write(dir.join("private"), "private").unwrap();
    fs::hard_link(dir.join("private"), dir.join("AGENTS.md")).unwrap();
    assert!(inspect(&user, &src).is_err());
}
