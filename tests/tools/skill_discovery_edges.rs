use std::path::Path;

use {
    rustx::skills::{SkillDiscovery, SkillDiscoveryConfig},
    rustx_packages::skills::source::{AutomaticSkillRoot, SkillSource},
};

fn write_skill(collection: &Path, directory: &str, frontmatter_name: Option<&str>) {
    let package = collection.join(directory);
    std::fs::create_dir_all(&package).unwrap();
    let name = frontmatter_name.map_or_default(|name| format!("name: {name}\n"));
    std::fs::write(
        package.join("SKILL.md"),
        format!("---\n{name}description: test skill\n---\nbody\n"),
    )
    .unwrap();
}

#[test]
fn discovery_follows_a_symlinked_collection_root() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let target = base.join("target-skills");
    write_skill(&target, "linked-root", Some("linked-root"));
    let offered = base.join("offered-skills");
    std::os::unix::fs::symlink(&target, &offered).unwrap();

    let outcome =
        SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(offered)).discover();

    assert_eq!(
        outcome
            .packages
            .iter()
            .map(rustx::skills::SkillPackage::name)
            .collect::<Vec<_>>(),
        ["linked-root"]
    );
    assert_eq!(
        outcome.roots,
        [AutomaticSkillRoot {
            source: SkillSource::Workspace,
            root: target.clone(),
        }]
    );
    assert_eq!(
        Path::new(outcome.packages[0].location()),
        target.join("linked-root/SKILL.md")
    );
    assert_eq!(
        outcome.diagnostics,
        [] as [rustx::skills::SkillDiagnostic; 0]
    );
}

#[test]
fn absent_frontmatter_name_falls_back_to_the_parent_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join(".agents/skills");
    write_skill(&root, "fallback-name", None);

    let outcome =
        SkillDiscovery::with_config(SkillDiscoveryConfig::workspace_root(root)).discover();

    assert_eq!(
        outcome
            .packages
            .iter()
            .map(rustx::skills::SkillPackage::name)
            .collect::<Vec<_>>(),
        ["fallback-name"]
    );
    assert_eq!(
        outcome.diagnostics,
        [] as [rustx::skills::SkillDiagnostic; 0]
    );
}
