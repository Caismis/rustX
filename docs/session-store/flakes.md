# Flakes observed on pi-durable-store (to be fixed at the root, never retried past)

Collected from build/review reports during the branch. "x/y" = observed counts when known.

## Rust
- `rustx-execution-client` `skill_transfer::tests::eviction_waits_for_the_last_catalog_lease`
- `--test process` `app_server::server_sigkill_keeps_prior_client_binding_unavailable_after_restart` (waits for `Registered`)
- `driver_detach_retires_buffered_notifications_before_replay`
- App Server detach and host-replacement tests
- `a_model_update_after_admission_affects_only_future_attempts`
- `issue552_live_and_cold_workflow_run_snapshots_preserve_admitted_revisions_and_delete`
- `live_catalog_publication_never_parks_on_background_ownership` (timeout)
- `compaction_and_canonical_truth_survive_client_detach_and_reattach`
- compaction retirement `SendError` (10 s receive timeout, `src/runtime/auxiliary/executor.rs:904`)
- canonical-history ownership, Agent Status composition, subagent observation (seen once each)
- expired observation cut in scripted session-model suite
- near-limit HTTP MCP test: `ContentSourceUnavailable`
- MCP catalog liveness test; Bash background-policy test
- `warmed_busy_turn_and_queued_follow_up_commits_are_fixed`
- `--test` integration at default concurrency: file-watcher exhaustion, process timeouts (passes with RUST_TEST_THREADS=2)
- interrogation C1/C2 (`parallel_tools_keep_independent_identities::direct`): duplicate ToolExecutionStarted 6/80, checkpoint ContentSourceUnavailable 5/80 under load (being fixed in durable-build3)

## TUI
- `session/checkpoint` `content_source_unavailable`
- native child transcript websocket / stdio
- live profile selection across the gated App Server request
- stdio timeout (cleared by rebuilding companion binary)

## Web Console
- repeated product remount, Session navigation and reconnect release every presentation subscription
- disables a playground pressable whose event cannot be delivered
- confirms server directory changes and restores focus after removal (plugin directory dialog)
- workflow rebase; model-schema dialog; DOCX; plugin focus; Workflow icon-picker
- certifies a convex planar disk
- stale owner-lookup navigation A / B
- default-worker full run intermittent failures (passes with VITEST_MAX_WORKERS=4)
