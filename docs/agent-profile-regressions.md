# CFG3 Agent Profile regression map

The complete profile contract is in [configuration](configuration.md) and
[Agent profiles](agent-profiles.md). These tests exercise native ownership:

| Contract | Tests |
| --- | --- |
| Complete Provider/Model and per-dimension semantic replacement | `src/local_runtime/authoring_cfg3_tests.rs`, `tests/cfg3_catalog.rs` |
| Whole Agent resource shadow, including invalid Workspace duplicates | `tests/cfg3_catalog.rs` |
| Markdown round trips and reserved filenames | `src/local_runtime/agent_resources.rs` |
| Catalog defaults, edits, model inheritance and Skill identity | `tests/subagent/definitions.rs` |
| Source revisions and role capability writes | `tests/cfg3_catalog.rs` |
| Child tool routes under Root policy | `src/runtime/agent_profile.rs` |
| Live source publication and frozen admissions | `tests/scripted/app_server/configuration/catalog_agents.rs` |

The native configuration coordinator owns preparation and publication decisions.
Complete capability closures commit under source and Session fences. Independent
preserved units apply automatically; explicit context adoption refuses busy Sessions. Named profiles resolve
from admitted generation data; child processes receive a frozen specification and
captured resources. Tests use channels, watches, owned fake catalogs and real
provider-emulator processes; sleeps are not ordering evidence.
