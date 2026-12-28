# rustX product design

Read this contract before changing product UI. It supersedes the general visual rules in #303. [Repository policy](docs/repository-policy.md) governs contributions. Native contracts govern execution, configuration, and history.

## Authority

Use [coss UI components](https://coss.com/ui/docs) and [styling](https://coss.com/ui/docs/styling) at [11f4620946e5fb0e2c12a815388ccdf5b3120dd0](https://github.com/cosscom/ui/tree/11f4620946e5fb0e2c12a815388ccdf5b3120dd0/packages/ui/src). Use its defaults for ordinary controls, states, and neutral surfaces. The two theme choices specific to rustX are DeepSeek Blue and the font families below. Keep the rustX mark, Lucide icons, and recognizable provider and resource artwork.

The Harness conversation composition defines message alignment, turn grouping, reasoning disclosure, tool results, and the composer. Preserve these relationships. Workbenches may lay out their own panels and render specialized content. Both use the same ordinary controls as Settings.

Paths below start at `web-console/src` unless specified otherwise.

| Owner | Responsibility |
| --- | --- |
| `components/ui/coss.css`, `components/ui/` | Define semantic colors, radii, movement, and generic controls once. Use the body theme for portals too. Never install a palette on a page or portal wrapper. |
| `presentation/theme/`, `presentation/primitives/` | Register local fonts and global text defaults. Compose controls for a specific behavior such as a dialog with focus return. Avoid wrapper variants that change generic geometry or paint. |
| `presentation/` | Render props, handle gestures, and keep transient disclosure, measurement, and focus state. No networking, storage, or configuration resolution. |
| `app/`, `bindings/`, `workspaces/` | Bind the committed route, project authoritative facts, retain permitted local preferences and drafts, and dispatch typed actions through existing owners. |
| Client and native services | Own identity, observation, configuration precedence, revisions, history order, and settlement. A theme change, font load, or visual remount must never send, attach, cancel, detach, or write. |

## Visual roles

Use the following pairs in both the Web Console and its WebViews. Neutral numbers refer to Tailwind's neutral palette. Percentage overlays use black on light backgrounds and white on dark backgrounds.

| Role | Light | Dark |
| --- | --- | --- |
| Page and text | White, neutral 800 | Neutral 950 mixed with 4% white, neutral 100 |
| Card and popover | White | Page with 2% and 4% white respectively |
| Muted area and neutral hover | 4% overlay | 4% overlay |
| Divider and input edge | 8% and 10% | 6% and 8% |
| Primary and ink | `#386ce0`, white | `#679efe`, `#0f1115` |
| Link and selected text | `#2353be` | `#93beff` |
| Selection fill | `#4176e6` at 10% | `#679efe` at 18% |
| Focus ring | `#386ce0` | `#679efe` |
| Error, warning, success text | Red, amber, emerald 700 | Red, amber, emerald 400 |

Use a 1px border and the component's own shadow. Keep dividers quiet. Where the outline alone identifies a control, strengthen it to 3:1. Use red 600 or darker behind white destructive labels. Preserve contrast on hover and press. Pair state colors with text or a named icon. Reserve stronger elevation for floating content. Follow the 4px spacing scale, with 4 to 8px inside a group, 12 to 16px between fields, and 24px between sections. Use coss radii of 6, 8, 10, and 14px at a 16px root. Use the default button height of 36px, 32px from 640px, and the small variant of 32px and 28px respectively. Pair 16px icons with normal controls and 14px icons with small ones. Keep the upstream control transitions. Limit custom panel entrances to 200ms. Under reduced motion, remove movement, shimmer, and animated scrolling. Keep state text visible.

Use **MiSans** for headings, labels, prose, and rendered Markdown. Set ordinary UI at 14px with 20 to 21px lines and weight 400. Use 500 for labels, 600 for headings at 16 to 20px with 24 to 28px lines, and at least 12px with 16px lines for supporting text. Use the conversation reading preference for prose, with at least 1.5 line spacing. Use **JetBrains Mono** at 13 to 14px with roughly 1.5 line spacing for code, commands, paths, identifiers, structured data, diffs, editors, and the Web terminal. Preserve the terminal cell grid. Refit measured views after fonts load without restarting sessions.

Serve unmodified font assets locally with swap rendering. Use MiSans for Chinese glyphs missing in code, then platform script and emoji fallback. Do not subset dynamic content or fetch fonts from another origin. Preserve text size, appearance, and accessibility preferences. The native TUI uses the user's external terminal font and supported colors.

## Conversation message blocks

Use `presentation/agent/blockCss.ts` for message roles and `presentation/theme/typography.css` for their metrics. The table gives defaults at the 14px reading preference. Keep the same structure during streaming, settlement, replay, and theme changes.

| Content | Type and layout |
| --- | --- |
| User text and answers | Right-align one selection-colored bubble per message. Use 14/22px with at least 1.5 line spacing, 16px horizontal and 10px vertical padding. Cap the stack at the smaller of 70.2% of the reading column and 82% of available width. Wrap attachment tiles above it and keep actions below. |
| Assistant answer and refusal | Use the reading column without an outer card. Use 14/24px prose and the Markdown heading hierarchy. Leave 4px between visible process blocks and 12px where prose meets a block. Hidden reasoning consumes no space. |
| Reasoning, tools, questions, reviews, context, jobs, workflow and agent status | Use one quiet 13/24px row. Center a 14px glyph in a 16px slot, then leave 6px before the title. Separate the optional single-line preview with a 2px dot and 8px on either side. Truncate the preview before the title and keep status and actions reachable. |
| Expanded reasoning and annotations | Align compact 13/20px text with the title, with 4px above and below. Keep the active reasoning heading visible during scrolling. Use 13/18px captions for metadata and receipts. |
| Tool results and records | Start a single result surface 4px in from the column with 4px vertical margins. Keep commands, paths, diffs and structured output in 13/20px mono. Contain wide or long output locally. Place copy in the header and inspection after the result so neither covers evidence. |
| Progress and outcomes | Align live work with the process rows. Keep a stable timer area. Use a separate turn summary with a divider on settlement. Show stops, retries and errors in text, with a visible path to any details. |

The glyph, slot and title inset move by the reading size delta. Keep interactive rows at least 24px tall. Secondary type follows the reading preference one step below through 14px, stays at 13px for 15px, then tracks two steps below, with a 12px floor. Conversation tool code uses 11/16px mono independently of prose size, with an 18px minimum terminal row. Other code retains a 13px floor.

Use `DisclosureRow` for inline expansion. A plain row toggles with click, Enter or Space. Give links and accessory actions independent focus and keep them out of the toggle's button semantics. Preserve focus on collapse, expose expansion state and retain readable status with reduced motion. Step and turn groups own scroll restoration and reveal. Compaction owns its sticky checkpoint and retry history uses native details.

### Specialized results and inspectors

- **MCP** — Lead with the tool name and show the server in the preview. Resolve identity from the native catalog or recorded child source. Keep unidentified calls generic. In one expanded surface, label server and tool separately, then show arguments and results in their own scroll regions. Keep incomplete input readable, use collapsible trees for objects and arrays, and preserve text alongside returned data. A committed result replaces progress.
- **Parallel agents** — Put waiting tasks first in the live list, then running tasks. Count successful inactive root agents against all visible roots. Keep the task, current activity and tool count together in the child panel. Give each recorded agent its own receipt row and link to an available conversation. A wait timeout describes the wait. Only a recorded child outcome establishes completion.
- **Code Mode** — Keep the script status, elapsed time and child count on its disclosure. Give each child its own status, duration and expansion. On narrow screens, move child metadata below the row to preserve the width of the evidence. Keep source and output independently copyable.
- **Workflow runs** — Give the run name priority over counts. Keep status and the graph action available. In the read-only canvas, separate the graph, visit selection and inspection. Arrow keys move between visits. Activating an input or output tab loads that field. Moving focus across tabs alone must not fetch values.

Run `pnpm lint` in `web-console` for token, typography and disclosure ownership. The passing and failing examples live in `test/design-ownership.test.ts`. Use `test/e2e/chat-flow.spec.ts` for computed sizes, alignment and keyboard behavior, `chat-spacing.spec.ts` for ordering and spacing, and the Agent references for visual review.

## Components and layouts

- Use `components/ui/button` for commands. Give each action group one primary action. Use outline or ghost for secondary actions and destructive styling for a confirmed removal. Preserve a visible label for consequential actions.
- Pair `input`, `textarea`, `number-field`, and `select` with labels and field errors. Use a searchable list for long searches, `switch` for independent toggles, and `checkbox` or `radio-group` for form choices. Use `tabs` for peer views, `menu` for actions, and `collapsible` for optional detail.
- Use the shared modal for blocking decisions, `drawer` for temporary side panels, `popover` for anchored content, and `tooltip` for supplementary hints. Keep critical content reachable on touch and by keyboard.
- Use `badge` for short states, `alert` for persistent problems, and `toast` for transient feedback. Use `skeleton` or `spinner` with an accessible loading name while pending. Use `empty` with the next useful action after a successful empty read. Distinguish unavailable, failed, and unconfigured results.
- Use `presentation/catalog` for the title, actions, scope, filters, result feedback, and details. Use the resource catalog layout below for individually actionable resources. Use rows or `table` for comparing repeated fields. Align detail titles and actions at the top. Keep forms to a readable column, usually 40rem, inside flexible detail panels. Allow wider technical tables and canvases.
- Keep the primary rail and the committed destination visible. Below 1024px let workspace navigation overlay the conversation. At narrow widths wrap action groups, stack fields, and switch between panels where simultaneous views would obscure actions. Keep scrolling local to code, tables, timelines, and canvases. Keep Save, status, and recovery within reach.

### Resource catalogs

Subagents, Workflows, MCP servers, Plugins and Hooks share the same landing page design. Skills use the same components. Keep scope, authority, drafts and mutations with the existing feature owners. Use real scope or installation groups and preserve their ordering.

Manage plugin-provided skills, MCP servers, subagents, workflows and other bundled resources only in Plugins. Standalone catalogs exclude plugin resources from lists, counts and search results in every scope. Use native provenance to identify them. Keep the complete capability inventory for runtime selection and tool pickers.

| Element | Contract at the default text size |
| --- | --- |
| Page | Center a 768px content column. Use 32px side gutters and 36px top padding on desktop, 16px and 24px on phones. |
| Header | Use `CatalogHeader` with one 24/32px semibold title, a 240px search field, Refresh and a short New or Import action where supported. Keep the full resource-specific accessible name. Allow the controls to wrap. |
| Scope and filters | Place Workspace before Global and the optional workspace selector on the left. Align filters immediately before the grid/list switch on the right. Leave 32px before results. |
| Groups | Label owned groups Workspace or Global. Preserve inherited and category labels. Use a 16/24px semibold heading with a secondary count. Leave 16px before entries and 32px between groups. |
| Grid | Use two equal columns with a 40px gap when at least 720px is available. Use one column below that width. List view stays single-column with quiet dividers. |
| Entry | Use `CatalogItem` without a persistent outer frame. Center a 36px icon tile with a muted monochrome glyph, leave 12px before the text, then align independent controls at the trailing edge. A typical two-line row is 60px high with 8px between rows. |
| Text | Use a 14/20px semibold name and a 13/20px secondary summary separated by 4px. Truncate summaries first. Keep diagnostics and recovery actions readable as the row grows. |
| Details | Open the existing editor or detail from the identity. Keep switches and menus independently focusable. Open hooks in a full-page editor. Show the phase, tool selector and handler on the second line. Keep source details and workspace review in the actions menu. MCP entries show a description or the URL / launch command. Keep just activation and the actions menu at the trailing edge. Open detailed tool availability from that menu. Show workflow paths and timestamps in list view. Keep full technical values reachable on narrow screens. |

Check `test/e2e/scheduler.spec.ts` for grid geometry, narrow details, filtering and keyboard operation. Check `resources.spec.ts`, `plugins.spec.ts` and `mcp-editor.spec.ts` for scope changes, editing, transfer and activation.

## Interaction and language

Apply local appearance changes immediately. Show the selection. Commit an independent reversible activation immediately and show pending and failure beside it. Keep exposure separate from invocation permission. Give structured model, provider, MCP, agent, policy, workflow, and schedule drafts one explicit Save or submit action. Keep edits until the owner confirms success. Validate near the field. Focus the first invalid field on submission.

Place the keyboard-accessible Global or Workspace choice next to the page heading, before filters and fields. Remember a valid workspace only within its authority. If none remains, ask the user to choose. Route scope changes and navigation through the existing dirty guard. Offer to stay or discard unsaved edits. Until the new owner resolves, show pending or unavailable. Never relabel a previous editor with a new target. Show safe inherited values and their native source with a Customize action. Never expose a secret. Confirm the target and consequence before deletion or reset. Cancel preserves the draft.

Show rejection or conflict beside the action. Keep the draft when a write has an unknown outcome. Offer authoritative refresh and review. Reviewing a revision does not save. Never replay an uncertain write. Report each unit that succeeded or failed when a Save spans several writes. Retry only eligible failures. Keep unresolved errors and recovery actions visible after any toast disappears.

Project the same session facts in the header, navigation, and stream. Distinguish queued, working, waiting for approval or an answer, stopping, settled, failed, and disconnected or uncertain states. Show waiting without a working animation or work timer. A stop request remains distinct from confirmed cancellation. Only the owner can resolve uncertainty. Preserve separate child activity, exact tool identity, incremental reading, scroll anchors, draft text, files, and caret.

Use the existing locale catalogs and preserve technical names exactly. Use one page title and one title per detail. Omit repeated names and captions such as “Manage your models” under “Models”. Prefer “Add model”. Say “Save failed. Review the latest version.” when review is available. Put revision and transport details behind a named disclosure. Explain unfamiliar consequences before the action.

## Acceptance checklist

Use [the verification workflow](.agents/skills/verify-rustx/SKILL.md) and [repository checks](CONTRIBUTING.md). Each row names an owner and the behavior to exercise in browser tests or direct product evidence. Test both themes, supported locales, and representative 390, 820, 1280, and 1600px views across the suite.

| Family and owner | Evidence required |
| --- | --- |
| Shell, `app/navigation`, `presentation/sidebar`, `presentation/layout` | Search, select, start a chat, open a menu or dialog, restore focus, and recover a connection. |
| Conversation, `app/agent`, `presentation/agent`, `app/composer` | Stream, expand reasoning, inspect tool output and diffs, change model, reasoning and permissions, page or branch history, and recover a draft without duplicate effects. |
| Activity, `bindings/session-product.ts`, `presentation/agent` | Answer a question, approve, inspect Todo, Goal, Queue, background jobs, children and workflow activity, request stop, and observe failure or settlement. |
| Settings, `app/settings` | Check General, Models, Agent, Tools, Extensions, Advanced and Connection. Exercise validation, inheritance, dirty navigation, rejection, partial writes, conflicts and unknown outcomes. |
| Catalogs, `app/resources`, `presentation/catalog` | Find MCP, plugins, skills, subagents and hooks. Inspect provenance, scope, activation, readiness, empty and failed reads. |
| Workflows, `app/workflows` | Open the library, edit nodes and structured values, validate, undo, save, leave and inspect a run with reachable panels. |
| Schedules, `app/scheduler` | Create and edit triggers and targets, inspect history and diagnostics, cancel and recover. |
| Inspection, `app/trajectory` | Search, traverse the timeline and tree, and read the selected native evidence. |
| Workbench, `presentation/right-panel`, `app/workbench-previews.ts` | Navigate files, changes, code, CAD, PDF and Office. Check terminal input, resizing and retention. |
| Rendered content, `presentation/markdown` | Check Markdown, code and product A2UI controls. Preserve authored HTML, documents, charts, syntax highlighting and geometry colors. |
| Native TUI, `tui/` | Check matching state names, confirmation, primary action and recovery with terminal keyboard navigation and color fallback. |

Target WCAG 2.2 AA. Measure actual pairs at 4.5:1 for text, 3:1 for qualifying large text and required non-text states. Provide 24px targets or equivalent spacing under the applicable exceptions. Prefer 44px touch areas. Use semantic controls, accessible names, a visible 2px focus ring, modal containment, Escape dismissal and focus return. Check keyboard-only paths, coarse pointers, reduced motion, text scaling, and page overflow. Run axe alongside interaction tests.

Wait for fonts before snapshots. Check rendered glyphs and requests in a clean browser with external origins blocked. Inspect before and after views in the pinned runner. Exercise races with held responses and assert effect counts. Limit static guards to ownership of shared roles and known duplicate implementations. Include passing and failing fixtures. Record source pins and licenses in [provenance](web-console/PROVENANCE.md). Document any new renderer exception here with its owner and behavioral check.
