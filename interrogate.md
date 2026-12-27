# Issue 750 review and verification

The intent is to let an Agent run a bounded shell with no Job grant. Only a direct background-capable caller can transfer a process on soft expiry. Scripts require an explicit background launch. Workflow Bash nodes must supply a deadline. An accepted Job stays observable with its original identity and wake policy.

## Interrogate

The first three Astra 6.3 medium reviewers received independent copies of the changes above #754. The role and IPC reviewer ended before producing evidence. The other two reviewers reported five failures. I reran each against the submitted snapshot before making corrections. A fourth Astra 6.3 medium reviewer tested the subsequent settlement changes and found one additional failure. All six findings reproduced and passed their probes after correction. No reported finding was dropped.

| Reviewer | Reproduction | Observed before the fix | Required result |
| --- | --- | --- | --- |
| B | Switch a provider tool named bash with path, command and timeout to the built-in selector, then check the saved workflow | The editor hid path but retained it in the literal. Workflow check rejected the node | Preserve command and 7200.001 seconds, omit unsupported fields |
| B | Run workflow check with timeout_seconds set to 0.00099999999999999999 | The invalid value was reported at the document root | Report block.nodes.shell.arguments.value.timeout_seconds |
| C | Confirm stop from a script receipt, then deliver an older running snapshot | Receipt showed Job stopped, panel showed running with Stop enabled | Keep both views at cancelled |
| C | Request stops for two live Jobs and return two accepted receipts | One pending label | Keep both Jobs stopping until confirmation |
| C | Read completed output, interrupt the status read and deliver an old checkpoint | State reverted to running | Keep succeeded and retain the output |
| D | Delay the first Client process query by 650 ms during direct promotion | Applying the optional preview timeout to the state check lost the only handoff opportunity. The fixture timed out after 120 seconds | Keep the state check cancellable through the transport deadline. Transfer the live shell once and retain exit 7 |

Reproduce in the retained test suites with these commands after preparing the repository dependencies.

```sh
pnpm --dir web-console exec vitest run test/workflow-tool-catalog.test.ts test/background-jobs.test.tsx test/background-presentation.test.tsx
cargo test --locked --all-features -p rustx --lib fixed_bash_lossy_yaml tools::background::tests::contract
```

The installed process test also reproduced ReadCutExpired on session/checkpoint after a successful failure_only Job. SQLite had advanced the pending revision while collecting a silent completion. The native batch now includes the pending snapshot at that same revision. It still sends no completion wake.

## Follow-up verification

- The installed 64 MiB fixture exceeded the 16-exchange limit twice in ten local runs. Unchanged file work was accompanied by status requests every 20 ms. Doubling the interval from 20 ms through 160 ms allows four polls across 300 ms while retaining the first fast check. All 20 repeats used 13 to 16 exchanges without changing the limits. Cancellation has its own relay.
- The direct path checks the Client again at the deadline. In `client_exit_before_the_next_poll_cannot_be_promoted`, the real Client reaped the shell while the Server clock was paused. Twenty runs retained exit 7 with no Job or pending wake.
- For review D, a local Linux transport probe delayed only the first Query send in `cancelling_after_transfer_preserves_the_same_shell_write_and_exit`. The original 500 ms cutoff caused `Elapsed(())` after 120.70 s. With the cutoff confined to the preview, both the tracing and delay-only probes passed. The probes were external to the product. The retained test controls the shell and ownership gate.
- The 146 focused native tests passed. The earlier Client lock failure did not reproduce in that test locally. Four different lock-related tests failed during a parallel run. All 361 enabled Client binary tests passed serially. The Client library passed 67 tests.
- The four desktop and mobile message-refresh cases passed after retaining complete Job output while a newer read is pending.

## Native verification

The tests use synthetic workspaces, fake model responses and real supervised processes. The installed tests use the local debug products in the release directory layout.

| Scenario | Observed |
| --- | --- |
| Direct background Bash at the ownership boundary | One shell and one output stream. A transfer produced one Job and preserved the same PID through exit 7. Reading output succeeded and the command still reported 7. Exit, cancellation or loss of the grant before transfer left zero Jobs. |
| Foreground-only child | A normal call ran with no Job routes. Background fields, mode and a promotion request were rejected before the marker could be written. A timeout reaped the shell and its descendant and left zero Jobs. |
| Root script with a 0.8 second command | One shell and one descendant, a timed_out receipt and zero Jobs. The shared socket closed. The native fixture also checked both PIDs and zero pending notices. |
| Detached script Job | One handle remained accessible after return, a throw following native commits, truncation, cancellation and observation expiry. The 0.1 second read timed out and a 1.5 second script expiry left the Job running. Releasing the command completed the original Job. |
| Successful failure_only through direct and script calls | One command and one Job per entry, zero additional model requests. List, trace and repeated checkpoint observations converged without cursor regression or replay. |
| Exit 0 and exit 7 | Each launch produced one Job. The numbers of idle wake items for success and failure were 1 and 1 for continue, 0 and 1 for failure_only, and 0 and 0 for record_only. Separate reminder tests cover service, expected_wait and unchanged progress. |
| Built-in workflow Bash | The controlled clock preserved 300 seconds past 120. Explicit 120 or 60 second host limits and a 45 second parent limit won when earlier. A physical short deadline settled the process tree with no automatic retry or Job. |
| Workflow Agent | Child ownership and reactivation tests restricted supervision to the owning activation and Root. Job drain left unrelated work running. |

### Negative controls

I built a separate source snapshot with automatic script promotion enabled and the foreground Job-control requirement restored. The script test failed with an unexpected Job, handle 1000 and reason foreground_timeout. The child launch failed with missing job_list. Both original tests passed on the unchanged product.

### Local commands

```sh
python3 test-support/verify_lifecycles.py BashPromotion BackgroundJob ExecutionOwnership SubagentLifecycle
python3 test-support/prepare_native_tests.py -- cargo test --all-features --locked -p rustx --lib --test tools --test subagent --test process --test contracts --test conformance --no-run
cargo test --locked --all-features -p rustx --lib fixed_bash job_custody tools::background::tests::contract boundary_suites::background::text_spill
cargo test --locked --all-features -p rustx --test process -- --ignored app_server::installed_code_mode app_server::code_mode_permissions --test-threads=2
pnpm --dir web-console typecheck
pnpm --dir web-console lint
pnpm --dir web-console exec vitest run --maxWorkers=4
pnpm --dir tui typecheck
pnpm --dir tui test
```

The installed run requires RUSTX_INSTALLED_PRODUCTS and the provider emulator. Local debug runs covered Linux. The long limits used a controlled clock. The listener and CI cover the proposed branch independently.

### Results on the proposed change

* The paired check verified 36 Rust witnesses. The focused run passed 40 tests. The full local library pass began during development and initially failed 13 cases. All 13 passed on targeted reruns after staging the matching binaries, updating fixtures and rebuilding the two generated wire codecs.
* The installed suite passed 34 tests. Standard process, subagent, tool, contract and conformance runs passed 112, 49, 137, 36 and 60 tests respectively. The three supporting crates passed 473 unit tests.
* Web passed 5,983 tests with six skips. All six scoped browser cases passed. The TUI passed 1,458 with one skip. The five review probes passed after corrections. The CLI still rejects the lossy duration and now identifies its field.
* Both Clippy feature sets, formatting, documentation, contract regeneration, Web design, keyboard, provenance and type checks passed.
