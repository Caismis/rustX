"""Bounded browser integration script. Gates control provider emission only.

No rustX operation, interaction lifetime, or Tool behavior is simulated here.
"""
import json
from pathlib import Path

from fake_provider.scenario import (
    OPENAI_CHAT_COMPLETIONS,
    AdaptiveScenario,
    Expect,
    Finish,
    Gate,
    HttpError,
    Raw,
    RawResponse,
    Scenario,
    Step,
    Stream,
    Text,
    ToolCall,
    script_call,
    Usage,
)
from fake_provider.scenarios.conformance import SUMMARY_INSTRUCTION, summary_json


def confirm_operation(subject: str) -> Step:
    return Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", no_direct_tools=True,
               body_contains=("native_facts_json", subject)),
        Stream(Text(json.dumps({"decision": "ask", "explanation": "Confirm the prepared operation"})), Finish()),
    )


def web_console_dogfood() -> Scenario:
    def expected(prompt: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(prompt,))

    questions = json.dumps({"questions": [{
        "id": "direction", "header": "Direction", "question": "Keep runtime authority in rustX?",
        "options": [{"label": "Keep native (Recommended)", "description": "Use rustX owners."},
                    {"label": "Inspect first", "description": "Read the protocol."}],
        "multi_select": False,
    }]})
    return Scenario(
        "web_console_dogfood",
        Step(expected("Long action in A"), Stream(Text("A is running."), Gate("finish-a"), Text(" A finished."), Finish())),
        Step(expected("Use B while A runs"), Stream(Text("B stayed responsive."), Finish())),
        Step(expected("Approval please"), Stream(ToolCall("console-bash", "bash", json.dumps({
            "command": "printf console-approved; printf x >> console-effect",
        }, separators=(",", ":"))), Finish("tool_calls"))),
        confirm_operation("console-effect"),
        Step(expected("console-approved"), Stream(Text("Approval completed."), Finish())),
        Step(expected("Questionnaire please"), Stream(ToolCall("console-question", "ask_user_question", questions), Finish("tool_calls"))),
        Step(expected(r'\"selected\":[\"Keep native (Recommended)\"]'), Stream(Text("Questionnaire completed."), Finish())),
        Step(expected("Publish while detached"), Stream(Text("Preparing a question."), Gate("publish-question"),
             ToolCall("console-detached-question", "ask_user_question", questions), Finish("tool_calls"))),
        Step(expected(r'\"selected\":[\"Keep native (Recommended)\"]'), Stream(Text("Detached question completed."), Finish())),
    )


def web_workspace_picker() -> Scenario:
    def workspace_step(prompt: str, reply: str, skill: str, other: str) -> Step:
        return Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                   body_contains=(prompt, f"{skill} workspace only"), body_excludes=(f"{other} workspace only",)),
            Stream(Text(reply), Finish()),
        )

    return Scenario(
        "web_workspace_picker",
        workspace_step("Check Workspace A", "Workspace A is ready.", "picker-a", "picker-b"),
        workspace_step("Check Workspace B", "Workspace B is ready.", "picker-b", "picker-a"),
    )


SCENARIOS = {
    "web_console_dogfood": web_console_dogfood,
    "web_workspace_picker": web_workspace_picker,
}


def web_chat_history() -> Scenario:
    """Thirty-four accepted turns cross the native 64-entry bootstrap boundary."""
    steps = [Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(f"History {i}",)),
                  Stream(Text(f"Answer {i}"), Finish())) for i in range(34)]
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Rich reply",)),
                      Stream(Text("## Rich reply\n\n| Key | Value |\n| --- | --- |\n| native | history |\n\n```rust\nfn main() {}"),
                             Gate("settle-chat"), Text("\n```\n\n- **Settled**\n\n$x^2$"), Finish())))
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Keep this draft", "user_uploaded_files", "note.txt", ".agents/uploads/")),
                      Stream(Text("Uploaded workspace file received."), Finish())))
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Image please",)),
                      Stream(ToolCall("chat-image", "codemode", json.dumps({
                          "code": "image((await tools.mcp__image_fixture__render_image({})).content[0])",
                      })), Finish("tool_calls"))))
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("image omitted from this request", "chat-image")), Stream(Text("Image reference retained for a vision-capable model."), Finish("stop"))))
    return Scenario("web_chat_history", *steps)


SCENARIOS["web_chat_history"] = web_chat_history


def web_commands() -> Scenario:
    """Real native retry consumes the returned boundary input, never old output."""
    def expected(model: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=model,
                      body_contains=("Regenerate my uploaded note", "user_uploaded_files", "note.txt", ".agents/uploads/"),
                      body_excludes=("Original native answer", "Regenerated native answer"))
    return Scenario("web_commands",
                    Step(expected("second-model"), Stream(Text("Original native answer"), Finish(), Usage(100, 20))),
                    Step(expected("second-model"), Stream(Gate("retry-request-reached"), Text("Regenerated native answer"), Finish())),
                    Step(expected("second-model"), Stream(Gate("inherited-retry-reached"), Text("Inherited replay answer"), Finish())))


SCENARIOS["web_commands"] = web_commands


def web_response_retry(scenario: str = "web_response_retry", *, trace_tool: bool = False) -> Scenario:
    """Keep an earlier turn while a native sibling replay replaces this response."""
    def expected(prompt: str, **kwargs) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(prompt,), **kwargs)
    first = [Step(expected("Earlier question"), Stream(Text("Earlier answer stays."), Finish()))]
    if trace_tool:
        first = [
            Step(expected("Earlier question"), Stream(
                ToolCall("version-prefix-read", "read", '{"path":"version-prefix.txt"}'), Finish("tool_calls"))),
            Step(expected("Original tool result for the shared turn."), Stream(Text("Earlier answer stays."), Finish())),
        ]
    return Scenario(scenario, *first,
                    Step(expected("Retry this question"), Stream(Text("## Original response\n\nOld reply to replace."), Finish())),
                    Step(expected("Retry this question", body_excludes=("Original response", "Old reply to replace.")),
                         Stream(Gate("replay-request"), Text("## New response\n\nGenerating the replacement."),
                                Gate("replay-streaming"), Text("\n\nReplacement complete."), Finish())))


SCENARIOS["web_response_retry"] = web_response_retry
SCENARIOS["web_trace_response_retry"] = lambda: web_response_retry("web_trace_response_retry", trace_tool=True)


def web_inherited_message_versions() -> Scenario:
    def reply(prompt: str, answer: str) -> Step:
        return Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(prompt,)),
                    Stream(Text(answer), Finish()))

    return Scenario("web_inherited_message_versions",
                    reply("Original opening", "Original answer."),
                    reply("Revised opening", "Revised answer."),
                    reply("Original follow-up", "Follow-up answer."),
                    reply("Revised follow-up", "Revised follow-up answer."))


SCENARIOS["web_inherited_message_versions"] = web_inherited_message_versions


def web_user_message_versions() -> Scenario:
    """The three sends carry the selected input's native attachment projection."""
    def expected(prompt: str, *excludes: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                      body_contains=(prompt, "user_uploaded_files", "selected-input.txt"),
                      body_excludes=excludes)

    return Scenario(
        "web_user_message_versions",
        Step(expected("Draft a harbor summary."),
             Stream(Text("The harbor version is complete."), Finish())),
        Step(expected("Draft an orchard summary.", "Draft a harbor summary.", "The harbor version is complete."),
             Stream(Text("The orchard "), Gate("edited-stream"), Text("version is complete."), Finish())),
        Step(expected("Draft an orchard summary.", "Draft a harbor summary.", "The harbor version is complete.",
                      "The orchard version is complete."),
             Stream(Text("The regenerated orchard version is complete."), Finish())),
    )


SCENARIOS["web_user_message_versions"] = web_user_message_versions


def web_fork_feedback() -> Scenario:
    """One completed native turn, followed by browser-owned lineage navigation."""
    return Scenario("web_fork_feedback",
                    Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Fork source",)),
                         Stream(Text("Completed fork answer."), Finish())))


SCENARIOS["web_fork_feedback"] = web_fork_feedback


def web_sidebar_actions() -> Scenario:
    """Sidebar fork retains a native completion while its source keeps running."""
    def expected(prompt: str, **kwargs) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(prompt,), **kwargs)
    return Scenario("web_sidebar_actions",
                    Step(expected("Sidebar source"), Stream(Text("Completed sidebar answer."), Finish())),
                    Step(expected("Keep source running"), Stream(Text("Unfinished source output."), Gate("sidebar-source-running"), Text(" Source finished."), Finish()), allow_disconnect=True),
                    Step(expected("Fork follow-up", body_excludes=("Keep source running", "Unfinished source output.")),
                         Stream(Text("Fork kept the completed answer."), Finish())))


SCENARIOS["web_sidebar_actions"] = web_sidebar_actions


def web_composer_context() -> Scenario:
    """Native Todo and Goal owners feed the composer docks; one Human input waits in the mailbox.

    The provider only emits model calls. The Todo list, Goal state, continuation
    round admission and the pending inbound row all belong to rustX.
    """
    def expected(text: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(text,))

    return Scenario(
        "web_composer_context",
        Step(expected("Plan the composer docks"), Stream(
            script_call("todo-docks", "todo_write", json.dumps({"todos": [
                {"content": "Binding native Todo", "status": "in_progress"},
                {"content": "Render the Goal dock", "status": "pending"},
            ]})), Finish("tool_calls"))),
        Step(expected(r'\"counts\":{\"pending\":1,\"inProgress\":1,\"completed\":0}'), Stream(Text("Plan recorded."), Finish())),
        Step(expected("Keep working until the docks are verified"), Stream(script_call("goal-create", "create_goal", json.dumps(
            {"objective": "Verify the composer docks"})), Finish("tool_calls"))),
        Step(expected("Verify the composer docks"), Stream(Text("Goal recorded."), Finish())),
        Step(expected("Continue pursuing the current Goal"), Stream(
            Text("Continuing the Goal."), Gate("goal-round"), Text(" Round finished."), Finish())),
        Step(expected("Queued during the Goal round"), Stream(Text("Queued input handled."), Finish())),
        Step(expected("Continue pursuing the current Goal"), Stream(
            Text("Resumed work."), Gate("resumed-round"), Text(" Second round finished."), Finish())),
    )


SCENARIOS["web_composer_context"] = web_composer_context


def web_goal_schedule_cas() -> AdaptiveScenario:
    """Use each native creation receipt to pause that exact revision."""
    def receipt(request, call):
        results = [m for m in (request.json or {}).get("messages", [])
                   if m.get("role") == "tool" and m.get("tool_call_id") == call]
        if len(results) != 1 or not isinstance(results[0].get("content"), str):
            raise ValueError(f"expected one text result for {call}")
        value = json.loads(results[0]["content"].splitlines()[-1])
        goal = call.startswith("goal-")
        row = value.get("goal") if goal and isinstance(value, dict) else value
        if (not isinstance(row, dict) or not isinstance(row.get("id"), str) or not row["id"]
                or type(row.get("revision")) is not int or row["revision"] < 1):
            raise ValueError(f"invalid identity or revision for {call}")
        expected = "active" if call.endswith("-create") else "paused"
        if row.get("phase" if goal else "status") != expected:
            raise ValueError(f"expected {expected} state for {call}")
        return row

    def check_pause(requests, domain):
        before = receipt(requests[-2], f"{domain}-create")
        after = receipt(requests[-1], f"{domain}-pause")
        if after["id"] != before["id"] or after["revision"] != before["revision"] + 1:
            raise ValueError(f"pause did not advance the created {domain} by one revision")

    def select(requests):
        def invoke(call, name, **arguments):
            return Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                               body_contains=("Create and pause a release Goal and a weekly release reminder",),
                               tools_include=("codemode",)),
                        Stream(script_call(call, name, json.dumps(arguments)), Finish("tool_calls"))), False

        if len(requests) == 1:
            return invoke("goal-create", "create_goal", objective="Prepare the weekly release")
        if len(requests) == 2:
            goal = receipt(requests[-1], "goal-create")
            return invoke("goal-pause", "update_goal", action="pause",
                          goal_id=goal["id"], revision=goal["revision"])
        if len(requests) == 3:
            check_pause(requests, "goal")
            return invoke("schedule-create", "schedule_create", title="Weekly release", target="this_session",
                          rrule="DTSTART:20300107T090000Z\nRRULE:FREQ=WEEKLY;BYDAY=MO",
                          prompt="Review the release checklist")
        if len(requests) == 4:
            schedule = receipt(requests[-1], "schedule-create")
            return invoke("schedule-pause", "schedule_edit", action="update", active=False,
                          id=schedule["id"], revision=schedule["revision"])
        if len(requests) == 5:
            check_pause(requests, "schedule")
            return Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model"),
                        Stream(Text("Release Goal and reminder paused."), Finish())), True
        raise ValueError("unexpected Goal or Scheduler request")

    return AdaptiveScenario("web_goal_schedule_cas", select)


def web_scripted_tools() -> Scenario:
    """The host asks and delivers. Native state survives a script exception."""
    code = r"""const path = '.agents/reports/release-report.md';
await tools.write({path, content: '# Detailed release report\n'});
await tools.todo_write({todos: [{content: 'Deliver release report', status: 'completed'}]});
text('Detailed report written');
throw new Error('post-write ' + 'failure');"""
    def expected(*contains):
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=contains)

    return Scenario("web_scripted_tools",
        Step(expected("Prepare a release report and record the Todo"),
             Stream(ToolCall("report-format", "ask_user_question", json.dumps({"questions": [{
                 "id": "format", "question": "Which release report?", "options": [{"label": "Brief"}, {"label": "Detailed"}]
             }]})), Finish("tool_calls"))),
        Step(expected("Detailed"), Stream(ToolCall("scripted-delivery", "codemode", json.dumps({
                 "code": code,
             })), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", no_direct_tools=True,
                    body_contains=("native_facts_json", ".agents/reports/release-report.md", "# Detailed release report")),
             Stream(Text(json.dumps({"decision": "ask", "explanation": "Confirm the release report path"})), Finish())),
        Step(expected("Detailed report written", "post-write failure"),
             Stream(ToolCall("deliver-report", "present", json.dumps({"files": [
                 {"path": ".agents/reports/release-report.md", "description": "Release report"}
             ]})), Finish("tool_calls"))),
        Step(expected(".agents/reports/release-report.md"),
             Stream(Text("The report was written before the script failed and delivered afterwards."), Finish())))


SCENARIOS["web_goal_schedule_cas"] = web_goal_schedule_cas
SCENARIOS["web_scripted_tools"] = web_scripted_tools


def web_upload_conformance() -> Scenario:
    """The model requests ordinary workspace Tool IO, before/after source deletion.

    The glob only discovers the server-chosen batch name. The browser separately
    asserts the model request's exact absolute path against the upload receipt.
    No ArtifactStore or emulator filesystem reads participate.
    """
    command = "for f in .agents/uploads/*/acceptance.txt; do printf '%s\\n' \"$PWD/$f\"; cat \"$f\"; done"
    steps = []
    for phase in ("Source", "Destination"):
        steps.extend([
            Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                        body_contains=("Use my uploaded files", "<user_uploaded_files>", "acceptance.txt")),
                 Stream(ToolCall(f"upload-{phase.lower()}", "bash", json.dumps({
                     "command": command,
                 }, separators=(",", ":"))), Finish("tool_calls"))),
            confirm_operation("acceptance.txt"),
            Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                        body_contains=("UPLOAD_NATIVE_SENTINEL", ".agents/uploads/")),
                 Stream(Text(f"{phase} upload read through native Tool."), Finish())),
        ])
    return Scenario("web_upload_conformance", *steps)


SCENARIOS["web_upload_conformance"] = web_upload_conformance


def web_workflow_conformance() -> Scenario:
    from dataclasses import replace

    from .conformance import workflow_output
    return Scenario("web_workflow_conformance", *(
        replace(step, expect=replace(step.expect, model="console-model"))
        for step in workflow_output().steps
    ))


def web_workflow_observation() -> Scenario:
    return Scenario(
        "web_workflow_observation",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("workflow conformance request",), tools_include=("codemode",)),
             Stream(script_call("call-review-pr", "workflow__review_pr", '{"task":"workflow conformance request"}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Review the request",), tools_include=("read", "workflow_output")),
             Stream(Gate("workflow-child-admitted"), Text("Inspecting the review profile."),
                    ToolCall("call-child-read", "read", '{"path":".agents/agents/reviewer.md"}', pieces=2), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Workflow-only reviewer", "call-child-read"), tools_include=("workflow_output",)),
             Stream(Gate("workflow-child-read"), ToolCall("call-workflow-output", "workflow_output",
                    '{"passed":true,"summary":"native workflow child committed"}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("native workflow child committed",), body_excludes=("workflow_output",)),
             Stream(Text("workflow conformance complete"), Finish())),
    )

SCENARIOS["web_workflow_observation"] = web_workflow_observation

SCENARIOS["web_workflow_conformance"] = web_workflow_conformance


def web_removed_capability_history() -> Scenario:
    """Only model responses are scripted; rustX executes and records both tools."""
    return Scenario(
        "web_removed_capability_history",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Execute capabilities before removal",), tools_include=("read", "codemode")),
             Stream(ToolCall("history-read", "read", '{"path":"history-evidence.txt"}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("HISTORY_TOOL_RESULT_v1",), tools_include=("codemode",)),
             Stream(script_call("history-workflow", "workflow__history_flow", '{"message":"HISTORY_WORKFLOW_INPUT_v1"}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Saved HISTORY_WORKFLOW_INPUT_v1",)),
             Stream(Text("Original capabilities executed."), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Continue after capability removal",), tools_include=("codemode", "tool_search")),
             Stream(Text("Removed capabilities are absent from this request."), Finish())),
    )


SCENARIOS["web_removed_capability_history"] = web_removed_capability_history


def web_session_archive() -> Scenario:
    """One settled native history shared by browser and remote TUI exports."""
    return Scenario("web_session_archive", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Archive this Session",)),
        Stream(Text("Archive fixture settled."), Finish()),
    ))


SCENARIOS["web_session_archive"] = web_session_archive


def web_trace_convergence() -> Scenario:
    """Request input is frozen before the save and the automatic commit in the browser suite."""
    return Scenario(
        "web_trace_convergence",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Before automatic commit",)),
             Stream(Text("Frozen before configuration."), Gate("trace-before"), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("After automatic commit", "TRACE_NEW_INSTRUCTIONS")),
             Stream(Text("Frozen after the automatic commit."), Finish())),
    )


SCENARIOS["web_trace_convergence"] = web_trace_convergence


def web_harness_convergence() -> Scenario:
    """Real native Tool and status projection for the Issue #402 browser flow."""
    from fake_provider.scenario import Reasoning
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="second-model",
                      body_contains=("Converge the conversation",))
    return Scenario(
        "web_harness_convergence",
        Step(expected, Stream(Reasoning("## Plan\n\n- Inspect the workspace.\n- Keep **native authority**.\n\n`exact identity`"),
                              Text("I will prepare a small workspace change."),
                              ToolCall("write-402", "write", json.dumps({
                                  "path": "hello.txt",
                                  "content": "hello native world\n",
                              }, separators=(",", ":"))), Finish("tool_calls"))),
        Step(expected, Stream(Reasoning("Verify the committed file before answering."),
                              ToolCall("bash-402", "bash", json.dumps({"command": "cat hello.txt"})), Finish("tool_calls"))),
        Step(expected, Stream(ToolCall("read-402", "read", json.dumps({"path": "hello.txt"})), Finish("tool_calls"))),
        Step(expected, Stream(Text("## Workspace ready\n\nThe file was written and verified through native Tools."), Finish())),
    )


SCENARIOS["web_harness_convergence"] = web_harness_convergence


def web_agent_continuation() -> Scenario:
    """Hold real native parent/child requests, then interrupt and resume the child.

    Parent continuation and first child request can arrive in either order.
    The browser observes recorded input to release the correct provider gate;
    all Agent identity, cancellation, settlement, and continuation is native.
    """
    return Scenario(
        "web_agent_continuation",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("WEB_AGENT_PARENT",), tools_include=("codemode",)),
             Stream(ToolCall("web-agent-create", "codemode", json.dumps({
                 "code": 'await tools.agent__spawn({profile:"reviewer",task:"WEB_AGENT_CHILD: review the workspace"}); return 42;',
             })), Finish("tool_calls"))),
        *(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model"),
               Stream(Gate(f"agent-initial-{index}"), Text("Initial request completed."), Finish()),
               allow_disconnect=True) for index in range(2)),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("WEB_AGENT_RESUME",), body_excludes=("WEB_AGENT_PARENT",)),
             Stream(Gate("agent-resumed"), Text("Resumed canonical child report."), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("WEB_AGENT_PARENT", "Resumed canonical child report.")),
             Stream(Text("Parent received the resumed child report."), Finish())),
    )


SCENARIOS["web_agent_continuation"] = web_agent_continuation


def web_composer_identity() -> Scenario:
    """Two real native Attempts; editor tests hold only the decoded input ACK."""
    return Scenario("web_composer_identity", *[
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=(f"Composer identity {i}",)),
             Stream(Text(f"Canonical composer reply {i}"), Finish()))
        for i in range(2)
    ])


SCENARIOS["web_composer_identity"] = web_composer_identity


def web_reading_surface() -> Scenario:
    """300 real native Attempts exceed 512 transcript entries; gates prove follow."""
    steps = [Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                         body_contains=(f"Reading {i}",)),
                  Stream(Text(f"Native reading answer {i}\n\n" + "Readable history paragraph."), Finish()))
             for i in range(300)]
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                             body_contains=("Stream reading",)),
                      Stream(Text("Reading stream begins.\n\n"), Gate("reading-detached"),
                             Text("Detached output.\n\n" + "\n\n".join(
                                 f"Measured paragraph {i} retains position at checkpoint {i * i + 17}."
                                 for i in range(60))), Gate("reading-latest"),
                             Text("Following output.\n\n" + "\n\n".join(
                                 f"Live paragraph {i} advances the reading tail through checkpoint {i * i + 29}."
                                 for i in range(60))), Finish())))
    return Scenario("web_reading_surface", *steps)


SCENARIOS["web_reading_surface"] = web_reading_surface


def web_reading_scale_1000() -> Scenario:
    """Independent scaling measurement; the browser's 300-Attempt script is unchanged."""
    return Scenario("web_reading_scale_1000", *[
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=(f"Reading {i}",)),
             Stream(Text(f"Native reading answer {i}\n\n" + "Readable history paragraph."), Finish()))
        for i in range(1000)
    ])


SCENARIOS["web_reading_scale_1000"] = web_reading_scale_1000


def web_file_delivery() -> Scenario:
    """Ordinary Write/Bash/present Tool settlement; the browser owns no file facts."""
    markdown = '# Delivered report\r\n\r\n**Original** Unicode bytes.\r\n\r\n<script>globalThis.PWNED=1</script>\r\n\r\n![Remote illustration](https://example.org/tracker)\r\n\r\n![Local illustration](./relative-delivery-image.png)\r\n'
    script = r"""set -eu
printf 'plain\r\noriginal\r\n' > 'plain 空格.txt'
printf '%s\n' 'fn main() { println!("native"); }' > source.rs
base64 -d > pixel.png <<'PNG'
iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aD1sAAAAASUVORK5CYII=
PNG
printf '\000\001\377\200\012' > data.bin
head -c 307200 /dev/zero | tr '\0' x > large.txt
mkdir a b
printf '%s' 'Ambiguous basename' > a/report.md
printf '%s' 'Ambiguous basename' > b/report.md
printf '%s\n' '{"deliveries": [{"path": "a/report.md"}]}'
"""
    files = [{'path': name, 'description': description} for name, description in [
        ('.agents/reports/报告 file.md', 'Explicit Markdown report'), ('plain 空格.txt', 'Created by Bash'),
        ('source.rs', 'Source code'), ('pixel.png', 'Raster image'),
        ('data.bin', 'Unsupported inline format'), ('large.txt', 'Above the managed Artifact threshold'),
    ]]
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Deliver files explicitly',))
    def tool(call: str, name: str, arguments: dict[str, object]) -> Stream:
        return Stream(ToolCall(call, name, json.dumps(arguments, ensure_ascii=False)), Finish('tool_calls'))
    return Scenario('web_file_delivery',
        Step(expected, tool('delivery-write', 'write', {
            'path': '.agents/reports/报告 file.md',
            'content': markdown,
        })),
        confirm_operation("报告 file.md"),
        Step(expected, tool('delivery-bash', 'bash', {
            'command': script,
        })),
        confirm_operation("data.bin"),
        Step(expected, Stream(Text('I created report.md and 报告 file.md.'), Gate('delivery-before-declaration'),
                              ToolCall('delivery-malformed', 'present', json.dumps({'files': [{'path': '../escape'}]})), Finish('tool_calls'))),
        Step(expected, tool('delivery-present', 'present', {'files': files + [{'path': './.agents/reports/报告 file.md', 'description': 'Duplicate discarded'}]})),
        Step(expected, tool('delivery-repeat', 'present', {'files': [{'path': '.agents/reports/报告 file.md', 'description': 'Repeated explicit declaration'}]})),
        Step(expected, Stream(Text('Delivery finished.'), Finish())),
    )


SCENARIOS['web_file_delivery'] = web_file_delivery


def web_compaction() -> Scenario:
    """Manual compaction, a real questionnaire, then overflow compaction and continuation."""
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                      body_contains=("compaction-evidence-435",))
    return Scenario("web_compaction",
                    Step(expected, Stream(Text("Original context ready."), Finish(), Usage(32000, 20))),
                    Step(expected, Stream(Gate("manual-summary"), Text(summary_json("The user supplied compaction-evidence-435. Preserve that fact.")), Finish())),
                    Step(expected, Stream(ToolCall("after-compact-question", "ask_user_question", json.dumps({"questions": [{
                        "id": "continuation", "header": "Continuation", "question": "Continue after compaction?",
                        "options": [{"label": "Continue", "description": "Keep the compacted history."},
                                    {"label": "Inspect", "description": "Inspect the history first."}],
                    }]})), Finish("tool_calls"))),
                    Step(expected, HttpError(400, {"error": {"message": "context window exceeded", "type": "invalid_request_error", "code": "context_length_exceeded"}})),
                    Step(expected, Stream(Gate("automatic-summary"), Text(summary_json("Preserve compaction-evidence-435 and the user's instruction to continue.")), Finish())),
                    Step(expected, Stream(Text("Question answered after compaction."), Finish())),
                    Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Stop a partial reply",)),
                         Stream(Text("## Partial answer\n\nThis text was already released."), Gate("stop-partial"), Text("This must not appear after stopping."), Finish()), allow_disconnect=True),
                    Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Continue after stopping",)),
                         Stream(Text("Conversation continued after stopping."), Finish())))


SCENARIOS["web_compaction"] = web_compaction


def pressure_compaction(background: bool) -> AdaptiveScenario:
    name = "proactive_compaction" if background else "blocking_compaction"
    goal = "Keep parser tests offline."
    expected = {"protocol": OPENAI_CHAT_COMPLETIONS, "model": "console-model"}

    def select(requests):
        if len(requests) > (4 if background else 3):
            raise ValueError("unexpected request after adoption")
        if len(requests) == 1:
            return Step(Expect(**expected, body_contains=("parser history",)),
                        Stream(Text("History recorded."), Finish())), False
        if SUMMARY_INSTRUCTION in requests[-1].body_text:
            return Step(Expect(**expected, no_direct_tools=True,
                               body_contains=("parser history",), body_excludes=("new constraint",)),
                        Stream(Gate("pressure-summary"), Text(summary_json(goal)), Finish())), False
        if background and len(requests) < 4:
            return Step(Expect(**expected, body_contains=("new constraint", "parser history"),
                               body_excludes=(goal,)), Stream(Gate("pressure-primary"),
                               Text("Foreground continued."), Finish())), False
        return Step(Expect(**expected, body_contains=(goal, "new constraint"),
                           body_excludes=("parser history",)), Stream(Text("Adopted offline plan."), Finish())), True

    gates = ("pressure-summary", "pressure-primary") if background else ("pressure-summary",)
    return AdaptiveScenario(name, select, gates)


SCENARIOS["blocking_compaction"] = lambda: pressure_compaction(False)
SCENARIOS["proactive_compaction"] = lambda: pressure_compaction(True)


def web_stop() -> Scenario:
    """Provider gates cover real cancellation before/during output and Tools."""
    import hashlib

    from fake_provider.scenario import Reasoning

    long_body = "\n".join(f"Record {index:04d}: {hashlib.sha256(str(index).encode()).hexdigest()}" for index in range(512))

    def expected(prompt: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(prompt,))

    return Scenario("web_stop",
        Step(expected("Stop before output"), Stream(Gate("stop-empty"), Text("Abandoned empty response."), Finish()), allow_disconnect=True),
        Step(expected("Stop during reasoning"), Stream(Reasoning("Preserved reasoning before Stop."), Gate("stop-reasoning"), Text("Abandoned reasoning response."), Finish()), allow_disconnect=True),
        Step(expected("Stop during text"), Stream(Reasoning("Preserved reasoning beside text."), Text("## Preserved partial answer\n\nAlready delivered text.\n\n```rust\nfn unfinished() {"), Gate("stop-text"), Text("Abandoned text response."), Finish()), allow_disconnect=True),
        Step(expected("Stop during long text"), Stream(Text("## Long partial answer\n\n"), Text(long_body + "\n\nPreserved long tail.", pieces=16), Gate("stop-long"), Text("Abandoned long response."), Finish()), allow_disconnect=True),
        Step(expected("Stop during proposal"), Stream(Text("Preparing a file without executing it."),
            Raw(b'data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"stopped-write","type":"function","function":{"name":"write","arguments":"{\\\"path\\\":"}}]},"finish_reason":null}]}\n\n'),
            Gate("stop-proposal"), Finish("tool_calls")), allow_disconnect=True),
        Step(expected("Stop running tool"), Stream(ToolCall("stopped-bash", "bash", json.dumps({
            "command": "sleep 30; printf must-not-run >> stop-effect",
        }, separators=(",", ":"))), Finish("tool_calls"))),
        confirm_operation("stop-effect"),
        Step(expected("Continue after all stops"), Stream(Text("The conversation continued after all stops."), Finish())))


SCENARIOS["web_stop"] = web_stop


def web_advanced_documents() -> Scenario:
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Preview advanced files',))
    files = [{'path': name} for name in ['sample.pdf', 'sample.docx', 'sample.pptx', 'sample.xlsx', 'benign.html', 'hostile.html', 'malformed.pdf', 'encrypted.pdf']]
    history = '\n\n'.join(f'Document reading paragraph {i}. ' + 'Keep the original document preview open. ' * 8 for i in range(12))
    return Scenario('web_advanced_documents',
        Step(expected, Stream(ToolCall('documents-present', 'present', json.dumps({'files': files})), Finish('tool_calls'))),
        Step(expected, Stream(Text('Documents delivered.'), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Keep document previews active',)),
             Stream(Text(history + '\n\nDocument preview remains active.'), Gate('document-stream'), Text(' Streaming continues.'), Finish())),
    )

SCENARIOS['web_advanced_documents'] = web_advanced_documents


def web_preview_workspace() -> Scenario:
    """Committed exact sources followed by gated live conversation growth."""
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Preview workspace files',))
    files = [{'path': name} for name in ['a/sample.pdf', 'b/sample.pdf', 'sample.docx', 'sample.pptx', 'sample.xlsx', 'benign.html', 'notes.txt', 'second.txt']]
    history = '\n\n'.join(f'Workspace reading paragraph {i}. ' + 'Preserve this detached reading position. ' * 8 for i in range(18))
    return Scenario('web_preview_workspace',
        Step(expected, Stream(ToolCall('workspace-present', 'present', json.dumps({'files': files})), Finish('tool_calls'))),
        Step(expected, Stream(Text('Workspace files delivered.'), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Keep workspace previews active',)),
             Stream(Text(history + '\n\nWorkspace preview remains active.'), Gate('workspace-stream'), Text(' New streamed workspace content.'), Finish())),
    )


SCENARIOS['web_preview_workspace'] = web_preview_workspace


def web_geometry_previews() -> Scenario:
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Inspect the CAD model',))
    files = [{'path': name} for name in ['mounting-bracket.step', 'mounting-bracket.glb', 'notes.md']]
    return Scenario('web_geometry_previews',
        Step(expected, Stream(ToolCall('geometry-present', 'present', json.dumps({'files': files})), Finish('tool_calls'))),
        Step(expected, Stream(Text('The model files are ready to inspect.'), Finish())),
    )


SCENARIOS['web_geometry_previews'] = web_geometry_previews


def web_geometry_streams() -> Scenario:
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model='console-model', body_contains=('Inspect the geometry sources',))
    files = [{'path': name} for name in ['cube.stl', 'cube.glb', 'cube.step', 'cube.iges', 'cube.brep', 'notes.md']]
    return Scenario('web_geometry_streams',
        Step(expected, Stream(ToolCall('geometry-stream-present', 'present', json.dumps({'files': files})), Finish('tool_calls'))),
        Step(expected, Stream(Text('The geometry sources are ready to inspect.'), Finish())),
    )


SCENARIOS['web_geometry_streams'] = web_geometry_streams



SCENARIOS['web_artifact_document'] = lambda: Scenario('web_artifact_document')
SCENARIOS["web_fleet"] = lambda: Scenario("web_fleet")


def web_fleet_management() -> Scenario:
    """The model proposes stopping the user-started Run."""
    def expected(*needles: str, tools: tuple[str, ...] = ()) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=needles, tools_include=tools)

    # Creation writes revision 1, the creator's join makes it 2 and the user's Start makes it 3.
    stop = json.dumps({"operation_id": "stop-launch", "expected_revision": "3", "action": {"kind": "stop"}})
    return Scenario(
        "web_fleet_management",
        Step(expected("Stop the Launch Fleet", tools=("codemode",)),
             Stream(script_call("fleet-stop", "fleet_manage", stop), Finish("tool_calls"))),
        Step(expected("interruptions"), Stream(Text("Launch is stopped."), Finish())),
    )


SCENARIOS["web_fleet_management"] = web_fleet_management


def web_fleet_spawn() -> Scenario:
    def expected(*needles: str, tools: tuple[str, ...] = ()) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=needles, tools_include=tools)

    nested = json.dumps({"operation_id": "recruit", "expected_revision": "4", "name": "Writer",
                         "brief": "Write release notes", "approval_mode": "plan"})
    spawn = json.dumps({"operation_id": "recruit", "expected_revision": "3", "name": "Reviewer",
                        "brief": "Check the manifest", "approval_mode": "full_access"})
    return Scenario(
        "web_fleet_spawn",
        Step(expected("Recruit a reviewer", tools=("codemode",)),
             Stream(script_call("recruit", "fleet_spawn", spawn), Finish("tool_calls"))),
        Step(expected(), Stream(Text("Recruitment cancelled."), Finish())),
        Step(expected("Try recruitment again", tools=("codemode",)),
             Stream(script_call("retry", "fleet_spawn", spawn), Finish("tool_calls"))),
        # Either the creator's continuation or the recruit's first request can arrive first.
        Step(expected(), Stream(Text("Acknowledged."), Finish())),
        Step(expected(), Stream(Text("Acknowledged."), Finish())),
        Step(expected("Recruit a writer", tools=("codemode",)),
             Stream(script_call("writer", "fleet_spawn", nested), Finish("tool_calls"))),
        Step(expected(), Stream(Text("Ready."), Finish())),
        Step(expected(), Stream(Text("Ready."), Finish())),
    )


SCENARIOS["web_fleet_spawn"] = web_fleet_spawn


def web_model_errors() -> Scenario:
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model")
    return Scenario("web_model_errors",
        Step(expected, HttpError(401, {"error": {"message": "Fixture authentication rejected", "type": "authentication_error"}})),
        Step(expected, Stream(Text("Partial output stays readable."), Gate("invalid-response"),
                             Raw(b'data: {"choices":"invalid"}\n\n')), allow_disconnect=True),
        Step(expected, Stream(Text("Conversation recovered after model errors."), Finish())))

SCENARIOS["web_model_errors"] = web_model_errors


def web_model_probe() -> Scenario:
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Reply with OK.",))
    return Scenario("web_model_probe",
        Step(expected, Stream(Text("OK"), Finish())),
        Step(expected, HttpError(401, {"error": {"message": "Fixture authentication rejected"}})),
        Step(expected, Stream(Text("OK"), Finish())))


SCENARIOS["web_model_probe"] = web_model_probe


def web_model_deletion() -> Scenario:
    def reply(model: str, prompt: str, answer: str) -> Step:
        return Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=model, body_contains=(prompt,)),
                    Stream(Text(answer), Finish()))

    return Scenario("web_model_deletion",
        reply("console-model", "Before model deletion", "Existing conversation history."),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="second-model", body_contains=("Start with the replacement",)),
             Stream(Gate("new-conversation-ready"), Text("New conversation uses the replacement."), Finish())),
        reply("second-model", "Continue the old conversation", "Old conversation continues after reselecting."))


SCENARIOS["web_model_deletion"] = web_model_deletion


def web_timeout_retry() -> Scenario:
    def expected(prompt: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(prompt,))

    partial = "Partial answer before the idle timeout."
    recover = expected("Timeout and recover")
    exhausted = expected("Exhaust retries")
    rate_limited = expected("Wait for the provider")
    stop = expected("Stop during retry")
    timeout = HttpError(408, {"error": {"message": "Fixture model response timeout", "type": "timeout"}})
    return Scenario("web_timeout_retry",
        Step(recover, Stream(Text(partial), Gate("timeout-partial")), allow_disconnect=True),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Timeout and recover",), body_excludes=(partial,)),
             Stream(Gate("retry-started"), Text("Recovered after timeout."), Finish())),
        *(Step(exhausted, HttpError(503, {"error": {"message": f"Fixture service unavailable {i}."}}))
          for i in range(1, 5)),
        Step(rate_limited, RawResponse(status=429,
            headers={"Content-Type": "application/json", "Retry-After": "6"},
            script=(Raw(b'{"error":{"message":"Fixture rate limit.","type":"rate_limit_error"}}'),))),
        Step(rate_limited, Stream(Gate("retry-after-started"), Text("Recovered after rate limit."), Finish())),
        Step(stop, timeout),
        Step(stop, Stream(Gate("stop-retry"), Text("Late retry output must stay hidden."), Finish()), allow_disconnect=True))

SCENARIOS["web_timeout_retry"] = web_timeout_retry

def web_terminal_ownership() -> Scenario:
    """One native message supplies a branch boundary; ownership changes run no model work."""
    return Scenario(
        "web_terminal_ownership",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("Ownership branch seed",)),
             Stream(Text("Committed ownership test boundary."), Finish())),
    )


SCENARIOS["web_terminal_ownership"] = web_terminal_ownership


def web_child_capabilities() -> Scenario:
    """Full native child streaming, active/inactive uploads and output deliveries."""
    return Scenario(
        "web_child_capabilities",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("CHILD_CAPABILITIES_PARENT",), tools_include=("codemode",)),
             Stream(script_call("child-capabilities-create", "agent__spawn", json.dumps({
                 "profile": "reviewer",
                 "task": "CHILD_CAPABILITIES_TASK",
             }, separators=(",", ":"))), Finish("tool_calls"))),
        *(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model"),
               Stream(Text("Live child first chunk."), Gate(f"child-first-{index}"),
                      Text(" Second live chunk."), Gate(f"child-second-{index}"), Finish())) for index in range(2)),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", tools_include=("write",),
                    body_contains=("ACTIVE_CHILD_UPLOAD", "active.txt", "user_uploaded_files", ".agents/uploads/"),
                    body_excludes=("CHILD_CAPABILITIES_PARENT",)),
             Stream(ToolCall("child-write-report", "write", json.dumps({
                 "path": "child-report.md",
                 "content": "# Child deliverable\n\n**Verified native output.**\n",
             }, separators=(",", ":"))), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("child-write-report",)),
             Stream(ToolCall("child-present-report", "present", json.dumps({"files": [{"path":"child-report.md", "description":"Child result"}]})), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", tools_include=("codemode",)),
             Stream(ToolCall("child-image", "codemode", json.dumps({
                 "code": "image((await tools.mcp__image_fixture__render_image({})).content[0])",
             })), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("child-image",)),
             Stream(Text("Canonical child final report."), Finish(), Usage(400, 40))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                    body_contains=("resume.txt", "user_uploaded_files", "CHILD_CAPABILITIES_TASK"),
                    body_excludes=("CHILD_CAPABILITIES_PARENT",)),
             Stream(Text("File-only child continuation completed."), Finish(), Usage(500, 30))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("CHILD_CAPABILITIES_PARENT",)),
             Stream(Text("Parent and child remain independent."), Finish())),
    )

SCENARIOS["web_child_capabilities"] = web_child_capabilities


def web_config_repair() -> Scenario:
    """Automatic configuration repair needs no model request at all (#464)."""
    return Scenario("web_config_repair")


SCENARIOS["web_config_repair"] = web_config_repair


def web_fork_source_reading() -> Scenario:
    """Seed distant history; every source navigation remains a read."""
    return Scenario("web_fork_source_reading", *web_reading_surface().steps[:-1])


SCENARIOS["web_fork_source_reading"] = web_fork_source_reading


def web_large_write() -> Scenario:
    """A real write with deferred arguments followed by native file delivery."""
    content = "# Native write report\n\n" + "\n".join(
        f"Row {i}: preserve original content 水 and native tool identity." for i in range(300)
    )
    expected = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model")
    return Scenario("web_large_write",
        Step(expected, Stream(ToolCall("large-write", "write", json.dumps({
            "path": "large-write.md",
            "content": content,
        }, ensure_ascii=False, separators=(",", ":"))), Finish("tool_calls"))),
        Step(expected, Stream(ToolCall("large-write-present", "present", json.dumps({
            "files": [{"path": "large-write.md", "description": "Native write report"}],
        })), Finish("tool_calls"))),
        Step(expected, Stream(Text("Large write finished."), Finish())),
    )


SCENARIOS["web_large_write"] = web_large_write


def web_workflow_review() -> Scenario:
    from dataclasses import replace
    original = web_workflow_conformance()
    steps = list(original.steps)
    report = {"overview": "## Review report\n\nThe workflow read the request and completed its analysis.",
              "issues": ["Check the release version before publishing."], "candidate": None}
    steps[0] = replace(steps[0], respond=Stream(script_call("call-review-pr", "workflow__review_pr", json.dumps({"task": "workflow conformance request", "report": report})), Finish("tool_calls")))
    steps[-1] = replace(steps[-1], expect=replace(steps[-1].expect, body_contains=("workflow conformance request",)))
    return Scenario("web_workflow_review", *steps)


SCENARIOS["web_workflow_review"] = web_workflow_review


def web_session_title_primary() -> Scenario:
    """Primary execution is independent of the title provider's physical order."""
    return Scenario("web_session_title_primary", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
               body_contains=("Investigate the cache invalidation bug",)),
        Stream(Text("Primary task completed."), Finish(), Usage(40, 8)),
    ))


def web_session_title_auxiliary() -> Scenario:
    """Assert native Title semantics at the real HTTP provider boundary."""
    return Scenario("web_session_title_auxiliary", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="title-model", no_direct_tools=True,
               body_contains=("Investigate the cache invalidation bug", "Write a concise title"),
               json_subset={"max_completion_tokens": 128, "title_tag": "explicit-native"}),
        Stream(Gate("title-dispatched"), Text("Cache invalidation investigation"), Finish(), Usage(30, 5)),
    ))


SCENARIOS["web_session_title_primary"] = web_session_title_primary
SCENARIOS["web_session_title_auxiliary"] = web_session_title_auxiliary


def web_auxiliary() -> Scenario:
    """A real concurrent Agent plus one ephemeral question and one cancellation."""
    def expected(text: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(text,))
    return Scenario("web_auxiliary",
        Step(expected("Primary remains running"), Stream(Text("Primary provisional text."), Gate("primary"), Text(" Primary complete."), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", no_direct_tools=True, body_contains=("What has been committed?", "Answer the temporary question"), body_excludes=("Primary provisional text.",)), Stream(Text("Temporary answer: "), Gate("btw"), Text("committed snapshot only."), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", no_direct_tools=True, body_contains=("Cancel this side question",), body_excludes=("Temporary answer:", "Primary provisional text.")), Stream(Text("Provisional to cancel."), Gate("cancel-btw"), Finish()), allow_disconnect=True),
    )


SCENARIOS["web_auxiliary"] = web_auxiliary


def auxiliary_classification_transport() -> Scenario:
    """Real named RPC, concurrent primary work and strict domain acceptance."""
    def expected(text: str, auxiliary: bool = False) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="integration-model",
                      body_contains=(text,), no_direct_tools=auxiliary)
    return Scenario("auxiliary_classification_transport",
        Step(expected("Primary classification control"), Stream(Text("Primary control"), Gate("primary"), Text(" complete."), Finish())),
        Step(expected("classify valid input", True), Stream(Text('{"label":"yes"}'), Finish())),
        Step(expected("classify invalid input", True), Stream(Text('{"label":"yes","extra":true}'), Finish())),
    )


SCENARIOS["auxiliary_classification_transport"] = auxiliary_classification_transport


def web_queue_steering() -> Scenario:
    """Hold a live generation while the browser promotes three queued messages."""
    return Scenario(
        "web_queue_steering",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, body_contains=("Begin queue review",)),
             Stream(Text("Review started."), Gate("queue-review"), Text(" Finished the original request."), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, body_contains=("First revision", "Second revision", "Third revision", "Direct steer")),
             Stream(Gate("queue-revisions-received"), Text("Reviewed all three revisions."), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, body_contains=("Separate follow-up",)),
             Stream(Text("Answered the separate follow-up."), Finish())),
    )


SCENARIOS["web_queue_steering"] = web_queue_steering


def web_bash_promotion() -> Scenario:
    def expected(text: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(text,))

    command = (
        "IFS= read -r promotion_port < promotion.listener && "
        "exec 9<>\"/dev/tcp/127.0.0.1/$promotion_port\" || exit 1; "
        "printf '%s\\n' \"$$\" >&9; "
        "printf '%s\\n' \"$$\" >> promotion.pids; "
        "printf 'before pid=%s\\n' \"$$\"; "
        "while [ ! -f promotion.release ] && [ \"$SECONDS\" -lt 180 ]; do sleep 1; done; "
        "printf 'after pid=%s\\n' \"$$\"; "
        "while [ ! -f promotion.cleanup ] && [ \"$SECONDS\" -lt 200 ]; do sleep 1; done"
    )
    return Scenario("web_bash_promotion",
        Step(expected("Run the foreground promotion probe"), Stream(ToolCall("promotion-bash", "bash", json.dumps({
            "description": "Record the running Bash process",
            "command": command,
        })), Finish("tool_calls"))),
        confirm_operation("promotion.pids"),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(
            r'\"background_reason\":\"foreground_timeout\"', r'\"status\":\"running\"',
            r'\"job_id\":\"', r'\"full_output_path\":\"',
        )), Stream(Text("The shell is continuing in the background."), Finish())),
        Step(expected("Continue while the shell runs"), Stream(Text("Chat continued while the shell ran."), Finish())),
        Step(expected("settled: cancelled"), Stream(Text("The shell has stopped."), Finish())))


SCENARIOS["web_bash_promotion"] = web_bash_promotion


def web_a2ui_express() -> Scenario:
    sample = '''评分如下。

```
<a2ui>
$/title = "模型嘉豪指数"
$/subtitle = "模型与评价"
$/models = [
  {name: "Claude Mythos 5.2", verdict: "赛级嘉豪"},
  {name: "Gemini 4 Neon", verdict: "Carbon 换皮"}
]
root = Card(Column([
  Text($/title, "h3"),
  Text($/subtitle, "caption"),
  List([
    Row([Text($/models/0/name), Text($/models/0/verdict, "caption")]),
    Row([Text($/models/1/name), Text($/models/1/verdict, "caption")])
  ]),
  Button(Text("打开 HN"), action=openUrl("https://news.ycombinator.com")),
  Button(Text("HTTP 链接"), action=openUrl("http://example.com")),
  Button(Text("相对链接"), action=openUrl("//example.com")),
  Button(Text("脚本链接"), action=openUrl("javascript:")),
  Button(Text("无效链接"), action=openUrl("https://")),
  Button(Text("加载 11–15 名"), action=Event("load_more"))
]))
</a2ui>
```

以上为示例。'''
    return Scenario("web_a2ui_express", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Render ratings",)),
        Stream(Text(sample), Finish()),
    ))


SCENARIOS["web_a2ui_express"] = web_a2ui_express


def web_a2ui_official() -> Scenario:
    # A2UI Express technical specification: notification card and @index template.
    # github.com/a2ui-project/a2ui/blob/main/specification/proposals/express/a2ui_express.md
    sample = """<a2ui>
$/icon = "check"
$/title = "Enable notification"
$/description = "Choose whether to receive notifications."
root = Card(main_column)
main_column = Column([icon, title, description, actions], _, "center")
icon = Icon($/icon)
title = Text($/title, "h3")
description = Text($/description, "body")
actions = Row([yes_btn, no_btn], "center")
yes_btn_text = Text("Yes")
yes_btn = Button(yes_btn_text, _, Event("accept"))
no_btn_text = Text("No")
no_btn = Button(no_btn_text, _, Event("decline"))
</a2ui>

<a2ui>
$/items = [
  {label: "Alpha", quantity: 3, amount: 1299.5},
  {label: "Beta", quantity: 7, amount: 1499.25}
]
$/date = "2026-11-20"
root = Card(Column([Text(formatDate($/date, "yyyy-MM-dd")), itemList]))
itemList = List(_template($/items, itemRow))
itemRow = Row([
  Text(@index(offset=1)), Text($label),
  Slider(label="Quantity", min=0, max=10, value=$quantity),
  Text(formatString("Quantity: ${formatNumber(value: quantity, decimals: 1)}")),
  Text(formatCurrency($amount, currency="USD")),
  Button(child=Text("Reply"), action=Event("reply", userMessage=formatString("Replying to ${label}: ${quantity}")))
])
</a2ui>

<a2ui>
root = List(marker="number", items=["Connect your repository", "Pick a framework preset", "Deploy the main branch"])
</a2ui>"""

    def expected(message: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(message,))

    return Scenario("web_a2ui_official",
        Step(expected("Render official Express"), Stream(Text(sample), Finish())),
        Step(expected("Replying to Beta: 10"), Stream(Text("Reply accepted."), Finish())),
        Step(expected("accept"), Stream(Text("Notifications accepted."), Finish())))


SCENARIOS["web_a2ui_official"] = web_a2ui_official


def web_a2ui_controls() -> Scenario:
    card = """<a2ui>
$/score = 3
$/enabled = false
$/name = "原名"
$/date = "2026-11-19"
$/selection = ["A"]
root = Card(Column([
  Slider("评分", 0, 10, $/score), Text(formatString("${/score} 分")),
  CheckBox("显示详情", $/enabled), Text($/enabled),
  TextField("名称", $/name), Text($/name),
  DateTimeInput($/date, true, false, _, _, "日期"), Text($/date),
  ChoicePicker("分组", "multipleSelection", [{label:"乙组",value:"B"}], $/selection, "chips", true),
  Button(Text("提交到会话"), "primary", Event("submit"))
]))
</a2ui>"""
    return Scenario("web_a2ui_controls", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Show controls",)),
        Stream(Text(card + "\n\n" + card), Finish()),
    ))


SCENARIOS["web_a2ui_controls"] = web_a2ui_controls


def web_a2ui_catalog_gallery(batch: int) -> Scenario:
    source = Path(__file__).resolve().parents[5] / "web-console/test/fixtures/playground-express.json"
    fixture = json.loads(source.read_text(encoding="utf-8"))
    entries = {**fixture["official"], **fixture["additional"]}
    names = sorted(entries)[(batch - 1) * 16:batch * 16]
    samples = "\n\n".join(f"### {name} preview\n\n<a2ui>\n{entries[name]}\n</a2ui>" for name in names)
    reply = f"Catalog preview starts here.\n\n{samples}\n\nCatalog preview ends here."
    return Scenario(f"web_a2ui_catalog_gallery_{batch}", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Show Playground gallery",)),
        Stream(Text(reply), Finish()),
    ))


for catalog_batch in range(1, 9):
    SCENARIOS[f"web_a2ui_catalog_gallery_{catalog_batch}"] = lambda batch=catalog_batch: web_a2ui_catalog_gallery(batch)


def web_a2ui_catalog_interactions() -> Scenario:
    source = Path(__file__).resolve().parents[5] / "web-console/test/fixtures/playground-express.json"
    samples = json.loads(source.read_text(encoding="utf-8"))["official"]
    chart_examples = [samples[name] for name in ("WeatherCard", "Svg", "DataTable", "Tabs", "Switch")]
    event = 'surface("inline")\nroot = Pressable(children=[Text("Select forecast")], onClick=Event("select", userMessage="Forecast selected"))'
    chart_examples.append('surface("inline")\nroot = HtmlView(r"""<svg viewBox="0 0 300 80" role="img" aria-label="Inline vector arrows"><path d="M20 60 H240 M20 60 V12" stroke="teal" stroke-width="3" fill="none"/><text x="244" y="65">v</text><text x="30" y="20">F</text></svg>""", "Inline SVG markup", 180)')
    reply = "Here are the Playground examples.\n\n" + "\n\n".join(
        f"<a2ui>\n{sample}\n</a2ui>" for sample in [*chart_examples, event]
    )
    return Scenario("web_a2ui_catalog_interactions",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Show Playground controls",)),
             Stream(Text(reply), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Forecast selected",)),
             Stream(Text("Forecast action confirmed."), Finish())))


SCENARIOS["web_a2ui_catalog_interactions"] = web_a2ui_catalog_interactions


def web_a2ui_market() -> Scenario:
    card = """<a2ui>
$/candles = [
  {date: "10-09", open: 233.84, high: 233.92, low: 229.11, close: 229.28},
  {date: "10-12", open: 228.73, high: 228.86, low: 224.90, close: 226.32},
  {date: "10-13", open: 224.34, high: 228.64, low: 223.06, close: 228.52},
  {date: "10-14", open: 225.53, high: 226.00, low: 219.64, close: 221.30},
  {date: "10-15", open: 215.30, high: 218.47, low: 212.85, close: 217.23},
  {date: "10-16", open: 216.56, high: 218.68, low: 213.32, close: 214.13},
  {date: "10-19", open: 218.10, high: 219.62, low: 214.70, close: 217.09},
  {date: "10-20", open: 215.98, high: 218.46, low: 212.77, close: 216.47},
  {date: "10-21", open: 220.96, high: 222.19, low: 217.66, close: 221.97},
  {date: "10-22", open: 217.13, high: 218.88, low: 211.26, close: 212.21},
  {date: "10-23", open: 210.99, high: 213.85, low: 210.18, close: 210.96},
  {date: "10-26", open: 213.11, high: 217.75, low: 212.61, close: 216.00},
  {date: "10-27", open: 218.31, high: 219.19, low: 215.53, close: 217.94},
  {date: "10-28", open: 219.92, high: 219.99, low: 214.47, close: 215.38},
  {date: "10-29", open: 214.36, high: 215.33, low: 212.08, close: 213.66},
  {date: "10-30", open: 208.94, high: 209.06, low: 200.92, close: 204.64},
  {date: "11-02", open: 207.53, high: 209.98, low: 201.66, close: 202.06},
  {date: "11-03", open: 207.96, high: 209.14, low: 205.93, close: 206.69},
  {date: "11-04", open: 203.50, high: 206.79, low: 199.68, close: 200.13},
  {date: "11-05", open: 196.07, high: 196.25, low: 181.46, close: 181.60},
  {date: "11-06", open: 191.10, high: 194.90, low: 185.22, close: 186.64},
  {date: "11-09", open: 173.07, high: 179.92, low: 170.24, close: 178.67},
  {date: "11-10", open: 173.97, high: 174.69, low: 165.89, close: 168.89},
  {date: "11-11", open: 172.80, high: 177.54, low: 170.77, close: 173.73},
  {date: "11-12", open: 151.01, high: 167.14, low: 148.80, close: 166.19},
  {date: "11-13", open: 169.91, high: 170.00, low: 158.39, close: 162.85},
  {date: "11-16", open: 159.02, high: 163.20, low: 155.01, close: 156.14},
  {date: "11-17", open: 156.90, high: 158.19, low: 150.33, close: 155.46},
  {date: "11-18", open: 159.19, high: 159.70, low: 150.40, close: 150.96},
  {date: "11-19", open: 152.92, high: 158.13, low: 145.71, close: 145.98}
]
$/change = -4.98
$/changePct = -3.30
$/kv = [{label: "30d high", value: "$233.92"}, {label: "30d low", value: "$145.71"}, {label: "Avg volume (20d)", value: "259.9M"}, {label: "1mo change", value: "-32.8%"}]
$/name = "NVIDIA Corporation"
$/price = 145.98
$/series = [229.28, 226.32, 228.52, 221.30, 217.23, 214.13, 217.09, 216.47, 221.97, 212.21, 210.96, 216.00, 217.94, 215.38, 213.66, 204.64, 202.06, 206.69, 200.13, 181.60, 186.64, 178.67, 168.89, 173.73, 166.19, 162.85, 156.14, 155.46, 150.96, 145.98]
$/stats = [{label: "Open", value: "$152.92"}, {label: "Day range", value: "$145.71 to $158.13"}, {label: "Prev close", value: "$150.96"}, {label: "Volume", value: "320.6M"}]
$/symbol = "NVDA"

root = Column([ticker, candles, kv, note], _, _, _, _, 2)
ticker = StockTicker($/symbol, $/name, $/price, $/change, $/changePct, _, $/series, $/stats, true)
candles = CandlestickChart("Daily candles", "Last 30 sessions", _, "currency", _, $/candles)
kv = KeyValueList("Key stats", $/kv, 2)
note = Alert("Data source", "Real daily bars from Yahoo Finance (NVDA), unadjusted, as of 2026-11-19 close. Market cap and P/E omitted — not in the fetched dataset.")
</a2ui>"""
    return Scenario("web_a2ui_market", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Show the NVDA dashboard",)),
        Stream(Text(card), Finish()),
    ))


SCENARIOS["web_a2ui_market"] = web_a2ui_market


def web_a2ui_generation() -> Scenario:
    return Scenario("web_a2ui_generation", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Draw the market panel",)),
        Stream(
            Text("The prices are ready.\n\n<a2ui>\n"),
            Gate("express-open"),
            Text('surface("market")\nroot = Column([summary, candles])\n'
                 'summary = StockTicker("NVDA", "NVIDIA Corporation", 145.98, -4.98, -3.30, _, [229.28, 220.96, 178.67, 145.98])\n'),
            Gate("express-structure"),
            Text('$/candles = [{date: "11-17", open: 156.90, high: 158.19, low: 150.33, close: 155.46},'
                 ' {date: "11-18", open: 159.19, high: 159.70, low: 150.40, close: 150.96},'
                 ' {date: "11-19", open: 152.92, high: 158.13, low: 145.71, close: 145.98}]\n'
                 'candles = CandlestickChart("Daily candles", "Recent closes", _, "currency", _, $/candles)\n'
                 '</a2ui>\n\nThe series is complete.'),
            Gate("express-complete"),
            Finish(),
        ),
    ))


SCENARIOS["web_a2ui_generation"] = web_a2ui_generation


def web_a2ui_dashboard() -> Scenario:
    reply = """Regional revenue was higher in February.

<a2ui>
-- The charts share the Playground's long-form series rows.
$/sales = [
  {x: "January", y: 1200, series: "North"},
  {x: "February", y: 1800, series: "North"},
  {x: "January", y: 900, series: "South"},
  {x: "February", y: 1100, series: "South"}
]
root = Section("Revenue", "Regional sales", "January–February", panel)
panel = [
  StatGroup([{label: "Total", value: "$5,000"}, {label: "Regions", value: 2}]),
  LineChart("Monthly trend", _, 220, "currency", _, $/sales),
  AreaChart(title="Revenue by region", format="currency", data=$/sales),
  BarChart(title="Revenue comparison", format="currency", data=$/sales),
  Markdown("**North** led in February."),
  Timeline(items=[
    {title: "January close", time: "Jan 31", status: "done"},
    {title: "February close", time: "Feb 28", status: "done"},
    {title: "Sales review", time: "Mar 5", status: "current"}
  ])
]
</a2ui>

Both regions contributed to the increase."""
    return Scenario("web_a2ui_dashboard", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Show the sales dashboard",)),
        Stream(Text(reply), Finish()),
    ))


SCENARIOS["web_a2ui_dashboard"] = web_a2ui_dashboard


def web_a2ui_charts() -> Scenario:
    card = """<a2ui>
$/sales = [{month: "一月", units: -2}, {month: "二月", units: 3}, {month: "三月", units: 10}]
root = Card(Column([
  Slider("二月销量", 0, 10, $/sales/1/units),
  Table($/sales, ["month", "units"], "销量明细"),
  LineChart($/sales, "month", "units", "销量趋势"),
  BarChart($/sales, "month", "units", "月度销量"),
  LineChart([], "month", "units")
]))
</a2ui>"""
    return Scenario("web_a2ui_charts", Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=("Show charts",)),
        Stream(Text(card), Finish()),
    ))


SCENARIOS["web_a2ui_charts"] = web_a2ui_charts


def web_trajectory_durable_reads() -> Scenario:
    return Scenario(
        "web_trajectory_durable_reads",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model="console-model",
                body_contains=("Inspect multibyte file", "INITIAL_PROMPT_668_ALPHA"),
            ),
            Stream(ToolCall("read-668", "read", '{"path":"multibyte-668.txt"}'), Finish("tool_calls")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model="console-model",
                body_contains=("MULTIBYTE_HEAD_668_", "INITIAL_PROMPT_668_ALPHA"),
            ),
            Stream(Text("Multibyte read complete."), Finish()),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model="console-model",
                body_contains=("Second turn streaming", "UPDATED_PROMPT_668_BETA"),
            ),
            Stream(Text("Streaming second reply... "), Gate("turn2-streaming"), Text("Second turn settled."), Finish()),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model="console-model",
                body_contains=("Forked second turn", "UPDATED_PROMPT_668_BETA"),
            ),
            Stream(Text("Forked reply settled."), Finish()),
        ),
    )


SCENARIOS["web_trajectory_durable_reads"] = web_trajectory_durable_reads


def web_message_search() -> Scenario:
    def expected(text: str) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model", body_contains=(text,))

    return Scenario("web_message_search",
        Step(expected("青松档案"), Stream(Text("Archive saved."), Finish(), Usage(32000, 20))),
        Step(expected("青松档案"), Stream(Text(summary_json("The archive has been saved.")), Finish())),
        Step(expected("inheritedquartz"), Stream(ToolCall("quartz-tool", "codemode", json.dumps({
            "code": "throw new Error(['amber', 'receipt'].join(''))",
        })), Finish("tool_calls"))),
        Step(expected("amberreceipt"), Stream(Text("Recorded the tool response."), Finish())),
        Step(expected("sidebranchcobalt"), Stream(Text("Saved on the original branch."), Finish())))


SCENARIOS["web_message_search"] = web_message_search


def session_history_cost() -> AdaptiveScenario:
    def expect(*contains: str, exclude=()) -> Expect:
        return Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="console-model",
                      body_contains=contains, body_excludes=exclude)

    def answer(text: str, *events) -> Stream:
        return Stream(*events, Text(text), Finish(), Usage(32000, 20))

    summary = "Keep the original ledger as evidence for later comparison."
    replaced = ("Keep this first version", "First version ready.", "Revised version ready.")
    submission = "Continue from the saved conversation"
    revision = "Send the revised version"
    gates = ["crash"]
    prompts = {}
    turns = [
        Step(expect("Check the old ledger", "axiomledger718"), answer("Ledger checked.")),
        Step(expect("Preserve the earlier work", "Ledger checked."), answer("Evidence confirmed.")),
        Step(expect("Read the saved observation", summary), Stream(
            ToolCall("saved-read", "read", '{"path":"observation.txt"}'), Finish("tool_calls"), Usage(31000, 16))),
        Step(expect("SAVED-OBSERVATION-水", summary), answer("Saved observation verified.")),
        Step(expect("Keep this first version", "Saved observation verified."), answer("First version ready.")),
        Step(expect("Recover the interrupted read", "First version ready."),
             answer("Uncommitted reply.", Gate("crash")), allow_disconnect=True),
    ]
    for side in range(2):
        for source in ("root", "leaf"):
            for action, reply in (("edit", "Revised version ready."), ("retry", "Regenerated version ready.")):
                gates.append(f"{source}-{action}-{side}")
                prompts[len(turns)] = revision
                turns.append(Step(expect(revision, "Saved observation verified.", exclude=replaced),
                                  answer(reply, Gate(gates[-1]))))
        for source in ("uncompressed", "root", "leaf", "recovery"):
            gates.append(f"{source}-send-{side}")
            prompts[len(turns)] = submission
            if source == "uncompressed":
                required = ("axiomledger718", "Evidence confirmed.")
            else:
                history = "axiomledger718" if source == "leaf" else summary
                required = (history, "SAVED-OBSERVATION-水", "First version ready.")
            excluded = ("Uncommitted reply.", "Send the revised version", "Conversation continued.")
            if source == "recovery":
                required += ("Recover the interrupted read",)
            else:
                excluded += ("Recover the interrupted read",)
            turns.append(Step(expect(*required, exclude=excluded), answer("Conversation continued.", Gate(gates[-1]))))

    def select(requests):
        if len(requests) > len(turns) + 64:
            raise ValueError("unexpected request after history reads")
        previous = 0
        for request in requests[2:-1]:
            if SUMMARY_INSTRUCTION not in request.body_text:
                break
            previous += 1
        index = len(requests) - previous - 1
        if index == 2 and SUMMARY_INSTRUCTION in requests[-1].body_text:
            required = (SUMMARY_INSTRUCTION,) if previous else (SUMMARY_INSTRUCTION, "axiomledger718")
            return Step(expect(*required), Stream(Text(summary_json(summary)), Finish())), False
        if index >= len(turns) or (index >= 2 and previous == 0):
            raise ValueError("expected the compacted branch")
        if index in prompts:
            prompt = prompts[index]
            submitted = {"role": "user", "content": [{"type": "text", "text": prompt}]}
            request = requests[-1]
            messages = (request.json or {}).get("messages", [])
            if messages.count(submitted) != 1 or request.body_text.count(prompt) != 1:
                raise ValueError("expected exactly one unmodified submission")
        return turns[index], index == len(turns) - 1

    return AdaptiveScenario("session_history_cost", select, tuple(gates))


SCENARIOS["session_history_cost"] = session_history_cost
