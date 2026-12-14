# Contributing

For product UI work, start with [the design contract and acceptance checklist](DESIGN.md).

rustX is currently pre-1.0 and architecture-first.

The normative repository rules are defined in [`docs/repository-policy.md`](docs/repository-policy.md). This document summarizes the contributor workflow.

## Language policy

All repository content must be written in English, including:

- source code
- comments
- documentation
- tests
- CLI output
- errors
- issue titles and bodies
- pull request titles and bodies
- review comments
- commit messages

## Compatibility policy

Do not add compatibility layers for legacy runtimes, old schemas, or previous abstractions unless compatibility becomes an explicit product requirement.

During pre-1.0 development, prefer a breaking change over preserving an abstraction that weakens correctness, separation of concerns, or long-term maintainability.

## Architecture policy

Dependencies must point inward toward runtime-owned abstractions.

Do not expose external SDK types through public runtime-core interfaces.

Do not make the agent kernel depend directly on:

- provider SDKs
- MCP SDKs
- databases
- HTTP frameworks
- process implementations
- control-plane schemas

## Issue workflow

Use the repository Issue Forms.

- Use **Bug report** for reproducible defects.
- Use **Feature request** for new capabilities with a clear problem and acceptance criteria.
- Use **Architecture proposal** for changes to runtime contracts, invariants, layer boundaries, or execution semantics.

Non-trivial implementation work should have a related issue before merge.

## Pull request requirements

Keep a pull request focused on one coherent architectural or functional change.

A merge-ready pull request should:

- link a related issue unless the change is trivial repository administration;
- explain architectural and runtime-semantic impact;
- identify intentional breaking changes;
- include deterministic tests for execution semantics when practical;
- update architecture or invariant documentation when required;
- pass formatting, Clippy, and test checks;
- avoid unrelated refactors;
- avoid compatibility shims unless explicitly approved.

Use the repository pull request template and complete its checklist before review.

## Change requirements

A change that modifies execution semantics should include deterministic tests whenever possible.

Changes to any runtime invariant must update `docs/invariants.md` and explain why the invariant changed.

Changes to architectural boundaries must update `docs/architecture.md`.

Persistence-facing type changes should include serialization or round-trip tests where applicable.

## Testing

The preferred test order is:

1. pure unit tests
2. deterministic mock-runtime tests
3. live integration tests

Core correctness must not depend only on live model behavior.

### Repository Rust toolchain

`rust-toolchain.toml` pins Rust 1.100.0, including Cargo, Clippy and rustfmt.
Every Cargo-bearing CI job explicitly installs that release before its Rust
cache step. Rust toolchain upgrades are intentional repository changes, not
automatic CI drift; an upgrade owns any resulting compiler/lint repairs.
The action release channel `dtolnay/rust-toolchain@stable` does not select the
compiler: its explicit `toolchain` input must match the repository file.

### Baseline Rust checks

Before merge, the baseline local Rust checks are:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked
python3 test-support/prepare_native_tests.py -- cargo test --all-targets --all-features --locked --no-run
cargo test --all-targets --all-features --locked
cargo test --doc --all-features --locked
```

### Full pre-PR and CI validation

The baseline commands are only the Rust starting point. The full CI workflow
also requires the lane coverage check, the provider emulator checks, and the
TUI, App Server protocol, development launcher and Web checks. Run the
following from the repository root with Python 3.12, `uv`, and the Node LTS
line available:

```bash
# Provider emulator, used by both Rust and TUI integration checks.
(cd test-support/fake-provider && uv sync --frozen)
(cd test-support/fake-provider && uv run --frozen pytest)

# Rust validation with uv-dependent tests required rather than skipped.
# Standalone pure unit tests need no native binary staging; boundary/supervisor/
# renderer tests require staging the current package binaries beside each
# emitted test harness executable first (`test-support/prepare_native_tests.py`).
python3 test-support/prepare_native_tests.py -- cargo test --all-targets --all-features --locked --no-run
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --all-targets --all-features --locked
cargo test --doc --all-features --locked

# The CI lanes' selectors against Cargo discovery on this platform.
cargo run --profile test --all-features --locked --example check_test_lanes

# TUI's locked pnpm workflow.
nvm install --lts
nvm use --lts
corepack enable
(cd tui && corepack install)
(cd tui && pnpm install --frozen-lockfile)
(cd tui && pnpm typecheck)
cargo build --workspace --bins --locked
(cd tui && RUSTX_REQUIRE_PROVIDER_EMULATOR=1 pnpm test)

# Generated App Server protocol, development launchers and Web.
(cd protocol/app-server && pnpm install --frozen-lockfile && pnpm check && pnpm typecheck)
(cd dev && pnpm install --frozen-lockfile && pnpm typecheck && pnpm test)
(cd web-console && pnpm install --frozen-lockfile && pnpm typecheck && pnpm test)
(cd web-console && pnpm check:i18n && pnpm check:provenance)
# One production build, then browser acceptance in the pinned container
# (Docker or Podman via CONTAINER_ENGINE); needs `cargo build --workspace --bins`.
(cd web-console && pnpm test:e2e)

git diff --check
```

The GitHub Actions workflow is authoritative if this list and CI ever differ.

You rarely need all of it locally. Pushes to a pull request run CI's FAST
profile: the always-on checks, the suites of the surfaces you touched, and a
browser subset (smoke tests plus any spec you changed). When the change is
high risk (anything outside the low-risk allowlist of documentation, Web
presentation, translations, stylesheets and added or edited leaf tests —
removing or renaming a test is high risk; see "Verification profiles" in
tests/README.md) and the candidate is final, add the
`full-verification` label: CI then runs FULL — every lane and the
complete browser suite — on that exact head, and on every
later push while the label stays. Remove the label to go back to FAST while
you keep developing. `Merge verification` is required on `main` by a
repository ruleset and stays red for a high-risk change until FULL passes on
the current head.

## Commit style

Use short imperative English commit messages, for example:

- `Define canonical message blocks`
- `Implement attempt state machine`
- `Add complete-message compaction fixture`

Keep commits focused on one coherent architectural or functional change.

## Merge style

Squash merge is preferred. The squash commit title should describe the resulting repository state in concise imperative English.
