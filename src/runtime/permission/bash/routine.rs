use std::path::Path;

use super::super::classify::ordinary_path;

pub(super) fn routine(words: &[String]) -> bool {
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    match program.as_str() {
        "git" => git_query(args),
        "cargo" => cargo(args),
        "npm" | "pnpm" => match args {
            [task] => task == "test" || (program == "pnpm" && task == "build"),
            [run, task] => run == "run" && matches!(task.as_str(), "test" | "build"),
            _ => false,
        },
        "mkdir" => {
            let paths = match args {
                [flag, rest @ ..] if matches!(flag.as_str(), "-p" | "--parents") => rest,
                _ => args,
            };
            !paths.is_empty() && paths.iter().all(|arg| local(arg))
        }
        "pytest" => files(args, &["-q", "-v", "-vv", "-x", "--quiet", "--verbose"]),
        "ruff" => match args.split_first() {
            Some((task, rest)) if task == "check" => files(rest, &["--fix", "--quiet", "--diff"]),
            Some((task, rest)) if task == "format" => {
                files(rest, &["--check", "--diff", "--quiet"])
            }
            _ => false,
        },
        "tsc" => args
            .iter()
            .all(|a| matches!(a.as_str(), "--noEmit" | "--pretty" | "--strict")),
        "eslint" => files(args, &["--fix", "--quiet"]),
        "prettier" => files(args, &["--check", "--write", "--list-different"]),
        "vitest" => match args {
            [run, rest @ ..] if run == "run" => files(rest, &["--coverage"]),
            _ => args.is_empty() || args == ["--run"],
        },
        _ => false,
    }
}

fn local(arg: &str) -> bool {
    !arg.starts_with(['-', '~', '@'])
        && arg
            .chars()
            .all(|ch| ch.is_alphanumeric() || "/._-".contains(ch))
        && ordinary_path(Path::new(arg))
}

fn files(args: &[String], flags: &[&str]) -> bool {
    args.iter()
        .all(|arg| arg == "." || flags.contains(&arg.as_str()) || local(arg))
}

fn name(arg: &str) -> bool {
    !arg.is_empty()
        && !arg.starts_with('-')
        && arg
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn cargo(args: &[String]) -> bool {
    let Some((action, rest)) = args.split_first() else {
        return false;
    };
    if !matches!(
        action.as_str(),
        "build" | "check" | "test" | "fmt" | "clippy"
    ) {
        return false;
    }
    let mut words = rest.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "--workspace" | "--all" | "-q" | "--quiet" | "--verbose" | "-v" => {}
            "-p" | "--package" => {
                if !words.next().is_some_and(name) {
                    return false;
                }
            }
            "--check" if action == "fmt" => {}
            "--" => {
                return match action.as_str() {
                    "fmt" => words.eq(["--check"]),
                    "clippy" => words.eq(["-D", "warnings"]),
                    "test" => words.eq(["--nocapture"]),
                    _ => false,
                };
            }
            _ if action == "fmt" => return false,
            "--all-features"
            | "--no-default-features"
            | "--all-targets"
            | "--locked"
            | "--frozen"
            | "--offline"
            | "--release"
            | "--lib"
            | "--bins"
            | "--examples"
            | "--tests"
            | "--benches" => {}
            "--bin" | "--test" | "--example" | "--bench" => {
                if !words.next().is_some_and(name) {
                    return false;
                }
            }
            "--features" | "-F" => {
                if !words
                    .next()
                    .is_some_and(|features| features.split(',').all(name))
                {
                    return false;
                }
            }
            "--doc" | "--no-run" if action == "test" => {}
            filter if action == "test" && filter.split("::").all(name) => {}
            _ => return false,
        }
    }
    true
}

fn git_query(args: &[String]) -> bool {
    let Some((action, rest)) = args.split_first() else {
        return false;
    };
    let status = action == "status";
    if !status && !matches!(action.as_str(), "log" | "show" | "diff") {
        return false;
    }
    let mut words = rest.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "--" => return words.all(|path| path == "." || local(path)),
            "." => {}
            path if status && local(path) => {}
            "-s" | "-b" | "-sb" | "--short" | "--branch" | "--porcelain" | "--porcelain=v1"
            | "--porcelain=v2"
                if status => {}
            _ if status => return false,
            "--cached" | "--staged" | "--check" | "--quiet" if action == "diff" => {}
            "--no-ext-diff" | "--no-textconv" | "--name-only" | "--name-status" | "--stat"
            | "--numstat" | "--shortstat" | "--no-color" | "-p" | "--patch" => {}
            "--oneline" | "--no-patch" | "--decorate" | "--graph" | "--all" if action != "diff" => {
            }
            "-n" if action == "log" => {
                if words.next().is_none_or(|n| n.parse::<u32>().is_err()) {
                    return false;
                }
            }
            count
                if action == "log"
                    && count
                        .strip_prefix('-')
                        .is_some_and(|n| n.parse::<u32>().is_ok()) => {}
            reference
                if local(reference)
                    || reference
                        .strip_prefix("HEAD~")
                        .is_some_and(|n| n.parse::<u32>().is_ok()) => {}
            _ => return false,
        }
    }
    true
}
