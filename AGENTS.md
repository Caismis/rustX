# Repository Guidelines

Read [DESIGN.md](DESIGN.md) before changing product UI or interaction behavior.

- Do not preserve backward compatibility. Remove obsolete paths instead of adding compatibility layers, fallbacks, or migrations.
- Choose the simplest implementation that fully meets the current requirements. Avoid speculative abstractions, configuration, and indirection.
- Grow the system in layers. Start from the smallest version that works end to end, and add each new capability on top of a product that already works. Never trade a working product for unfinished complexity.
- Keep components modular and concerns clearly separated.
- Prefer established, well-maintained libraries when they reduce overall complexity or improve reliability. Do not reimplement common functionality without a clear reason.
- Lean on the dependencies already in the project before writing your own implementation or adding packages. Do not assume a library lacks a capability without checking its documentation and types.
- Make architectural decisions for the long term. Do not accept a stopgap that only works for now and is meant to be replaced later.
- Study how established products solve the problem before designing a solution. Adopt their proven patterns and conventions rather than inventing an approach from scratch.
- After completing changes and passing the relevant checks, commit and push them to the corresponding remote branch.
- Require passing CI on the current PR head before merging into `main`. For a merge into your own intermediate branch, review the changes and run relevant local checks. You can merge without waiting for CI on that intermediate branch.
- When waiting for PR CI, use a background listener script instead of repeatedly polling from the agent. Have the script report failures and completion, and proactively inspect CI only when it reports a failure or after 30 minutes without a message. Keep routine polling and unchanged status output inside the script to avoid wasting tokens.
