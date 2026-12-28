---
name: verify-rustx
description: "Launch, diagnose, drive, capture proof from, and clean up a real isolated rustX Web Console + App Server + Product Host + fake-provider stack using Playwright. Reach for this skill whenever verifying user-facing rustX Web Console behavior, regressions, or UI/runtime integration."
---

# Verify rustX

Read [`features/README.md`](./features/README.md) before driving a feature.

## Prerequisites

Build the native runtime binary, sync the provider emulator, and build the Web Console once per code revision:

```bash
cargo build --workspace --bins --locked
(cd test-support/fake-provider && uv sync --frozen)
pnpm --dir web-console build
```

Build the workspace together after protocol changes. A stale sibling such as `rustx-execution-client` can reject admission before the App Server announces readiness.

For pixel-exact screenshot comparisons against repository baselines, use the pinned Playwright Linux container via `web-console/scripts/browser-tests.sh`. For interactive functional verification and proof capture, `scripts/drive-chat.ts` uses `RUSTX_BROWSER_WS_ENDPOINT` when set, `/usr/bin/google-chrome` (or `RUSTX_CHROME_BIN`) when present, or Playwright's installed Chromium.

## Launch

Use Node 24+ and a unique run ID and state path for each isolated stack.

```bash
node .agents/skills/verify-rustx/scripts/launch.ts \
  --scenario web_large_write \
  --run-id chat-proof \
  --state /tmp/verify-rustx-chat-proof.state.json
```

The fixture Host stops before Vite starts. Expect a fresh Host authority from the Vite process and the same native endpoint and workspace ID/name pairs as the fixture. An HTTP 200 alone can come from the wrong stack.

## Doctor

Run the read-only health check before driving any UI flow or whenever something looks off:

```bash
node .agents/skills/verify-rustx/scripts/doctor.ts \
  --state /tmp/verify-rustx-chat-proof.state.json
```

Proceed only on exit zero. Relaunch after rebuilding the binary or changing HEAD. For a catalog mismatch, compare the [identity checks](scripts/catalog.ts) with the launch manifest. For connection failures, check the authenticated App Server handshake separately.

## Drive

Drive the real Web Console UI with Playwright using stable ARIA roles, accessible names, routes, and `data-*` semantic hooks. Do not inject synthetic client state or call internal setters to bypass user paths.

To execute Feature 1 (`chat-flow`) end to end:

```bash
node .agents/skills/verify-rustx/scripts/drive-chat.ts \
  --state /tmp/verify-rustx-chat-proof.state.json \
  --evidence-dir artifacts/verify-rustx/chat-proof
```

The driver opens the Workspace A draft, then creates and names a session through the App Server before sending through the UI. This reserves all three scripted responses for the conversation.

Run browser tests in the pinned container with the repository script.

```bash
bash web-console/scripts/browser-tests.sh test/e2e/console.spec.ts
```

For feature-specific recipes, exact ARIA handles, and traps, follow the feature files under [`features/`](./features/README.md).

## Evidence

Store all proof artifacts under `artifacts/verify-rustx/<run-id>/` (gitignored, separate from scratch `/tmp/verify-rustx-*` directories).

Proof standards:

- Exercise the real user entry point (including `Settings -> Advanced -> Connection -> Remote App Server -> Connect` and `Home -> New Conversation -> Choose Workspace`).
- Capture both the action and the resulting state, not only the final screen (`01-action-draft.png`, `02-final-chat-state.png`, `03-reloaded-history.png`).
- Record an ARIA snapshot (`02-final-chat.aria.txt`) and a Playwright trace (`trace.zip`).
- Record the provider request transcript (`provider-report.json`).
- Verify real side effects (`side-effects.json`): the exact native report including all 300 rows in order, durable session catalog and SQLite files under `runtimeRoot/sessions/`, and zero browser `console.error` / `pageerror` events.

## Cleanup

Always run cleanup after driving, even when a drive step fails:

```bash
node .agents/skills/verify-rustx/scripts/cleanup.ts \
  --state /tmp/verify-rustx-chat-proof.state.json
```

Never signal processes by name or delete another run’s reservation. If cleanup fails during launch, check the launcher and any pending child in the state file before retrying. Preserve the reservation whenever ownership is uncertain. Verify the evidence remains readable after teardown.

Run `node --test .agents/skills/verify-rustx/scripts/*.test.ts` after changing [ownership checks](scripts/teardown.ts) or launch readiness.

## Maintenance

Use `/maintain-verification-skill` when routes, ARIA labels, App Server connection steps, or feature flows change so the feature map and helper scripts stay aligned with the codebase.
