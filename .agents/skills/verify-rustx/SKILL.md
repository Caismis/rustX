---
name: verify-rustx
description: "Launch, diagnose, drive, capture proof from, and clean up a real isolated rustX Web Console + App Server + Product Host + fake-provider stack using Playwright. Reach for this skill whenever verifying user-facing rustX Web Console behavior, regressions, or UI/runtime integration."
---

# Verify rustX

This skill drives the real `rustx` App Server binary, local Product Host, built `web-console` Vite preview server, and scripted `fake-provider` from an isolated temporary data directory. Every run uses its own ephemeral TCP ports and temporary runtime/workspace directories, so multiple runs can coexist without touching `~/rustx` or a developer's live session.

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

Start an isolated stack from an empty temporary data directory with an ephemeral Web port, ephemeral App Server WebSocket port, ephemeral fake-provider port, and fresh `Workspace A` / `Workspace B` roots:

```bash
node .agents/skills/verify-rustx/scripts/launch.ts \
  --scenario web_large_write \
  --run-id chat-proof \
  --state /tmp/verify-rustx-chat-proof.state.json
```

`launch.ts` reuses `web-console/scripts/dogfood.ts` (`startDogfood`) and `web-console/node_modules/.bin/vite preview` with `RUSTX_WORKSPACE_HOST_CONFIG` set to the fixture's generated Host config file. Launch succeeds only when:

1. `fake-provider` prints its ready port on stdout.
2. `target/debug/rustx app-server` finishes startup and prints its bound `ws://127.0.0.1:<port>` endpoint on stderr.
3. `vite preview` serves HTTP 200 with `<title>rustX</title>` AND `POST /product-host/list` matches the native endpoint and workspace ID/name pairs captured before the fixture Host stopped. The Vite child writes its own fresh authority ID to a private file. The Web catalog must match that ID too.

All instance metadata (PIDs, ports, `webUrl`, `endpoint`, `tokenFile`, `hostConfigFile`, `workspaceA`, `workspaceB`, `runtimeRoot`, `providerControl`, `gitHead`, `rustxBinaryMtime`) is written to the `--state` JSON file.

## Doctor

Run the read-only health check before driving any UI flow or whenever something looks off:

```bash
node .agents/skills/verify-rustx/scripts/doctor.ts \
  --state /tmp/verify-rustx-chat-proof.state.json
```

`doctor.ts` mutates nothing and checks all six conditions:

1. `dogfood-process`: recorded `dogfoodPid` is alive.
2. `web-process`: recorded `webPid` is alive on `webPort`.
3. `build-identity`: `git HEAD` and `target/debug/rustx` mtime match the launched instance.
4. `web-reachable`: `GET <webUrl>` returns HTTP 200 with `<title>rustX</title>`.
5. `workspaces-available`: `POST <webUrl>/product-host/list` matches the launch manifest’s `fixtureCatalog` by authority and workspace ID/name pairs.
6. `app-server-connected`: `AppServerHost.connectRemote` completes an authenticated WebSocket `initialize` and `session/list` handshake against `endpoint` using `tokenFile`.

Exit code `0` means the instance is healthy and ready to drive.

## Drive

Drive the real Web Console UI with Playwright using stable ARIA roles, accessible names, routes, and `data-*` semantic hooks. Do not inject synthetic client state or call internal setters to bypass user paths.

To execute Feature 1 (`chat-flow`) end to end:

```bash
node .agents/skills/verify-rustx/scripts/drive-chat.ts \
  --state /tmp/verify-rustx-chat-proof.state.json \
  --evidence-dir artifacts/verify-rustx/chat-proof
```

For full container-backed E2E specs in the repository, reuse the existing harness:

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

Cleanup rules:

- Never kill by process name (`pkill`, `killall`). `launch.ts` atomically reserves `/tmp/verify-rustx-<run-id>` (`mkdir` without recursive) and `<state.json>` (`O_CREAT|O_EXCL`, `status: "launching"` with `launcherProcess` identity) with an independent `instanceId` before opening logs or spawning servers, persists `pendingSpawn` before each spawn and `dogfoodProcess`/`webProcess` immediately afterward via atomic rename, and rejects duplicate `--run-id` or `--state` launches without touching a live run. `cleanup.ts` rejects releasing an active `launching` reservation while its launcher is alive, recovers and stops persisted children if the launcher died before `ready`, and preserves the reservation (exiting non-zero) if the launcher died mid-spawn before persisting a child PID. Both `cleanup.ts` and `launch.ts` share `scripts/teardown.ts`, which verifies recorded process identity (`pid` + OS start time + command hint), `.verify-rustx-owner.json` (`runId` + `instanceId`), and `state.json` ownership before signaling or deleting.
- Stop `web-preview` first, then send `SIGTERM` to `dogfood-server` so `dogfood.ts` runs `server.stop()`, verifies the provider script, drains `rustx app-server`, and deletes its temporary fixture directory.
- Remove only the owned scratch `runDir` (`/tmp/verify-rustx-<run-id>`) and invalidate/remove `--state` after successful teardown so repeated cleanup is idempotent.
- Never delete `artifacts/verify-rustx/`. After cleanup, verify proof files remain readable at `artifacts/verify-rustx/<run-id>/`.

## Helpers

All helper scripts live in `.agents/skills/verify-rustx/scripts/` and are directly executable with Node 24+:

- [`scripts/launch.ts`](./scripts/launch.ts): launches isolated `fake-provider` + `rustx app-server` + `web-console` preview + Product Host, records process identities, writes `<state.json>`, and uses `scripts/teardown.ts` on any failure (including post-readiness state-write errors).
- [`scripts/catalog.ts`](./scripts/catalog.ts) checks the Product Host authority and both named workspaces for launch and doctor.
- [`scripts/doctor.ts`](./scripts/doctor.ts): read-only six-point health diagnostic against `<state.json>`.
- [`scripts/drive-chat.ts`](./scripts/drive-chat.ts): Playwright end-to-end driver for Feature 1 (`chat-flow`), capturing screenshots, ARIA snapshot, trace, provider report, and disk/SQLite side effects.
- [`scripts/cleanup.ts`](./scripts/cleanup.ts): identity-verified teardown of launched servers, owned scratch directory, and state file while preserving `artifacts/verify-rustx/`.
- [`scripts/teardown.ts`](./scripts/teardown.ts) & [`scripts/teardown.test.ts`](./scripts/teardown.test.ts): shared ownership-checked teardown module and automated regression tests (`node --test .agents/skills/verify-rustx/scripts/teardown.test.ts`).

## Maintenance

Use `/maintain-verification-skill` when routes, ARIA labels, App Server connection steps, or feature flows change so the feature map and helper scripts stay aligned with the codebase.
