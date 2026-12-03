//! Command and multiword policy tables ported from ZCode.
//!
//! Upstream pin: zai-org/ZCode@b95ebaffeab641907b38652f45c1502bd762972d (Apache-2.0).

#![allow(dead_code)]

use super::flags::*;
use super::types::{BashReadonlyCommandPolicy, DangerCallbackId, SafeFlagValue};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

fn flags_arc(
    map: &LazyLock<HashMap<&'static str, SafeFlagValue>>,
) -> Arc<HashMap<&'static str, SafeFlagValue>> {
    Arc::new((**map).clone())
}

pub static READONLY_ALLOW_ANY_ARG_COMMANDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "basename", "cal", "cat", "cmp", "column", "comm", "cut", "df", "diff", "dirname", "du",
        "expand", "expr", "false", "fmt", "fold", "free", "groups", "head", "hexdump", "id",
        "locale", "nl", "nproc", "numfmt", "od", "paste", "pr", "readlink", "realpath", "rev",
        "seq", "sleep", "stat", "strings", "tac", "tail", "tr", "true", "tsort", "type", "uname",
        "unexpand", "uptime", "wc", "which",
    ]
    .into_iter()
    .collect()
});

pub static READONLY_COMMAND_POLICIES: LazyLock<HashMap<&'static str, BashReadonlyCommandPolicy>> =
    LazyLock::new(|| {
        let mut map = HashMap::new();
        for command in ["alias", "env", "false", "pwd", "true", "whoami"] {
            map.insert(
                command,
                BashReadonlyCommandPolicy {
                    command_only: true,
                    ..Default::default()
                },
            );
        }
        for command in [
            "cd", "cut", "diff", "dirname", "du", "echo", "find", "hexdump", "id", "ls", "nl",
            "printf", "readlink", "realpath", "rev", "stat", "strings", "tr", "uname", "which",
        ] {
            map.insert(
                command,
                BashReadonlyCommandPolicy {
                    allow_any_args: true,
                    ..Default::default()
                },
            );
        }
        map.insert(
            "base64",
            BashReadonlyCommandPolicy {
                respects_double_dash: false,
                safe_flags: Some(flags_arc(&BASE64_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "cat",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&CAT_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "date",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&DATE_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Date),
                ..Default::default()
            },
        );
        map.insert(
            "egrep",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&GREP_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "fd",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&FD_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "file",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&FILE_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "fgrep",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&GREP_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "fdfind",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&FD_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "grep",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&GREP_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "head",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&HEAD_TAIL_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "help",
            BashReadonlyCommandPolicy {
                safe_flags: Some(Arc::new(HashMap::from([
                    ("-d", SafeFlagValue::None),
                    ("-m", SafeFlagValue::None),
                    ("-s", SafeFlagValue::None),
                ]))),
                ..Default::default()
            },
        );
        map.insert(
            "hostname",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&HOSTNAME_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Hostname),
                ..Default::default()
            },
        );
        map.insert(
            "jq",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&JQ_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Jq),
                ..Default::default()
            },
        );
        map.insert(
            "lsof",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&LSOF_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Lsof),
                ..Default::default()
            },
        );
        map.insert(
            "man",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&MAN_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Man),
                ..Default::default()
            },
        );
        map.insert(
            "md5sum",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&SHA_SUM_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "netstat",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&NETSTAT_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "pgrep",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&PGREP_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "ps",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&PS_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Ps),
                ..Default::default()
            },
        );
        map.insert(
            "pyright",
            BashReadonlyCommandPolicy {
                respects_double_dash: false,
                safe_flags: Some(flags_arc(&PYRIGHT_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Pyright),
                ..Default::default()
            },
        );
        map.insert(
            "rg",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&RG_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "sed",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&SED_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Sed),
                ..Default::default()
            },
        );
        map.insert(
            "sha1sum",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&SHA_SUM_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "sha256sum",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&SHA_SUM_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "sort",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&SORT_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "ss",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&SS_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Ss),
                ..Default::default()
            },
        );
        map.insert(
            "tail",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&HEAD_TAIL_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "test",
            BashReadonlyCommandPolicy {
                respects_double_dash: false,
                safe_flags: Some(flags_arc(&TEST_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Test),
                ..Default::default()
            },
        );
        map.insert(
            "tput",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&TPUT_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Tput),
                ..Default::default()
            },
        );
        map.insert(
            "tree",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&TREE_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "uniq",
            BashReadonlyCommandPolicy {
                // `uniq INPUT OUTPUT` writes the second positional; prove
                // absence of an output operand before allowing the readonly
                // fast path.
                allow_any_args: true,
                danger_callback: Some(DangerCallbackId::Uniq),
                ..Default::default()
            },
        );
        map.insert(
            "wc",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&WC_SAFE_FLAGS)),
                ..Default::default()
            },
        );
        map.insert(
            "xargs",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&XARGS_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Xargs),
                ..Default::default()
            },
        );
        map.insert(
            "[",
            BashReadonlyCommandPolicy {
                respects_double_dash: false,
                safe_flags: Some(flags_arc(&TEST_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Test),
                ..Default::default()
            },
        );
        map
    });

pub static READONLY_MULTIWORD_COMMAND_POLICIES: LazyLock<
    Vec<(&'static str, BashReadonlyCommandPolicy)>,
> = LazyLock::new(|| {
    let mut entries = vec![
        (
            "docker inspect",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&DOCKER_INSPECT_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Docker),
                ..Default::default()
            },
        ),
        (
            "docker logs",
            BashReadonlyCommandPolicy {
                safe_flags: Some(flags_arc(&DOCKER_LOGS_SAFE_FLAGS)),
                danger_callback: Some(DangerCallbackId::Docker),
                ..Default::default()
            },
        ),
        (
            "gh auth status",
            BashReadonlyCommandPolicy {
                safe_flags: Some(Arc::new(HashMap::from([
                    ("-a", SafeFlagValue::None),
                    ("-h", SafeFlagValue::String),
                    ("--active", SafeFlagValue::None),
                    ("--hostname", SafeFlagValue::String),
                    ("--json", SafeFlagValue::String),
                ]))),
                danger_callback: Some(DangerCallbackId::Gh),
                ..Default::default()
            },
        ),
    ];
    entries.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.split_whitespace().count()));
    entries
});
