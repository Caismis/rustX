use std::path::Path;

use rustx::runtime::identity::SkillVersionId;
use rustx::skills::{
    SkillDiagnostic, SkillDiscovery, SkillDiscoveryConfig, SkillPackageError, render_skill_catalog,
};
use rustx::tools::workspace::Workspace;
fn write_skill(
    workspace: &Path,
    name: &str,
    description: &str,
    metadata: &[(&str, &str)],
    body: &str,
) {
    let root = workspace.join(".agents").join("skills").join(name);
    std::fs::create_dir_all(&root).expect("skill dir");
    let mut frontmatter = format!("---\nname: {name}\ndescription: \"{description}\"\n");
    if !metadata.is_empty() {
        frontmatter.push_str("metadata:\n");
        for (key, value) in metadata {
            use std::fmt::Write as _;
            let _ = writeln!(frontmatter, "  {key}: '{value}'");
        }
    }
    frontmatter.push_str("---\n");
    std::fs::write(root.join("SKILL.md"), format!("{frontmatter}{body}")).expect("SKILL.md");
}

fn fixture() -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().expect("temp dir");
    let workspace = Workspace::new(dir.path()).expect("workspace");
    (dir, workspace)
}

fn discover(workspace: &Workspace) -> Vec<rustx::skills::SkillPackage> {
    project_discovery(workspace).discover().packages
}

fn invalid_cause(workspace: &Workspace) -> SkillPackageError {
    let outcome = project_discovery(workspace).discover();
    assert!(
        outcome.packages.is_empty(),
        "the malformed candidate must not publish, got {:?}",
        outcome
            .packages
            .iter()
            .map(rustx::skills::SkillPackage::name)
            .collect::<Vec<_>>()
    );
    let [SkillDiagnostic::PackageInvalid { cause, .. }] = outcome.diagnostics.as_slice() else {
        panic!(
            "expected exactly one package-invalid fact, got {:?}",
            outcome.diagnostics
        );
    };
    cause.clone()
}

fn project_discovery(workspace: &Workspace) -> SkillDiscovery {
    SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(
        workspace.root().join(".agents/skills"),
    ))
}

#[test]
fn missing_skill_root_is_an_empty_skill_set() {
    let (_dir, workspace) = fixture();
    let outcome = project_discovery(&workspace).discover();
    assert_eq!(outcome.packages, [] as [rustx::skills::SkillPackage; 0]);
}

#[test]
fn discovery_is_deterministic_and_sorted() {
    let (dir, workspace) = fixture();
    for name in ["zebra", "alpha", "mid"] {
        write_skill(dir.path(), name, &format!("Does {name}."), &[], "body\n");
    }
    let packages = discover(&workspace);
    let names: Vec<&str> = packages
        .iter()
        .map(rustx::skills::SkillPackage::name)
        .collect();
    assert_eq!(names, ["alpha", "mid", "zebra"]);
}

#[test]
fn hidden_entries_and_unrelated_files_are_ignored() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "visible", "A visible skill.", &[], "body\n");
    std::fs::create_dir_all(dir.path().join(".agents/skills/.hidden")).expect("hidden dir");
    std::fs::write(
        dir.path().join(".agents/skills/.hidden/SKILL.md"),
        "---\nname: hidden\ndescription: hidden\n---\n",
    )
    .expect("hidden SKILL.md");
    std::fs::write(dir.path().join(".agents/skills/notes.txt"), "unrelated").expect("notes");
    let packages = discover(&workspace);
    let names: Vec<&str> = packages
        .iter()
        .map(rustx::skills::SkillPackage::name)
        .collect();
    assert_eq!(names, ["visible"]);
}

#[test]
fn declared_name_can_differ_from_the_parent_directory() {
    let (dir, workspace) = fixture();
    let root = dir.path().join(".agents/skills/pdf");
    std::fs::create_dir_all(&root).expect("dir");
    std::fs::write(
        root.join("SKILL.md"),
        "---\nname: documents\ndescription: A skill.\n---\nbody\n",
    )
    .expect("SKILL.md");
    assert_eq!(discover(&workspace)[0].name(), "documents");
}

#[test]
fn invalid_standard_names_warn_without_hiding_the_skill() {
    for bad in ["PDF", "-pdf", "pdf--x", "pdf-", &"p".repeat(65)] {
        let (dir, workspace) = fixture();
        let root = dir.path().join(".agents/skills").join(bad);
        std::fs::create_dir_all(&root).expect("dir");
        std::fs::write(
            root.join("SKILL.md"),
            format!("---\nname: {bad}\ndescription: A skill.\n---\nbody\n"),
        )
        .expect("SKILL.md");
        let outcome = project_discovery(&workspace).discover();
        assert_eq!(outcome.packages[0].name(), bad);
        assert!(matches!(
            outcome.diagnostics.as_slice(),
            [SkillDiagnostic::PackageWarning { .. }]
        ));
    }
}

#[test]
fn empty_descriptions_are_rejected_and_oversized_ones_warn() {
    let (dir, workspace) = fixture();
    let root = dir.path().join(".agents/skills/skill");
    std::fs::create_dir_all(&root).expect("dir");
    std::fs::write(
        root.join("SKILL.md"),
        "---\nname: skill\ndescription: \"\"\n---\nbody\n",
    )
    .expect("SKILL.md");
    assert!(matches!(
        invalid_cause(&workspace),
        SkillPackageError::InvalidDescription { .. }
    ));
    std::fs::write(
        root.join("SKILL.md"),
        format!(
            "---\nname: skill\ndescription: \"{}\"\n---\nbody\n",
            "x".repeat(1025)
        ),
    )
    .expect("SKILL.md");
    let outcome = project_discovery(&workspace).discover();
    assert_eq!(outcome.packages[0].description().len(), 1025);
    assert!(matches!(
        outcome.diagnostics.as_slice(),
        [SkillDiagnostic::PackageWarning { .. }]
    ));
}

/// Malformed YAML frontmatter is rejected.
#[test]
fn malformed_yaml_is_rejected() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "skill", "A skill.", &[], "body\n");
    std::fs::write(
        dir.path().join(".agents/skills/skill/SKILL.md"),
        "---\nname: skill\ndescription: [unclosed\n---\nbody\n",
    )
    .expect("SKILL.md");
    assert!(matches!(
        invalid_cause(&workspace),
        SkillPackageError::MalformedFrontmatter { .. }
    ));
    std::fs::write(
        dir.path().join(".agents/skills/skill/SKILL.md"),
        "---\nname: skill\ndescription: A skill.\nbody without close\n",
    )
    .expect("SKILL.md");
    assert!(matches!(
        invalid_cause(&workspace),
        SkillPackageError::MalformedFrontmatter { .. }
    ));
}

#[test]
fn optional_frontmatter_fields_do_not_gate_discovery() {
    let (dir, workspace) = fixture();
    let root = dir.path().join(".agents/skills/skill");
    std::fs::create_dir_all(&root).expect("dir");
    std::fs::write(
        root.join("SKILL.md"),
        format!("---\nname: skill\ndescription: A skill.\ncompatibility: {}\nallowed-tools: [Read]\nmetadata:\n  version: 1.0\n---\nbody\n", "x".repeat(501)),
    )
    .expect("SKILL.md");
    let outcome = project_discovery(&workspace).discover();
    assert_eq!(
        outcome.diagnostics,
        [] as [rustx::skills::SkillDiagnostic; 0]
    );
    assert_eq!(outcome.packages[0].compatibility().unwrap().len(), 501);
    assert_eq!(outcome.packages[0].metadata()["version"], 1.0);
}

#[test]
fn empty_grouping_directory_is_ignored() {
    let (dir, workspace) = fixture();
    std::fs::create_dir_all(dir.path().join(".agents/skills/empty")).expect("dir");
    let outcome = project_discovery(&workspace).discover();
    assert_eq!(outcome.packages, [] as [rustx::skills::SkillPackage; 0]);
    assert_eq!(
        outcome.diagnostics,
        [] as [rustx::skills::SkillDiagnostic; 0]
    );
}

#[test]
fn nested_packages_are_not_recursively_discovered() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "outer", "Outer skill.", &[], "body\n");
    write_skill(dir.path(), "outer", "Outer skill.", &[], "body\n");
    let nested = dir.path().join(".agents/skills/outer/nested");
    std::fs::create_dir_all(&nested).expect("nested dir");
    std::fs::write(
        nested.join("SKILL.md"),
        "---\nname: nested\ndescription: Nested.\n---\n",
    )
    .expect("nested SKILL.md");
    let packages = discover(&workspace);
    let names: Vec<&str> = packages
        .iter()
        .map(rustx::skills::SkillPackage::name)
        .collect();
    assert_eq!(names, ["outer"], "nested packages are never discovered");
}

#[test]
fn package_symlinks_are_deduplicated() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "real", "Real skill.", &[], "body\n");
    std::os::unix::fs::symlink(
        dir.path().join(".agents/skills/real"),
        dir.path().join(".agents/skills/link"),
    )
    .expect("symlink root");
    let outcome = project_discovery(&workspace).discover();
    assert_eq!(
        outcome
            .packages
            .iter()
            .map(rustx::skills::SkillPackage::name)
            .collect::<Vec<_>>(),
        ["real"]
    );
    assert_eq!(
        outcome.diagnostics,
        [] as [rustx::skills::SkillDiagnostic; 0]
    );

    let (dir2, workspace2) = fixture();
    write_skill(dir2.path(), "skill", "A skill.", &[], "body\n");
    std::os::unix::fs::symlink(
        dir2.path().join("elsewhere"),
        dir2.path().join(".agents/skills/skill/scripts"),
    )
    .expect("internal symlink");
    let internal = project_discovery(&workspace2).discover();
    assert_eq!(internal.packages.len(), 1);
    assert!(
        internal.diagnostics.is_empty(),
        "runtime resource links are not discovery inputs"
    );
}

#[test]
fn a_non_canonical_package_root_is_published_canonically() {
    let dir = tempfile::tempdir_in(".").expect("temporary root under cwd");
    let relative_root = std::path::PathBuf::from(dir.path().file_name().expect("temporary name"));
    let workspace_root = dir.path().join("work");
    std::fs::create_dir_all(&workspace_root).expect("workspace");
    write_skill(&workspace_root, "deck", "Deck skill.", &[], "body\n");
    let workspace = Workspace::new(&workspace_root).expect("workspace");

    for explicit in [
        relative_root.join("work/.agents/skills/deck"),
        workspace_root.join("../work/.agents/skills/deck"),
    ] {
        let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(
            explicit.parent().unwrap().to_path_buf(),
        ))
        .discover();
        let snapshot = rustx::skills::SkillSnapshot::from_discovery(outcome);
        let location = snapshot.catalog_entries()[0].location.clone();
        let published = std::path::Path::new(&location);

        assert!(
            published.is_absolute(),
            "published location must be absolute for {explicit:?}, got {location:?}"
        );
        assert_eq!(
            published,
            workspace
                .root()
                .join(".agents/skills/deck/SKILL.md")
                .as_path(),
            "every spelling of one package publishes the same canonical location"
        );
        assert_eq!(
            workspace.root().join(published),
            published.to_path_buf(),
            "an absolute published location is cwd-independent"
        );
        assert!(published.is_file(), "the published location exists");
    }
}

/// A package root that is not valid UTF-8 cannot be published as a
/// model-visible location, so discovery rejects it instead of handing the
/// model a lossy path that names no file.
#[cfg(unix)]
#[test]
fn a_non_utf8_package_root_is_rejected_rather_than_published_lossily() {
    use std::os::unix::ffi::OsStrExt as _;

    let (dir, _) = fixture();
    // A lone 0xFF byte is never valid UTF-8. Linux filesystems store it
    // verbatim, which is what makes the discovery-level rejection reachable
    // and worth asserting.
    let invalid = std::ffi::OsStr::from_bytes(b"skills-\xff");
    let root = dir.path().join(invalid);
    let package = root.join("deck");
    // macOS (APFS/HFS+) enforces UTF-8 filenames and refuses the name with
    // EILSEQ, so the same invariant already holds one layer lower and no
    // such package can reach discovery at all. Skip rather than assert a
    // rejection the platform makes unreachable.
    if let Err(error) = std::fs::create_dir_all(&package) {
        eprintln!(
            "the filesystem refuses non-UTF-8 names ({error}); the \
             discovery-level rejection is unreachable here and was not \
             exercised"
        );
        return;
    }
    std::fs::write(
        package.join("SKILL.md"),
        "---\nname: deck\ndescription: Deck skill.\n---\nbody\n",
    )
    .expect("SKILL.md");

    let outcome = SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(
        package.parent().unwrap().to_path_buf(),
    ))
    .discover();
    assert_eq!(outcome.packages, [] as [rustx::skills::SkillPackage; 0]);
    assert!(
        matches!(
            outcome.diagnostics.as_slice(),
            [SkillDiagnostic::PackageInvalid {
                cause: SkillPackageError::UnrepresentableRoot { .. },
                ..
            }]
        ),
        "expected UnrepresentableRoot, got {:?}",
        outcome.diagnostics
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bash_reaches_skill_assets_through_the_published_location() {
    let fixture = crate::common::native_fixture_with_execution(Vec::new());
    let workspace = fixture.runtime.workspace();
    write_skill(
        workspace.root(),
        "deck",
        "Builds decks.",
        &[],
        "Copy assets/template.html into the workspace.\n",
    );
    let assets = workspace.root().join(".agents/skills/deck/assets");
    std::fs::create_dir_all(&assets).expect("assets dir");
    std::fs::write(assets.join("template.html"), "<!-- deck template -->\n").expect("template");

    let packages = discover(workspace);
    let snapshot =
        rustx::skills::SkillSnapshot::new(packages.into_iter().map(std::sync::Arc::new).collect());
    let location = snapshot.catalog_entries()[0].location.clone();
    let skill_dir = std::path::Path::new(&location)
        .parent()
        .expect("skill directory");
    let result = crate::common::run_tool(
        &fixture,
        "bash",
        serde_json::json!({
            "command": format!(
                "cp {}/assets/template.html ./index.html && cat ./index.html",
                skill_dir.display()
            ),
        }),
    )
    .await;

    assert_eq!(
        result.status,
        rustx::tools::types::ToolExecutionStatus::Success,
        "Bash must reach the Skill's own assets: {result:?}"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.root().join("index.html")).expect("copied template"),
        "<!-- deck template -->\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bash_cd_cannot_redefine_the_skill_root() {
    let fixture = crate::common::native_fixture_with_execution(Vec::new());
    let workspace = fixture.runtime.workspace();
    write_skill(workspace.root(), "pdf", "PDF skill.", &[], "body\n");
    let result = crate::common::run_tool(
        &fixture,
        "bash",
        serde_json::json!({"command": "cd /tmp && pwd"}),
    )
    .await;
    assert!(matches!(
        result.status,
        rustx::tools::types::ToolExecutionStatus::Success
    ));
    let packages = discover(workspace);
    let names: Vec<&str> = packages
        .iter()
        .map(rustx::skills::SkillPackage::name)
        .collect();
    assert_eq!(names, ["pdf"]);
}

fn version_id(workspace: &Workspace, name: &str) -> SkillVersionId {
    discover(workspace)
        .into_iter()
        .find(|package| package.name() == name)
        .expect("skill present")
        .version_id()
        .clone()
}

#[test]
fn same_bytes_same_version_identity_across_workspaces() {
    let (dir_a, workspace_a) = fixture();
    write_skill(dir_a.path(), "pdf", "PDF skill.", &[], "body\n");
    let (dir_b, workspace_b) = fixture();
    write_skill(dir_b.path(), "pdf", "PDF skill.", &[], "body\n");
    assert_eq!(
        version_id(&workspace_a, "pdf"),
        version_id(&workspace_b, "pdf")
    );
    assert_eq!(version_id(&workspace_a, "pdf").as_str().len(), 7 + 64);
}

#[test]
fn filesystem_enumeration_order_does_not_affect_the_digest() {
    let (dir_a, workspace_a) = fixture();
    write_skill(dir_a.path(), "pdf", "PDF skill.", &[], "body\n");
    let scripts = dir_a.path().join(".agents/skills/pdf/scripts");
    std::fs::create_dir_all(&scripts).expect("scripts");
    std::fs::write(scripts.join("z.py"), "print('z')\n").expect("z");
    std::fs::write(scripts.join("a.py"), "print('a')\n").expect("a");

    let (dir_b, workspace_b) = fixture();
    write_skill(dir_b.path(), "pdf", "PDF skill.", &[], "body\n");
    let scripts_b = dir_b.path().join(".agents/skills/pdf/scripts");
    std::fs::create_dir_all(&scripts_b).expect("scripts");
    std::fs::write(scripts_b.join("a.py"), "print('a')\n").expect("a");
    std::fs::write(scripts_b.join("z.py"), "print('z')\n").expect("z");

    assert_eq!(
        version_id(&workspace_a, "pdf"),
        version_id(&workspace_b, "pdf")
    );
}

#[test]
fn file_mtime_does_not_affect_the_digest() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "pdf", "PDF skill.", &[], "body\n");
    let before = version_id(&workspace, "pdf");
    let path = dir.path().join(".agents/skills/pdf/SKILL.md");
    let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let file = std::fs::File::options()
        .write(true)
        .open(&path)
        .expect("open");
    file.set_modified(past).expect("set mtime");
    drop(file);
    let after = version_id(&workspace, "pdf");
    assert_eq!(before, after);
}

#[test]
fn body_change_preserves_the_version_identity() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "pdf", "PDF skill.", &[], "body one\n");
    let before = version_id(&workspace, "pdf");
    write_skill(dir.path(), "pdf", "PDF skill.", &[], "body two\n");
    assert_eq!(before, version_id(&workspace, "pdf"));
}

#[test]
fn script_change_preserves_the_version_identity() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "pdf", "PDF skill.", &[], "body\n");
    let scripts = dir.path().join(".agents/skills/pdf/scripts");
    std::fs::create_dir_all(&scripts).expect("scripts");
    std::fs::write(scripts.join("extract.py"), "print('one')\n").expect("script");
    let before = version_id(&workspace, "pdf");
    std::fs::write(scripts.join("extract.py"), "print('two')\n").expect("script");
    assert_eq!(before, version_id(&workspace, "pdf"));
}

#[test]
fn binary_asset_change_preserves_the_version_identity() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "pdf", "PDF skill.", &[], "body\n");
    let assets = dir.path().join(".agents/skills/pdf/assets");
    std::fs::create_dir_all(&assets).expect("assets");
    std::fs::write(assets.join("sample.bin"), [0u8, 1, 2, 3]).expect("asset");
    let before = version_id(&workspace, "pdf");
    std::fs::write(assets.join("sample.bin"), [0u8, 9, 8, 7]).expect("asset");
    assert_eq!(before, version_id(&workspace, "pdf"));
}

#[test]
fn description_change_changes_the_version_identity() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "pdf", "First description.", &[], "body\n");
    let before = version_id(&workspace, "pdf");
    write_skill(dir.path(), "pdf", "Second description.", &[], "body\n");
    assert_ne!(before, version_id(&workspace, "pdf"));
}

#[test]
fn dependency_metadata_text_changes_the_version_identity() {
    let (dir, workspace) = fixture();
    write_skill(
        dir.path(),
        "pdf",
        "PDF skill.",
        &[("rustx.python-dependencies", r#"{"pypdf":"5.9.0"}"#)],
        "body\n",
    );
    let before = version_id(&workspace, "pdf");
    write_skill(
        dir.path(),
        "pdf",
        "PDF skill.",
        &[("rustx.python-dependencies", r#"{"pypdf":"5.10.0"}"#)],
        "body\n",
    );
    assert_ne!(before, version_id(&workspace, "pdf"));
    let packages = discover(&workspace);
    assert_eq!(
        packages[0].metadata()["rustx.python-dependencies"].as_str(),
        Some(r#"{"pypdf":"5.10.0"}"#)
    );
}

#[test]
fn malformed_dependency_metadata_stays_on_the_skill() {
    let (dir, workspace) = fixture();
    write_skill(dir.path(), "good", "Good skill.", &[], "body\n");
    write_skill(
        dir.path(),
        "bad",
        "Bad skill.",
        &[
            ("rustx.python-dependencies", r#"{"pypdf":"not a version"}"#),
            ("rustx.node-dependencies", r#"{"typescript":"5.8.0"}"#),
        ],
        "body\n",
    );
    let outcome = project_discovery(&workspace).discover();
    assert_eq!(
        outcome
            .packages
            .iter()
            .map(rustx::skills::SkillPackage::name)
            .collect::<Vec<_>>(),
        ["bad", "good"]
    );
    assert_eq!(
        outcome.packages[0].metadata()["rustx.python-dependencies"].as_str(),
        Some(r#"{"pypdf":"not a version"}"#)
    );
    assert_eq!(
        outcome.packages[0].metadata()["rustx.node-dependencies"].as_str(),
        Some(r#"{"typescript":"5.8.0"}"#)
    );
    assert!(
        outcome
            .diagnostics
            .iter()
            .all(|fact| !matches!(fact, SkillDiagnostic::PackageWarning { .. })),
        "{:?}",
        outcome.diagnostics
    );
}

#[test]
fn catalog_rendering_is_exact_and_publishes_host_skill_locations() {
    let (dir, workspace) = fixture();
    write_skill(
        dir.path(),
        "pdf",
        "Create, edit, inspect, and transform PDF documents.",
        &[],
        "body\n",
    );
    write_skill(
        dir.path(),
        "slides",
        "Create and modify presentation decks.",
        &[],
        "body\n",
    );
    let packages = discover(&workspace);
    let snapshot =
        rustx::skills::SkillSnapshot::new(packages.into_iter().map(std::sync::Arc::new).collect());
    let rendered = render_skill_catalog(
        snapshot.catalog_entries(),
        rustx::skills::SkillReadTool::Read,
    );
    let skills_root = workspace.root().join(".agents/skills");
    let pdf = skills_root.join("pdf/SKILL.md").display().to_string();
    let slides = skills_root.join("slides/SKILL.md").display().to_string();
    assert!(rendered.contains(&skills_root.display().to_string()));
    assert!(rendered.contains("<name>pdf</name>") && rendered.contains("<name>slides</name>"));
    assert!(rendered.contains("Use the read tool to load"));
    assert!(
        rendered.contains(&pdf) && rendered.contains(&slides),
        "each instruction path enters the prompt"
    );
    assert!(!rendered.contains("body"), "SKILL.md bodies never appear");
    assert!(
        !rendered.contains("rustx.python-dependencies"),
        "dependency metadata never appears"
    );
    assert_eq!(snapshot.catalog_entries()[0].location, pdf);
    assert_eq!(snapshot.catalog_entries()[1].location, slides);

    let empty = rustx::skills::SkillSnapshot::new(Vec::new());
    assert_eq!(empty.catalog_entries(), []);
}
