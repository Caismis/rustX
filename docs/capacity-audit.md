# Capacity limit audit baseline

The [register](capacity-baseline.tsv) lists 199 historical limits from `b0ede1f45` plus R1–R4. Columns through `Boundaries to verify` preserve that inventory. The units, scope, failure cases and recovery paths there define what to recheck. Historical line numbers and sizes can differ from the current implementation.

The #666 source review uses `3b7ed19e5`. Read `Decision` for the current unit, scope and recovery contract alongside the historical boundary cases. Use the owner and consumer paths, symbols and one-based lines for the current trace. For composite entries follow **all** `Findings` into the [verification record](capacity-verification.md) for the other branches. `Evidence record` still refers to that document’s physical measurements and contract decisions. `source-only` there means no separate measurement record.

### V01 candidate evidence

`Test anchors` gives one `path:line#test` per declaration. `Observed` follows the same order. A passing anchor establishes only the assertions in that test. For example, K08’s sparse copy checks lengths and tails. It cannot establish whole-file equality, peak memory or completion through the Skill dialog.

| Observed | Evidence and limits |
| --- | --- |
| `runtime` | Individual pass in `cargo test --all-targets --all-features --locked` at `bae52a482`. The library passed 5563 tests and ignored 47. Two separate conformance failures were corrected and rerun below. |
| `compaction` | Six focused real HTTP tests passed after the projection assertion changed in `ddb0d3c5d`. The independent benchmark wire check also passed. |
| `integrated` | Passed in the 53-test native run after integrating the paged provenance and checkpoint work. |
| `crates` | Workspace libraries other than the root and the two separately staged process packages passed 1352 tests and ignored one. |
| `client` | Staged Execution Client library and binary passed 67 and 312 tests respectively, with four ignored in the binary. |
| `bootstrap` | Execution Client bootstrap passed 73 tests and ignored three. Its WebSocket target passed 17. |
| `tree` | The separate ignored-test run in the `tree` record passed once. |
| `tui` | Matched by test title in the TUI run with the provider emulator required. 1440 passed and one skipped. |
| `web` | Matched by source path and title in the Vitest JSON report. The 34 referenced unit-test files passed 848 tests. The complete Web suite passed 5657 tests and skipped six. |
| `source` | Browser test declaration located. Only the pinned browser run can establish the final result. |

The observations identify the suites that exercised each boundary during development. Final verification still requires the complete run against the PR head. The three CAD rows retain their separate assembly evidence requirement.

`pending-fix` means a required F finding remains open, including any overlapping verification work. `pending-verification` lacks complete boundary or recovery results. `documented` records the direct-ID contract decision. Only U11–U13 are `deferred`. Promote a row to `implemented-and-verified` or `retained-and-verified` only with the tested revision, command, positive test count and results for every constituent limit, including the final consumer and recovery. Recheck after integration, including #664. Run `python3 -m unittest discover -s test-support -p 'test_capacity_ledger.py' -v` to check the inventory and evidence links.

Class A covers total business volume, B covers display or transport windows, C covers active resources or execution budgets, D covers protocol, authorization, or correctness constraints, E covers product fields, and F covers reclaimable caches. Assess each part of a composite entry separately. Each work package must verify the actual costs and release conditions for any budgets it retains.

## Checkpoints added after #656

| Path | Measurement and risk | How to verify |
|---|---|---|
| `src/tools/invocation/programmatic.rs:28,127` | C. Each invocation allows 256 child operations in total and up to 4 at once. Admission fails for the 257th. | Test cumulative cost and concurrency permits separately. Settlement of a child operation releases its permit. Only termination of the invocation resets cumulative cost. |
| `src/tools/mcp/catalog_store.rs:269,322,357` | C/F. 128 gates or tickets and 4096 live publication grants, independent of the catalog page count. | Exhaust and release each pool separately. Verify that invalid grants cannot publish and that acquisition succeeds again after weak reference cleanup. |
| `src/tools/code_mode/mod.rs:271` | A. The set of permitted images stops growing at 4096. | Verify that the 4097th valid reference remains accessible and that unauthorized images are rejected. |
| `src/capabilities/coordinator.rs:1321,3093` | C. Each generation selects up to 8 stdio MCP and Python instances combined. | Measure the resources needed to discover the 9th instance separately from those needed to start the 9th instance. |
| `crates/rustx-durable/src/observation/code_mode.rs:6` | B. Each Code Mode observation page holds 20 items. | Verify that the client can continue reading to retrieve item 21. |

S11 draft warmup has been removed. In T05, Web and TUI clients can already request subsequent catalog pages, but this still depends on complete discovery in the underlying layer. R2 covers observation, refresh, decoding, watching, and cleanup. R4 covers Workflow, shared invocations, processes, and capture. The scan cannot establish that every entry point is covered.

## Mechanisms in comparable projects

Cross-reference the register by work package and feature family. Relative paths start at the rustX repository root. The revisions examined were Pi `800bd8273`, Codex `ea27864f99`, DeepSeek Harness (DSH) `ca33fd6843`, and Dify `ea5e4e9e21`. Numerical values from these projects serve only to illustrate the mechanisms.

### P1

- **History, provenance, and frozen ranges** — Pi Durable `../pi/packages/durable/src/harness/compaction.ts:131–138,168–179,306–322` selects a cutoff based on the tokens to retain and reconstructs history using an immutable tail and firstKept. Pi `../pi/packages/coding-agent/src/core/session-manager.ts:1216–1251` appends one entry at a time. DSH `../deepseek-harness/packages/compaction/compaction-basic/src/region.ts:350–383` checks tool pairing and consistency with the frozen sequence.
- **Summary output, recovery, and previews** — DSH `../deepseek-harness/packages/compaction/compaction-basic/src/config.ts:75–89,122–135,172–187` resolves output and headroom according to model policy. Pi Durable `../pi/packages/durable/src/harness/compaction.ts:156–158,197–217,428–443` uses the model's output budget, bounded retries, and a preview of the beginning. Codex `../codex/codex-rs/utils/output-truncation/src/lib.rs:23–39` supports omitting the middle based on bytes or tokens.
- **Media and invocation policy** — DSH `../deepseek-harness/packages/llm/llm-pi-ai/src/context.ts:368–387` offloads images according to the route's image count and byte requirements. `config.ts:206–207,231–232,541` freezes a configurable retry policy.
- **Contributors and ad hoc questions** — Pi `../pi/packages/coding-agent/src/core/extensions/runner.ts:1318–1343` transforms context one handler at a time and reports exceptions. Codex `../codex/codex-rs/tui/src/slash_command.rs:142–143` and `../codex/codex-rs/tui/src/app/side.rs:629–642` map BTW to a temporary branch that inherits the model configuration.
- **Observation, databases, and caches** — Codex `../codex/codex-rs/core/src/unified_exec/process.rs:146,476,645` uses bounded broadcasts and handles lag. `../codex/codex-rs/state/src/sqlite.rs:360,453–461` sets the connection lock wait time. `../codex/codex-rs/core/src/context_manager/history.rs:1087–1095` bounds the estimate cache. `../codex/codex-rs/state/src/runtime/thread_attachments.rs:297–316` paginates with limit+1 and next_cursor. These comparisons do not establish that the current rustX values are optimal.

### P2

- **MCP and Hosted result projection** — Pi `../pi/packages/mcp/src/output-limit.ts:9,28-39` retains bounded text for the model, the path to the full text, and diagnostics for save failures. DSH `../deepseek-harness/packages/mcp/mcp-client/src/tools.ts:418-419` retains structured values.
- **Uploads, Artifact, lineage, and file delivery** — DSH `../deepseek-harness/packages/client/file-upload/src/index.ts:127-138` issues a receipt after a streaming upload. `../deepseek-harness/packages/attachment/attachment-local/src/file-store.ts:115-139,149-180` uses immutable content hash references, reads in 64 KiB chunks, and verifies the final length and digest.
- **Archiving and transport** — Codex `../codex/codex-rs/feedback/src/rollout_archive.rs:32-57,136-140` bounds writes and publishes after completion. `../codex/codex-rs/app-server-transport/src/transport/mod.rs:24,238-253` uses a bounded queue and reports overload. The archive serves a different purpose, so the comparison applies only to how publication handles failures.
- **Process, capture, and R4** — Codex `../codex/codex-rs/core/src/unified_exec/mod.rs:79-82,228` distinguishes invocation output, the retained working set, and process count. Pi `../pi/packages/coding-agent/src/core/tools/bash.ts:24,382-397,441` distinguishes previews, full-text files, and reads of structured output. DSH `../deepseek-harness/packages/workflow/workflow-ptc/src/index.ts:34-45` supports configurable concurrency and derives the default from CPU capacity.
- **Subagent input and delivery on success** — Codex `../codex/codex-rs/core/src/tools/handlers/multi_agents/spawn.rs:71-72,119` separates the preview from the actual input. `../codex/codex-rs/core/src/agent/status.rs:11` retains the final message in the success state.
- **ContentRef and continued reads** — Pi `../pi/packages/coding-agent/src/core/tools/read.ts:16-17,239,297-308` supports offset/limit and streaming a selected range.

### P3

| Family | Mechanisms and evidence from comparable projects |
|---|---|
| MCP discovery and management | Pi `../pi/packages/mcp/src/client.ts:492–526,570–586` traverses all pages and rejects repeated cursors. DSH `../deepseek-harness/packages/mcp/mcp-client/src/probe.ts:38–49,100–111` exposes probe budgets of 10 seconds, 16 pages, and 512 names as optional parameters that govern truncation. |
| MCP interaction and transport | Pi `../pi/packages/mcp/src/client.ts:68,690–697` limits interaction to 16 rounds. `../pi/packages/mcp/src/transports/streamable-http.ts:359,408,611–615` supports optional message size and reconnection policies and combines cancellation signals. Codex `../codex/codex-rs/codex-mcp/src/connection_manager.rs:360–365,1021–1033` uses the earlier of the service and request deadlines. |
| MCP environment authorization | Codex `../codex/codex-rs/rmcp-client/src/utils.rs:18–24,81–97` distinguishes local and remote sources of environment variables. |
| Hosted declarations and callbacks | Codex `../codex/codex-rs/core/src/tools/spec_plan.rs:1622–1623` iterates over dynamic tools. `../codex/codex-rs/protocol/src/dynamic_tools.rs:26,123` supports deferred loading. `../codex/codex-rs/app-server/src/outgoing_message.rs:363,404,447,620` associates callbacks with requests and removes them by request. |
| Resource and Skill discovery | Pi `../pi/packages/coding-agent/src/core/skills.ts:192–256,434–465` recursively enumerates, filters, and merges user and project sources. `../pi/packages/coding-agent/src/core/resource-loader.ts:155–167` resolves conflicts by tool identity. |
| Plugin catalog and cache | Codex `../codex/codex-rs/core-plugins/src/loader.rs:182–184,388–461` loads and refreshes individual entries according to configuration and clears stale cache entries. `../codex/codex-rs/core-plugins/src/manager.rs:283–286,556–557` uses a gate for cache changes and a semaphore. |
| Python capture and execution | DSH `../deepseek-harness/packages/workflow/workflow-ptc/src/index.ts:39–44,110–112,144–148` provides configurable concurrency and a policy for individual jobs. Only the execution budget mechanism is comparable. No exact equivalent of rustX's frozen Python packages and binding snapshots was found. |
| Configuration, repair, and watching | Pi `../pi/packages/coding-agent/src/core/settings-manager.ts:237–247,284–287,578,691–692` stores user and project errors separately and lets callers retrieve and clear them. Codex `../codex/codex-rs/file-watcher/src/lib.rs:256–274,590–603` coalesces notifications and reconfigures the underlying watches. |
| Schema diagnostics | Pi `../pi/packages/ai/src/utils/validation.ts:54–66` formats validation errors individually. The evidence does not establish that each numerical limit on rustX diagnostics is a necessary protocol boundary. |

### P4

| Family | Source reviewed and scope of comparison |
|---|---|
| Capture and full-text delivery K04/R4 | `../pi/packages/coding-agent/src/core/tools/bash.ts:57-61,444-448` distinguishes truncation, the full-text path, and save failures. `../codex/codex-rs/core/src/unified_exec/mod.rs:80-82` budgets output and the process working set separately. Neither directly justifies specific rustX budget values. |
| Retired identities CL27 | `../codex/codex-rs/state/src/runtime/projects.rs:108-131,148-162,209-211` looks up persistent idempotency keys and still recognizes old keys after deletion. This illustrates how to retain historical facts. It does not establish that cancellation across control channels has the same semantics as in rustX. |
| Recovery inventory K21 | `../codex/codex-rs/rollout/src/list_files.rs:209-226` iterates over entries, checks for cancellation, and filters files. The function collects a Vec, so it illustrates complete traversal only. It establishes neither bounded memory use nor consistency during concurrent publication. |
| Disconnect recovery K24 | `../codex/codex-rs/exec-server/src/client_recovery.rs:63,364-373,415-429` uses a separate recovery deadline and explicitly reports recovery failure on timeout. |
| Browser authentication U01 | `../codex/codex-rs/app-server-transport/src/transport/websocket.rs:89-111,152-155` authenticates each connection using the listener's policy and checks Origin. The comparison covers the authentication lifecycle. The browser startup protocols differ. |
| Subagent concurrency D03 | `../deepseek-harness/packages/workflow/workflow-ptc/src/index.ts:110,144-146` supports configurable concurrency and derives the default from available CPU capacity. `../codex/codex-rs/core/src/agent/registry.rs:92-98,333-336` reserves slots according to the supplied concurrency policy. |

### P5

| Family | Source and assessment |
|---|---|
| Documents, editing, and transport | `../dify/api/services/app_dsl_service.py:242–246,270–274` checks bytes per DSL import. `../pi/packages/coding-agent/src/core/tools/read.ts:119–133` distinguishes streamable ranges from complete input. This supports treating a single parse separately from transport that allows continued reads. |
| Workflow graphs, runs, and concurrency | `../deepseek-harness/packages/workflow/workflow-ptc/src/index.ts:39–44,88–92,110–112,140–148` separates total Agent count, concurrency, and items per invocation, sets configurable upper bounds, and resolves them before execution. `../dify/api/core/workflow/workflow_entry.py:156` injects the deployment's maximum step count and duration. This supports bounded policies set by a trusted owner. |
| Loop, List, retry, and UI | The values 100/10 in `../dify/web/env.ts:104,128,274–275,292–293` are configurable defaults. `../dify/web/app/components/workflow/nodes/list-operator/components/limit-config.tsx:14,71–72` uses 20, and `../dify/web/app/components/workflow/nodes/_base/components/retry/retry-on-panel.tsx:90–91,130–131` uses 10 and 100..5000. Matching UI values elsewhere do not establish the need for hard limits in the language. |
| Template, Code, and ordinary values | `../dify/api/configs/feature/__init__.py:186,981` and `../dify/api/core/workflow/node_factory.py:364,374` inject separate configuration settings for code strings and template output. This supports handling source code, business values, and physical resource budgets separately. |
| Model input and structured schemas | `../pi/packages/coding-agent/src/core/compaction/compaction.ts:267–269` determines capacity from contextWindow and reserveTokens. `../pi/packages/ai/src/providers/compat-schema.ts:401,497,540,575` declares strict schema support by API and model. This does not establish the need for shared rustX limits of 16 KiB, a fixed enum count, or a fixed message count. |
| Bash and result capture | `../pi/packages/coding-agent/src/core/tools/bash.ts:57–61,379–395` distinguishes truncated previews, full-text paths, and save failures. `../codex/codex-rs/core/src/unified_exec/mod.rs:79–82,231–232` independently limits display, output, and process count. This supports separating complete results from physical resource budgets in R4. |
| Scheduler | `../dify/api/schedule/workflow_schedule_task.py:83` limits each fetch to the configured poller batch size. This supports separating scheduling batches from the inventory of definitions. It does not justify the rustX inventory limit of 256. |
| Hooks | `../codex/codex-rs/hooks/src/engine/command_runner.rs:54,74,276–279,317–339` separates asynchronous concurrency, handler timeouts, and process cleanup. This supports retaining per-execution budgets and responsibility for settlement. |
| Goal | `../codex/codex-rs/ext/goal/src/api.rs:165–176` and `../codex/codex-rs/ext/goal/src/tool.rs:208–209,425–437` validate the requested budget and the configured maximum separately. The unit is tokens, and tools can supply a budget. This provides no direct evidence for reserving turn authorization exclusively for the Human role. |

### P6

| Family | Mechanisms and evidence from comparable projects |
|---|---|
| Skill / Tree | The Codex Skill installer uses `copytree`. The execution service copies recursively and handles deletion separately. See `../codex/codex-rs/skills/src/assets/samples/skill-installer/scripts/install-skill-from-github.py:223` and `../codex/codex-rs/exec-server/src/local_file_system.rs:881,1174-1185`. These paths show no equivalent quota for the whole tree and do not establish atomic deletion. |
| Authorization review | Codex Guardian reviews the full request according to model input capacity and explicitly warns when evidence is omitted. See `../codex/codex-rs/core/src/guardian/request_budget.rs:63-72` and `../codex/codex-rs/core/src/context/guardian_budget_omission.rs:30`. |
| Process | Codex Unified Exec retains 64 processes with selective eviction and a separate 1 MiB output budget. See `../codex/codex-rs/core/src/unified_exec/mod.rs:79-82` and `process_manager.rs:1724-1751`. DSH supports configurable Agent concurrency and derives it from CPU capacity in `../deepseek-harness/packages/workflow/workflow-ptc/src/index.ts:38-39,144-146`. This serves only as a policy example. |
| Browse / listing | Pi `ls` defaults to 500, allows adjustments, and explicitly reports truncation in `../pi/packages/coding-agent/src/core/tools/ls.ts:22,84,140-151`. Codex enumerates ordinary directories one entry at a time and provides a separate bounded walk in `../codex/codex-rs/exec-server/src/local_file_system.rs:686-687,717-724`. |
| Paths and mounts | Codex combines the mount identity of an open directory with mountinfo in `../codex/codex-rs/linux-sandbox/src/daemon_mounts.rs:45-58,113-134`. This supports retaining identity checks but does not establish that specific rustX values are optimal. |
| Search | Pi Grep passes the glob and search root to rg. Find uses fd and `limit+1`. See `../pi/packages/coding-agent/src/core/tools/grep.ts:150-175` and `find.ts:238-254`. The existing rustX authorization and ignore rules must remain in effect. |
| Read / preview | Pi `../pi/packages/coding-agent/src/core/tools/truncate.ts:11-13` specifies 2000 lines, 50 KiB, and 500 characters. `read.ts:308-338` supports continuing a read by line. |
| Edit / fuzzy matching | Pi `../pi/packages/coding-agent/src/core/tools/edit.ts:181-201` reads and writes back the entire file. `edit-diff.ts:250-265,335-390` prioritizes exact matches, supports fuzzy matching, and checks for overlaps. This whole-file implementation does not establish bounded memory use. |
| Write | Pi `../pi/packages/coding-agent/src/core/tools/write.ts:81` passes content directly to the component responsible for file operations. No 16 MiB business limit was evident there. Support for large content references remains unproven. |
| Full Bash output | Pi `../pi/packages/coding-agent/src/core/tools/output-accumulator.ts:257` creates an output file. `bash.ts:472-475` explicitly distinguishes the path to the full output from a save error. |

### P7

| Family | Verifiable mechanisms in comparable projects |
|---|---|
| Job, Agent, and catalog pagination | `../codex/codex-rs/app-server/src/request_processors/thread_processor.rs:2431–2433` returns `next_cursor` for background terminals. `thread_queue_processor.rs:119–130` fetches one extra entry to determine whether another page exists. This does not establish snapshot semantics during concurrent insertions. |
| Transcript, Trace, and history windows | `../deepseek-harness/packages/api/session-controller/src/client/contract/session.ts:133` extends history by message and by turn. `../codex/codex-rs/app-server/src/request_processors/thread_lifecycle.rs:927–933` distinguishes page length from the indication that a page is the last. |
| Files, search, and content reads | `../pi/packages/coding-agent/src/core/tools/read.ts:239,301,323` supports offsets and streaming reads. `grep.ts:36,150` supports a per-call limit. `find.ts:79,160` explicitly reports truncation. |
| Active processes, PTYs, and output budgets | `../codex/codex-rs/core/src/unified_exec/mod.rs:79–82` separates the default output token budget, the 1 MiB output limit, and the limit of 64 active processes. `../codex/codex-rs/utils/output-truncation/src/lib.rs:23–39` explicitly indicates truncation. |
| Callbacks, transport, and backpressure | `../codex/codex-rs/app-server/src/transport.rs:161` uses bounded sends. `outgoing_message.rs:759–760` uses nonblocking admission for notifications. |
| Diagnostics, caching, and observation retention | `../codex/codex-rs/core/src/context/node_repl_review_evidence.rs:100,205,235` governs retention and eviction by actual byte count. `../deepseek-harness/packages/mcp/mcp-client/src/probe.ts:41,48,110,112` distinguishes configurable probe budgets, cursors, and truncation. |
| Git changes and probes | `../codex/codex-rs/git-utils/src/info.rs:725–734` runs Git commands with timeouts, supporting separate treatment of probe costs and business operations. |
| Questionnaires, answers, and naming UX | `../codex/codex-rs/core/src/tools/handlers/request_user_input_spec.rs:72,108–112` provides guidance on question count and checks option validity. `../pi/packages/coding-agent/src/core/extensions/types.ts:172,178,267` separates selection, input, and editing. `../deepseek-harness/packages/interaction/tool-ask-user/src/index.ts:43,57` declares arrays of questions and options. No common basis was found for all of rustX's fixed numerical field limits. |
| Protocol generation and precision | `../codex/codex-rs/app-server-protocol/src/lib.rs:21–22` exposes an entry point for type generation. The rustX encoding contract must still justify its UUIDs, bit widths, and integer precision. |

### P8

| Family | Mechanisms and evidence from comparable projects |
|---|---|
| K26–27, U10, U14 documents | `../deepseek-harness/packages/fs/tool-fs/src/read.ts:55–60,108–110,150` supports bounded reads that can resume. `../deepseek-harness/packages/document/office-kit/src/index.ts:87–108,149–154` and `queue.ts:143–144` provide configurable conversion, archive, and input budgets. `../deepseek-harness/packages/client/ui-sidebar-documentpreview/src/config.ts:37–39` uses configurable Excel defaults of 16 MiB/250k/15 s. In rustX, a trusted component responsible for decoding or conversion should manage adjustable policies. |
| U11–13 CAD | The built-in registrations in `../deepseek-harness/packages/client/ui-sidebar-documentpreview/src/client/index.ts:124–131` omit CAD. No comparable mechanism was found that directly establishes STEP capacity. Measurements are required as planned in `plan.md:757,2398`. |
| U15 HTML | `../deepseek-harness/packages/client/ui-sidebar-documentpreview/src/client/html/pack.ts:14–16,59–66` likewise bounds the static dependency bundle and checks cumulative bytes. |
| U16 Express | `../deepseek-harness/packages/client/ui-primitives/src/JsonTree.tsx:211–237` limits structural preview depth and the window of visible entries. This is only an analogous mechanism. See `M/vendor/a2ui-express/README.md:3` for the actual source of Express. No evidence was found for the same numerical values in comparable projects. |
| U28 images | `../deepseek-harness/packages/attachment/attachment-local/src/image.ts:119–124` has a separate policy for image dimensions. `../deepseek-harness/packages/llm/llm-deepseek/src/config.ts:108,268–270` and `images.ts:17–19` configure image counts per request and offloading policies by connection. |
| U38 rendering | `../deepseek-harness/packages/client/ui-sidebar-documentpreview/src/client/TextPreview.module.css:155–158` uses local animation timing as a presentation policy. |
