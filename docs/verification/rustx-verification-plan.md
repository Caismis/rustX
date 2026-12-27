# rustX Verification Plan

Working draft v1.9 · 27 December 2026 · Repository reference `37dc3e658`

[Implementation design for rustX](rustx-verification-implementation.md) · [Layer and tool choices](rustx-verification-implementation.md#1-layer-responsibilities-and-tool-selection) · [Module assignments](rustx-verification-implementation.md#2-tools-by-production-owner) · [Cross-layer conformance](rustx-verification-implementation.md#3-cross-layer-conformance)

## 1. Mission and scope

For every production change, establish whether the implementation conforms to approved requirements, interface contracts, architecture, and system invariants. Give reviewers reproducible evidence for the exact revision under review. Product validation, user value, and agent task quality belong to a separate evaluation effort.

This draft proposes verification obligations and a three-phase rollout. Existing CI policy remains unchanged. [Open decisions](#11-open-decisions) identify the approvals still needed.

## 2. Architectural principles

The first two principles define how rustX divides verification work. The remaining six apply across all layers and domains.

1. **Layered verification** — Run inexpensive checks frequently across the repository. Escalate according to risk, assurance gained, and maintenance cost. Reserve the heaviest verification for compact, stable logic where failure has severe consequences.
2. **Domain specialization and cross-layer conformance** — Choose a mathematical model suited to each problem. Wherever a guarantee crosses a boundary, check that the upstream guarantee covers the downstream assumptions and that the implementation honors the handoff.
3. **Verification Independence** — Derive expected behavior from approved requirements, contracts, and architectural decisions. Production types and interfaces can supply the inputs to explore, but the implementation under review cannot be the sole judge of its own results.
4. **Single Implementation** — Maintain each business transition once in production. Exercise that implementation directly wherever possible. Keep independent models focused on the properties and protocols they need to express.
5. **Automation First** — Generate input combinations, operation sequences, event orders, and fault positions wherever feasible. Reserve handwritten scenarios for a specific purpose, such as an independent reference or a regression that generation cannot reliably reproduce.
6. **Evolvability** — New modules should inherit discovery, exploration and applicable shared properties through the production boundaries they use. Expose missing connections and untested behavior. Contributors supply only the new observation points and independent business expectations that existing checks cannot provide.
7. **Verification Integrity** — Preserve accepted verification capability as implementations and tools change. Independently check what ran, which behaviors were reached, which defects were detected, and whether contracts or trust assumptions changed.
8. **Verification Economics** — Compare the assurance gained against execution and maintenance costs. Prefer the least costly combination that preserves required behavior, defect detection, and fidelity to the real environment.

## 3. Verification layers across the matrix

Read L1–L5 across the columns and production owners down the rows. Each cell identifies a technique for a specific obligation. The same owner can use multiple layers. The [module matrix](rustx-verification-matrix.png) and [implementation design](rustx-verification-implementation.md#six-studies-in-practice) distinguish existing checks from proposed trials.

Use the cheapest applicable check first. CI can run independent layers in parallel. A generated SQLite recovery test combines L2 and L3. A small exhaustive check may cost less than a browser test.

| Layer | Responsibility | Proposed tools | Evidence and limits |
|---|---|---|---|
| L1 · Static checks | Enforce types, ownership, dependency direction, API shape, and prohibited access paths across the repository | rustc, Clippy, TypeScript, Biome, Cargo metadata, targeted compiler or AST checks | Diagnostics and the actual packages, files, features, and targets analyzed. Type correctness alone leaves business semantics open. |
| L2 · Executable behavior | Exercise production functions, components, and real system boundaries. Preserve focused regressions and end-to-end acceptance | Cargo Test, Tokio, Vitest, Node Test, Python test runners, Playwright, real SQLite and OS fixtures | Executed test identities, observed results, environment, skipped paths, and external effects. Claims apply to observed runs. |
| L3 · Generated exploration | Choose inputs, histories, event orders and fault locations. Shrink failures and replay minimized examples | Enumeration, Proptest, fast-check, controlled Tokio, independent libFuzzer targets, PICT for costly configurations, optional Shuttle | Input domain, reached states, outcomes, seeds, event order, failures, and replay data. Claims are bounded by the explored space. |
| L4 · Model checking and bounded verification | Explore high-consequence protocol interleavings, synchronization, and bounded implementation paths | TLA+ with TLC for protocols, Loom for local synchronization, Kani where bounded Rust verification adds value | Model identity, checked properties, exploration bounds, assumptions, and counterexamples. Distinguish abstract models from executable Rust. |
| L5 · Deductive verification and theorem proving | Prove selected stable, compact, high-consequence rules or general mathematical properties | Verus for Rust contracts, Lean 4 for independent mathematical statements and induction | Verified targets, hypotheses, trusted dependencies, and proof results. Record which production paths lie outside the proof. |

**Selection rule.** Start with L1 and the relevant L2 evidence. Add L3 when combinations, histories, or event order drive risk. Use L4 for consequential behavior that depends on interleavings or bounded exploration. Reserve L5 for stable, precise obligations where a general proof justifies its authoring and maintenance cost. Existing FULL requirements for paired TLA+ and Lean checks remain in force.

### Evidence shared across layers

- **Generation.** Enumerate cheap finite domains. Use PBT for structured data and stateful histories. Give coverage-guided fuzzing a separate entry point optimized for throughput. Share assets only when their semantics transfer. Use constrained combinations when running the full product is expensive.
- **Judgment.** L2 and L3 can both check exact effects, metamorphic relations and differential results. Record transformation preconditions and any shared implementation. Retain an independent expected value for plausible common errors.
- **Effectiveness.** Report executed lines or regions, exercised operations, witnessed outcomes and detected mutations separately. LLVM coverage locates gaps. Mutation testing challenges assertions. Neither establishes the intended business rule. Keep these measurements outside the five-layer escalation scale.

### Formal verification decisions

| Scope | Proposed decision | Evidence still required |
|---|---|---|
| Existing protocols | Preserve the 25 paired FULL checks and separate Fleet runners. Start alignment with `AgentLoop`, `FinalSettlement`, `FleetLanes`, `FleetDelivery` and `BackgroundJob`. | [All 27 alignment entries](#existing-model-alignment-priorities) identify native observations and remaining gaps. |
| Local synchronization | Pilot Loom on `ProcessSignal` parent/child authorization. Expand to `WorkflowOutputLatch` only if the production synchronization path can be instrumented faithfully. | Both legal winners, a rejected split gate, native wakeup and process settlement. |
| Pure Rust decisions | Pilot Verus on `GoalSnapshot::can_continue`. Keep image budget intersection, execution transitions and permission decisions conditional on residual risk and maintenance cost. | Target and contract integrity plus real caller enforcement. Use enumeration first where it is complete. |
| Additional proofs | Consider Kani only for a specific unresolved bounded obligation such as frame-length arithmetic. Add Lean for a reusable theorem. | State the bound or hypotheses and demonstrate incremental detection or assurance. |
| Other behavior | Default to L1–L3 for presentation, ordinary transformations and external adapters. | Retain real SQLite, browser, process and network checks even where a protocol model exists. |

### Protocol model admission

Assess a compact TLA+ model when a change introduces competing schedulers, retries after lost replies, an `Unknown` outcome, idempotence across restart, or fencing by Run or membership. Apply this review to existing modules too. First check whether an existing model can express the new hazard. Record the failure that interleaving can cause, the owner of each atomic step and the implementation observation that could expose it. If existing checks suffice, record the reason. Ordinary UI, CRUD, projection and validation changes normally stay at L1–L3.

For a new protocol model, bound the actors and resources, state environmental assumptions and check a valid execution, a directed violation per critical safeguard and reachability of the intended behavior. For progress claims, test the stated fairness assumption and a control that removes it. Keep these controls reproducible with a checked-in runner. Add Lean when a separate general theorem warrants it. A standalone model follows the [Fleet precedent](../fleet/verification/README.md) and requires its own reviewed CI route. Existing paired FULL obligations remain mandatory.

### Metamorphic checks at L2 and L3

When a requirement relates two executions, generate a source input and a controlled variation. State when the variation is valid, run both through production, and compare the required observations. Save both inputs and the relevant event order for replay.

| Domain | Controlled variation | Required relation |
|---|---|---|
| A2 · Image budget | Swap the two operands of `intersect` | All four limits agree across runs. Also check the exact minima independently, since a constant result would satisfy symmetry. |
| B · Tool batch | Permute physical completion order for independent tools with fixed results and no interruption | The next model request contains the same call–result pairs in the original call order. Completion notifications may differ. |
| C3 · Transport reads | Vary `Read` offsets, including inside a UTF-8 code point, keeping bytes and EOF fixed | Decoded messages and terminal status agree. A partial frame cannot become clean EOF. |
| A3/C3 · Protocol chunks | Repartition at valid UTF-8 boundaries near `MAX_RAW_CHUNK_BYTES`. Recompute byte offsets and `last` | Reassembly preserves the message. Reject discontinuous offsets, oversized data and EOF before the last chunk. |

Exercise a known violation of each selected relation. Keep independent assertions for errors that affect both executions equally.

## 4. Production domains down the matrix

[Interactive module matrix](rustx-verification-matrix.html) · [Full-size matrix](rustx-verification-matrix.png) — Explore the five layers by module, distinguish existing CI routes from proposed checks, and inspect the source paths and model names behind each row.

Assign each invariant to one authoritative module or suite. Other suites verify how that guarantee carries across their own boundaries. A feature may span several rows, as the Goal example in §6 illustrates.

| Domain and owner | Primary model | Routine work | Selective escalation and retained evidence |
|---|---|---|---|
| A1 · State and lifecycle modules | State transition system over production states and operations | Enumerate small state/action products. Generate longer state-aware histories with valid, stale, and invalid identities. Check admission, effects, and unchanged state on rejection. | Prove high-risk guards or transitions in Verus. Keep independent diagnostics and real caller checks. |
| A2 · Decisions, permissions, and budgets | Pure functions, algebraic relations, preconditions and postconditions | Check precedence, bounds, monotonicity, and exact accepted results over derived and semantic boundary inputs. | Use Verus for stable authorization or quota rules. Use Kani for a bounded implementation question when it reduces adaptation work. |
| A3 · Protocol and projection modules | Algebraic laws and observable equivalence | Generate valid and malformed messages, partitions, and event histories. Check round trips, ordering, and independent expected bytes or projections. | Fuzz parsers. Preserve external compatibility fixtures and real transport checks where two mutually consistent implementations could share an error. |
| B · Agent Loop, workflows, jobs, and MCP orchestration | Communicating processes, event traces, and state transitions | Generate completion, interruption, retry, and failure orders against the production Tokio runtime. Check causal order, unique settlement, and progress under explicit assumptions. | Use TLC for critical multi-party protocols. Preserve actual provider-facing requests, committed history, and late-callback observations. |
| C1 · Synchronization and ownership primitives | Shared-state transitions, resource ownership, and memory ordering | Exercise real threads and check both safety and successful acquisition. Expose scheduling points only where required. | Use Loom for small synchronization kernels and consider Shuttle for wider schedule exploration. Retain native execution for operations the scheduler cannot observe. |
| C2 · Durable storage and recovery | Transaction histories, atomic transitions, and idempotence | Generate competing writes, retries, and failures against production SQLite. Reopen storage and independently inspect journal, business state, counters, and receipts. | Use TLC for commit protocols and selective proofs for admission rules. Keep process-death tests. Report process crash, simulated media failure, and power loss separately. |
| C3 · OS, process, filesystem, IPC, and network adapters | Communication traces and external resource lifetimes | Generate truncation, disconnection, replacement, timeout, and cancellation around real adapters. | Verify physical cleanup, resource identity, and externally visible effects on each relevant platform. State explicitly when a platform did not run. |
| D1 · Web and terminal interfaces | Observable state, interaction sequences, and presentation constraints | Generate viewport, text, keyboard, and state combinations. Check focus, accessibility, required control presence, and business outcomes. | Retain browser and terminal evidence, independent visual baselines, and critical user journeys. Require review for baseline changes. |
| D2 · Architecture and verification infrastructure | Dependency graphs, static data flow, and structural constraints | Check ownership, prohibited dependencies, discovery, and execution identities. Prefer compiler semantics where lexical checks miss aliases. | Inject deliberate violations and missing child executions. Keep measurement, fixture generation, and helper entry points separate from correctness counts. |

The six mathematical foundations serve different purposes. Algebra and transition systems carry most routine work. Hoare-style contracts and resource reasoning constrain mutable operations. Process models describe communication. Static analysis uses compiler and data-flow information, including fixed-point techniques where applicable. Dependent type theory supports selected Lean proofs. Each domain may use several foundations without adopting a separate toolchain for each one.

## 5. Module structure and responsibilities

Human reviewers approve requirements, architecture, and critical acceptance criteria. AI can implement production changes, properties, generators, and proof steps. Automated tools check the resulting implementation and evidence against the approved criteria.

| Part | Owner and deliverable |
|---|---|
| Production | The implementation author owns behavior, typed operations, and the minimum observability needed for verification. Keep test instrumentation out of default builds. |
| Properties and contracts | The behavior owner defines acceptance against the approved requirement. Human reviewers decide changes to critical guarantees and architectural assumptions. Keep executable properties close to the module and reference the source requirement where useful. |
| Verification harness | The module author connects generators and real resources to production entry points, captures observations, and supports replay. Shared infrastructure maintainers extract common mechanics only after reuse is demonstrated. |
| CI and evidence | CI maintainers derive the affected obligations, run the selected checks, and report missing or weakened evidence. Reviewers independent of the implementation approve reductions in critical protection. |

### Adding a module or behavior

Before implementation, identify the approved requirement, interface or architecture decision. For a new module, aim for three to five short acceptance statements covering admissible input, expected effects, rejection and preserved state. A small change can cite an existing contract. Link every new expectation to its source and keep it beside the owner. An unresolved business rule stays `INCONCLUSIVE` until the requirement owner clarifies it. Neither a human nor an AI may infer the intended result solely from the implementation.

L1 checks that protected actions pass through their designated owner. Shared harnesses discover inputs, drive the real path and reuse applicable properties. For each new entry point, require an executable check, a brief acceptance description and a witness of the intended effect. Existing evidence can satisfy these requirements without a new test file. For a prohibition, witness the required rejection and absence of side effects. Pair critical rules with a negative control.

CI checks evidence presence, execution and sensitivity to known faults. A reviewer who did not implement the change compares the expectations with their sources and the executable assertions with those expectations. An independent review agent can perform this comparison. Human owners retain approval over requirements, architecture, exceptions and weakened guarantees. See the [new-entry report](rustx-verification-implementation.md#new-entry-report) for what CI can establish.

### Harness design and infrastructure

Keep **exploration** (which inputs, histories, or faults), **execution** (which production target and environment), and **oracle** (what determines correctness) independently replaceable. Reuse mature tools, existing test runners, and local conventions. Avoid a central contract registry, a repository-wide action enumeration, a custom scenario language, or a second runtime.

For stateful behavior, cover forbidden outcomes, mandatory admission, successful effects, fields that must remain unchanged, and witnesses for important paths. A verifier that accepts an implementation that rejects every valid request is missing an obligation.

### Assumptions and guarantees

For a critical guarantee, record its scope, the assumptions it relies on, who owns each assumption, and what evidence checks it. Describe the consequence of a violation and whether the system can detect it. Keep this information beside the owning contract, model, or boundary test. Reuse existing records and avoid a separate repository-wide register.

Check environment assumptions against the actual adapter and configuration early in a pilot. If an assumption cannot be checked, state the limitation and narrow the claim. A required guarantee that still lacks evidence remains `INCONCLUSIVE`.

## 6. Worked allocation for Goal

| Approved behavior | Authoritative check | Additional boundary evidence |
|---|---|---|
| Only an active, armed Goal with remaining budget can continue | A2 checks `GoalSnapshot::can_continue` against the exact predicate. Pilot an L5 proof over all snapshots. | B observes whether an actual continuation starts. |
| Budget edits preserve consumption and respect lifecycle state | A1 generates operations against `transition`, including stale revisions, equality, and partially consumed starting states. | C2 reads the durable snapshot after a write and reopen. |
| One accepted round is charged once despite retries or races | C2 checks the production transaction using competing connections, retry, and crash recovery. | B checks the request and receipt observed by the caller. |
| An interrupted continuation cannot silently resume | B explores interrupt and callback order against the Agent Loop. | C2 checks recovered phase and consumed budget. D1 checks that the user sees the correct controls. |

### Boundary example · Goal round recovery

**Guarantee.** After a process crash and reopen, the accepted round, its budget charge, and its journal record agree. Reusing an accepted identity must leave the charge unchanged. A stale `GoalRef` yields `Ok(None)`. A current reference can still be blocked by pending work or exhaustion. Once eligible, the result depends on the trigger, correlation and stored identity. Check the [retry cases](rustx-verification-implementation.md#goal-admission-persistence-and-recovery) separately.

**Assumptions and owners.** The durable store must write the related facts in one transaction. The SQLite adapter owns transaction configuration and recovery. The caller must preserve request identity on retry. The proof of `can_continue` covers only the admission predicate.

**Evidence and failure impact.** Kill the writer before and after commit, reopen through a fresh connection, inspect the persisted facts, and replay the request. A partial outcome can lose a round or charge it twice. Compare the facts independently because a successful reopen alone cannot detect that mismatch. The current WAL configuration uses `synchronous = NORMAL`. Process-death evidence does not establish that the latest commit survives power loss.

### Cross-layer implementation choices

Use local assertion reuse between regression tests and generators. Compare production drivers at their observable boundaries. For critical protocols, check recorded episodes against existing models. Prove compact decisions directly on the production body where the benefit justifies the proof cost. The [implementation design](rustx-verification-implementation.md#3-cross-layer-conformance) specifies three parallel acceptance examples and what constitutes missing evidence.

| Acceptance example | Selected connection | What remains outside the claim |
|---|---|---|
| Goal | Verus admission proof, Proptest histories, production SQLite readback and process-death controls | A predicate proof cannot show that the caller enforces it or that storage survives power loss. |
| Agent Loop | Controlled Tokio events, finite TLC replay and an executable check of Lean’s `StepPrefix` premises | A finite trace cannot prove liveness or cover unobserved schedules. |
| Synchronization and interfaces | Loom plus native execution, direct and JSONL driver comparison, independent UI presence checks | Scheduler coverage stops at uninstrumented operations. Matching drivers can share a semantic error. |

### Existing model alignment priorities

At `37dc3e658`, FULL runs 25 TLA+/Lean pairs. `FleetLanes` and `FleetDelivery` have [14 standalone TLC cases](../fleet/verification/check.sh) outside FULL. The two reachability witnesses establish possible executions. Only the delivery progress check makes a fairness-dependent claim.

Phase 1 inventories all 27 models and checks the named witness identities against execution reports. Phase 2 starts P0 comparisons first, then P1, and records P2 boundary results and replay deferrals. Phase 3 enforces each qualified comparison independently under the promotion criteria. Priorities guide work within phases. They do not change current CI selection.

Each row names a candidate implementation witness. The middle column lists evidence to capture or confirm before claiming alignment. Some tests already observe part of it. A witness name alone cannot establish correspondence. Deferred replay retains the listed implementation check.

#### P0 · Phase 2 first comparisons

| Model and method | Observation to establish | Existing implementation witness |
|---|---|---|
| `AgentLoop` · trace replay | Accepted cancellation, committed starts and ordered tool slots | `multiple_ordered_tool_calls_continue_once` |
| `FinalSettlement` · boundary comparison | Commit cut, visible journal sequence and reopened pending state | `final_model_frames_keep_sequence_and_identity_atomic` |
| `FleetLanes` · trace replay | Prepared key, lookup outcome including Unknown, Run and membership at commit, Inbox sequence | `fleet_blocked_user_lane_does_not_stall_member_fifo_to_the_same_recipient` |
| `FleetDelivery` · boundary comparison | Physical writer fence, lost reply, receipt identity and recovery after kill | `fleet_process_death_preserves_publication_and_exact_native_receipts` |
| `BackgroundJob` · trace replay | First failed publication, retry budget and durable terminal receipt | `first_publication_failure_is_retried_by_the_production_runner` |

#### P1 · Phase 2 lifecycle and recovery comparisons

| Model and method | Observation to establish | Existing implementation witness |
|---|---|---|
| `AuxiliaryLifecycle` · boundary comparison | Dispatch grant, parent close and physical release | `production_dispatch_grant_arbitrates_cancellation_and_parent_close` |
| `BashPromotion` · boundary comparison | Transfer winner, job identity and shell exit | `cancelling_after_transfer_preserves_the_same_shell_write_and_exit` |
| `CodeModeReplay` · boundary comparison | Committed delivery frontier and worker generation | `released_vm_replays_race_winner_and_resumes_original_loser_once` |
| `ExecutionOwnership` · boundary comparison | Foreground shutdown versus session drain by owner | `activation_shutdown_stops_only_foreground_work_and_session_drain_stops_the_job` |
| `McpLifecycle` · trace replay | Catalog epoch at validation, invalidation and enqueue | `invalidation_after_validation_before_enqueue_refuses_tools_call` |
| `McpRequest` · boundary comparison | Dispatch, response loss and reconnect outcome | `transport_loss_after_dispatch_is_unknown_and_reconnect_never_replays_it` |
| `RecoveryComposition` · boundary comparison | Exact activation generation and durable settlement proof | `resumed_admission_deletion_requires_exact_generation_settlement_proof` |
| `ScheduledWorkflow` · boundary comparison | Claim identity across cancellation and reopen | `scheduler85_claim_is_not_reissued_after_reopen_or_cancellation` |
| `SessionLifecycle` · boundary comparison | Deletion visibility and cleanup frontier after restart | `deletion_process_death_after_commit_and_mid_cleanup_converges_without_discovery` |
| `SessionLineage` · boundary comparison | Branch cut and surviving execution authority | `a_branched_lineage_cuts_the_history_and_inherits_no_durable_ownership` |
| `SessionRetirement` · boundary comparison | Writer release and fence retention on failure | `deletion_retirement_failure_retains_writer_slot_and_session_fence` |
| `SubagentLifecycle` · trace replay | Activation identity at ownership commit, gate and cancellation | `cancellation_between_ownership_and_control_publication_is_lossless` |
| `WorkflowComposition` · boundary comparison | Shared budget before and after each branch admission | `sibling_agents_share_one_budget_across_serial_graph_waves` |
| `WorkflowExecution` · trace replay | Admission, cancellation and terminal winner per branch | `workflow_output_and_cancellation_have_one_linearized_winner` |

#### P2 · Phase 2 input and presentation comparisons

| Model and method | Observation to establish | Existing implementation witness |
|---|---|---|
| `RequestInput` · boundary comparison | Frozen occurrence identity and owner at each start | `request_input_relation_is_frozen_at_each_primary_start` |
| `Summary` · boundary comparison | Frozen retry input and single checkpoint installation | `summary_retry_reuses_frozen_wire_input_and_commits_one_checkpoint` |
| `Mailbox` · boundary comparison | Admission, adoption and request inclusion by message ID | `mailbox_passive_waits_and_required_result_joins_steered_request_once` |
| `ProducerPolicy` · boundary comparison | Producer ID and lane policy through stop and reopen | `producer_lanes_survive_settlement_stop_and_recovery` |
| `AgentStatus` · defer replay until status identity maps to starts | Status publication relative to committed start | `cancellation_before_model_start_publishes_no_agent_status` |
| `Monitoring` · defer replay until clock mapping is defined | Cadence, restore and passive observations | `monitoring_distinguishes_runtime_silence_and_measured_progress` |
| `WebProjection` · boundary comparison | Page receipt, adoption and acknowledgment order | `web-console/test/composer-context.test.tsx` · reconciles an acknowledged steer with its adopted row |
| `SettingsReset` · boundary comparison | Reset result and authoritative reread before the next write | `web-console/test/settings.test.tsx` · holds the next reset until the authoritative read after %s |

## 7. Change and merge workflow

1. Use the existing `verification.py` path globs, change status, profile and explicit shared-input rules. Map selected jobs to obligations. Escalate uncertain impact to FULL and report unmapped obligations. The rollout assumes no new dependency analyzer.
2. Run the applicable checks against the exact revision. A change needs no new verification code when existing checks cover all affected obligations. New business meaning requires a corresponding independent expectation. A bug fix must demonstrate detection of the original failure.
3. Compare expected and observed targets, actual executions, reachable outcomes, defect detection, and contract changes. Keep dependency proof counts separate from application targets. A missing required witness or zero executed targets cannot satisfy the obligation.
4. Report `PASS`, `FAIL`, `INCONCLUSIVE`, or `NOT_APPLICABLE` per obligation. Required failures and inconclusive results block merge. Justify non-applicability from impact analysis. Distinguish a reproduced violation from a timeout, infrastructure failure, or unsolved proof.
5. Require independent review for weakened guarantees, stronger preconditions, wider trust assumptions, reduced critical coverage, new skips, or gate changes. Generate inventories and baselines from accepted runs wherever possible.

Retain the existing FAST/FULL selection and Merge Verification gate while pilots run alongside current checks. Proposed scheduling places cheap deterministic checks and relevant regression replays on PRs, broader generated and formal checks in FULL, and extended fuzzing, schedule exploration, and mutation campaigns in scheduled runs. A scheduled run cannot discharge a required pre-merge obligation on a different revision. PR runs, including FULL, use fixed seeds and committed minimized regressions. Fresh seeds run on schedule. Phase 1 records suspended macOS coverage as an explicit gap. Only promoted obligations enter the gate. See the [evidence protocol](rustx-verification-implementation.md#evidence-and-gate-protocol).

### Verification toolchain assurance

- Pin critical verifier versions and verify downloaded artifacts against recorded digests. Record the tool and solver versions, effective options, selected targets, bounds, worker count, and relevant atomicity or fairness assumptions with each result.
- Keep small known-good and known-bad cases alongside the checks they exercise. Require a negative control to fail for the intended property. A parser error, timeout, or missing target provides no evidence that the property can detect a defect.
- Before upgrading a verifier, solver, or material configuration, replay the same controls and representative models with the accepted and candidate versions. Compare verdicts, reached witnesses, and target identities. Investigate unexplained differences before accepting a new baseline.
- For high-consequence discrepancies, use a reduced example, a justified equivalence transformation, or an independent check where semantics and bounds are comparable. Leave unresolved required results `INCONCLUSIVE`. Routine checks need no second solver.

## 8. Three-phase CI rollout

Organize delivery around changes in CI capability. The five layers describe verification techniques, and the nine domains identify owners. Neither dictates implementation order. Goal, Agent Loop, and the other examples can run in parallel within the same phase.

| Phase | Change to CI | Evidence required to advance |
|---|---|---|
| 1 · Make verification observable | Report new production entries, execution, witnesses and independent checks. Repair selector and gate-test gaps in separate baseline changes, benchmark Rust caches and classify uncollected assets. Report scope alongside the existing plan and reconcile results on the tested revision. Keep reporting advisory. | Identify missing, skipped, stale, and zero-target results separately from product failures. Reconcile declarations, runnable cases, executed cases, and application proofs. Record tool configuration and baseline costs. |
| 2 · Integrate and compare | Run generated checks, targeted proofs, and cross-layer checks in advisory mode alongside existing suites. Compare old and new evidence on the same revision across domains. | Demonstrate replay, meaningful witnesses, detection of known and held-out faults, and discovery of a newly added behavior. Quantify unique coverage, maintenance effort, time to first useful signal, and runner cost. Identify which checks qualify for promotion. |
| 3 · Enforce and consolidate | Require evidence for new entries on promoted surfaces. Make qualified checks mandatory through the existing `Merge verification` gate. Enforce capability baselines and independent review of protected changes. Retire only covered duplication. | Show that valid changes pass and missing evidence or unapproved regressions block merge. Retain each unique assertion and real boundary guarantee. Publish the resulting coverage and cost comparison. |

The [implementation design](rustx-verification-implementation.md#5-three-phase-ci-rollout) defines changes, acceptance tests, and fallback behavior for each phase. The CI migration is complete when the gate enforces the selected obligations and reports their evidence and cost. Extending coverage to more modules and retiring additional redundant tests are ongoing work.

### Tool adoption within the rollout

Phase 1 records existing regression inputs, reachable operations and baseline coverage and mutation costs for selected owners. Phase 2 runs [independent trials](rustx-verification-implementation.md#six-studies-in-practice) alongside the existing checks. Phase 3 promotes reproducible properties, minimized regressions and targeted controls individually. Keep raw coverage percentages, aggregate mutation scores and discovery campaigns advisory. A new finding must survive replay and triage before it becomes a required regression.

## 9. Local evidence from rustX

Paths under `outputs/` identify local research artifacts. The plan summarizes their results. Raw logs and experiment copies are excluded from this documentation branch.

- Repository inventory (`outputs/test-inventory-fe465d2e6/README.md`) counted 15,073 test declarations at `fe465d2e6`. The inventory provides a planning baseline. Parameterized declarations can produce multiple executed cases.
- Replacement experiments (`outputs/absorption-fe465d2e6/README.md`) found that automatic checks detected 42 of 48 injected faults detected by existing tests. Six remained unique to old checks. These samples cannot establish a deletion quota.
- A–C evolution experiments (`outputs/evolution-abc/README.md`) and D experiments (`outputs/evolution-d/README.md`) showed that increased exploration can still miss new semantics, synchronization boundaries, or entirely absent controls.
- Verus experiments (`outputs/verus/README.md`) checked two production functions in separate complete crate builds. A weakened guarantee and an omitted target could both pass the command. `ProcessSignal` remained a model-only result.

### Six studies at `37dc3e658`

The following local results inform the draft choices. The studies used different production extracts, case budgets and selected faults. Their scores cannot rank tools across modules. Times exclude full workspace and CI overhead. See `outputs/verification-r1-r6/README.md` for local reproduction notes.

| Study | Observation | Consequence for rustX |
|---|---|---|
| R1 · Structured inputs | Existing response-budget tests caught 6/9 seeded faults and 120 finite traces caught 7/9. Together they caught all nine. Wide Proptest caught all nine on 17/20 seeds. | Keep exact equality cases alongside broad generators. |
| R1 · Feedback-driven inputs | Two million libFuzzer executions of incremental UTF-8 decoding increased covered instrumentation sites from 13 to 30. Eleven of 37 new corpus entries exposed an EOF mutant. None preserved a valid scalar across the chosen split. | Keep semantic seeds separately from the feedback-minimized corpus. The cargo-fuzz wrapper still needs qualification. |
| R2 · Mutation | cargo-mutants 27.1.0 selected 8/99 scanner mutants in 1.69 s versus 21.46 s for the file. Two survived the diff and 15 the file. Six whole-file mutants were unviable and one timed out. | Use incremental feedback plus owner-level runs. Investigate survivors before assigning meaning. |
| R3 · Metamorphic | Text edit relations caught 6/9 faults. Exact assertions caught 9/9. In the separate Web feed study the relation caught 1/4, aligned exact output caught 3/4 and both caught all four. | Check transformation assumptions and preserve independent effects. |
| R4 · Differential | Rust and Node agreed on 53,493 numeric comparisons. Both accepted a deliberately introduced negative-zero error when both guards were removed. | Add an independent canonical-value check. |
| R5 · Structural | At 16,385 bytes both selected `ByteCarrier` lines ran. Length assertions missed premature spill and reversed bytes. | Observe placement and exact content independently. Confirm the intended spill threshold with the owner. |
| R6 · Combinatorial | All 972 reachable MCP permission combinations took about 18.4 µs per in-process sweep. Fresh PICT suites of strength 2, 3 and 4 caught medians of 1.5, 4 and 6 of eight faults over ten seeds. Exhaustion caught eight. | Enumerate this table. Trial PICT on expensive environments only. |

Two observations merit component-level follow-up. A synthetic event stream reproduced partition-dependent settlement at 910 changes. The recorded questionnaire rendered `2^63` as `9223372036854776000` while exact decimal conversion gave `9223372036854775808`. The editor rejected the displayed value on simulated re-entry. Neither observation estimates field prevalence or establishes storage corruption.

## 10. External references

### Tier 1 — Foundational references

- [Adiom’s Dsync engineering report](https://adiom.io/post/formal-verification-ai-generated-code) motivates checking driver assumptions against real systems. Its Lean reference implementation is one option for independent semantics. The plan does not require duplicating every Rust decision in Lean.
- [vHarness, §§5–7](https://arxiv.org/pdf/2612.20556v1) separates verified control decisions from host effects. Its composition guarantees depend on adapter rules. The authors’ results do not establish those rules for rustX.
- [Who Checks the Model Checkers, Table 1 and §§6–7](https://arxiv.org/pdf/2612.06013) reports inconsistent verdicts and missed behaviors across TLA+ tools. It motivates metamorphic controls and upgrade checks. Applicability to a given rustX run depends on the exact tool version and configuration.

### Tier 2 — Primary engineering references

The principle numbers refer to §2 and domain codes to §4. The links point to specific upstream revisions. Each row identifies a practice to evaluate in a rustX pilot and a limit on what that practice can establish. The implementation design draws on these examples selectively. Their results do not establish conformance in rustX.

#### Independent specifications, generation, and real environments

Adiom’s workflow raises two questions for the pilots. Who decides the expected result, and which assumptions must hold for the generated operation to exercise production behavior?

| Reference | Principles | Practice to evaluate | Limit or failure mode | rustX application |
|---|---|---|---|---|
| R01 · [Microsoft CCF](https://github.com/microsoft/CCF/blob/717614f577aaa256a6b7cc566348fef9810d092c/lean/AGENT.md) | 2, 3, 7 | Pair safety claims with witnesses and [check coverage mappings](https://github.com/microsoft/CCF/blob/717614f577aaa256a6b7cc566348fef9810d092c/lean/COVERAGE_MAPPING.md) as code changes. | A mapping can stay current while an important execution remains unobserved. | B Agent Loop and C2 journal recovery |
| R02 · [Cedar](https://github.com/cedar-policy/cedar-spec/tree/031ba9512ee863f709a3497b19133da7186c64ab/cedar-drt) | 2, 3, 7 | Compare decisions with executable Lean semantics and [check actual fuzz runs](https://github.com/cedar-policy/cedar-spec/blob/031ba9512ee863f709a3497b19133da7186c64ab/cedar-drt/smoke_fuzz.py). | Independent semantics require maintenance. Agreement covers sampled inputs only. | A2 permission precedence and approval rules |
| R03 · [Wasmtime](https://github.com/bytecodealliance/wasmtime/blob/2984ebe33cde25d67ea118063785fd101690c13b/crates/fuzzing/src/generators/api.rs) | 5, 6, 7 | Generate operations from available resources and [execute them separately](https://github.com/bytecodealliance/wasmtime/blob/2984ebe33cde25d67ea118063785fd101690c13b/crates/fuzzing/src/oracles/api.rs). | New APIs can lack generators. An operation can be generated and skipped during execution. | A1 RuntimeClient and B MCP resource lifetimes |
| R04 · [TigerBeetle](https://github.com/tigerbeetle/tigerbeetle/blob/aea893f0298328321d57015d84717082358c2d2d/src/state_machine/auditor.zig) | 3, 5 | Audit conservation and ownership across generated histories using separately observed facts. | A shadow implementation can duplicate a production mistake. Keep the auditor focused on invariants. | A2 Goal consumption and C2 settlement receipts |
| R05 · [Turso](https://github.com/tursodatabase/turso/blob/8f48234efdc304a38ef53735082b6666cbe9221c/testing/simulator/generation/plan.rs) | 5, 6, 8 | Generate faults from live transaction state and retain the failing plan for replay. | A workload can exclude the relevant storage mode or never reach a checkpoint. Record actual fault exposure. | C2 SQLite recovery and C3 disconnects |

#### Verified control logic and bounded exploration

vHarness motivates separating critical decisions from external effects. These projects illustrate how to select a narrow verification target and retain evidence for the surrounding system.

| Reference | Principles | Practice to evaluate | Limit or failure mode | rustX application |
|---|---|---|---|---|
| R06 · [s2n-quic](https://github.com/aws/s2n-quic/blob/21651ab57b6030b52120c57754f3425a88ee9fb6/common/s2n-codec/src/decoder/checked_range.rs) | 1, 4, 8 | Share a property between ordinary Rust tests and bounded Kani verification. | Input constraints and unwind bounds still determine proof scope. | A3 frame lengths and decoder bounds |
| R07 · [Tokio](https://github.com/tokio-rs/tokio/blob/1aa0232aa3d476e65c2de473a59912fdce2a6b83/tokio/src/sync/tests/loom_semaphore_batch.rs) | 1, 4, 8 | Isolate small synchronization kernels for Loom and [budget exploration separately](https://github.com/tokio-rs/tokio/blob/1aa0232aa3d476e65c2de473a59912fdce2a6b83/.github/workflows/loom.yml). | Uninstrumented operations escape exploration. Retain native synchronization tests. | C1 cancellation gates and workflow latches |
| R08 · [Anvil](https://github.com/anvil-verifier/anvil/blob/15a43463a4529f8e2326705bcbb7b8e5b640344a/src/controllers/vstatefulset_controller/exec/validation.rs) | 2, 4, 7 | Prove that a production admission decision agrees with its specification for both acceptance and rejection. | Trusted external conversions and callers remain separate obligations. | A2 Goal admission and B workflow control |
| R09 · [Vest](https://github.com/secure-foundations/vest/blob/943e85296e0139d0f1973ca49f5957362dd7e7bc/.github/workflows/ci.yml#L199-L285) | 1, 7, 8 | Pin Verus and run proof jobs for distinct build features alongside behavior tests. | A passing feature configuration says little about omitted targets or weakened contracts. | A3 codecs and D2 proof jobs |

#### Verification integrity and application coverage

FuzzTLA motivates checking the checker. This extends to proof inventories, generated schedules, and UI discovery. The following projects illustrate complementary practices at those boundaries.

| Reference | Principles | Practice to evaluate | Limit or failure mode | rustX application |
|---|---|---|---|---|
| R10 · [verify-rust-std](https://github.com/model-checking/verify-rust-std/blob/583ec8f9c7766fcd435cc62d2a89f1fb235d1afe/.github/workflows/kani-metrics.yml) | 1, 7 | Track progress by verifier and retain [negative checks](https://github.com/model-checking/verify-rust-std/blob/583ec8f9c7766fcd435cc62d2a89f1fb235d1afe/.github/workflows/verifast-negative.yml). | Aggregate counts can hide a missing target or a weaker property. | D2 proof inventories and toolchain upgrades |
| R11 · [Zed / GPUI](https://github.com/zed-industries/zed/blob/51241d4560e98778bbf56a645655652b45993e96/crates/collab/tests/integration/random_project_collaboration_tests.rs) | 5, 6, 7 | Generate application actions under a [controlled scheduler](https://github.com/zed-industries/gpui/blob/ae352876787d0f3ec39592b7ba8fc6186eb4700e/crates/gpui_scheduler/src/test_scheduler.rs) and check state at stable points. | Replaying actions alone may change task order. Preserve relevant scheduling and external inputs. | B async coordination and D1 session views |
| R12 · [egui](https://github.com/emilk/egui/blob/74e4dac7ac472446af76e8e6ec85581bb777fdfb/crates/egui_kittest/src/accessibility.rs) | 5, 6, 7 | Traverse the accessibility tree and apply shared checks to discovered controls. | An absent required control cannot be discovered by traversal. Check its presence independently. | D1 Web Console controls and keyboard navigation |

### Tier 3 — Supplementary references

Consult these projects when a pilot encounters the corresponding problem.

- **Refinement and proof scope.** [seL4](https://github.com/seL4/l4v) for refinement across abstraction levels, [FreeRTOS](https://github.com/FreeRTOS/FreeRTOS-Kernel) for assumptions and exclusions, and [s2n-tls](https://github.com/aws/s2n-tls) for reusable proof harnesses.
- **System simulation.** [FoundationDB](https://github.com/apple/foundationdb) for deterministic fault exploration and [RisingWave](https://github.com/risingwavelabs/risingwave) for separating short PR runs from larger scheduled campaigns.
- **Discovery and traceability.** [Schemathesis](https://github.com/schemathesis/schemathesis) for deriving resource dependencies from API schemas and [Ferrocene](https://github.com/ferrocene/ferrocene) for tracing requirements to executed evidence.
- **Presentation.** [Ratatui](https://github.com/ratatui/ratatui) for terminal buffer assertions, [Adobe React Spectrum](https://github.com/adobe/react-spectrum) for separating behavior and visual checks, and [Storybook Test Runner](https://github.com/storybookjs/test-runner) for component discovery and skip handling.

## 11. Open decisions

Record approvals in the reviewed rollout change before enforcement.

| Decision | Proposed default | Approval needed |
|---|---|---|
| Layer responsibilities | Confirm L1–L5 and cross-layer diagnostics in §3. | Architecture and CI owners |
| Module tools | Review the proposed module rows, independent PBT and fuzz entry points, and the use of PICT only for expensive products. | Domain and CI owners |
| Formal scope | Confirm the five P0 alignments, the Loom gate pilot and the single Verus predicate. Review additional targets individually. | Architecture and domain owners |
| Scope | Endorse module assignments, including UI and architecture checks. Name independent reviewers for changes to contracts and trust. | Architecture and domain owners |
| Proof toolchain | Require production isolation. Try a Rust 1.100.0-compatible Verus release first. | Rust and CI owners for any second toolchain |
| Promotion budget | Adopt the [phase 2 thresholds](rustx-verification-implementation.md#phase-2--integrate-and-compare) and scoped TypeScript memory limit. | CI and affected domain owners |
| Platform gap | Set an owner, scope, expiry and restoration date for macOS. | Release and platform owners |
| Enforcement | Approve the first required set, protected baseline and review mechanism before retiring coverage. | Maintainers and independent architecture reviewer |
