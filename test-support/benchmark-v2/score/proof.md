# Proof on `lock`

These are repetition 1 of the four `lock` discovery cells in [the proof manifest](proof.json). They were scored with `aggregate.py proof.json --reps 1`. Repetition 2 has not run, so none of these verdicts counts as a score.

| Run | Status | Wall min | Runner min | Discovered | Ignored | Executed | Failed | Flags |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| [lock-base-discovery-clean-1](https://github.com/MiNisterPaX/rustX/actions/runs/52713934439) | fail | 34.7 | 85.4 | 6650 | 106 | 6650 | 1 |  |
| [lock-combined-discovery-clean-1](https://github.com/MiNisterPaX/rustX/actions/runs/52713955841) | pass | 30.4 | 61.7 | 6662 | 106 | 6662 | 0 |  |
| [lock-base-discovery-fault-1](https://github.com/MiNisterPaX/rustX/actions/runs/52720115774) | pass | 56.9 | 126.1 | 6650 | 106 | 6650 | 0 |  |
| [lock-combined-discovery-fault-1](https://github.com/MiNisterPaX/rustX/actions/runs/52720127828) | pass | 36.2 | 81.0 | 6662 | 106 | 6662 | 0 |  |

| Case | Arm | Mode | Clean | Fault | Fault-only failures | Detection |
| --- | --- | --- | --- | --- | --- | --- |
| lock | base | discovery | clean failed | no failure | - | not detected |
| lock | combined | discovery | clean passes | no failure | - | not detected |

The failure in the base clean run is `local_runtime::session_runtime_manager::tests::configuration::session_creation::skill_root_identity::held_host_attachment_timeout_releases_client_lock_and_allows_same_instance_recovery`, which failed `assert!(endpoint.control().is_none())`. The test file is identical in both arms, and the test passed in the other three runs, so a timing flake is the likely cause. Repetition 2 decides. Both fault runs passed every test, so neither arm detected the fault after the withholding.
