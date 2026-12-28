# Contact a local session

[Issue 753](https://github.com/Caismis/rustX/issues/753) adds direct messaging and recent final answers between ordinary local sessions. [PR 754](https://github.com/Caismis/rustX/pull/754) supplied the base at 8bdf768c3.

## Browser evidence

The production Web Console connected to an isolated App Server with a fake provider and two temporary workspaces. All names, messages and addresses are synthetic. Playwright 1.63 ran at 1280 and 390 pixels. The menu comparison uses the same fixture on the base and the updated build. The remaining screenshots show the new interactions.

| Interaction | Desktop | Narrow |
| --- | --- | --- |
| Session menu before | [1280](before1280.png) | [390](before390.png) |
| Session menu after | [1280](after1280.png) | [390](after390.png) |
| Session details, open by default | [1280](details1280.png) | [390](details390.png) |
| Replies only, no Open source action | [1280](restricted1280.png) | [390](restricted390.png) |
| Reply to the identified conversation | [1280](reply1280.png) | [390](reply390.png) |
| Message from an open source | [1280](open1280.png) | [390](open390.png) |

The browser test in web-console/test/e2e/peer-session.spec.ts checks keyboard focus after the switch changes, Escape back to the menu trigger, a single reply submission and navigation back to the exact source. The native status check distinguishes a return opportunity from authority to open history.

## Interrogate

The reviewers tried to make a prior message address the wrong conversation, to spend a reply twice, to expose protected text or to make the interface misrepresent a delivery. Review ran in detached copies of the branch. The two native reviewers independently reproduced the same stale receipt with the actual target and sender SQL. The history reviewer reported that finding before its run ended early. The UI reviewer used jsdom and terminal component tests. I repeated all five reports and grouped the two matching reports into one fix. No reported finding was discarded.

| Probe during review | Observed | Regression check |
| --- | --- | --- |
| python3 receipt.py and python3 check_steer.py in the separate native copies | The target changed from steered to queued. Replaying the sender record still returned steered. | peer_input_falls_back_once_and_remains_delegated checks the target. peer_reply_only_hides_answers_and_spends_oldest_first checks replay against an older sender receipt. |
| vitest run --config audit.config.ts test/audit.test.tsx | Collapsing a message replaced the uncertain outcome with Reply. | Pending and uncertain state stays with the client and the exact inbound message. |
| Same Web test, toggle with Space | Focus left the switch for the dialog close control or document body. | The switch keeps focus on update. |
| vitest run test/audit.test.ts in TUI | A two-sender queue showed only the first address. | Both senders appear in the terminal fixture. |

The UI probes passed after applying the fixes to their isolated copies. The permanent client cases are in web-console/test/peer-session.test.tsx and tui/test/transcript.test.ts.

## Failure controls

Two local mutations ran only in a detached test copy. The first allowed a pending spend to release its reservation. The process-exit test stopped with “pending spend was released without evidence”. The second allowed a reply contact through Directory::readable. Two tests stopped with “reply grants cannot read” and “a return opportunity cannot reveal protected answers”. The latter test first proves the open target is readable so an unrelated unavailable response cannot satisfy the assertion. The restored implementation passes both checks.

The process test terminates the sending process after reservation and again after target acceptance, before sender settlement. The tests use separate catalog and inbox databases. Only the case with proven non-delivery permits a new spend. The other case returns the original receipt. The history check closes and reopens the inbox during a read and withholds the stale observation.

## Reproduction

Use the repository toolchains and set TLC_JAR and LEAN_BIN. The native suites require the local product binaries and the provider emulator. Browser verification uses the pinned Playwright image.

```sh
python3 test-support/verify_lifecycles.py
python3 test-support/prepare_native_tests.py -- cargo test --locked --all-features -p rustx --lib --test process --test contracts --test tools --test conformance --no-run
cargo test --locked --all-features -p rustx --lib -- peer_ session_methods_ fleet_tools_follow_root_routes supports_elevation_tracks_the_kind_matrix
cargo test --locked -p rustx-durable --lib
cargo test --locked --all-features -p rustx --test contracts
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets --all-features -- -D warnings
python3 -m unittest discover -s test-support
pnpm --dir protocol/app-server typecheck
pnpm --dir web-console exec vitest run test/peer-session.test.tsx test/session-product.test.tsx test/cold-session-navigation.test.tsx test/fleet-resources.test.tsx
pnpm --dir web-console typecheck
pnpm --dir web-console lint
pnpm --dir tui typecheck
pnpm --dir tui test
```

## Design review

The Web and terminal clients keep the existing session surface. The Web details view explains the default access across local workspaces and the effect on unrelated answers next to a single Replies only switch. The transcript shows who sent the message and its delivery state. Reply and Open source follow the current server permissions. On a narrow screen the state stays visible and the address is shortened. Keyboard focus stays on the switch when the response arrives. The clients use the existing theme, controls, and localized labels.

## Observed checks

- The current native build passed 25 filtered tests including two end-to-end provider emulator cases. A separate run passed 229 tests covering model adapters, tools, permission checks, admission and Fleet. These are filtered runs with overlapping coverage.
- Durable storage passed 655 tests. The separate wall-clock fork benchmark was ignored by the runner. The protocol contract suite passed 36 tests. The explicit Code Mode permissions run passed 36 process tests. Additional filters passed 17 process, 9 tool and 9 conformance tests.
- RecoveryComposition covered 528 distinct TLC states and rejected 21 mutants across TLA+ and Lean. The test-support suite passed 46 tests.
- Web Console passed 312 tests in 15 files, lint, localization checks, type checking and a production build. The browser test passed again on the final server build. The terminal passed 1,464 tests and skipped one macOS case on Linux. The client and protocol type checks passed. Regenerating the protocol produced the same artifacts.
- A first emulator run showed that canonical inputs missed the origin hint already exercised by projected inputs. The model adapters now add it for both paths. The two-session emulator tests passed on the restored test copy and the main development build.
- The protocol contract run caught an old version number in lifecycle documentation. The corrected suite passed. One terminal WebSocket admission test initially failed. The isolated case and the full terminal rerun passed.
- The initial lifecycle run passed its 141 Rust tests, but the witness counter could not parse the interrupted line for the process-exit case. The child harness now captures its output and shows it if the exit code is wrong. The witness checks themselves are unchanged.
- The complete lifecycle rerun passed paired TLA+ and Lean checks, verified all 141 Rust witnesses and passed 50 Web lifecycle tests. Rust formatting and workspace Clippy passed for default and all features with warnings denied.

The tests use synthetic data and provider emulation. They do not establish behavior with live external providers or cover the entire repository CI matrix.
