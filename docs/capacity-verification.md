# Capacity contract verification record

## #666 verification

### V01 evidence by limit

The [register](capacity-baseline.tsv) traces all 203 original IDs. The [audit](capacity-audit.md) defines the evidence columns. The source locations below identify the original failures at `b0bb9d34d`. The integration base `d17db1336` also includes the Web integration in #664 and native Code Mode waits in #665. Consult the register for current locations.

| Finding | Original owner and consumer locations | Acceptance check |
|---|---|---|
| F01 | `src/runtime/auxiliary/summary.rs:260` → `crates/rustx-durable/src/sqlite/auxiliary/validation.rs:119` → `src/context/compaction.rs:839` → `crates/rustx-durable/src/sqlite/journal.rs:1301` | One fitting call for 40/100/1025 sources, journal commit, reopen and next primary request. |
| F02 | `crates/rustx-types/src/model/selected_input.rs:1708` → `crates/rustx-durable/src/model/snapshot.rs:144` → `crates/rustx-types/src/model/projected.rs:144` | Short text with over 8 MiB provenance through selection, persistence and replay. |
| F03 | `src/context/chunks.rs:256` → `src/context/chunks.rs:691` → `crates/rustx-durable/src/sqlite/compaction_resources.rs:138` | Render and slice over 1 MiB of text, omitted reasoning and legal structured summaries without losing coverage. |
| F04 | `src/model/media.rs:192` → `src/model/media.rs:203` → `src/context/compaction.rs:558` | Select many small attachments before decoding and restore only the selected media. |
| F05 | `crates/rustx-durable/src/sqlite/projection.rs:807` → `crates/rustx-durable/src/sqlite/lineage.rs:250` → `crates/rustx-durable/src/sqlite/forks.rs:235` | Exercise one checkpoint and cumulative ancestry over 16 MiB separately through cold fork. |
| F06 | `crates/rustx-durable/src/sqlite/projection/pages.rs:255` → `crates/rustx-durable/src/sqlite/projection.rs:543` → `src/context/compaction.rs:558` | Measure hot and cold peak temporary bytes with fixed pages and growing histories. |
| F07 | `src/context/assembly.rs:864` → `src/context/assembly.rs:939` | Exhaust assembly with required and optional contributions and publish each omission. |
| F08 | `src/app_server/protocol.rs:698` → `src/tools/host.rs:66` → `src/app_server/transport/mod.rs:775` | Register past count and frame limits and cold-read all declarations through App Server. |
| F09 | `src/local_runtime/session_inputs.rs:125` → `src/app_server/protocol.rs:1308` → `src/local_runtime/session_runtime_manager/session_inputs.rs:119` | Create and replace large SessionResources externally, reopen and reject stale publication. |
| F10 | `src/app_server/host_upload.rs:222` → `src/app_server/host_upload.rs:258` → `src/app_server/host_upload.rs:663` | Stream many empty descriptors through begin/chunk/end and verify abort cleanup. |
| F11 | `src/tools/mcp/tasks.rs:227` → `src/tools/mcp/tasks.rs:299` → `src/tools/mcp/task_driver.rs:102` → `src/tools/mcp/task_driver.rs:509` | Check 1024/1025 UTF-8 bytes on creation, Working and Completed without cancelling polling. |
| F12 | `crates/rustx-durable/src/workflow/scheduled.rs:80` → `src/runtime/workflow/scheduled.rs:178` → `src/runtime/workflow/scheduled.rs:413` → `crates/rustx-durable/src/sqlite/scheduled_workflow.rs:176` | Run a valid graph past descriptor capacity manually and on schedule after reopen. |
| F13 | `crates/rustx-durable/src/scheduler.rs:207` → `crates/rustx-durable/src/sqlite/schedule.rs:54` → `crates/rustx-durable/src/sqlite/schedule.rs:330` | Edit long scheduled text, reopen and execute the exact frozen revision. |
| F14 | `src/tools/mcp/runtime/tool_catalog.rs:33` → `src/tools/mcp/catalog_store/pages.rs:57` → `src/plugins/refresh.rs:89` → `src/local_runtime/resource_directory.rs:36` → `crates/rustx-types/src/skills/discovery.rs:21` | Hold the window fixed while measuring discovery, refresh history and local traversal. |
| F15 | `src/local_runtime/skill_management/operations.rs:33` → `src/local_runtime/skill_management/operations.rs:168` → `src/local_runtime/skill_management/operations.rs:607` → `src/local_runtime/skill_management/operations.rs:833` | Manage 4097 entries, deep paths and large files through Skill UI/RPC with partial failure reporting. |
| F16 | `src/tools/native/write/input.rs:10` → `src/tools/native/support.rs:146` → `crates/execution-client/src/mutation.rs:962` | Write referenced content via native and shared calls with bounded staging and atomic publication. |
| F17 | `src/runtime/subagent/input.rs:26` → `src/runtime/subagent/input.rs:35` → `src/runtime/subagent/input.rs:106` → `src/runtime/subagent/registry/preparation.rs:305` | Delegate large references and verify child reads and cancellation cleanup. |
| F18 | `src/local_runtime/session/artifacts.rs:112` → `src/local_runtime/session/lineage.rs:181` → `src/local_runtime/session/creation.rs:531` → `crates/rustx-durable/src/subagent_facts.rs:133` → `src/tools/capture.rs:139` | Fork long child reports and Bash captures, remove parent access and verify exact bytes. |
| F19 | `src/runtime/subagent/registry/ownership_commit.rs:282` → `src/runtime/subagent/registry/settlement.rs:808` → `src/runtime/subagent/registry/drain.rs:27` | Hold settlement after terminal publication at max_active=1 and retry only after physical release. |
| F20 | `crates/execution-client/src/browse.rs:88` → `web-console/src/workspaces/WorkspaceFolderDialog.tsx:68` → `web-console/src/workspaces/WorkspaceFolderDialog.tsx:193` | Select a matching directory beyond 1000 in Add Workspace. |
| F21 | `web-console/src/client/preview-content.ts:27` → `web-console/src/client/preview-content.ts:274` | Navigate forward and back beyond the prefix, evict pages and invalidate on version change. |
| F22 | `crates/rustx-durable/src/sqlite/content.rs:328` → `crates/rustx-durable/src/sqlite/content.rs:430` → `web-console/src/client/trace-content.ts:11` → `web-console/src/client/content-text.ts:4` → `web-console/src/client/transcript.ts:174` | Measure bytes read and retained for small ranges of growing artifacts through Trace and transcript. |
| F23 | `src/runtime_client/host/read.rs:642` → `src/runtime_client/projection/checkpoint_seed.rs:892` → `web-console/src/app/agent/AgentTranscript.tsx:369` | Reach live block and foreground call 33 before commit and after reconnect. |
| F24 | `src/runtime_client/projection/fold.rs:698` → `web-console/src/app/agent/Subagents.tsx:147` → `web-console/src/app/agent/SubagentCatalog.tsx:85` | Select Agent 33 in mixed live and terminal navigation and survive page changes. |
| F25 | `web-console/src/app/workflows/ui/editor/Canvas.tsx:364` → `web-console/src/app/workflows/ui/editor/Canvas.tsx:451` | Reach match 65 with keyboard navigation and verify total and selection. |
| F26 | `tui/src/ui/components/questionnaire.ts:721` → `tui/test/questionnaire.test.ts:354` | Paste 4097 Unicode scalars, preserve the draft, reject submission and allow correction. |

#### Candidate checks

The root test run at `d30291d75` used `CARGO_PROFILE_TEST_DEBUG=0`, six test threads and `RUSTX_REQUIRE_PROVIDER_EMULATOR=1`. After `python3 test-support/prepare_native_tests.py -- cargo test --all-targets --all-features --locked --no-run`, `cargo test --all-targets --all-features --locked --no-fail-fast -- --test-threads=6` passed 6,378 tests and ignored 96. The next commit `5b199c92d` changed Web history navigation, measurements and browser tests. No Rust files changed. The history regression checks every contiguous range through 1,120 transcript rows with at most 512 rows resident. The file preview regression reads the last of 12,000 lines, goes back, moves forward and reopens the tab. The pinned browser run passed both regressions. The [audit](capacity-audit.md) identifies the other suite results. Each ID below uses the exact ordered test list in the [register](capacity-baseline.tsv).

| Family | Verified by the listed checks |
|---|---|
| S | `S01`, `S02`, `S03`, `S04`, `S05`, `S06`, `S07`, `S08`, `S09`, `S10`, `S11`, `S12`, `S13`, `S14`, `S15`, `S16`, `S17`, `S18`, `S19`, `S20`, `S21`, `S22`, `S23`, `S24`, `S25`, `S26`, `S27`, `S28`, `S29`, `S30`, `S31`, `S32`, `S33`, `S34`, `S35` |
| K | `K01`, `K02`, `K03`, `K04`, `K05`, `K06`, `K07`, `K08`, `K09`, `K10`, `K11`, `K12`, `K13`, `K14`, `K15`, `K16`, `K17`, `K18`, `K19`, `K20`, `K21`, `K22`, `K23`, `K24`, `K25`, `K26`, `K27`, `K28`, `K29`, `K30`, `K31`, `K32`, `K33`, `K34`, `K35`, `K36`, `K37`, `K38`, `K39`, `K40`, `K41`, `K42`, `K43`, `K44`, `K45`, `K46`, `K47`, `K48` |
| U | `U01`, `U02`, `U03`, `U04`, `U05`, `U06`, `U07`, `U08`, `U09`, `U10`, `U14`, `U15`, `U16`, `U17`, `U18`, `U19`, `U20`, `U21`, `U22`, `U23`, `U24`, `U25`, `U26`, `U27`, `U28`, `U29`, `U30`, `U31`, `U32`, `U33`, `U34`, `U35`, `U36`, `U37`, `U38` |
| CL | `CL01`, `CL02`, `CL03`, `CL04`, `CL05`, `CL06`, `CL07`, `CL08`, `CL09`, `CL10`, `CL11`, `CL12`, `CL13`, `CL14`, `CL15`, `CL16`, `CL18`, `CL19`, `CL20`, `CL21`, `CL22`, `CL23`, `CL24`, `CL25`, `CL26`, `CL27`, `CL28`, `CL29`, `CL30` |
| T | `T01`, `T02`, `T03`, `T04`, `T05`, `T06`, `T07`, `T08`, `T09`, `T10`, `T11`, `T12`, `T13`, `T14`, `T15`, `T16`, `T17`, `T18`, `T19`, `T20`, `T21`, `T22` |
| W | `W01`, `W02`, `W03`, `W04`, `W05`, `W06`, `W07`, `W08`, `W09`, `W10`, `W11`, `W12`, `W13`, `W14`, `W15` |
| SCH | `SCH01`, `SCH02`, `SCH03`, `SCH04`, `SCH05`, `SCH06` |
| D | `D01`, `D02`, `D03`, `D04`, `D05` |
| R | `R1`, `R2`, `R3`, `R4` |

### V02 compaction conformance

`one_http_call_preserves_order_and_replays_after_reopen` starts the HTTP fake provider for each of 40, 100 and 1025 retired user messages. The retained tail meets the recent-history target. Each run records one Summary and one primary request, checks every retired message in wire order, and compares the reconstructed primary with its cold SQLite replay. Each checkpoint keeps the ordered source identities. CallStart and the single accepted fragment share the manifest. `native_summary_manifest_rollback` exercises failed publication. The multi-source test passed at `bae52a482`.

Run from the repository root after staging native binaries with `test-support/prepare_native_tests.py`.

```sh
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --all-features --locked --test conformance -- --nocapture multi_source_summary repeated_compaction_invokes chunked_compaction_falls_back
cargo test --all-features --locked --lib -- native_summary_manifest oversized_source_round_trips upload_history_compacts timeline_and_lineage
cargo test --all-features --locked -p rustx-types --lib -- context::checkpoint response_budget
```

At `bae52a482` the library run passed all 5,563 active tests, including oversized SQLite compaction, media selection after reopen and timeline and lineage growth. It ignored 47 fixtures or optional tests. The conformance run failed two assertions. The repeated-compaction assertion expected timeline headers to contain both bodies. The benchmark expected Write to accept only strings. The updated tests look up each checkpoint by its activation, verify its fingerprint and check the independently specified Write input schema.

### V03 response and installation costs

`auxiliary_limit` in `crates/rustx-types/src/model/adapter/response_budget.rs` reserves six bytes per generated byte for escaping and 256 bytes per output token for framing, clamped to 2–64 MiB per response. `bounded` enforces the budget before parsing. The four response-budget tests cover expansion, an unterminated frame, cumulative overflow and a transport error with identical text. `generation_byte_limit_is_enforced_before_accepting_large_output` and `discarded_reasoning_and_refusal_still_charge_cumulative_utf8_budgets` passed in the runtime library run. The fake provider exercises native preprocessing and deterministic repeated shortening. It cannot measure how reliably a live model preserves details over successive generations. The historical Pi samples below omit installation and the final native request.

### Native component estimates and checkpoint storage

The `multi_source_summary` run for `ddb0d3c5d` passed once with three cases. `report_capacity` uses `bytes_to_tokens` on the serialized system and user messages taken from the actual Summary HTTP body. These two estimates include the message wrappers and exclude top-level request options. The primary columns use the frozen model-visible messages, tools and system prompt. `DefaultTokenEstimator` rounds the combined byte count once. These are local estimates, independent of provider billing. Checkpoint bytes and page counts come from the installed activation. They exclude SQLite index space, journal traffic and elapsed time.

| Retired messages | Summary system | Summary user | Primary system | Primary tools | Primary history | Primary total | Checkpoint bytes | Pages |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 40 | 608 | 485 | 681 | 2368 | 22741 | 25790 | 9936 | 1 |
| 100 | 608 | 830 | 681 | 2368 | 22741 | 25790 | 22184 | 1 |
| 1025 | 608 | 6148 | 681 | 2368 | 22741 | 25790 | 210892 | 5 |

The fixture fixes the returned summary and retained tail. The extra sources therefore increase the Summary input and checkpoint size while leaving the next primary input unchanged. The six focused HTTP tests passed, including both repeated-compaction policies, cross-provider selection, retry and chunked fallback. The benchmark replay passed separately. Live quality under repeated shortening remains unmeasured.

### V04 physical costs and evidence

**Partial.** Each key below applies only to the named behavior in the register. The register names the runnable tests and results. Each test covers only its own boundary.

| Evidence record | Cost and owner | Evidence and outstanding checks |
|---|---|---|
| contract | The owner and consumer in each register row define the unit and scope. | The ordered `Test anchors` and `Observed` fields identify deterministic evidence. No separate physical cost measurement is implied. |
| process | Live children, pipes and capture files occupy slots until release. | `crates/execution-client/src/process.rs` covers `four_concurrent_slots_refuse_a_fifth_until_released` and `sequential_released_operations_do_not_exhaust_capacity`. Verify Save and capture retention separately. |
| lease | Active package versions pin disk and execution authority. | `crates/execution-client/src/skill_transfer.rs` covers `plugin_scale_257th_authority_waits_for_the_final_process_lease` and `eviction_waits_for_the_last_catalog_lease`. `crates/execution-protocol/src/skills.rs` passed `bounded_entry_batch_fits_one_frame_at_all_aggregate_limits` and `entry_batch_preflight_rejects_count_path_and_encoded_overflow`. The native Skill transfer below exercises both entry batching and streamed file contents. |
| tree | Streaming limits temporary copy buffers. Destination disk grows with the copy. | Ran `copy_300_mib_streams_past_individual_and_cumulative_limits` with `--ignored` in `crates/execution-client/src/tree/capacity_tests.rs` (1 passed). A sparse source plus a second file staged 314572803 bytes. Both lengths and three-byte tails matched. Peak RSS and whole-file hashes were outside this probe. `skill_management_round_trips_large_packages` passed separately through the native App Server. |
| python | Captures hold source bytes. Stage ownership prevents competing builds. Idle environments can be evicted. | All three `managed_python::catalog::tests` in `crates/execution-client/src/managed_python/catalog.rs` passed, including changed-generation rejection and terminal release. `same_store_joins_one_owner_and_waiter_drop_cannot_release_its_stage` passed in `crates/execution-client/src/managed_python/store_tests.rs`. `snapshot_byte_refusal_releases_only_the_dropped_source` passed. It fills two 512 MiB source reservations in the 1 GiB binding, refuses the next byte and admits a new capture after release. It exercises quota accounting without allocating the payload. |
| sources | Source preparation occupies workers and queued time. The process shares 32 ordinary POST, 128 SSE POST and 32 SSE GET body slots. Handoff releases decoder memory while streams remain active. | Passed `submission_deadline_bounds_eight_sources_including_unstarted_queue` in `src/capabilities/coordinator/startup/http_tests.rs` and `independent_http_clients_share_decode_slots_and_release_on_sse_handoff` in `src/tools/mcp/streamable_http.rs`. `cancellation_after_release_creates_no_record_and_leaks_nothing` also passed. |
| catalog | `src/tools/mcp/catalog_store.rs:22–26` limits the cache to 32 entries, 16 MiB and 30 minutes. Active page readers may outlive eviction. | Passed `byte_budget_replaces_and_evicts_without_flushing_on_an_oversized_snapshot` and `oversized_management_snapshot_keeps_the_same_pages_until_revocation` in `src/tools/mcp/catalog_store.rs`. `full_catalog_spill_keeps_every_name_searchable_and_stops_on_cancellation` and `sorted_declarations_outgrow_the_fixed_page_cache` passed independently of management paging. |
| object | `crates/execution-protocol/src/lib.rs` separates the 32 MiB document source from the 64 MiB logical content budget. Archive entries consume additional memory. | `bounded_reader_accepts_exactly_the_limit` and `bounded_reader_rejects_one_byte_over_the_limit` in `crates/document-reader/src/lib.rs` cover input only. `bounded_reader_rejects_past_the_document_bound` and `decode_rejects_an_oversized_source_before_parsing` also passed. `archive_member_accounting_rejects_packages_over_the_decoder_bound` rejected a 10,001-member DOCX and returned the original successful text on the next valid read. The parser boundary test passed separately. |
| frame | Reject declared lengths before allocating a receive buffer. Execution frames allow 1 MiB, raw chunks 64 KiB and directory pages 128 entries. | `oversize_prefix_rejects_before_allocating_or_reading` in `crates/execution-protocol/src/transport.rs` covers the prefix. `writer_never_allocates_past_the_bound` also passed. `filtered_browse_resumes_after_reconnect_and_rejects_stale_pages` passed in the Execution Client bootstrap suite. |
| deadline | An abandoned Save pins staging storage until cleanup. | `expired_chunk_seal_and_publish_are_deadline_gated_before_any_state_change` in `crates/execution-protocol/src/save.rs` covers expiry. `abort_reports_the_storage_cleanup_outcome_and_is_terminal` passed separately. `expired_save_cleanup_retries_unlink_and_preserves_published_output` passed in the Execution Client binary. |
| upload | Per-host and global slots limit simultaneous scratch files and outstanding callbacks. | `src/app_server/callbacks/upload.rs` handles `begin_upload` and `expire`. `saturated_host_can_abort_one_candidate_and_another_host_can_still_claim`, `detach_revokes_only_the_departing_subscriber_without_leaking_capacity` and `duplicate_chunks_do_not_refresh_idle_and_fresh_chunks_do_not_extend_total` passed. The callback suite also exercised 40,000 descriptors with empty and split UTF-8 inputs. |
| image | `crates/rustx-types/src/model/images/source.rs` limits source bytes, decoded pixels and request PNG separately. | See the isolated measurement below. Browser residency, model readability and concurrent release remain open. |

### Working sets during replay and refresh

`ordered_provenance_uses_the_same_window_on_capture_and_decode` submits each identity twice, first in reverse order and then in order. With 1,025 and 8,192 distinct sources, the peak serialized reference bytes retained inline stayed equal on capture and cold decode and did not exceed 64 KiB. The test checks every recovered reference. The separate `checkpoint_suffix_is_streamed_through_reopen_and_atomic_remapping` test keeps the first eight occurrences resident for 40, 1,025 and 8,194 items. A failure on the last remap leaves the original encoding unchanged. Both tests passed. These counters exclude SQLite and the size of the current message body. Temporary disk use grows with the evidence.

`plugin_scale_refresh_history_spills_and_reopens_at_a_fixed_window` checked all 4,096 and 16,384 release keys after reopening. The configured SQLite cache remained 256 KiB. The temporary index exceeded the cache and stayed below 512 bytes per release. The test passed in the root library. This measures the index and its configured cache, not process RSS.

### Focused checks at the base

Local Linux test profile with `CARGO_PROFILE_TEST_DEBUG=0`. The `rustx-document-reader` and `rustx-execution-protocol` library harnesses passed all 9 and 61 tests respectively. The `rustx-execution-client` binary harness passed five ordinary `tree::capacity_tests` and the separately selected large copy above. These checks cover the lower-level copy owner. The native Skill transfer has a separate App Server test.

Four `skill_transfer::tests` passed for recovery across batches, lane loss, cleanup failure and revoked eviction. Use the filters `a_new_batch_keeps_previous_skill_leases_and_starts_with_fresh_bytes`, `lane_loss_discards_only_the_stage_and_keeps_published_leases`, `ending_sync_releases_the_lock_when_stage_cleanup_fails` and `revoked_after_eviction_planning_preserves_published_version`. `plug641_mcp_launch_checks_leases_while_transfer_is_locked` in `crates/execution-client/src/skills.rs` also passed.

### Real photographs through `prepare_image`

The native converter rejected the original progressive JPEGs for Confetti and Blue. At six bytes per pixel after rounding both sides up to multiples of 32, their coefficient estimates were 74649600 and 61968384 bytes. Both exceed the 32 MiB decoder budget in `crates/rustx-types/src/model/images/source.rs:134–141`. These are real admission failures below the 16 MiB source limit. Keep them separate from the successful baseline JPEG measurements.

The inputs came from `/usr/share/backgrounds/linuxmint-wallpapers/`. Mountains used the original JPEG. For Confetti and Blue, Pillow 10.2.0 saved a second JPEG at the original dimensions with `quality=95, subsampling=0, progressive=False`. The two converted inputs were 2949627 and 1831606 bytes respectively.

| File and photographer | Input pixels | Request PNG pixels and bytes | RGB PSNR | Peak RSS in KiB, median (range) |
|---|---|---|---|---|
| `jleung_confetti.jpg`, Jason Leung | 4290×2860 | 508×339, 206343 | 26.11 dB | 25092 (24880–25972) |
| `theftiba_blue.jpg`, Toa Heftiba | 3936×2624 | 465×310, 157277 | 39.67 dB | 21176 (21004–32332) |
| `sayantan_mountains.jpg`, Sayantan Chaudhuri | 2560×1600 | 455×284, 150882 | 33.47 dB | 52320 (51672–52528) |

Built with `CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -p rustx-types`. Each fresh Linux process read one JPEG, called `rustx_types::model::images::prepare_image(bytes, Some("jpg".as_ref()))`, checked `original` against a second read and wrote `image.as_bytes()`. All 15 conversions succeeded. SHA-256 of the PNG was stable across five runs per input. GNU time `%M` includes the entire process, including the second read. Confetti and Blue alternated. Mountains ran separately. Concurrent compilation makes timing comparisons unreliable.

For quality, decode the admitted JPEG as RGB in Pillow, resize it with Lanczos to the output dimensions and compute `10 log10(255² / mean squared channel error)` against the decoded PNG. This measures agreement at the smaller size. It cannot establish preservation of fine detail lost during reduction, provider readability, complete native request residency or parallel peak memory. The decoded raster alone does not bound process RSS.

### V05 residual contracts

**selection (CL17).** Retain a bounded direct-ID audit field for historical lookups. `src/runtime/auxiliary/external.rs:623–668` passes no IDs for BTW and one for classification. `src/runtime/auxiliary/summary.rs:301` passes none. `AUXILIARY_INPUT_MESSAGE_REF_LIMIT_MAX` in `crates/rustx-types/src/model/auxiliary.rs` sets the count. `validate_call_start_input` in `crates/rustx-durable/src/sqlite/auxiliary/validation.rs:70–121` bounds unique direct references at 32 per call, separately from the encoded header. A 33rd reference exceeds the resource bound. Duplicates violate identity. Compaction needs independent occurrence coverage under F01. No native 33-ID caller was established. `historical_direct_ids_accept_32_and_reject_33_before_publication` in `crates/rustx-durable/src/sqlite/auxiliary/tests/ownership.rs` uses historical input so that the count alone decides admission. The 33-ID attempt leaves the audit cut unchanged. Retrying with 32 advances it. Run `cargo test --locked -p rustx-durable historical_direct_ids` (one passed).

**policy (K43 and Workflow rows).** Trusted embedding owns customization through `WorkflowProgram::compile_with_policy` and `compile_document_with_policy` in `src/runtime/workflow/compiler.rs`. Native `load_sources` in `src/local_runtime/workflow_resources.rs:21–36` selects `WorkflowPolicy::default()`. Session overlays inherit the catalog policy at line 163. This contract offers no running Server override. `crates/rustx-types/src/runtime/workflow.rs:221–290` separates defaults for compilation (256 nodes, depth 8, 65536 activation proof nodes) from one run (4096 steps, 256 Agent runs, 256 Model calls, 1 MiB rendered prompt budget and shared parallelism 10). Ordinary values allow 1 MiB each at depth 32 with 4 MiB live locals.

`compiler_capacity_and_run_policy_follow_discovery_and_session_overlays` in that file and `owner_can_raise_graph_capacity_without_raising_run_costs` in `src/runtime/workflow/tests/graph.rs` both passed at `bae52a482`. They distinguish compiler capacity from execution cost. F12 covers scheduled dependency transport separately.

### CAD01 assembly (U11–U13) — deferred

Keep the 200 MiB source policy and leave the 512 MiB candidate disabled. No representative large STEP assembly with known geometry and cost evidence was available. The historical 9206-byte fixture cannot establish readiness near 300 MB.

- U11 needs a paged assembly manifest with totals and unloaded markers, on-demand visibility and isolation, instance accounting and release of off-screen scene resources.
- U12 needs explicit degraded LOD and preview states, preserved full geometry, texture accounting, cancellation, worker and GPU release and matching WASM limits.
- U13 needs automatic native routing for eligible STEP files, source identity checks through conversion and cleanup on timeout. Measure source hash, stage times, first frame, peak RSS, JS and GPU memory on real assemblies and at both policy boundaries before reconsidering admission.

## Historical results before #666

The remaining sections describe earlier runs. Their candidate labels and pass counts apply only to those runs.

## Summary quality samples

Using the same GPT-6.3 Astra route, Pi ran with tools and sessions disabled and loaded the summary prompt, field descriptions, and shortening instructions separately from `b0ede1f45` and the candidate branch. Each version used four independent calls per sample. After each of the first three rounds, the accepted structured result was rendered as Markdown and passed to the next round. The fourth round only shortened the summary. Each call validated the sets of top-level JSON fields and `progress` fields. Input token counts include Pi's invocation wrapper. Elapsed time is the sum of wall-clock times for all four calls. There were no retries or format fallbacks. Pi reported zero reasoning tokens, which tells us nothing about the model's internal cost.

| Sample | Strategy | Input tokens | Output tokens | JSON bytes by round | Total call time (s) |
|---|---|---:|---:|---|---:|
| Post-fix handoff | Baseline | 32114 | 1571 | 1359, 2458, 2719, 1529 | 75.79 |
| Post-fix handoff | Initial head and tail preview | 31418 | 1021 | 1016, 1057, 1414, 1143 | 65.07 |
| Multi-tool handoff | Baseline | 33874 | 2210 | 1906, 3046, 4625, 1685 | 94.51 |
| Multi-tool handoff | Revised head and tail preview | 33158 | 1578 | 1507, 1954, 2288, 1463 | 77.22 |

The first sample placed 400 repetitions of `test pending; ` before `ZETA-79`. The baseline lost the error in the first round. The initial head and tail preview also lost it after approval in the third round. The candidate prompt was then revised to require retention of diagnostic IDs and test names needed for handoff, along with their resolution status.

In the second sample, each tool report began with 300 repetitions of `pending report item; `. Round one reported compilation error `ZETA-79`. Round two reported that compilation was fixed, the `parser::escaped_pipe` test failed, and web audit finding `LIME-35` depended on the old delimiter. Round three corrected the recipient from Mei to Li, added MCP recommendation `R-382` to keep the old parser switch, and reported 37 passing tests with handoff still pending. In round four, the candidate retained all four pieces of evidence from the ends of the reports, distinguished recommendations from actual changes, and preserved the deployment prohibition and incomplete handoff status. The baseline retained the recipient correction and deployment prohibition but missed the four pieces of evidence. The two samples had different task requirements, so the results cannot be attributed solely to changes in the prompt text.

A separate run repeated the multi-tool fixture with three successive shortening calls after round three. With no new reports, JSON sizes fell from 2,550 to 1,683, 1,501 and 1,457 bytes. The final handoff still identified `ZETA-79`, `QX-42` and `parser::escaped_pipe` as resolved, preserved `LIME-35` and `R-382`, and distinguished the 37 passing tests from the unsent handoff to Li. It retained the deployment prohibition.

This sampling covered only the model and preview strategy. It did not measure preprocessing in the full rustX execution path, token counts by component of the actual request, the final primary request token count, or installation latency. A single sample cannot establish consistent gains in speed or quality.

## Durable fragment progress

`client_replays_257_durable_fragments_and_continues_to_complete_coverage` splits 260 ASCII payload bytes and the eight-byte `[User]: ` prefix into 268 one-byte fragments. Each fragment has a settled fixture Summary call. SQLite rejects a repeated 256 and a skipped 258 before accepting 257. After fragments 257 and 268, the test reopens the database and reads 64 events per page. It checks every projected ordinal and rebuilds a fresh cursor against the frozen input. The final checkpoint commits with complete coverage and restart evidence reports 268 accepted fragments. The test reconstructs the cursor in the fixture. Production restart reconciles interrupted work and does not automatically resume model calls.

## Recovery budget for exceptional conditions

Each compaction operation shares a budget of 7 recovery attempts, of which at most 2 may shrink the input. Normal chunking advances as coverage increases. On input overflow, the next budget uses the smaller of the rejected estimate and half the remaining input. Two halvings leave at most a quarter of the original input, subject to the minimum usable input size. When output is exhausted, a retry is allowed only if the output reservation can still grow. If progress stalls or the result cannot fit the primary request, rolling and final shortening share a limit of 3 attempts. Format fallback, transport retries, and reductions in handoff content also consume the shared budget. Cancellation, persistence failure, and expiration terminate the operation immediately.

The initial cost policy allows 7 attempts so that one operation can accommodate two input corrections, three shortening attempts, one output expansion, and one format fallback. No category has reserved slots. Compared with the previous limit of 12, this authorizes 5 fewer additional starts in the worst case. The 4 calls for the multi-tool candidate in the table took 77.22 seconds in total. At roughly 19.3 seconds per call, 5 calls would take about 97 seconds. This estimate illustrates only how serial calls can compound delays. It cannot predict response times during failures or establish an optimal limit. `compaction_budget` covers concurrent contention, reentry, lost acknowledgments, and confirmed rollback. `output_recovery` covers recalculating costs after output exhaustion and maintaining source continuity.

## Integration verification scope

- The final local run passed 596 Durable tests with one ignored, 391 Types tests and nine focused checkpoint, manifest and Workflow tests. Both default and all-feature workspace Clippy checks passed with `-D warnings`. The vendored `rmcp` dependency emitted dead-code warnings in the default build.
- With mock services enabled, 1,421 TUI tests passed and 1 was skipped. Web unit tests recorded 5,614 passes and 6 skips.
- All 20 Chromium tests across `trace-parity`, `workflow-list-aggregate`, and `workspace-changes` passed. Coverage included viewport widths of 390 and 1440 pixels.
- A total of 34 tests passed across `local_runtime::mcp_probe::tests` and `tools::shared_workspace`, covering catalog invalidation, complete input, dual interpreters, standard output references, and promotion failures.
- `subagent_terminal_pair_retry_must_be_unambiguous` passed. Altering only the body so it no longer matched the source digest returned `InvalidReference`. Replacing both body and source with another valid report returned `CorrelationConflict` for the same terminal state key.
- All 3 immutable stdin tests passed on rerun in an isolated directory with the matching `bash-supervisor` and `interactive-supervisor`. They covered replay, missing pages, corruption, partial write failures, and cancellation.
- The request input verification script ran the Lean 4.19.0 proofs and rejected 6 mutations. TLC rejected 4 mutations. The proofs cover only the selection, budget, coverage, and installation properties defined in the model.

## Images and STEP

A Linux debug test process ran `twelve_megapixel_jpeg_preserves_source_and_freezes_only_the_model_view` in isolation. GNU time recorded 3.51 seconds of wall-clock time and a maximum RSS of 174908 KiB. These measurements include the test fixture, generation of a synthetic 4000 × 3000 JPEG, a storage round trip, and derivative image processing. The original bytes were unchanged, and the model view was a separate PNG. `image_cancellation_on_each_side_of_artifact_commit_is_deterministic` passed in 0.21 seconds. These results do not establish readability across real photo collections, peak memory use during decoding alone, or a production concurrency budget.

The benchmark ran in `web-console` with the command `node scripts/benchmark-cad-native.mjs --runtime vendor/occt-import-js/dist --fixture test/fixtures/geometry/lod-assembly.step --runs 1 --output /tmp/step-baseline.json`. All three settings returned 3 meshes and 6,136 triangles for the 9,206-byte assembly sample and released the source buffer. Each setting ran once in a separate process. Measurements include Node and WASM overhead.

| LOD levels | Cold start to final result (ms) | First coarse preview (ms) | Peak process RSS (bytes) |
|---|---:|---:|---:|
| 0 | 201.90 | No coarse preview | 321081344 |
| 1 | 165.33 | 100.54 | 321134592 |
| 2 | 175.33 | 101.64 | 346341376 |

The largest STEP sample in the repository is about 200 KiB. No local STEP sample larger than 190 MiB was found. The existing source file admission policy remains in place. Measurements are still pending for assemblies around 300 MB, the proposed 512 MiB boundary, the native converter, and peak browser GPU usage.
