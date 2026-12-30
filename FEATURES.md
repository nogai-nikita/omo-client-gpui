# Feature registry

This file lists what the omo engine offers over RPC, how much of it Vellkite supports, and what is planned. Use it to spot new engine features, measure support, and plan releases.

Last reviewed: 2026-12-30, against omo 5.1.203 (engine 2026.12.29-3). The support levels come from reading the code and the engine's `rpc.md`, not from testing each feature in the app.

## Summary

| Category | Full | Partial | None | Total |
| --- | --- | --- | --- | --- |
| Must | 9 | 0 | 0 | 9 |
| Should | 11 | 0 | 0 | 11 |
| Can | 6 | 0 | 0 | 6 |
| Nice to have | 7 | 1 | 0 | 8 |

Vellkite sends 58 of the engine's 147 commands. Don't treat that as a score: many of the others are in [Shouldn't support](#shouldnt-support).

**Categories**

- **Must:** without it, you can't trust Vellkite to run and supervise an agent.
- **Should:** daily work is noticeably worse without it.
- **Can:** worth adding when someone needs it.
- **Nice to have:** pleasant, but nothing depends on it.
- **Shouldn't:** outside what Vellkite is for, or already covered another way.

**Support levels**

- **Full:** works in normal use. Small gaps are noted.
- **Partial:** works, with gaps that you can run into.
- **None:** not used.

## v1 criteria

Vellkite was ready for v1 when both of these were true.

- [x] Every **Must** feature has full support (now 9 of 9).
- [x] **Approval mode** and **Safe resend** have full support (now 2 of 2).

**Vellkite 1.0.0 meets the criteria.** The approval dialogs, the approval mode menu, and the paused and retry messages were also checked on screen, on macOS in dark mode.

**Vellkite 2.0.0 adds steps 8 to 10 of the roadmap.** Every feature that Vellkite should or can support has full support, and so do 7 of the 8 **Nice to have** features.

## Roadmap

| Step | Work | Features | Needed for v1 |
| --- | --- | --- | --- |
| 1 (done) | Declare `interactive_user`, send Stop with `intent: "stop"`, and show and resume paused threads | Send and steer, Stop and resume | Yes |
| 2 (done) | Show messages that weren't saved, automatic retries, and fallback models | Failures and recovery | Yes |
| 3 (done) | Ask whether to trust a project | Project trust | Yes |
| 4 (done) | Complete the approval dialogs and let people change the approval mode | Approvals and questions, Approval mode | Yes |
| 5 (done) | Send `clientMessageId` and resend safely after a lost connection | Safe resend | Yes |
| 6 (done) | Show, edit, and remove queued messages | Queued messages | No |
| 7 (done) | Follow threads with `subscribe_sessions`, and store titles and **Done** in the engine | Live thread status, Titles and **Done** | No |
| 8 (done) | Close the gaps in the **Should** features: output of subagents and code, accounts and API keys, unconfirmed messages after quitting, images in the queue, archiving, and notifications for more threads | Safe resend, Queued messages, Live thread status, Titles, **Done**, and archive, Background work, Subagents, Goals, Accounts | No |
| 9 (done) | Build the **Can** features: fork, edit in place, send later, "Always allow" rules, cancel retries and compaction, and extensions and MCP servers | All **Can** features | No |
| 10 (done) | Build the **Nice to have** features: fast mode, branches, export, provider waits, job charts, HTML pages, file paths, and an early start for the prompt cache | All **Nice to have** features | No |

## Must support

| Feature | Support | Engine names | Gaps |
| --- | --- | --- | --- |
| Connect, open, join, and reopen threads | Full | `get_protocol_info`, `set_client_info`, `list_sessions`, `open_session`, `unload_session`, `session_closed`, `session_parked`, `session_replaced` | `session_replaced` is ignored. It matters only if another client swaps the session of a shared thread. |
| History, streaming replies, and tool output | Full | `get_state`, `get_entries`, `entry_appended`, `agent_start`, `agent_settled`, `turn_end`, `message_start`, `message_update`, `message_end`, `tool_execution_start`, `tool_execution_update`, `tool_execution_end` | |
| Model and thinking level | Full | `get_available_models`, `set_model`, `get_available_thinking_levels`, `set_thinking_level`, `model_changed`, `model_change_cancelled` | `model_change_cancelled` is ignored. |
| Compaction | Full | `compact`, `set_auto_compaction`, `compaction_start`, `compaction_end` | |
| Send and steer | Full | `prompt` | |
| Stop and resume | Full | `abort`, `interrupt`, `resume_session` | A thread that omo stopped for starting too many turns on its own (`engineTurnCap`) isn't shown as paused. |
| Approvals and questions | Full | `extension_ui_response`, `extension_ui_progress` | omo sends no preview of a file change, so Vellkite shows the lines from the arguments of the tool call. For a change that code makes, it says that omo didn't tell. Permanent grants for project skills (`grant_select`) are declared but not tested with a real skill. Typing an answer doesn't extend a question's time limit. |
| Failures and recovery | Full | `continue_from_leaf`, `auto_retry_start`, `auto_retry_end`, `retry_fallback_applied`, `retry_fallback_exhausted`, `retry_fallback_unavailable`, `summarization_retry_scheduled`, `summarization_retry_attempt_start`, `summarization_retry_finished`, `transcript_write_failed`, `session_recovered`, `extension_error` | |
| Project trust | Full | `get_project_trust`, `set_project_trust` | |

## Should support

| Feature | Support | Engine names | Gaps |
| --- | --- | --- | --- |
| Skills and commands | Full | `get_commands`, `commands_changed` | |
| Usage and limits | Full | `get_session_stats`, `get_subscription_limits`, `subscription_limits` | |
| Approval mode | Full | `set_permission_preset` | |
| Safe resend | Full | `get_effect_status`, `get_pending_inputs` | After you quit Vellkite, a message that the engine didn't get comes back to the message box and isn't sent by itself. |
| Queued messages | Full | `queue_update`, `dequeue_message`, `edit_queued_message`, `clear_queue`, `get_steering_messages`, `get_follow_up_messages` | The engine doesn't report attached images, so the queue shows only the ones that you sent since you opened the thread. An edit keeps them. |
| Live thread status | Full | `subscribe_sessions`, `unsubscribe_sessions`, `session_status`, `session_opened` | Vellkite follows each engine and terminal on this computer. Threads in a terminal send no notifications. |
| Titles, **Done**, and archive | Full | `set_session_name`, `set_session_settled`, `set_session_archived` | The list of the OmO app doesn't show changes from Vellkite unless the app reads them from omo. |
| Background work | Full | `list_background`, `eval_cells.list`, `eval_cells.peek`, `eval_cells.stop` | The engine can stop all commands, but not one of several. For that, Vellkite asks the agent. The engine also doesn't share what commands print. Vellkite uses `session_lifecycle` instead of `background_set`, because it includes watches. |
| Subagents | Full | `extension_event`, `extension_request` | Uses `omo.task.list`, `omo.task.output`, and `omo.task.cancel`, which `rpc.md` doesn't describe. You can't write to a subagent. |
| Goals | Full | None: uses `/goal`, status events, and a file | The engine reports the status, but the text of the goal is only in omo's file. If that format changes, Vellkite shows the status without the text. |
| Accounts | Full | `get_provider_accounts`, `login_start`, `login_cancel`, `account_reset`, `get_auth_providers`, `logout`, `account_order`, `account_pin`, `account_remove`, `login_api_key`, `verify_api_key`, `test_provider_account` | Warnings and limits appear only for Claude and ChatGPT. You can undo a pinned account, but not pin one. |

## Can support

| Feature | Support | Engine names | Gaps |
| --- | --- | --- | --- |
| Fork a thread | Full | `fork`, `clone`, `get_fork_messages` | Uses `forkFrom` of `open_session` instead, because these commands would replace the open thread. |
| Edit a message in place | Full | `edit_user_message`, `edit_assistant_message` | Your messages use `navigate_tree` and `prompt`, because no turn can start after `edit_user_message`. To go back to the replaced messages, use the branch view. |
| Send after the current turn | Full | `follow_up` | Uses `prompt` with `streamingBehavior`. |
| Review "Always allow" rules | Full | `list_remembered_permissions`, `remove_remembered_permission` | Shows the rules of the thread's folder. |
| Control retries and cancel compaction | Full | `abort_retry`, `set_auto_retry`, `abort_compaction` | `rpc.md` doesn't describe `abort_compaction`. Vellkite has no switch for automatic retries: `set_auto_retry` changes the settings of all of omo, and the engine doesn't report the current value. |
| Show loaded extensions and MCP servers | Full | `get_loaded_surfaces`, `loaded_surfaces_changed` | You can't add or change servers. |

## Nice to have

| Feature | Support | Engine names | Gaps |
| --- | --- | --- | --- |
| Fast mode | Full | `set_fast_mode`, `get_fast_mode`, `service_tier_changed` | The button appears only for ChatGPT subscription models, because omo refuses the others. Reads the mode from `get_state`. Tested with a stand-in for the provider, not with a real subscription. |
| Branch view | Full | `get_tree`, `navigate_tree`, `set_label`, `abort_branch_summary` | You can't name a branch, or have omo summarize the one that you leave. Reads the thread's file instead of `get_tree`, which nests one level for each message, too deep for Vellkite's JSON reader in long threads. |
| Export a thread | Full | `export_html`, `export_jsonl` | |
| "Waiting for the provider" status | Full | `provider_wait` | omo reports a wait after 15 seconds. |
| Job progress charts | Full | None: uses `job_widget_state` | Shown only while the job runs. |
| HTML pages from the agent | Partial | None: `inline_html` isn't declared | A button opens the page in your browser. Vellkite has no web view, so it can't show pages in the thread. |
| Open file paths from messages | Full | `resolve_path` | |
| Warm the prompt cache while you type | Full | `record_user_activity` | Has an effect only if omo keeps the prompt cache alive for the model. |

## Shouldn't support

| Group | Engine names | Reason |
| --- | --- | --- |
| Other devices and relays | `list_hands`, `select_hand`, `move_session`, `release_session`, `session_released`, `host_response`, `admit_external_message`, `wake` | Vellkite runs on the same computer as the engine. |
| Engine internals | `pause_for_run`, `cancel_for_run`, `resume_for_run`, `request_self_settle`, `hold_input`, `withdraw_held_input`, `warm`, `park_session`, `claim_session`, `set_session_context`, `list_session_spawns`, `memory_report`, `reload`, `check_reload_veto`, `drain_if_idle`, `get_recovery_page`, `release_recovery`, `cancel_attempt`, `reset_stream`, `release_tool_barrier`, `tool_barrier_waiting`, `tool_barrier_expired`, `append_session_entry`, `append_user_message`, `send_custom_message`, `set_retry_fallback`, `host_stalled`, `host_memory_pressure`, `host_trimmed` | For omo's own processes and for programs that control sessions. |
| Covered another way | `steer`, `new_session`, `switch_session`, `import_jsonl`, `attach_session`, `reclaim_session`, `release_attachment`, `detach_connection`, `close_session`, `retire_session`, `find_session`, `get_messages`, `get_snapshot`, `get_last_assistant_text`, `cycle_model`, `cycle_thinking_level`, `get_model_thinking_level`, `agent_end`, `turn_start`, `command_invocation`, `skill_invocation` | The commands and events that Vellkite uses already do this. |
| Editors for settings, skills, and MCP servers | `get_project_settings`, `set_project_setting`, `read_project_file`, `write_project_file`, `get_project_mcp_servers`, `set_project_mcp_servers`, `read_project_skill_file`, `write_project_skill_file`, `read_user_skill_file`, `write_user_skill_file`, `set_favorite_models`, `set_scoped_models`, `set_steering_mode`, `set_follow_up_mode` | A code editor or omo itself does this better. |
| Images on demand | `get_media` | `media_placeholders` would save at most 0.35 seconds in the background when an 87 MB thread with 90 images opens. omo already limits the history that it sends to about 8 MB, and Vellkite shows the end of the thread from its file first. |
| Direct shell and realtime audio | `bash`, `abort_bash`, `record_bash_result`, `cleanup_bash_output`, `bash_execution_update`, `realtime` | Vellkite supervises an agent. It isn't a terminal, and shared hosts refuse realtime audio. |
| Features of omo's own apps | `read_extension_state`, `set_telemetry_consent` | For example onboarding, feedback, telemetry, and browser control. |

## Update the registry

### Find new engine features

After an omo update, run this command in the repository root. You need `jq`. It prints the commands and capabilities that this file doesn't mention, and nothing if there are none:

```sh
(echo '{"id":"1","type":"get_protocol_info"}'; sleep 8) |
  omo --mode rpc --multi-session 2>/dev/null |
  jq -r 'select(.id == "1").data | "engine \(.serverVersion)", (.method_classes.classes | keys[]), .capabilities[]' |
  while read -r name; do grep -qF "\`$name\`" FEATURES.md || echo "$name"; done
```

The first line is always the engine version. If it's missing, the engine didn't answer in time, so increase `sleep`.

The engine doesn't list its events. To find new ones, set `DOCS` to the `docs` folder of the new version and run this command:

```sh
DOCS=~/.omo/binary-runtime/5.1.203/docs
sed -n '/^### Event Types/,/^### session_closed/p' "$DOCS/rpc.md" |
  grep -oE '^\| `[a-z_]+`' | tr -d '|` ' | sort -u |
  while read -r name; do grep -qF "\`$name\`" FEATURES.md || echo "$name"; done
```

These checks don't find new options of known commands, new events of extensions, or removed features. They also miss capabilities that only a shared host reports, such as `socket_auth`: 9 of the 116 in omo 5.1.203. For those, read `CHANGELOG.md` next to the `docs` folder.

### Record a change

1. Add each new command or event to a feature, or to a group in [Shouldn't support](#shouldnt-support). Add new capabilities to the list below.
2. When support changes, update the feature's level and gaps, the summary, and the v1 criteria in the same commit.
3. Update the review date and the engine version at the top.

### Known capabilities

The capabilities that omo 5.1.203 reports. They tell a client what the engine can do, and most belong to a feature above.

<details>
<summary>116 capabilities</summary>

`multi_session`, `session_spawns_v1`, `snapshot_cursor`, `ui_answer_ledger`, `secret_input_v1`, `dialog_observer`, `session_lifecycle`, `expected_host_instance`, `attach_session`, `session_replaced_origin`, `release_attachment`, `release_caller_aware`, `reclaim_session`, `auto_title_sessions`, `media_placeholders`, `durable_client_message_id`, `effect_ledger`, `subscription_limits`, `resolve_path`, `find_session`, `remembered_permissions`, `steer_when_idle`, `continue_from_leaf`, `abort_keep_queued`, `stop_keep_person_queued`, `eval_cells`, `background_set`, `auth_key_verify`, `provider_account_test`, `account_reset`, `queued_message_revision`, `expected_durable_session_v1`, `tool_barrier`, `user_activity`, `session_model_scope`, `session_model_apply_v1`, `session_held`, `session_row_hold`, `external_admission_position`, `delivery_notice`, `resume_session`, `resume_session_guarded_admission_v1`, `stream_start_timeout_state`, `attended`, `person_inputs`, `observe_reads`, `entries_tail`, `set_permission_preset_v1`, `prompt_answerer`, `retain_on_disconnect`, `open_session_header_cwd`, `open_session_fork`, `detach_connection`, `delegated_connection_v1`, `delegation_roles_v1`, `peer_agent_role_v1`, `same_account_delegation_v1`, `machine_op_v1`, `machine_op_identity_guard_v1`, `unload_session`, `unload_refuse_deliveries`, `unload_graceful`, `unload_session_dry_run`, `client_identity`, `move_session`, `move_session_revoke`, `move_session_copy`, `move_session_export_inline`, `move_session_import_files`, `move_session_import_session_dir`, `move_session_import_open`, `move_session_inline_max_bytes:1048576`, `move_session_identity`, `move_session_prepare_repository`, `move_session_prepare_occupied`, `move_session_status_landed_path`, `move_session_status_writable`, `move_session_status_landing`, `release_session_expect_id`, `move_session_ownership`, `session_relocation`, `session_context`, `session_kind`, `session_status`, `auto_title_per_session`, `durable_session_id`, `moved_path_guard`, `prompt_surface`, `prompt_surface_chat`, `browser_engine`, `host_tools`, `inline_html`, `session_env`, `retry_fallback_profile`, `retry_fallback_reasons`, `session_persona`, `session_persona_durable`, `session_grants`, `session_persistence_none`, `session_tools_none_enforced`, `session_retirement`, `retire_session`, `telemetry_consent`, `permission_preset_accept_edits`, `permission_preset_auto`, `warm`, `park_claim`, `tool_runtime:in-process`, `offload_api`, `extension_events`, `custom_unsupported`, `handoff_admission`, `endpoint_owner_fence`, `runtime_identity_handover`, `socket_auth`, `steer_as_text`

</details>
