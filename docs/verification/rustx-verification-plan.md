# rustX Verification Plan v2.0

[Implementation design](rustx-verification-implementation.md) · [Interactive module matrix](rustx-verification-matrix.html) · [Matrix image](rustx-verification-matrix.png)

**Humans approve requirements and architecture. AI implements them. Machines check whether the implementation conforms to what was approved.**

This plan covers production behavior, interfaces, architecture and system invariants. Product validation and agent task quality belong to evaluation. The matrix describes the full target for 32 module groups. Its baseline is `37dc3e658`. The changes below are planned work.

## What changes

Keep the existing static checks and executable suites. Put most new work into generating inputs, histories, event orders and fault locations. Use formal methods for compact, stable decisions and protocols where errors carry high consequences. Add five tools across the repository.

| Layer | Responsibility | Existing foundation | Additions |
|---|---|---|---|
| L1 · Static checks | Types, dependencies, ownership boundaries and design rules | rustc, Clippy, TypeScript, Biome and repository checks | None |
| L2 · Executable checks | Examples, historical regressions, integrations and real system effects | Cargo Test, Tokio, Vitest, Node Test, Playwright and existing fixtures | None |
| L3 · Generated checks | Explore combinations, histories, faults and malformed inputs | Standard-library enumeration and existing execution environments | Proptest, fast-check, cargo-fuzz |
| L4 · Bounded checks | Explore protocol states and local synchronization schedules within explicit bounds | TLA+ and TLC | Loom |
| L5 · Proofs | Establish general mathematical properties and prove selected Rust decisions | Lean | Verus |

A module uses the layers needed for its guarantees. For example, the execution state machine has five reachable states and six operations at the baseline. Traversing all 30 pairs checks its local transition rules cheaply. A Goal round spans a runtime, a transaction and recovery. It needs several kinds of evidence.

## How teams divide the work

| Responsibility | What machines explore | What establishes correctness |
|---|---|---|
| Decisions, lifecycles and protocols | Enumerated choices, typed values, stateful operations and byte streams | Independent admission rules, required effects, unchanged fields and protocol examples |
| Agent and workflow orchestration | Completion order, cancellation, retries and injected failures through controlled Tokio execution | Actual provider input, tool identity, committed order and terminal outcome |
| Concurrency, durability and system boundaries | Lock interleavings, competing connections, process death, partial I/O and reconnects | Ownership, committed facts, fresh reads and physical cleanup in the relevant environment |
| Clients and architecture | Event histories, accessible controls, terminal dimensions and configuration variants | Required controls, user-visible state, independent visual references and existing structural rules |

Each invariant has one authoritative owner. Adjacent layers check the handoff. A caller must supply the assumptions a decision relies on, and an adapter must carry the result through to the required external effect. Keep actual SQLite, process, network and browser checks wherever those systems determine the outcome.

## How verification evolves with the code

1. **Keep one production implementation.** Execute the real transition or decision. Limit an independent model to the protocol or mathematical property it needs to express.
2. **Keep the expectation independent.** Derive it from the approved requirement. Check when an operation must succeed, when it must fail, what changes and what must stay unchanged. Include an example that actually reaches the consequential behavior.
3. **Generate routine variation.** Prefer enumeration for small finite spaces. Derive operations and values from production types and interfaces where possible. Use real resources and current identities to construct valid histories. Include stale and invalid cases deliberately.
4. **Deliver missing access with the change.** A new operation should inherit applicable properties automatically. Use exhaustive matching to expose missing cases. Add domain-specific boundaries, observations and expected effects locally when types alone cannot express them.
5. **Keep maintenance proportional to new semantics.** Reuse existing checks when they already cover a change. Save minimized failures for replay. Preserve a hand-written case when it contributes an independent expectation, a real boundary or a regression that generation cannot reliably reproduce.

Production code, properties and a small harness live with the owning module. The harness chooses inputs, drives the implementation and checks observations. These responsibilities can vary independently. Use existing suites and ordinary language constructs. No central contract registry, scenario language or parallel runtime is required.

## Full formal scope

| Method | Target | Boundary |
|---|---|---|
| TLA+ / TLC | **29 models** | Keep 25 paired lifecycle models and the two standalone Fleet models. Add `GoalLifecycle` and `ExecutionTransport`. |
| Lean | **27 companions** | Keep the 25 existing companions. Prove Goal charge conservation and stale connection exclusion for the two new protocols. |
| Verus | **5 module groups** | Agent retry decisions, Goal admission and revision, workflow charging, context coverage, image and response budgets |
| Loom | **3 synchronization targets** | `ProcessSignal` arbitration, `WorkflowOutputLatch` settlement and Subagent resume activity observation |
| Automatic trace alignment | **5 protocols** | `AgentLoop`, `FleetLanes`, `BackgroundJob`, `GoalLifecycle` and `ExecutionTransport` |

The [implementation design](rustx-verification-implementation.md) defines the exact boundaries. The [matrix](rustx-verification-matrix.html) maps each model and tool to its owner. The other protocols retain native behavior checks. A finite trace can establish agreement for an observed execution. General progress claims still depend on model assumptions.

### Example — one autonomous Goal round

A stale revision must never consume a round. An accepted round must consume exactly one, even after interruption and recovery.

- **L3** generates competing revisions, human input, budget boundaries and recovery histories against the real runtime and store. It checks the round number, consumption, pending message, journal and receipt after reopening.
- **L4** explores admission, interruption and adoption across crashes. The trace check binds those actions to the actual Goal reference and message identity.
- **L5** proves the local eligibility and arithmetic rules in Rust and conservation across abstract histories in Lean. The transaction tests establish whether the store actually commits those facts together.

## Three CI changes

The phases organize CI delivery. The scope above applies to the finished system throughout.

| Phase | Change | Completion condition |
|---|---|---|
| 1 · Preserve the baseline | Keep FAST, FULL and `Merge verification`. Reuse existing jobs, test inventories and reports. Record current checks, platform exclusions, elapsed time and runner minutes. | Representative FAST and FULL replays preserve existing merge decisions. The team can compare cost and coverage with the current suites. |
| 2 · Integrate the checks | Add generated tests to their owner suites, separate fuzz targets, bounded scheduling, the two protocol pairs, local trace comparisons and Rust proofs. Run the new work alongside existing tests. | The matrix assignments run in their intended environments. Failures can be reproduced and CI cost compared on the same revision. Resolve gaps before removing any existing check. |
| 3 · Enforce and consolidate | Wire required checks into selection, workflow dependencies and the merge gate together. Keep longer searches scheduled. Remove redundant examples only after comparing the behavior they protect. | The gate requires the selected checks on the reviewed revision. Historical failures, distinct diagnostics and real boundary coverage remain protected. Publish the cost comparison. |

There is no test deletion quota. If a replacement misses a behavior, retain the corresponding assertion. If it adds excessive cost, reduce redundant exploration or schedule deeper searches while keeping required regressions in the merge path.

## Assessing the upgrade

Judge v2.0 by the defects it catches, the work it saves during real changes and the cost of running it. Run the [comparative study](rustx-verification-implementation.md#comparative-study) within the three CI phases. Use the existing reports and targeted experiments. These experiments add no per-PR jobs.

| Phase | Deliverable | Decision |
|---|---|---|
| 1 · Baseline report | Refresh the inventory and CI measurements on the implementation baseline. Freeze the defect samples, evolution tasks, budgets and scoring rules. | Agree on what must be preserved and how to measure a gain before revealing held-out results. |
| 2 · Comparative study | Run both systems against the same faults, replay AI development tasks, measure automatic adaptation and isolate each tool’s contribution. | Identify lost checks, redundant examples and sources of cost. Keep independent acceptance cases hidden from implementers. |
| 3 · Final assessment | Repeat the comparison on the consolidated suite after removals. Include observed PR costs, remaining gaps and the revisions and commands needed to reproduce results. | Confirm preservation, report gains and trade-offs, and restore any lost protection. |

**Required for acceptance.** Retain detection of every known high-severity defect caught by the baseline and every distinct failure protected by a retired assertion. Reproduce every critical counterexample. A missing observation or an unresolved failure leaves the affected decision open. Cost savings cannot compensate for lost protection.

**Targets to calibrate in Phase 1.** Freeze the final comparison thresholds before running the held-out study. These are engineering targets for the upgrade, independent of the merge gate.

| Dimension | Target relative to the baseline |
|---|---|
| Defect detection | Higher detection on independent samples and a lower share of CI-passing implementations that fail hidden acceptance, with statistical support for both claims |
| Automation | At least 60% fewer new hand-written scenarios per comparable business change |
| Evolvability | Most evolution tasks reach the required behavior and detection by V2, without new hand-written scenarios |
| Maintenance | At least 30% less verification code churn and 20% fewer verification-related AI tokens per comparable change |
| CI economics | No increase in median wall time, median runner minutes or flaky rate. Report tail latency and scheduled search costs separately. |

## Evidence behind the choices

At `fe465d2e6`, a repository inventory counted 15,073 test declarations. State, decision, wire and projection checks accounted for 8,151. In eight local experiments, generated checks detected 42 of the 48 injected faults found by existing tests and 35 additional faults. Six faults were unique to existing checks. These selected samples support comparing individual assertions before retirement. They cannot predict a deletion rate or CI savings.

At `37dc3e658`, direct Verus experiments covered the production bodies of `GoalSnapshot::can_continue` and `ImageRequestBudget::intersect`. Other proposed Rust proofs still require implementation. A separate TLC experiment accepted six legal synthetic sequences and rejected six illegal ones across three existing protocols. Production trace collection remains part of the plan.

## References

[Adiom’s Dsync report](https://adiom.io/post/formal-verification-ai-generated-code) discusses assumptions at database boundaries. [vHarness, sections 5–7](https://arxiv.org/pdf/2612.20556v1) illustrates the split between verified decisions and host effects. [Who Checks the Model Checkers](https://arxiv.org/pdf/2612.06013) documents limits of model checking tools.

The following pinned examples illustrate individual engineering choices.

- [Microsoft CCF](https://github.com/microsoft/CCF/blob/717614f577aaa256a6b7cc566348fef9810d092c/lean/AGENT.md) · Independent properties and witnesses
- [Cedar](https://github.com/cedar-policy/cedar-spec/tree/031ba9512ee863f709a3497b19133da7186c64ab/cedar-drt) · Differential testing
- [Wasmtime](https://github.com/bytecodealliance/wasmtime/blob/2984ebe33cde25d67ea118063785fd101690c13b/crates/fuzzing/src/generators/api.rs) · Stateful input generation
- [TigerBeetle](https://github.com/tigerbeetle/tigerbeetle/blob/aea893f0298328321d57015d84717082358c2d2d/src/state_machine/auditor.zig) · Operation discovery
- [Turso](https://github.com/tursodatabase/turso/blob/8f48234efdc304a38ef53735082b6666cbe9221c/testing/simulator/generation/plan.rs) · History generation
- [s2n-quic](https://github.com/aws/s2n-quic/blob/21651ab57b6030b52120c57754f3425a88ee9fb6/common/s2n-codec/src/decoder/checked_range.rs) · Shared executable properties
- [Tokio](https://github.com/tokio-rs/tokio/blob/1aa0232aa3d476e65c2de473a59912fdce2a6b83/tokio/src/sync/tests/loom_semaphore_batch.rs) · Bounded scheduling
- [Anvil](https://github.com/anvil-verifier/anvil/blob/15a43463a4529f8e2326705bcbb7b8e5b640344a/src/controllers/vstatefulset_controller/exec/validation.rs) · Rust proof boundaries
- [Vest](https://github.com/secure-foundations/vest/blob/943e85296e0139d0f1973ca49f5957362dd7e7bc/.github/workflows/ci.yml#L199-L285) · Verus builds
- [verify-rust-std](https://github.com/model-checking/verify-rust-std/blob/583ec8f9c7766fcd435cc62d2a89f1fb235d1afe/.github/workflows/kani-metrics.yml) · Proof targets
- [Zed / GPUI](https://github.com/zed-industries/zed/blob/51241d4560e98778bbf56a645655652b45993e96/crates/collab/tests/integration/random_project_collaboration_tests.rs) · Controlled application schedules
- [egui](https://github.com/emilk/egui/blob/74e4dac7ac472446af76e8e6ec85581bb777fdfb/crates/egui_kittest/src/accessibility.rs) · Accessible control discovery
