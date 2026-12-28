# Tool contract acceptance

[Worker replay measurements](tool-acceptance-code-mode-worker.md) isolate QuickJS and IPC costs.

The [tool reference](tool-reference.md) lists inputs, results and the pinned implementations. The [model schemas](../tests/fixtures/tool-schemas.json) capture the same catalog at registration. The scenario IDs below follow [issue 659](https://github.com/Caismis/rustX/issues/659) and its [Agent appendix](https://github.com/Caismis/rustX/issues/659#issuecomment-7667346667).

## How to run the checks

Use the [native test preparation and lane instructions](../tests/README.md) before running the Rust tests. The [mount proof](../test-support/prove_execution_mount_view.sh) needs Linux, bubblewrap and uv. The [release harness](../release/conformance.py) exercises the installed products. A filtered Cargo run that skips an ignored process test gives no evidence for that test. Web Console browser tests require the native Server and a real Execution Client.

## Local observations

These samples describe a Linux x86-64 test build with debug assertions, 32 logical CPUs available, one test thread, a loopback Chat Completions fixture and a local Execution Client over a Unix socket. They give no release-build latency guarantee. The [measurement test](../tests/process/app_server/installed_code_mode/measure.rs) captures the requests at `RUSTX_BENCH_OUTPUT`. Run `uv run --script test-support/measure_tool_contracts.py "$RUSTX_BENCH_OUTPUT"` to count tokens with tiktoken 0.12.0 and `o200k_base`.

### Root tool discovery

Run the installed `measure_tool_contracts` case with `--ignored` and
`RUSTX_BENCH_OUTPUT` set to a new JSON file. The counting script above reads
the `with_mcp` and `no_mcp` records. These numbers cover compact messages and
tools in the first request. They exclude HTTP and provider framing.

| Service configuration | Declarations | Parameter tokens | Tool tokens | Normalized messages | Normalized messages and tools |
| --- | ---: | ---: | ---: | ---: | ---: |
| Three MCP services | 8 | 1,260 | 1,634 | 533 | 2,171 |
| No MCP services | 8 | 1,260 | 1,634 | 471 | 2,109 |

In this sample the first global search reported three pending sources with
zero TCP accepts. The next search named one source and made one
`tools/list` request. The provider received the same eight descriptors
after each search. The separate
`provider_menu_and_first_lookup_are_bounded_across_catalog_sizes` test
compares first requests with one and 1,000 methods under a single namespace
for Chat Completions, Responses and Messages.

### Historical Code Mode replay sample

The same harness ran with local debug binaries staged in the installed layout
on Linux x86-64 with 32 available CPUs, while other builds were running.
The following comparison uses the earlier measurements below as a historical
baseline. Each configuration has one fresh request. Token counts use compact
JSON and the same workspace normalization. The provider parameter and tool
token counts stayed unchanged.

| Exposure | Earlier normalized prompt | With result guidance | Difference |
| --- | ---: | ---: | ---: |
| Direct | 5733 | 7003 | +1270 |
| Deferred | 2900 | 3262 | +362 |
| Only | 657 | 835 | +178 |
| Deferred without MCP | 2820 | 3142 | +322 |

The current no-MCP run had four samples per path. Values are median and range
in milliseconds. Startup and scheduling noise contribute to both intervals.
The worker-only comparison linked above uses paired runs.

| Path | Provider gap (ms) | Whole turn (ms) |
| --- | ---: | ---: |
| Direct read | 79.8 (66.2 to 101.0) | 482.3 (289.3 to 984.9) |
| Script arithmetic | 268.6 (259.6 to 286.5) | 496.9 (432.8 to 1245.1) |
| Script with one read | 304.7 (289.2 to 319.0) | 553.0 (463.9 to 619.8) |
| Script with four reads | 439.5 (408.8 to 578.3) | 664.3 (656.2 to 1719.5) |

### Earlier first request

Each row uses one fresh Server. Counts cover compact JSON without provider framing. The normalized prompt replaces the random fixture path with `<WORKSPACE>`. Parameter schemas are part of the tool declarations. The first three rows expose the same directory to the script.

| Exposure | Declarations | Parameter tokens | Tool tokens | Prompt tokens | Normalized prompt | Spawn to first request (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Direct | 29 | 3324 | 5383 | 5738 | 5733 | 453.8 |
| Deferred | 11 | 1492 | 2451 | 2905 | 2900 | 399.0 |
| Only | 1 | 60 | 189 | 663 | 657 | 409.6 |
| Deferred without MCP | 11 | 1492 | 2451 | 2826 | 2820 | 383.1 |

Direct declared `ask_user_question`, `read`, `present`, `write`, `edit`, `find`, `ls`, `grep`, `bash`, `job_list`, `job_output`, `job_kill`, `schedule_create`, `schedule_edit`, `schedule_list`, `schedule_view`, `agent__list`, `agent__send`, `agent__answer`, `agent__stop`, `agent__spawn`, `todo_write`, `get_goal`, `create_goal`, `update_goal`, `list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource`, `codemode`.

Deferred declared `ask_user_question`, `read`, `present`, `write`, `edit`, `find`, `ls`, `grep`, `bash`, `todo_write`, `codemode`.

Only declared `codemode`.

In all three MCP runs the Resources peer accepted one connection and one discovery request before the first script. It received no tool list request. Global discovery opened no connections. Targeted discovery took the selected peer from zero connections to one, with one discovery and one tool list. The idle peer stayed at zero. Neither lookup changed the next provider tool list. The no-MCP run used the deferred names.

### Earlier calls without MCP

Four turns per path ran in rotating order in one Session. The provider gap spans the first request through the continuation request. It includes response handling, execution and result publication. The whole turn also includes admission and final settlement. Each cell reports a median and the observed range in milliseconds. These timings include process startup for scripts and do not isolate JavaScript execution.

| Path | Provider gap (ms) | Whole turn (ms) |
| --- | ---: | ---: |
| Direct read | 69.1 (63.3 to 88.6) | 284.7 (270.1 to 364.7) |
| Script arithmetic | 246.5 (242.4 to 258.3) | 427.4 (387.5 to 495.1) |
| Script with one read | 282.3 (267.6 to 286.8) | 511.2 (486.0 to 526.2) |
| Script with four reads | 339.0 (315.4 to 375.9) | 583.2 (564.8 to 604.5) |

The separate [Automatic fixture](../tests/process/app_server/code_mode_permissions.rs) records three requests for four children. The initial request and continuation surround one review of the complete script. A gate checks that neither file exists before the review returns.

### Bash handoff

The [registry tests](../src/tools/background/tests/contract.rs) ran each of three controlled orders once. Completion before transfer returned exit 7 with zero Jobs. Cancellation before transfer reaped one shell with zero writes and zero Jobs. Cancellation after transfer left one Job, one write by the original PID, exit 7 and one pending notification.

In two [remote browser runs](../web-console/test/e2e/bash-promotion.spec.ts) the first Job appeared between 120 and 130 seconds after approval. Both runs observed one PID and one TCP connection. The Job became visible while the process was still blocked. In the [installed Code Mode test](../tests/process/app_server/code_mode_permissions.rs), explicit background execution wrote one start marker. The provider received three requests including one Automatic review.

### Client output

Set `RUSTX_FILE_TOOL_MEASUREMENT=1` for the [installed file tests](../tests/process/app_server_host/generation/installed_file_tools.rs). Each row is one run. RSS is the process high-water mark, including startup and unrelated runtime allocations. Wire bytes count all exchanges between the pair, including framing. The Bash capture includes transfer to the durable store. The file case leaves the file on the Client.

| Case | Source bytes | Settlement (ms) | Server peak KiB | Client peak KiB | Bytes to Server | Largest reply bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read, grep and edit | 67108884 | 1328.7 | 217948 | 38668 | 3746 | 275 |
| Bash with spill | 4194332 | 1050.5 | 217572 | 36564 | 5648459 | 87626 |

### Worker output

Run `cargo test -p rustx-code-mode-worker --locked --all-features --test ipc measure_worker_output -- --exact --ignored --nocapture` on Linux. The [IPC test](../crates/rustx-code-mode-worker/tests/ipc.rs) launched a fresh debug `rustx-code-mode-worker` for each sample. The script ran `text('x'.repeat(n))` and awaited a single `tools.read` request. The probe checked every output byte, sampled the worker's `VmHWM` in `/proc` while it waited for the reply, then returned a synthetic reply and checked successful exit. Each size ran five times in rotating order. The high-water mark includes startup and serialization up to that request. Wire bytes include the output frames and their length prefixes. These figures exclude the host's memory and file publication.

| ASCII characters | Median peak KiB (range) | Output wire bytes | Largest frame bytes | Frames |
| ---: | ---: | ---: | ---: | ---: |
| 32 | 5296 (5228 to 5360) | 146 | 146 | 1 |
| 4194304 | 16944 (16496 to 17084) | 4197282 | 65590 | 65 |
| 16777216 | 53844 (53560 to 54228) | 16788938 | 65590 | 257 |

## Scenario index

The links locate the tests for each contract. The index records coverage, independent of the outcome of a particular test run.

### Files and schemas

| ID | Contract | Tests |
| --- | --- | --- |
| A01 | 29 schemas | [`mod.rs`](../src/tools/native/mod.rs) `fixed_tool_contracts_match_the_model_catalog`<br>[`native_contracts.rs`](../tests/scripted/tools/native_contracts.rs) `old_file_path_and_invalid_business_arguments_are_rejected`<br>[`tests.rs`](../src/tools/code_mode/directory/tests.rs) `retired_names_cannot_reach_direct_or_script_dispatch`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `excluded_and_retired_names_and_recursive_scripts_cannot_dispatch` |
| A02 | Flat metadata | [`tests.rs`](../crates/rustx-types/src/tools/schema/tests.rs) `projection_matches_the_original_validator_on_complex_roots`, `genuine_arguments_and_nested_reasons_remain_business_data`, `shared_root_and_nested_references_keep_distinct_metadata_rules` |
| A03 | Shared execution | [`mod.rs`](../tests/scripted/extensions/mod.rs) `goal_programmatic_create_spends_the_same_human_grant_as_direct_calls`<br>[`tools.rs`](../src/capabilities/tools.rs) `only_exposes_admitted_host_and_workflow_executors_to_scripts`<br>[`app_server.rs`](../tests/process/app_server.rs) `managed_python_prepares_and_runs_in_the_bound_client_mount` |
| A04 | Client paths | [`tool_plane.rs`](../tests/tools/tool_plane.rs) `file_tools_use_the_client_only_external_mount`<br>[`image.rs`](../src/tools/native/read/image.rs) `absolute_client_image_paths_outside_the_workspace_use_the_same_normalizer`, `image_and_document_reads_use_the_client_mount_for_both_path_forms`<br>[`mod.rs`](../src/tools/native/read/mod.rs) `whitelisted_documents_project_deterministic_markdown`<br>[`tests.rs`](../src/tools/managed_import/tests.rs) `saved_path_exists_only_on_the_admitted_client_mount` |
| A05 | Read boundaries | [`tool_plane.rs`](../tests/tools/tool_plane.rs) `read_uses_contiguous_complete_line_head_for_line_and_byte_limits`, `read_line_accounting_handles_empty_and_final_newline_cases`<br>[`mod.rs`](../src/tools/native/read/mod.rs) `oversized_line_has_quoted_bash_guidance_and_never_invents_a_cursor`<br>[`read.rs`](../crates/execution-client/src/read.rs) `an_append_does_not_extend_the_snapshot_or_weaken_revision_pins` |
| A06 | Atomic edits | [`tool_plane.rs`](../tests/tools/tool_plane.rs) `edit_rejects_missing_later_edits_overlap_and_noop_without_partial_commit`, `edit_non_overlapping_occurrences_are_used_and_ambiguous_fuzzy_matches_fail`, `edit_preserves_bom_and_original_line_ending_style`<br>[`mutation.rs`](../crates/execution-client/src/mutation.rs) `writes_and_edits_reserve_the_same_target_across_contexts_and_aliases`, `a_cancelled_commit_publishes_nothing_and_leaves_no_stage`, `a_cancel_during_the_crossing_gets_the_true_post_syscall_answer`<br>[`tests.rs`](../crates/execution-server/src/tests.rs) `cancelled_edit_transfer_aborts_the_ticket_without_retrying_a_frame` |
| A07 | Pi search | [`search.rs`](../crates/execution-client/src/search.rs) `ignore_precedence_hidden_entries_and_repository_boundaries_apply_to_both_searches`, `find_smart_case_basename_anchoring_and_directory_suffix`, `ls_is_nonrecursive_case_folded_and_includes_ignored_entries`, `grep_matches_with_context_and_limit_proof`<br>[`traversal.rs`](../crates/execution-client/src/search/traversal.rs) `windows_separator_and_posix_escape_rules_are_distinct`<br>[`lib.rs`](../crates/search/src/lib.rs) `sealed_output_keeps_unclipped_unicode_and_context_without_the_next_match` |
| A08 | Limits and spill | [`search.rs`](../crates/execution-client/src/search.rs) `defaults_require_one_more_primary_result_for_a_limit_notice`, `clipped_find_and_ls_publish_every_selected_entry_and_no_extra_entry`<br>[`tool_plane.rs`](../tests/tools/tool_plane.rs) `grep_bounds_long_utf8_lines_and_the_50kb_projection`<br>[`lib.rs`](../crates/search/src/lib.rs) `sealed_output_keeps_unclipped_unicode_and_context_without_the_next_match` |
| A09 | Partial search | [`search.rs`](../src/tools/native/search.rs) `partial_and_unpublished_results_do_not_claim_complete_coverage`<br>[`search.rs`](../crates/execution-client/src/search.rs) `trailing_context_is_selected_even_when_publication_fails`<br>[`saves.rs`](../crates/execution-client/src/saves.rs) `a_lost_receipt_never_recreates_missing_or_modified_output`<br>[`installed_file_tools.rs`](../tests/process/app_server_host/generation/installed_file_tools.rs) `installed_bash_continuation_reads_only_the_selected_client_output`<br>[`tests.rs`](../src/tools/native/bash/tests.rs) `read_and_grep_disclose_partial_capture_after_client_shutdown` |

### Bash and Jobs

| ID | Contract | Tests |
| --- | --- | --- |
| B01 | Threshold race | [`background.rs`](../src/tools/background.rs) `foreground_budget_hides_a_short_command_from_the_registry`, `foreground_budget_adopts_a_still_running_command_at_the_deadline`<br>[`tests.rs`](../src/tools/native/bash/tests.rs) `foreground_wait_hands_the_running_shell_and_its_log_to_one_job`<br>[`contract.rs`](../src/tools/background/tests/contract.rs) `shell_finishing_at_the_threshold_returns_only_its_foreground_exit`<br>[`bash-promotion.spec.ts`](../web-console/test/e2e/bash-promotion.spec.ts) `default foreground Bash promotes the original process after 120 seconds and lets chat continue` |
| B02 | Explicit Job | [`bash.rs`](../tests/tools/bash.rs) `bash_immediate_job_ignores_timeout_and_survives_attempt_cancellation`<br>[`contract.rs`](../src/tools/background/tests/contract.rs) `explicit_job_outlives_deadlines_and_keeps_its_growing_log_across_reads` |
| B03 | Job ownership | [`job_custody.rs`](../src/runtime/subagent/registry/tests/job_custody.rs) `missing_job_control_refuses_the_channel_before_dispatch`, `inactive_job_survives_reactivation_and_only_its_owner_and_root_can_control_it`, `workflow_agent_controls_only_its_own_job_after_reactivation`<br>[`jobs.rs`](../tests/scripted/background/jobs.rs) `supervised_programmatic_job_keeps_its_exact_owner_and_caller` |
| B04 | Handoff | [`job_custody.rs`](../src/runtime/subagent/registry/tests/job_custody.rs) `activation_shutdown_stops_only_foreground_work_and_session_drain_stops_the_job`<br>[`ownership_commit.rs`](../src/runtime/subagent/registry/tests/ownership_commit.rs) `a_commit_losing_the_cancellation_race_rolls_back_completely`<br>[`contract.rs`](../src/tools/background/tests/contract.rs) `cancelling_before_transfer_reaps_the_private_shell_without_a_job`, `cancelling_after_transfer_preserves_the_same_shell_write_and_exit`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `output_limit_preserves_partial_output_and_the_transferred_job` |
| B05 | Repeatable output | [`jobs.rs`](../tests/scripted/background/jobs.rs) `job_output_wait_is_finite_repeatable_and_does_not_cancel`<br>[`contract.rs`](../src/tools/background/tests/contract.rs) `explicit_job_outlives_deadlines_and_keeps_its_growing_log_across_reads`<br>[`tests.rs`](../src/tools/native/bash/tests.rs) `read_and_grep_disclose_partial_capture_after_client_shutdown` |
| B06 | Physical stop | [`jobs.rs`](../tests/scripted/background/jobs.rs) `job_kill_waits_for_physical_settlement_and_preserves_one_notification`<br>[`background.rs`](../src/tools/background.rs) `unproven_local_stop_retains_custody_and_never_issues_a_receipt`<br>[`bash.rs`](../tests/tools/bash.rs) `bash_natural_exit_beats_late_cancel_in_the_registry`<br>[`resume.rs`](../src/runtime/subagent/registry/tests/resume.rs) `interrupt_settles_only_captured_activation_and_agent_resumes` |
| B07 | Completion fact | [`background.rs`](../src/tools/background.rs) `native_bash_terminal_notice_does_not_repeat_the_job_log`, `successful_terminal_settlement_implies_durable_inbound_ownership`, `exhausted_publication_budget_retains_candidate_and_reports_failure`<br>[`jobs.rs`](../tests/scripted/background/jobs.rs) `job_kill_waits_for_physical_settlement_and_preserves_one_notification` |

### Domain operations

| ID | Contract | Tests |
| --- | --- | --- |
| C01 | Todo | [`todo_plane.rs`](../tests/scripted/tools/todo_plane.rs) `writes_replace_in_order_and_only_counts_reach_the_model`, `invalid_replacements_leave_the_whole_previous_list_untouched`, `failed_outer_call_keeps_only_successful_children_in_admission_order`<br>[`todo_transaction.rs`](../tests/scripted/tools/todo_transaction.rs) `concurrent_siblings_settle_in_canonical_order`, `every_committed_list_survives_the_restart_that_reads_it_back`, `a_batch_that_never_becomes_canonical_leaves_the_list_untouched`, `a_batch_that_cannot_hold_the_list_publishes_none`<br>[`composer.spec.ts`](../web-console/test/e2e/composer.spec.ts) `native Todo, Goal and Queue docks follow the real App Server through control, loss and reload`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `cancelling_a_job_wait_preserves_prior_todo_children_in_one_canonical_result`<br>[`content_source_read_tests.rs`](../crates/rustx-durable/src/sqlite/content_source_read_tests.rs) `ordered_todo_effects_are_readable_after_unsuccessful_outer_settlement_and_reopen`, `todo_capture_defers_the_whole_list_even_when_the_message_fits` |
| C02 | Goal | [`goal.rs`](../src/goal.rs) `goal_transitions_change_revision_only_for_real_effects`, `goal84_revision_races_have_one_durable_winner`, `goal351_paused_blocked_complete_and_exhausted_admit_zero_rounds`, `disarm_preserves_admitted_work_and_resume_keeps_spent_rounds`<br>[`mod.rs`](../tests/scripted/extensions/mod.rs) `goal_model_cannot_choose_or_increase_the_authorized_budget`, `goal351_stopped_phases_admit_nothing_and_resume_alone_restores_eligibility`, `goal_human_updates_use_exact_revisions_and_return_compact_state`<br>[`composer.spec.ts`](../web-console/test/e2e/composer.spec.ts) `native Todo, Goal and Queue docks follow the real App Server through control, loss and reload` |
| C03 | Scheduler CRUD | [`schedule.rs`](../tests/scripted/app_server/protocol/schedule.rs) `scheduler_rpc_is_cold_exact_and_stably_retryable`<br>[`schedule.rs`](../tests/scripted/extensions/schedule.rs) `scheduler_nine_model_mutations_share_one_live_human_grant`, `schedule_list_saves_the_complete_selected_page_on_the_client`<br>[`tests.rs`](../crates/rustx-durable/src/scheduler/store/dispatch/tests.rs) `edits_require_revision_and_cannot_cross_product_roots`, `invalid_input_and_retried_sibling_creates_leave_two_human_request_receipts`<br>[`schedules.test.tsx`](../web-console/test/schedules.test.tsx) `recovers a disconnected pause without reporting invalid task content` |
| C04 | RRULE | [`tests.rs`](../crates/rustx-types/src/scheduler/rrule/tests.rs) `gaps_skip_wall_slots_before_counting_and_until_is_inclusive_utc`, `repeated_hour_fires_once_even_when_the_query_is_inside_the_second_pass`, `interruption_is_distinct_from_an_empty_rule_or_an_elapsed_count` |
| C05 | Target identity | [`tests.rs`](../crates/rustx-durable/src/sqlite/schedule/tests.rs) `both_fixed_targets_coalesce_until_native_completion_and_new_is_independent`<br>[`scheduled_creation.rs`](../src/local_runtime/session/tests/scheduled_creation.rs) `concurrent_scheduled_creation_keeps_the_captured_client_and_session_inputs`<br>[`workflow.rs`](../crates/rustx-durable/src/scheduler/store/dispatch/tests/workflow.rs) `pinned_targets_reconcile_lost_acknowledgements_and_coalesce_after_reopen` |
| C06 | Claim ordering | [`tests.rs`](../crates/rustx-durable/src/sqlite/schedule/tests.rs) `pause_wins_before_claim_and_later_edits_and_deletion_cannot_move_or_erase_work`, `native_admission_is_atomic_and_a_retry_checks_the_entire_claim`, `scheduled_prompt_waits_for_the_adopting_attempts_own_terminal`<br>[`schedule.rs`](../tests/boundary/durable/schedule.rs) `recurring_saved_targets_and_latest_only_catchup_survive_repeated_reopen`<br>[`tests.rs`](../crates/rustx-durable/src/scheduler/store/dispatch/tests.rs) `pause_and_delete_fence_unclaimed_work_but_preserve_one_claimed_delivery` |
| C07 | Workflow pins | [`workflow.rs`](../tests/scripted/app_server/schedule/workflow.rs) `scheduler85_native_runtime_executes_pure_workflow_once_without_an_attempt`, `scheduler85_review_metadata_preserves_v1_after_v2_composition_and_on_cold_targets`<br>[`tests.rs`](../src/runtime/workflow/scheduled/tests.rs) `argument_edits_use_the_persisted_schema_without_resolving_a_new_definition`<br>[`workflow.rs`](../crates/rustx-durable/src/scheduler/store/dispatch/tests/workflow.rs) `pinned_targets_reconcile_lost_acknowledgements_and_coalesce_after_reopen`, `arguments_revalidate_the_saved_pin_and_explicit_workflow_id_resolves_a_new_one` |
| C08 | Two mutations | [`schedule.rs`](../src/tools/native/schedule.rs) `script_children_have_stable_distinct_commands_only_under_their_own_parent`<br>[`tests.rs`](../crates/rustx-durable/src/sqlite/schedule/tests.rs) `command_identity_is_bound_to_the_request_and_attempt_without_a_quota_or_list_cap`<br>[`tests.rs`](../crates/rustx-durable/src/scheduler/store/dispatch/tests.rs) `invalid_input_and_retried_sibling_creates_leave_two_human_request_receipts`<br>[`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `distinct_schedule_children_survive_a_failed_script_exactly_once` |
| C09 | Agent identity | [`continuation.rs`](../tests/subagent/continuation.rs) `real_child_resumes_same_identity_history_and_frozen_authority`<br>[`resume.rs`](../src/runtime/subagent/registry/tests/resume.rs) `interrupt_settles_only_captured_activation_and_agent_resumes`<br>[`control.rs`](../src/runtime/subagent/registry/tests/control.rs) `natural_terminal_after_child_acceptance_does_not_erase_the_acknowledgement`<br>[`archive_ownership.rs`](../src/runtime/subagent/registry/tests/archive_ownership.rs) `large_report_survives_child_shutdown_and_parent_reopen` |
| C10 | Hybrid wait | [`resume.rs`](../src/runtime/subagent/registry/tests/resume.rs) `agent_resume_preserves_identity_and_wait_captures_only_one_activation`<br>[`wait.rs`](../src/runtime/subagent/registry/tests/wait.rs) `pending_messages_wake_once_without_adoption_or_stealing_the_coordinator_permit`, `a_new_steer_cannot_hide_earlier_queued_input_or_wake_a_dropped_waiter` |
| C11 | Ask | [`ask_user.rs`](../src/tools/native/ask_user.rs) `preflight_accepts_free_text_repeated_prompts_and_optional_choice_details`, `answers_preserve_question_order_ids_and_skips`<br>[`tests.rs`](../src/tools/invocation/programmatic/tests.rs) `programmatic_ask_waits_for_submission_and_drops_late_answers_on_stop`<br>[`questionnaire.test.tsx`](../web-console/test/questionnaire.test.tsx) `seeds all marked multi-choice indices and Enter submits the draft rather than the focused option`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `cancelling_a_job_wait_preserves_prior_todo_children_in_one_canonical_result`, `stalled_promise_retains_partial_output_and_a_pending_question_can_resume` |
| C12 | Delivery and Resources | [`delivery_tests.rs`](../src/runtime_client/host/tests/delivery_tests.rs) `failed_outer_call_retains_only_its_own_nested_present_snapshot`<br>[`delivery.rs`](../tests/scripted/app_server/protocol/delivery.rs) `large_delivery_download_uses_sealed_ranges_after_source_removal`<br>[`tests.rs`](../src/tools/mcp/resources/tests.rs) `resource_http_pages_templates_direct_uris_blobs_and_errors_are_bounded`, `resource_helpers_connect_only_the_selected_authorized_server`<br>[`delivery-integration.test.ts`](../tui/test/delivery-integration.test.ts) `lists, renders, saves byte-exactly and opens only a verified shared leaf` |
| C13 | Cross-store retry | [`schedule.rs`](../tests/scripted/app_server/schedule.rs) `deleting_the_origin_only_pauses_its_fixed_session_target`, `driver_repairs_a_lost_acknowledgement_without_repeating_target_admission`<br>[`workflow.rs`](../crates/rustx-durable/src/scheduler/store/dispatch/tests/workflow.rs) `pinned_targets_reconcile_lost_acknowledgements_and_coalesce_after_reopen`<br>[`tests.rs`](../crates/rustx-durable/src/sqlite/schedule/tests.rs) `lost_native_receipt_pauses_the_definition_without_replaying_or_blocking_repair` |

### Code Mode

| ID | Contract | Tests |
| --- | --- | --- |
| D01 | Plan | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `plan_checks_literal_references_before_dispatch_and_leaves_dynamic_calls_alone` |
| D02 | One review | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `automatic_reviews_complete_input_once_before_any_child_runs`, `outer_approval_is_bound_to_one_occurrence_and_unchanged_input`<br>[`review.rs`](../src/runtime/permission/review.rs) `automatic_review_checks_the_entire_script_or_fails_closed` |
| D03 | Refusal and binding | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `automatic_denial_invalid_review_and_cancel_never_dispatch_or_replay`, `automatic_review_timeout_fails_closed`, `outer_approval_is_bound_to_one_occurrence_and_unchanged_input`, `cancelling_a_pending_human_approval_prevents_dispatch` |
| D04 | Hard prerequisites | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `approval_cannot_override_deny_or_restore_absent_tools`, `child_ask_requires_outer_human_approval_even_after_auxiliary_allow`, `approved_script_still_needs_a_current_goal_revision_and_unused_human_grant` |
| D05 | Later execution | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `a_delegated_activation_gets_its_own_review_and_cannot_inherit_the_parent_allow`, `workflow_nodes_do_not_inherit_the_calling_scripts_review`, `a_future_occurrence_reviews_the_pinned_workflow_under_its_own_claim`, `handing_off_the_same_bash_command_neither_restarts_it_nor_reviews_it_again` |
| D06 | Origins | [`installed_code_mode.rs`](../tests/process/app_server/installed_code_mode.rs) `uses_the_installed_server_companions_and_reports_a_missing_worker`<br>[`tools.rs`](../src/capabilities/tools.rs) `only_exposes_admitted_host_and_workflow_executors_to_scripts`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `invalid_children_reject_and_bash_failures_keep_typed_job_results`, `hosted_callbacks_distinguish_siblings_and_enforce_resource_denial`<br>[`app_server.rs`](../tests/process/app_server.rs) `managed_python_prepares_and_runs_in_the_bound_client_mount` |
| D07 | Globals and names | [`ipc.rs`](../crates/rustx-code-mode-worker/tests/ipc.rs) `discovery_is_demand_driven_and_synchronous_listing_correlates_interleaved_replies`, `runtime_has_no_ambient_io_models_or_deleted_helpers`, `console_and_detected_images_survive_script_failure_in_emission_order`, `exit_freezes_overlay_and_discards_remaining_calls_even_if_caught`<br>[`tests.rs`](../src/tools/code_mode/directory/tests.rs) `namespace_shorthand_and_plan_resolve_the_same_admitted_registration`, `collisions_never_dispatch_by_registration_order`, `api_golden_tool_namespace_multi_query_and_self_contained_description`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `excluded_and_retired_names_and_recursive_scripts_cannot_dispatch` |
| D08 | Exposure matrix | [`native_contracts.rs`](../tests/scripted/tools/native_contracts.rs) `exact_selection_reaches_provider_requests_and_domain_skill_projection`<br>[`tools.rs`](../src/capabilities/tools.rs) `global_mode_projects_native_dispatch_and_script_access_together`<br>[`measure.rs`](../tests/process/app_server/installed_code_mode/measure.rs) `measure_tool_contracts`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `excluded_and_retired_names_and_recursive_scripts_cannot_dispatch`<br>[`mcp_routes.rs`](../src/capabilities/coordinator/tests/mcp_routes.rs) `mixed_mcp_routes_share_one_catalog_and_keep_resources_server_scoped` |
| D09 | Typed results | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `handing_off_the_same_bash_command_neither_restarts_it_nor_reviews_it_again`<br>[`bash.rs`](../tests/tools/bash.rs) `bash_reports_a_signal_without_inventing_an_exit_code`<br>[`result.rs`](../src/tools/mcp/result.rs) `programmatic_projection_keeps_large_native_results_and_business_errors`<br>[`ipc.rs`](../crates/rustx-code-mode-worker/tests/ipc.rs) `an_unrepresentable_native_number_rejects_one_call_without_losing_siblings`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `invalid_children_reject_and_bash_failures_keep_typed_job_results` |
| D10 | Store | [`store.rs`](../src/tools/code_mode/store.rs) `siblings_read_one_snapshot_and_merge_in_canonical_order`, `merged_overflow_rejects_all_changes_and_keeps_partial_output`, `non_success_or_cancellation_winner_discards_staged_changes`<br>[`code_mode_store.rs`](../crates/rustx-durable/src/sqlite/canonical/tests/code_mode_store.rs) `reopen_and_forks_retain_only_their_own_prefix`<br>[`installed_code_mode.rs`](../tests/process/app_server/installed_code_mode.rs) `uses_the_installed_server_companions_and_reports_a_missing_worker` |
| D11 | Output budgets | [`frames.rs`](../crates/rustx-code-mode-protocol/tests/frames.rs) `first_line_options_are_validated_before_admission`<br>[`ipc.rs`](../crates/rustx-code-mode-worker/tests/ipc.rs) `budgets_and_stalls_are_terminal_and_retain_partial_output`<br>[`tests.rs`](../src/tools/code_mode/projection/tests.rs) `spill_preserves_the_entire_emitted_transcript_even_on_timeout`, `images_keep_their_position_and_reuse_a_real_client_original`, `unavailable_client_retains_preview_image_and_business_outcome`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `output_limit_preserves_partial_output_and_the_transferred_job`<br>[`observation_tool_row_reuse_tests.rs`](../crates/rustx-durable/src/sqlite/observation_tool_row_reuse_tests.rs) `large_child_previews_keep_the_small_committed_result_inline` |
| D12 | Cleanup | [`tests.rs`](../src/tools/code_mode/bridge/tests.rs) `return_exit_and_rejection_all_drain_children_and_preserve_native_uncertainty`, `real_worker_stop_drains_admitted_children_during_reply_backpressure`<br>[`installed_code_mode.rs`](../tests/process/app_server/installed_code_mode.rs) `cancellation_reaps_the_installed_worker_before_turn_settlement`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `stalled_promise_retains_partial_output_and_a_pending_question_can_resume` |
| D13 | Nested capacity | [`process.rs`](../src/tools/code_mode/process.rs) `reservation_never_waits_for_an_ancestor_or_releases_without_proof`<br>[`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `a_delegated_activation_gets_its_own_review_and_cannot_inherit_the_parent_allow`<br>[`tests.rs`](../src/tools/code_mode/bridge/tests.rs) `two_waiting_workers_get_a_nested_result_or_immediate_capacity_failure` |

### Integration and capacity

| ID | Contract | Tests |
| --- | --- | --- |
| E01 | Client parity | [`code-mode.spec.ts`](../web-console/test/e2e/code-mode.spec.ts) `one script approval covers the full program and committed deliveries and Todo survive a later throw`<br>[`hitl.test.ts`](../tui/test/hitl.test.ts) `reviews the entire script and options under the captured child permission mode`<br>[`tool-card.test.ts`](../tui/test/tool-card.test.ts) `keeps ordered child results and supervised Job actions when a script fails`<br>[`bash-promotion.spec.ts`](../web-console/test/e2e/bash-promotion.spec.ts) `default foreground Bash promotes the original process after 120 seconds and lets chat continue`<br>[`schedules.test.tsx`](../web-console/test/schedules.test.tsx) `recovers a disconnected pause without reporting invalid task content` |
| E02 | Freeze and recovery | [`automatic_commit.rs`](../tests/scripted/app_server/configuration/automatic_commit.rs) `issue383_disabled_extension_keeps_admitted_configuration_until_settlement`<br>[`todo_transaction.rs`](../tests/scripted/tools/todo_transaction.rs) `a_committed_list_survives_the_compaction_that_retires_its_result`<br>[`contribution.rs`](../tests/scripted/extensions/contribution.rs) `issue383_production_composed_noop_and_optional_failure_preserve_runtime_semantics`<br>[`tests.rs`](../crates/rustx-durable/src/sqlite/journal/tests.rs) `agent_catalog_is_private_and_immutable_across_reopen` |
| E03 | Capacity | [`installed_file_tools.rs`](../tests/process/app_server_host/generation/installed_file_tools.rs) `installed_native_file_tools_keep_large_results_on_the_client`, `installed_bash_continuation_reads_only_the_selected_client_output`<br>[`tests.rs`](../crates/text-edit/src/tests.rs) `large_batches_and_large_individual_replacements_are_not_frame_limited`<br>[`ipc.rs`](../crates/rustx-code-mode-worker/tests/ipc.rs) `queued_calls_keep_argument_snapshots_beyond_both_old_quotas`, `measure_worker_output`<br>[`measure.rs`](../tests/process/app_server/installed_code_mode/measure.rs) `measure_tool_contracts`<br>[`tests.rs`](../src/tools/managed_import/tests.rs) `saved_path_exists_only_on_the_admitted_client_mount`<br>[`schedule.rs`](../tests/scripted/extensions/schedule.rs) `schedule_list_saves_the_complete_selected_page_on_the_client` |

### Configuration and MCP

| ID | Contract | Tests |
| --- | --- | --- |
| F01 | Ownership | [`agent_profile.rs`](../src/runtime/agent_profile.rs) `full_preset_composes_all_groups_before_global_projection`<br>[`authoring_cfg3_tests.rs`](../src/local_runtime/authoring_cfg3_tests.rs) `tool_layers_replace_maps_and_whole_policies_but_inherit_each_preference`<br>[`profile_authoring_tests.rs`](../src/local_runtime/config/profile_authoring_tests.rs) `cfg273_closed_profile_authoring_rejects_unknown_and_duplicate_tools` |
| F02 | Extensions | [`mod.rs`](../tests/scripted/extensions/mod.rs) `ext259_disabling_todo_preserves_history_and_re_enabling_reconstructs_it`, `goal_recovery_requires_resume_after_opening_a_disabled_profile`, `extension_exposure_and_code_mode_control_both_routes` |
| F03 | Deferred access | [`tests.rs`](../src/tools/code_mode/directory/tests.rs) `deferred_groups_expose_only_admitted_members_under_their_real_names`<br>[`measure.rs`](../tests/process/app_server/installed_code_mode/measure.rs) `measure_tool_contracts`<br>[`contracts.rs`](../tests/process/app_server/code_mode_permissions/contracts.rs) `deferred_scheduler_discovery_and_creation_leave_provider_tools_unchanged` |
| F04 | Derived routes | [`agent_profile.rs`](../src/runtime/agent_profile.rs) `supervision_follows_usable_launchers_and_never_promotes_explicit_script_only_jobs`<br>[`selection.rs`](../src/capabilities/selection.rs) `exact_raw_overrides_and_resources_intersect_each_server_independently`<br>[`mcp_routes.rs`](../src/capabilities/coordinator/tests/mcp_routes.rs) `mixed_mcp_routes_share_one_catalog_and_keep_resources_server_scoped` |
| F05 | Effective Tools | [`settings-units.test.tsx`](../web-console/test/settings-units.test.tsx) `shows native pending sources, helper exceptions and mode-specific permission origins`<br>[`tool-settings.test.ts`](../tui/test/tool-settings.test.ts) `reads frozen routes from the exact checkpoint without probing a pending MCP catalog`<br>[`types.rs`](../crates/rustx-types/src/tools/types.rs) `continuation_guidance_only_names_the_admitted_reader`<br>[`archive_ownership.rs`](../src/runtime/subagent/registry/tests/archive_ownership.rs) `large_report_survives_child_shutdown_and_parent_reopen` |
| F06 | Mixed MCP | [`selection.rs`](../src/capabilities/selection.rs) `direct_demand_precedes_global_hiding_and_respects_exact_overrides`, `exact_raw_overrides_and_resources_intersect_each_server_independently`<br>[`plugin_identity.rs`](../src/capabilities/coordinator/tests/plugin_identity.rs) `plug641_p2_same_raw_tools_have_distinct_ids_and_remote_calls`<br>[`mcp_routes.rs`](../src/capabilities/coordinator/tests/mcp_routes.rs) `mixed_mcp_routes_share_one_catalog_and_keep_resources_server_scoped`, `missing_exact_name_blocks_admission_or_first_use_without_partial_dispatch` |
| F07 | MCP policy | [`resource.rs`](../crates/rustx-types/src/runtime/permission/resource.rs) `exact_tool_replaces_source_default`<br>[`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `child_ask_requires_outer_human_approval_even_after_auxiliary_allow`, `approval_cannot_override_deny_or_restore_absent_tools`<br>[`tool-settings.test.ts`](../tui/test/tool-settings.test.ts) `writes standalone and plugin permissions to their respective owners for the same raw name`<br>[`mcp_routes.rs`](../src/capabilities/coordinator/tests/mcp_routes.rs) `same_raw_name_keeps_server_and_exact_permissions_across_reviews_and_reset` |
| F08 | Plugin lifecycle | [`plugin_resolution.rs`](../src/local_runtime/launch_tests/plugin_resolution.rs) `plug641_p1_session_disable_remove_pin_and_invalid_winner`, `plug641_p2_plugin_mcp_sources_are_admitted_in_offline_capture`<br>[`plugins.spec.ts`](../web-console/test/e2e/plugins.spec.ts) `Agent Plugins follow Global, Workspace and Session authority through the browser` |

### Agent scope

| ID | Contract | Tests |
| --- | --- | --- |
| G01 | Profile resolution | [Native catalog](../tests/subagent/definitions.rs) checks both built-ins on a clean workspace. [Delegation](../tests/subagent/capabilities.rs) checks inherited and restricted tools. [Workflow selection](../tui/test/agent-tool-selection.test.ts) restores general-purpose on omission. |
| G02 | Child routing | [`resources.rs`](../src/local_runtime/composition/subagent_child/tests/resources.rs) `child_prefetches_only_its_frozen_exact_namespace`, `exact_only_child_does_not_gain_resources_from_a_capable_peer`<br>[`continuation.rs`](../tests/subagent/continuation.rs) `named_code_mode_reuses_its_first_binding_across_send_message` |
| G03 | Child isolation | [`catalog.rs`](../src/runtime/subagent/catalog.rs) `typed_definitions_reject_root_only_capabilities`<br>[`mod.rs`](../src/tools/native/subagent/mod.rs) `even_an_available_tool_cannot_override_the_named_agent`<br>[`tests.rs`](../src/local_runtime/composition/subagent_child/tests.rs) `ext259_parent_and_concurrent_child_todo_lists_never_alias`, `only_child_routes_bash_jobs_and_todo_without_parent_controls_or_recursion`<br>[`job_custody.rs`](../src/runtime/subagent/registry/tests/job_custody.rs) `inactive_job_survives_reactivation_and_only_its_owner_and_root_can_control_it` |
| G04 | Child approvals | [`code_mode_permissions.rs`](../tests/process/app_server/code_mode_permissions.rs) `a_delegated_activation_gets_its_own_review_and_cannot_inherit_the_parent_allow`, `delegated_mcp_deny_survives_parent_approval_in_every_mode`<br>[`conformance.rs`](../tests/boundary/subagent/conformance.rs) `child_approval_deny_routes_to_child_and_never_starts_executor`<br>[`continuation.rs`](../tests/subagent/continuation.rs) `named_code_mode_reuses_its_first_binding_across_send_message` |
| G05 | Reactivation | [`continuation.rs`](../tests/subagent/continuation.rs) `real_child_resumes_same_identity_history_and_frozen_authority`, `named_code_mode_reuses_its_first_binding_across_send_message`<br>[`tests.rs`](../src/local_runtime/composition/subagent_child/tests.rs) `a_changed_mcp_definition_fails_before_the_child_is_ready`<br>[`tests.rs`](../crates/rustx-durable/src/sqlite/journal/tests.rs) `agent_catalog_is_private_and_immutable_across_reopen`<br>[`agent-tool-selection.spec.ts`](../web-console/test/e2e/agent-tool-selection.spec.ts) `built-ins are inspectable without installing files, custom capabilities round-trip through Markdown`<br>[`tool-settings.test.ts`](../tui/test/tool-settings.test.ts) `reads frozen routes from the exact checkpoint without probing a pending MCP catalog`<br>[`definitions.rs`](../tests/subagent/definitions.rs) `profile_edits_and_removal_affect_only_new_admissions`<br>[`catalog_agents.rs`](../tests/scripted/app_server/configuration/catalog_agents.rs) `issue459_admitted_child_stays_frozen_across_mixed_agent_publication`<br>[`plugins.rs`](../tests/scripted/app_server/configuration/plugins.rs) `plug641_review_reload_reaches_two_bound_session_pins`<br>[`catalog_tests.rs`](../src/tools/mcp/connection/catalog_tests.rs) `same_name_description_changed_schema_never_dispatches_frozen_tool`<br>[`job_custody.rs`](../src/runtime/subagent/registry/tests/job_custody.rs) `inactive_job_survives_reactivation_and_only_its_owner_and_root_can_control_it` |
| G06 | Editor actions | [Web Console](../web-console/test/e2e/agent-tool-selection.spec.ts) checks built-in inspection, Markdown saves, malformed capabilities and reserved names. [TUI](../tui/test/agent-tool-selection.test.ts) round-trips inherited, empty and explicit capabilities. |
