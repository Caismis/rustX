//! Bounded current-product documentation guard; historical Rust comments are out of scope.
use std::path::{Path, PathBuf};

const OBSOLETE: &[&str] = &[
    "settings.toml",
    "models.toml",
    "schemas/settings.schema.json",
    "schemas/models.schema.json",
    "--user-settings",
    "--models",
    "--skill",
    "--no-direct-tools",
    "--no-builtin-tools",
    "--trust",
    "--untrusted",
    "skills.sources",
    "[skills].sources",
    "disabled_skills",
    "no_direct_tools",
    "no_builtin_tools",
    "no_automatic_skills",
    "skill_paths",
    "exclude_tools",
    "~/.agents",
    "global skill",
    "xdg_config_home",
    ".config/rustx",
    "trustaction",
    "trustepoch",
    "trusted workspace",
    "untrusted workspace",
    "resources/reload",
    "configuration/reload",
    "pending_reload",
    "settings/selectmodel",
    "settings/replace",
    "resource reload",
    "source enablement",
    "source activation",
    "source disabling",
    "enabled source",
    "settings/sourcesread",
    "settings/sourceswrite",
    "settings/setapprovalmode",
    "agent.extensions",
    "`/approval`",
    "`/permission`",
];

fn obsolete_contract(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    OBSOLETE.iter().any(|term| lower.contains(term))
        || ["rustx.app-server.v5", "protocol/app-server/v5"]
            .iter()
            .any(|prefix| {
                lower.match_indices(prefix).any(|(offset, matched)| {
                    !lower
                        .as_bytes()
                        .get(offset + matched.len())
                        .is_some_and(u8::is_ascii_digit)
                })
            })
        || (lower.contains("enabled by default")
            && ["todo", "goal", "agent status"]
                .iter()
                .any(|plugin| lower.contains(plugin)))
}

fn files(directory: &Path, output: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, output);
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("md" | "toml" | "yaml" | "json")
        ) {
            output.push(path);
        }
    }
}

#[test]
fn current_documentation_rejects_obsolete_cfg2_contracts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    for directory in ["docs", "examples"] {
        files(&root.join(directory), &mut paths);
    }
    for directory in [root.to_owned(), root.join("web-console"), root.join("tui")] {
        paths.extend(
            std::fs::read_dir(directory)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "md")),
        );
    }
    let mut failures = Vec::new();
    paths.sort();
    for path in paths {
        let relative = path.strip_prefix(root).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for (index, line) in text.lines().enumerate() {
            if obsolete_contract(line) {
                failures.push(format!("{}:{}: {line}", relative.display(), index + 1));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "obsolete current-product contracts:\n{}",
        failures.join("\n")
    );
}

#[test]
fn documentation_guard_distinguishes_current_paths_and_negative_spellings() {
    for obsolete in [
        "settings.toml",
        "models.toml",
        "[skills].sources",
        "--skill",
        "--no-direct-tools",
        "--user-settings",
        "~/.agents/skills",
        "rustx.app-server.v5",
        "protocol/app-server/v5.ts",
        "Todo Plugin, enabled by default",
    ] {
        assert!(obsolete_contract(obsolete), "{obsolete}");
    }
    for current in [
        "~/rustx/.agents/skills",
        "<workspace>/.agents/skills",
        "rustx.toml",
        "--config",
        "configuration/reconcile",
        "Plugins default off",
        "rustx.app-server.v90",
        "protocol/app-server/v90.ts",
    ] {
        assert!(!obsolete_contract(current), "{current}");
    }
}

#[test]
fn current_app_server_documentation_matches_negotiated_version() {
    use rustx::app_server::protocol::APP_SERVER_PROTOCOL_VERSION;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(root.join("docs/app-server-protocol.md")).unwrap();
    let version = APP_SERVER_PROTOCOL_VERSION;
    let runtime = rustx::runtime_client::RUNTIME_CLIENT_PROTOCOL_VERSION;
    assert!(doc.contains(&format!(
        "Only App Server v{version} / Runtime Client v{runtime} are supported."
    )));
    assert!(doc.contains(&format!(
        "Clients must upgrade together to v{version}/v{runtime}."
    )));
    assert!(doc.contains(&format!(
        "The internal Runtime Client vocabulary is v{runtime}."
    )));
    assert!(doc.starts_with(&format!("# App Server protocol v{version}\n")));
    let section = |heading: &str| {
        doc.split_once(heading)
            .unwrap()
            .1
            .split("\n##")
            .next()
            .unwrap()
    };
    let lifecycle = section("## Current Session lifecycle contract");
    assert!(lifecycle.contains(&format!("Initialization requires exactly v{version} ")));
    assert!(lifecycle.contains(&format!("WebSocket requires `rustx.app-server.v{version}`")));
    assert!(lifecycle.contains(&format!(
        "v{} and all earlier versions are rejected",
        version - 1
    )));
    for current in [section("### Reproducible generation"), lifecycle] {
        for suffix in ["ts", "schema.json"] {
            assert!(current.contains(&format!("`v{version}.{suffix}`")));
            for older in 1..version {
                assert!(!current.contains(&format!("`v{older}.{suffix}`")));
                assert!(
                    !root
                        .join(format!("protocol/app-server/v{older}.{suffix}"))
                        .exists()
                );
            }
            assert!(
                root.join(format!("protocol/app-server/v{version}.{suffix}"))
                    .exists()
            );
        }
    }
}

const DOC_REMEDIATION: &str = "使用 .audit/*.tsv 记录本地审计过程；\
使用 PR 描述或 PR 附件保存审查证据；\
不要将一次性施工记录重新提交到 docs/。";

fn disallowed_doc_rule(relative: &str) -> Option<&'static str> {
    let normalized = relative.replace('\\', "/");
    let rest = normalized.strip_prefix("docs/")?;
    let mut segments = rest.split('/');
    let first = segments.next()?;
    if first == "evidence" {
        return Some("docs/evidence/**");
    }
    if first.starts_with("issue-") {
        return Some("docs/issue-*");
    }
    if first.starts_with("pr-") {
        return Some("docs/pr-*");
    }
    let file_name = rest.rsplit('/').next()?;
    if file_name.ends_with("-validation.md") {
        return Some("docs/*-validation.md");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
    {
        return Some("docs/**/*.log");
    }
    if Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Some("docs/**/*.png");
    }
    None
}

fn format_doc_path_violation(path: &str, rule: &str) -> String {
    format!("{path} violates `{rule}` — {DOC_REMEDIATION}")
}

fn walk_all_doc_files(
    root: &Path,
    directory: &Path,
    output: &mut std::collections::BTreeSet<String>,
) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk_all_doc_files(root, &path, output);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            output.insert(relative);
        }
    }
}

fn collect_all_doc_paths(root: &Path) -> Vec<String> {
    let mut paths = std::collections::BTreeSet::new();
    if let Ok(output) = std::process::Command::new("git")
        .args(["ls-files", "-z", "--", "docs"])
        .current_dir(root)
        .output()
        && output.status.success()
    {
        for entry in output.stdout.split(|&byte| byte == 0) {
            if !entry.is_empty() {
                paths.insert(String::from_utf8_lossy(entry).into_owned());
            }
        }
    }
    walk_all_doc_files(root, &root.join("docs"), &mut paths);
    paths.into_iter().collect()
}

#[test]
fn docs_tree_rejects_historical_process_artifacts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let violations: Vec<String> = collect_all_doc_paths(root)
        .into_iter()
        .filter_map(|path| {
            disallowed_doc_rule(&path).map(|rule| format_doc_path_violation(&path, rule))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "disallowed historical process artifacts under docs/:\n{}\n\n{DOC_REMEDIATION}",
        violations.join("\n")
    );
}

#[test]
fn docs_path_guard_covers_negative_and_positive_cases() {
    let negatives = [
        ("docs/issue-999.md", "docs/issue-*"),
        ("docs/issue-999/evidence/run.json", "docs/issue-*"),
        ("docs/pr-123-notes.md", "docs/pr-*"),
        ("docs/pr-123/summary.md", "docs/pr-*"),
        ("docs/feature-validation.md", "docs/*-validation.md"),
        ("docs/nested/feature-validation.md", "docs/*-validation.md"),
        ("docs/evidence/trace.json", "docs/evidence/**"),
        ("docs/evidence/nested/output.txt", "docs/evidence/**"),
        ("docs/run.log", "docs/**/*.log"),
        ("docs/nested/sub/run.log", "docs/**/*.log"),
        ("docs/screenshot.png", "docs/**/*.png"),
        ("docs/nested/sub/screenshot.png", "docs/**/*.png"),
    ];
    for (path, expected_rule) in negatives {
        let rule = disallowed_doc_rule(path)
            .unwrap_or_else(|| panic!("expected {path} to match {expected_rule}"));
        assert_eq!(rule, expected_rule, "{path}");
        let formatted = format_doc_path_violation(path, rule);
        assert!(formatted.contains(path), "{formatted}");
        assert!(formatted.contains(expected_rule), "{formatted}");
        assert!(formatted.contains(".audit/*.tsv"), "{formatted}");
    }
    for allowed in [
        "docs/cli.md",
        "docs/invariants.md",
        "docs/configuration.md",
        "docs/app-server-protocol.md",
        "docs/app-server/shared-control.md",
        "docs/app-server/environment-services.md",
    ] {
        assert_eq!(disallowed_doc_rule(allowed), None, "{allowed}");
    }
}

fn extract_relative_markdown_links(markdown: &str) -> Vec<(usize, String)> {
    let mut results = Vec::new();
    let mut in_fence = false;
    for (idx, line) in markdown.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut in_inline_code = false;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                in_inline_code = !in_inline_code;
                i += 1;
                continue;
            }
            if in_inline_code {
                i += 1;
                continue;
            }
            if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
                let start = i + 2;
                let mut depth = 1usize;
                let mut j = start;
                while j < bytes.len() && depth > 0 {
                    match bytes[j] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    if depth > 0 {
                        j += 1;
                    }
                }
                if depth == 0 {
                    let raw = line[start..j].trim();
                    let unwrapped = raw
                        .strip_prefix('<')
                        .and_then(|rest| rest.strip_suffix('>'))
                        .unwrap_or(raw);
                    let target = unwrapped.split_whitespace().next().unwrap_or("");
                    let is_external = target.is_empty()
                        || target.starts_with('#')
                        || target.contains("://")
                        || target.starts_with("mailto:")
                        || target.starts_with("data:");
                    if !is_external {
                        let path_part = target
                            .split('#')
                            .next()
                            .unwrap_or("")
                            .split('?')
                            .next()
                            .unwrap_or("");
                        if !path_part.is_empty() {
                            results.push((idx + 1, path_part.to_owned()));
                        }
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    results
}

fn find_broken_relative_links(root: &Path, relative_doc: &str, markdown: &str) -> Vec<String> {
    let doc_dir = root
        .join(relative_doc)
        .parent()
        .unwrap_or(root)
        .to_path_buf();
    extract_relative_markdown_links(markdown)
        .into_iter()
        .filter_map(|(line_no, target)| {
            let resolved = if let Some(repo_rel) = target.strip_prefix('/') {
                root.join(repo_rel)
            } else {
                doc_dir.join(&target)
            };
            (!resolved.exists()).then(|| format!("{relative_doc}:{line_no} -> {target}"))
        })
        .collect()
}

fn collect_tracked_markdown_files(root: &Path) -> Vec<String> {
    let output = std::process::Command::new("git")
        .args(["ls-files", "-z", "--", "*.md"])
        .current_dir(root)
        .output()
        .expect("git ls-files *.md");
    assert!(output.status.success(), "git ls-files *.md failed");
    output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect()
}

#[test]
fn retained_markdown_relative_links_resolve() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut violations = Vec::new();
    for relative_doc in collect_tracked_markdown_files(root) {
        let full_path = root.join(&relative_doc);
        if !full_path.exists() {
            continue;
        }
        let markdown = std::fs::read_to_string(&full_path).unwrap();
        violations.extend(find_broken_relative_links(root, &relative_doc, &markdown));
    }
    assert!(
        violations.is_empty(),
        "broken relative Markdown links in tracked docs:\n{}\n\n\
         Migrate still-normative content into a retained doc, or point historical \
         evidence to the pinned archive tag `archive/pre-pstack-cleanup-2026-12-11`.",
        violations.join("\n")
    );
}

#[test]
fn markdown_link_guard_detects_broken_and_accepts_valid_links() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let broken = find_broken_relative_links(
        root,
        "docs/architecture.md",
        "See [deleted](evidence/nonexistent-report.md) and ![shot](images/missing.png).\n\
         ```md\n[ignored](evidence/code-block.md)\n```\n\
         Inline `[ignored](issue-999/notes.md)` is skipped.",
    );
    assert_eq!(
        broken,
        vec![
            "docs/architecture.md:1 -> evidence/nonexistent-report.md",
            "docs/architecture.md:1 -> images/missing.png",
        ]
    );
    let valid = find_broken_relative_links(
        root,
        "docs/architecture.md",
        "See [cli](cli.md#usage), [agent](../web-console/AGENT-ARCHITECTURE.md), \
         [anchor](#top), and [archive](https://github.com/Caismis/rustX/blob/archive/pre-pstack-cleanup-2026-12-11/docs/evidence/issue-560-final-report.md).",
    );
    assert!(valid.is_empty(), "unexpected violations: {valid:?}");
}
