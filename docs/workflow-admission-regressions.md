# CFG3 Workflow admission regressions

The tests below use fake immutable capability generations, real merged Skill
catalogs, and existing native test owners. Ordering uses watches, publication
gates and notifications. No sleep establishes a correctness assertion.

| Contract | Evidence |
| --- | --- |
| Enabled programs execute exact internal Tools | `cfg274_enabled_run_freezes_generation_across_dependency_loss`; existing fixed Tool and real provider-emulator Workflow conformance |
| One missing exact Tool disables the complete graph before its entry child | `cfg274_disabled_direct_start_runs_zero_nodes_tools_and_children` |
| Disabled direct and native starts have identical retained reasons and zero nodes, Tools or children | `cfg274_disabled_direct_start_runs_zero_nodes_tools_and_children`, including empty executable registrations, read-model runs and start/settlement events |
| Missing roles block admission while optional services can stay offline | `missing_roles_block_admission_but_offline_optional_extensions_do_not` |
| A broken fixed method and role appear together | `release_check_reports_both_blockers_before_dispatch` |
| A malformed inactive branch prevents earlier effects | `invalid_fixed_arguments_in_an_inactive_branch_block_the_first_call` |
| Discovery, preparation and business calls are distinct | `workflow_discovery_is_cold_and_admission_prepares_only_selected_sources`, `release_review_prepares_only_git_and_passes_evidence_to_the_child` |
| Child source `All` freezes exact definitions and source bindings | `cfg274_all_freezes_exact_source_set_and_recovery_readmits_only_new_catalog` |
| Root can request a workflow without obtaining its internal methods | `workflow_exposure_requires_native_admission`, `tool_only_inactive_capability_has_no_provider_or_canonical_history_and_business_false_survives` |
| Dependency loss cannot mutate an admitted/running R1 program | `cfg274_enabled_run_freezes_generation_across_dependency_loss` gates an in-flight Tool; the real reload test retains old resource snapshots |
| Root automatic Skill visibility stays outside children | `named_children_do_not_inherit_automatic_skill_visibility` |
| Old Agent node overrides are rejected | `agent_profiles_preserve_omission_and_reject_old_overrides` |
| Obsolete manifest and registration fields are rejected | `cfg274_obsolete_registration_and_manifest_fields_are_authoring_errors`; strict schema Tool-selector tests |

Existing Workflow compiler, cancellation, journal, candidate/workspace, parallel,
loop, native outcome and provider-emulator conformance tests remain in place.
Their fake execution contexts explicitly admit programs before calling the
production runtime. New disabled-start tests call the production identity-based
start gate directly, and also exercise the native outer adapter.
