//! ZCode-derived Bash read-only analysis (Issue #544 P06).
//!
//! Upstream pin: `zai-org/ZCode@b95ebaffeab641907b38652f45c1502bd762972d`
//! (Apache-2.0). Parser: `brush-parser` 0.4.x (MIT), used instead of `ZCode`'s
//! TypeScript `unbash`.
//!
//! Parse failures, unsupported constructs, dynamic executable names, and
//! unresolved behavior never count as proven read-only. Unproven is distinct
//! from known-malicious: Plan elevates and Automatic reviews.

macro_rules! zcode_port_mod {
    ($($name:ident),+ $(,)?) => {
        $(
            #[allow(
                clippy::assigning_clones,
                clippy::collapsible_if,
                clippy::doc_markdown,
                clippy::manual_let_else,
                clippy::map_unwrap_or,
                clippy::redundant_closure_for_method_calls,
                clippy::similar_names,
                clippy::single_match_else,
                clippy::struct_excessive_bools,
                clippy::too_many_lines,
                clippy::wildcard_imports
            )]
            mod $name;
        )+
    };
}

zcode_port_mod!(
    callbacks, commands, direct, flags, flags_walk, io, parse, policy, types
);

mod routine;

use parse::analyze_bash_command;
use policy::{evaluate_bash_readonly_policy, has_known_bash_write_option};
use serde::{Deserialize, Serialize};

/// Structured classification of one Bash command for permission admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BashClass {
    /// Every analyzed member is proven read-only under the native checker.
    Readonly,
    Routine,
    /// The command needs review in Automatic.
    Unproven {
        /// Bounded deterministic explanation for audit/review.
        reason: String,
    },
}

/// Structured analysis facts retained for review and audit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BashAnalysis {
    /// Final classification.
    pub class: BashClass,
    /// Number of simple commands collected from the AST.
    pub command_count: usize,
    /// True when the AST walk observed redirects.
    pub has_redirects: bool,
    /// True when dynamic expansions were observed.
    pub has_dynamic_words: bool,
    /// Unsupported construct names when the walk fail-closed.
    pub unsupported_node_types: Vec<String>,
}

/// Classifies a complete command before applying the execution mode.
#[must_use]
pub fn analyze_bash(command: &str) -> BashAnalysis {
    let ast = analyze_bash_command(command);
    BashAnalysis {
        class: classify(&ast),
        command_count: ast.commands.len(),
        has_redirects: ast.has_redirects,
        has_dynamic_words: ast.has_dynamic_words,
        unsupported_node_types: ast.unsupported_node_types,
    }
}

fn classify(ast: &types::BashAstAnalysis) -> BashClass {
    let unproven = |reason: &str| BashClass::Unproven {
        reason: reason.to_owned(),
    };
    if ast.has_parse_errors {
        return unproven("Bash parse failed");
    }
    if !ast.is_permission_safe() {
        return unproven(if ast.has_dynamic_words {
            "dynamic shell expansions"
        } else {
            "unsupported shell constructs"
        });
    }
    if ast.commands.is_empty() {
        return unproven("no simple commands to classify");
    }
    let mut routine = false;
    let mut changes_directory = false;
    for part in &ast.commands {
        let argv = io::strip_safe_command_wrappers(&part.argv);
        changes_directory |= argv.first().is_some_and(|name| name == "cd");
        if has_known_bash_write_option(argv) {
            return unproven("known write or exec option");
        }
        if evaluate_bash_readonly_policy(part, argv) == Some(true) {
            continue;
        }
        if part.has_redirects || !part.env_assignments.is_empty() || !routine::routine(&part.argv) {
            return unproven("command or arguments outside the read-only and routine policies");
        }
        routine = true;
    }
    match (routine, changes_directory) {
        (false, _) => BashClass::Readonly,
        (true, false) => BashClass::Routine,
        (true, true) => unproven("working directory change before or after routine work"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_readonly(command: &str) {
        let analysis = analyze_bash(command);
        assert!(
            matches!(analysis.class, BashClass::Readonly),
            "{command} should be readonly, got {:?}",
            analysis.class
        );
    }

    fn assert_unproven(command: &str) {
        let analysis = analyze_bash(command);
        assert!(
            matches!(analysis.class, BashClass::Unproven { .. }),
            "{command} should be unproven, got {:?}",
            analysis.class
        );
    }

    #[test]
    fn allows_simple_readonly_commands() {
        for command in [
            "ls -la",
            "pwd",
            "cat README.md",
            "env",
            "date",
            "grep pattern",
            "hostname",
            "hostname -f",
            "hostname --fqdn",
            "rg -n foo src",
            "find . -name '*.rs'",
            "head -n 20 README.md",
            "wc -l README.md",
            "stat README.md",
            "file README.md",
            "echo hello",
            "printf '%s\\n' hello",
            "true",
            "false",
            "test -f package.json",
            "tree -a",
            "tree -L 2",
            "command grep -n foo src",
            "LC_ALL=C grep -n foo src",
            "cat < README.md",
            "grep -n foo src 2>/dev/null",
            "grep -n foo src 2>&1",
            "ls | cat",
            "pwd && whoami",
            "sed -n '1,20p' README.md",
            "sed 's/foo/bar/g'",
            "uniq",
            "uniq input.txt",
            "uniq -c input.txt",
            "uniq -f 1 -s 2 input.txt",
        ] {
            assert_readonly(command);
        }
    }

    #[test]
    fn rejects_writes_dynamics_and_unknowns() {
        for command in [
            "rm -rf /",
            "echo hi > file",
            "ls | rm",
            "curl http://x",
            "git commit -am x",
            "git diff -- --no-ext-diff --no-textconv",
            "env rm -rf /",
            "git branch feature",
            "git tag v1.0.0",
            "find . -delete",
            "find . -exec rm {} +",
            "find . '-delete'",
            "date -s 12:00:00",
            "date -s12:00:00",
            r#"date "-s" 12:00:00"#,
            "date 1234567890",
            "pwd\nrm -rf /",
            "pwd\r\nrm -rf /",
            "pwd & rm -rf /",
            "true && rm -rf /",
            "git diff --output=/tmp/written.patch",
            "git -calias.status=!touch /tmp/pwned status",
            "git -c alias.status=!touch /tmp/pwned status",
            "hostname new-host",
            "hostname -- evil",
            "hostname -",
            r#"hostname """#,
            "fd -x rm",
            "fd --exec rm {}",
            "fd --exec-batch rm",
            "fd -X rm",
            "rg --pre=sh needle",
            "rg --pre ./filter foo src",
            "jq -f filter.jq package.json",
            "jq 'env' package.json",
            "tree -o out.txt",
            "tree --bogus",
            "xargs rm -rf",
            "sed -i 's/a/b/' file",
            "sed -n -e 'e printf sed-probe' README.md",
            "uniq input.txt output.txt",
            "uniq -- input.txt output.txt",
            "cat README.md > out.txt",
            "ls $(touch out.txt)",
            "ls `touch out.txt`",
            "FOO=bar grep foo src",
            "cat /dev/tcp/127.0.0.1/80",
            "head /dev/udp/127.0.0.1/53",
            "cat < /dev/tcp/example.com/80",
            "ls file?",
            "cat *.txt",
            "/usr/bin/sed -n '1p' README.md",
            "{ ls; }",
            "(ls)",
            "[[ -f x ]]",
            "cd /tmp && git status",
            "touch approval-probe.flag",
        ] {
            assert_unproven(command);
        }
    }

    #[test]
    fn routine_commands_never_count_as_readonly() {
        for command in [
            "git status",
            "git status --porcelain",
            "git status .",
            "git status --short src/lib.rs",
            "git diff .",
            "git diff -- .",
            "git log .",
            "git log -- .",
            "git diff",
            "git diff --cached --no-ext-diff --no-textconv",
            "git diff -- src/lib.rs",
            "git show HEAD",
            "git show --no-ext-diff --no-textconv HEAD",
            "git log --no-ext-diff --no-textconv --oneline",
            "git log -p -1",
            "git log --no-ext-diff -p -1",
            "git show --no-textconv HEAD",
            "cargo build --locked",
            "cargo check --workspace --all-targets",
            "cargo test --all-features -p rustx --lib",
            "cargo test parser::tests",
            "cargo fmt --all -- --check",
            "cargo clippy -- -D warnings",
            "npm test",
            "pnpm test",
            "npm run build",
            "pnpm run build",
            "pnpm build",
            "pytest -q tests",
            "ruff check --fix src",
            "ruff format .",
            "tsc --noEmit",
            "eslint --fix src",
            "prettier --write src/index.ts",
            "vitest run test/one.ts",
            "mkdir -p reports/daily",
            "git status && cargo test | cat",
            "pwd; cargo build || cargo check",
        ] {
            assert_eq!(analyze_bash(command).class, BashClass::Routine, "{command}");
        }
    }

    #[test]
    fn command_arguments_and_the_complete_list_must_qualify() {
        for command in [
            "git log --format=pretty_alias",
            "git branch -a",
            "git tag --list",
            "git remote -v",
            "git grep needle",
            "git ls-files --cached",
            "git rev-parse --show-toplevel",
            "git --version",
            "command git status",
            "git push",
            "git diff --ext-diff",
            "git status -- ../outside",
            "cargo publish",
            "cargo build --config config.toml",
            "cargo test --manifest-path ../Cargo.toml",
            "cargo test -- --ignored",
            "cargo fmt -- --config-path /tmp/fmt",
            "cargo clippy --fix",
            "npm run deploy",
            "pnpm publish",
            "npm test -- --script-shell=other",
            "pytest -p plugin",
            "ruff check --config config.toml",
            "ruff format ../outside",
            "tsc --outDir /tmp",
            "eslint --config foo.js",
            "prettier --plugin extra",
            "vitest run --config x",
            "mkdir ../outside",
            "mkdir -p /tmp/a",
            "mkdir .git/hooks",
            "mkdir .agents",
            "mkdir -m 777 out",
            "cargo test && git push",
            "cargo check || rm -r out",
            "npm run build > out",
            "cargo test | sh",
            "cd .. && cargo test",
            "cargo test $args",
            "FOO=x cargo check",
            "cargo test &",
            "git status; ./script",
            "mkdir -p ~",
            "cargo build; (pwd)",
        ] {
            assert_unproven(command);
        }
    }

    #[test]
    fn preserves_redirect_and_dev_tcp_hardenings() {
        assert_unproven("echo hi > file");
        assert_unproven("cat < /dev/tcp/127.0.0.1/80");
        assert_unproven("cat /dev/tcp/127.0.0.1/80");
        assert_unproven("head /dev/udp/127.0.0.1/53");
        assert_readonly("cat < README.md");
    }

    #[test]
    fn preserves_glued_flag_hardenings() {
        assert_unproven("date -s12:00:00");
        assert_unproven("git -calias.status=!touch /tmp/pwned status");
        assert_unproven("fd -xrm");
        assert_unproven("fd -Xrm");
        assert_unproven("fd --execrm");
        assert_unproven("fd --exec-batch=rm");
    }

    #[test]
    fn extends_structured_facts() {
        let analysis = analyze_bash("ls | cat");
        assert!(matches!(analysis.class, BashClass::Readonly));
        assert_eq!(analysis.command_count, 2);
        assert!(!analysis.has_dynamic_words);
    }
}
