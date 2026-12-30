# Repository guidelines

Read [DESIGN.md](DESIGN.md) before changing product UI or interaction behavior.

- Remove obsolete paths without compatibility layers, fallbacks or migrations.
- Build the simplest working end-to-end change. Keep each layer usable, separate concerns and avoid temporary designs or speculative configuration.
- Study established products first. Check existing dependency docs and types before adding packages or implementing common functionality. Prefer maintained libraries when they simplify the design or improve reliability.
- After relevant checks pass, commit and push to the corresponding remote branch.
- Review changes and run relevant local checks before merging into your own intermediate branch. CI is optional there.
- Monitor PRs with a background listener that reports failures and completion. Inspect CI only on failure or after 30 minutes without a message. Keep routine polling and unchanged output inside the listener.

| Rule | Enforcement |
| --- | --- |
| Merge into `main` only with passing CI on the current head | [Merge verification](.github/scripts/verification.py) |
| Keep capacity evidence tied to unique declarations and tests | [Ledger checks](test-support/test_capacity_ledger.py) |
| Require TLA+ models, declared Lean proofs and lifecycle witnesses in FULL | [Model runner](test-support/verify_lifecycles.py) and [formal checks](test-support/test_formal_skills.py) |
| Keep test instrumentation out of default builds | [Cargo graph check](test-support/test_production_features.py) |
| Declare settings hook dependencies and review new effects | [Biome](web-console/biome.json) and [effect checks](web-console/scripts/effects.ts) |
| Keep shared visual roles, body theme and modal behavior with their owners | [Design lint](web-console/scripts/design.ts) and [Biome accessibility rules](web-console/biome.json) |
| Preserve keyboard focus, contrast and reduced motion | [Keyboard lint](web-console/scripts/keyboard.ts) and [presentation checks](web-console/test/e2e/design.spec.ts) |
| Use terminal roles for status colors | [TUI theme exports](tui/src/ui/theme.ts) and TypeScript |
