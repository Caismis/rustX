# Public CLI contract

`rustx` exposes one public lexical grammar defined with `clap` in
`src/local_runtime/cli.rs`. Native owners resolve intent, validate domain
values, and perform filesystem or network effects. Run `rustx --help` or
`rustx <command> --help` for the generated grammar.

## Command matrix

All value flags are optional unless marked required.
`Selection` = `--model`, `--config`, `--workspace`;
`Process binding` = `--runtime-root`.

| Command | Legal inputs | Native behavior | Output / exit |
| --- | --- | --- | --- |
| bare `rustx` / `help [command]` | root or nested help | Generated grammar only; no host capture or composition | stderr; `0` (`1` on output failure) |
| `workflow check <id>` / `workflow explain <id>` | required `<id>`, `Selection`, `--json` | Offline workflow analysis | report stdout; `0` pass, `2` invalid, `3` unresolved |
| `config check` | `Selection`, `Process binding`, `--json` | Offline configuration analysis | report stdout; `0` pass, `2` invalid, `3` unresolved |
| `config show` | `Selection`, `Process binding`, `--json`, exactly one of `--sources` or `--agent <name>` | Prospective sources or agent inspection | report stdout; `0` pass, `2` invalid, `3` unresolved |
| `doctor` | `Selection`, `Process binding`, `--json`, required `--probe`, optional `--prepare` (requires `--probe`) | Prints native probe plan before effects; preparation only with `--prepare` | reports stdout; `0` pass, `1` probe failure, `2` invalid, `3` unresolved |
| `init` | required `--template`, `--provider`, `--endpoint`, `--credential-env`; optional `--protocol` (for `custom`), `--model-id`, `--context-window`, `--max-output`, `--compat`, `--model-document`, `--json` | Validates declarations and creates `~/rustx/rustx.toml` and `~/rustx/.agents` without overwriting existing files | report stdout; `0` pass, `2` invalid |
| `app-server` | required `--listen`; optional `--config`, `--runtime-root`, `--token-file` | Transport and binding validation, then App Server execution | protocol stdout, diagnostics stderr; `0` clean exit, `2` invalid, `3` forced drain |
| `--subagent-child` (private) | exact singleton token only | Inherited control-channel child runtime; excluded from public help | IPC stdout, diagnostics stderr |

## Lexical, stream, and path rules

- Production entry reads `std::env::args_os()` without pre-parse UTF-8
  coercion. `PathBuf` arguments retain exact OS-native bytes; text arguments
  require valid Unicode and fail with a stderr-only lexical error (`exit 2`).
- Both `--flag value` and `--flag=value` are supported. Dash-leading values
  require equals syntax (`--workspace=--json`).
- Empty text or path values are rejected except `--compat`, where an explicitly
  empty TOML override is meaningful. Opaque paths and `init`/`app-server`
  strings are never globally trimmed; launch text normalization applies only
  during conversion into `LaunchRequest`.
- Duplicate flags, unknown flags or commands, and extra positional arguments
  fail with `exit 2`. `--` terminates option parsing (used before a workflow ID
  positional).
- All help output and lexical failures write to `stderr` only, never `stdout`.
  `--json` takes effect only after parsing succeeds; malformed invocations
  containing `--json` remain stderr-only `exit 2`.
- Omitted bindings stay absent in the parsed command so native owners apply
  default `~/rustx/rustx.toml` and `~/rustx/runtime` policy.
- Static inspection (`workflow`, `config`, `help`) performs no runtime
  materialization or environment preparation.

## Native path identity and wire boundaries

- Configuration and source-application revisions hash exact native Unix path
  bytes and revisions with SHA-256 (`rustx-source-manifest-v1`, deterministic
  `BTreeMap` order, fixed-width framing), independent of JSON representability.
- CLI diagnostic JSON reports omit unrepresentable path projections with
  `projection_omitted` and a `projection_encoding` warning while preserving
  native classification, exit code, and causal diagnostic text.
- `app-server` requires lossless Unicode process bindings (`config`,
  `runtime-root`, home/resource roots) validated before readiness (`stderr`,
  `exit 2`); `--token-file` remains an OS-native file path.
