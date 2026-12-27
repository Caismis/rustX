---
name: verify-settings-reset
description: Verify workspace reset dispatch, mixed outcomes and reread barriers in the settings UI.
---

Run `python3 test-support/verify_lifecycles.py SettingsReset` with TLC 1.8.0 and Lean 4.19.0. Run `pnpm --dir web-console exec vitest run test/settings.test.tsx` for the UI witnesses.

The model covers one confirmed batch of two independent overrides. `Dispatch` corresponds to `submitItem`, `Settle` to the queue effect and `Retry` to `retryModuleReset` in `forms/bridge.tsx`. Each acknowledgement, rejection, conflict or unknown result blocks further dispatch until the target adopts an authoritative read. For a commit, a read carrying the committed revision also qualifies. The mixed-result tests hold that read open and exercise both outcome orders. Review ends this batch. A fresh user confirmation starts another. Lean checks retry selection for arbitrary lists. Neither proof establishes network progress.

The project observation also covers a ready, absent, invalid, paused or unreadable override. Only absence allows the User definition to become effective. The `ShadowSafety` invariant and `shadow_safety` theorem pair with the native launch, discovery, pause and restore witnesses registered in `test-support/verify_lifecycles.py`.
