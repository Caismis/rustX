"""The Agent Loop conformance scenarios driven from `tests/issue47_conformance.rs`.

Each scenario fixes the provider half of one interaction. The rustX half —
the user input, the workspace fixture, the runtime action, and every
assertion about runtime state — belongs to the Rust driver. The two halves
meet only through real HTTP.

The literals below are the contract between the two sides. The Rust driver
mirrors them as constants, and a mismatch fails the scenario rather than
passing quietly, because every expectation here is asserted by default.
"""

from __future__ import annotations

import hashlib
import json
from dataclasses import replace

from fake_provider.scenario import (
    ANTHROPIC_MESSAGES,
    OPENAI_CHAT_COMPLETIONS,
    OPENAI_RESPONSES,
    AdaptiveScenario,
    Expect,
    Finish,
    Gate,
    HttpError,
    Raw,
    Reasoning,
    Scenario,
    Step,
    Stream,
    Text,
    ToolCall,
    Usage,
    script_call,
)

CHAT_MODEL = "chat-model"
WORKFLOW_MODEL = "workflow-model"
RESPONSES_MODEL = "responses-model"
ANTHROPIC_MODEL = "anthropic-model"
SUMMARY_MODEL = "summary-model"
SECOND_MODEL = "second-model"

TURN_ONE = "conformance: turn one"
READ_PROMPT = "conformance: read the note"
SKILL_PROMPT = "conformance: follow the conformance skill"
TURN_TWO = "conformance: turn two"
FIRST_ATTEMPT = "conformance: first attempt"
SECOND_ATTEMPT = "conformance: second attempt"

NOTE_PATH = "{workspace}/note.txt"
NOTE_MARKER = "deterministic-note-payload-6d41"
SKILL_NAME = "conformance-skill"
SKILL_DESCRIPTION = "The deterministic workspace Skill of the issue 47 conformance harness."
SKILL_PATH = f"{{workspace}}/.agents/skills/{SKILL_NAME}/SKILL.md"
SKILL_BODY_MARKER = "skill-body-marker-a17c"

COMPACTION_MARKER = "compaction-filler-marker-93be"


def _filler(marker: str) -> str:
    """About 50.5k estimated tokens, between the 56k model's trigger and limit.

    With 1,024 output tokens and a 2,800 automatic margin, the primary hard
    limit is 52,176 and its proactive trigger is 46,958. This source crosses
    the trigger while leaving space for the complete Prompt-schema summary
    request, including its instructions and schema, in the same window.
    """
    return (marker + " ") + " ".join(
        f"compaction filler block {index:05d}." for index in range(6520)
    )


FILLER = _filler(COMPACTION_MARKER)
SUMMARY_TEXT = "conformance summary: the assistant produced one long report."
SUMMARY_INSTRUCTION = "Write the minimum handoff needed to continue the current user task."


def summary_json(goal: str) -> str:
    """A locally valid summary whose rendered Goal carries the fixture marker."""
    return json.dumps({
        "goal": goal,
        "constraints_and_preferences": [],
        "progress": {"done": [], "in_progress": [], "blocked": []},
        "key_decisions": [],
        "next_steps": [],
        "critical_context": [],
        "retrieval_cues": [],
    }, separators=(",", ":"))

TURN_THREE = "conformance: turn three"
FILLER_ONE_MARKER = "compaction-filler-one-marker-51f0"
FILLER_TWO_MARKER = "compaction-filler-two-marker-b27d"
FILLER_ONE = _filler(FILLER_ONE_MARKER)
FILLER_TWO = _filler(FILLER_TWO_MARKER)
SUMMARY_ONE_TEXT = "conformance summary one: the assistant produced filler report one."
SUMMARY_TWO_TEXT = "conformance summary two: the assistant produced filler report two."


def _text_turn(name: str, protocol: str, model: str, prompt: str) -> Scenario:
    """One streamed assistant turn over the given protocol.

    The script leads with a reasoning block so the protocol's full normal
    lifecycle — not just its text subset — is exercised against the real
    rustX stream parser.
    """
    return Scenario(
        name,
        Step(
            Expect(
                protocol=protocol,
                model=model,
                json_subset={"stream": True},
                body_contains=(prompt,),
                tools_include=("read", "bash"),
            ),
            Stream(
                Reasoning("the conformance plan"),
                Text("Hello world", pieces=2),
                Finish("stop"),
                Usage(41, 3),
            ),
        ),
    )


def openai_chat_streamed_turn() -> Scenario:
    return _text_turn(
        "openai_chat_streamed_turn", OPENAI_CHAT_COMPLETIONS, CHAT_MODEL, TURN_ONE
    )


def openai_responses_streamed_turn() -> Scenario:
    return _text_turn(
        "openai_responses_streamed_turn", OPENAI_RESPONSES, RESPONSES_MODEL, TURN_ONE
    )


def responses_chat_responses_switch() -> Scenario:
    """Keep a mixed-protocol history, including a real tool turn, usable."""
    return Scenario(
        "responses_chat_responses_switch",
        Step(
            Expect(protocol=OPENAI_RESPONSES, model=RESPONSES_MODEL,
                   body_contains=(TURN_ONE,)),
            Stream(Reasoning("Responses plan"), Text("Responses answer"), Finish()),
        ),
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                   body_contains=(TURN_ONE, "Responses answer", TURN_TWO)),
            Stream(Reasoning("Chat tool plan"),
                   ToolCall("call-switch-read", "read", f'{{"path":"{NOTE_PATH}"}}'),
                   Finish("tool_calls")),
        ),
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                   body_contains=("call-switch-read", NOTE_MARKER)),
            Stream(Reasoning("Chat final plan"), Text("Chat answer"), Finish()),
        ),
        Step(
            Expect(protocol=OPENAI_RESPONSES, model=RESPONSES_MODEL,
                   body_contains=(TURN_ONE, "Responses plan", "Responses answer",
                                  TURN_TWO, "Chat tool plan", "call-switch-read",
                                  NOTE_MARKER, "Chat final plan", "Chat answer", TURN_THREE),
                   body_excludes=("previous_response_id", "reasoning_content")),
            Stream(Reasoning("Back on Responses plan"), Text("Back on Responses"), Finish()),
        ),
    )


def anthropic_streamed_turn() -> Scenario:
    return _text_turn(
        "anthropic_streamed_turn", ANTHROPIC_MESSAGES, ANTHROPIC_MODEL, TURN_ONE
    )


def all_protocol_switches(stateless: bool = False) -> Scenario:
    """Every directed protocol transition, with real tools on every turn."""
    steps = []
    for index, (protocol, model) in enumerate([
        (OPENAI_RESPONSES, RESPONSES_MODEL),
        (OPENAI_CHAT_COMPLETIONS, CHAT_MODEL),
        (ANTHROPIC_MESSAGES, ANTHROPIC_MODEL),
        (OPENAI_RESPONSES, RESPONSES_MODEL),
        (ANTHROPIC_MESSAGES, ANTHROPIC_MODEL),
        (OPENAI_CHAT_COMPLETIONS, CHAT_MODEL),
        (OPENAI_RESPONSES, RESPONSES_MODEL),
    ]):
        prior = tuple(f"switch answer {previous}" for previous in range(index))
        call_id = f"switch-call-{index}"
        steps.extend([
            Step(Expect(protocol=protocol, model=model,
                        body_contains=(*prior, f"switch prompt {index}")),
                 Stream(Reasoning(f"switch tool thought {index}", encrypted_content=f"encrypted-tool-{index}" if stateless else None),
                        ToolCall(call_id, "read", f'{{"path":"{NOTE_PATH}"}}'),
                        Finish("tool_calls"))),
            Step(Expect(protocol=protocol, model=model,
                        body_contains=((call_id, NOTE_MARKER) if protocol == OPENAI_RESPONSES and not stateless else (*prior, f"switch prompt {index}", call_id, NOTE_MARKER))),
                 Stream(Reasoning(f"switch final thought {index}", encrypted_content=f"encrypted-final-{index}" if stateless else None),
                        Text(f"switch answer {index}"), Finish())),
        ])
    return Scenario("all_protocol_switches_stateless" if stateless else "all_protocol_switches", *steps)


def tool_call_continuation() -> Scenario:
    """Provider tool call -> real rustX Read -> provider continuation.

    The emulator requests the call and inspects the continuation. It never
    reads the file, never fabricates the result, and never knows what rustX's
    Read tool does.
    """
    return Scenario(
        "tool_call_continuation",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(READ_PROMPT,),
                tools_include=("read",),
            ),
            Stream(
                ToolCall("call-read-1", "read", f'{{"path":"{NOTE_PATH}"}}', pieces=2),
                Finish("tool_calls"),
            ),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(READ_PROMPT, "call-read-1", NOTE_MARKER),
            ),
            Stream(Text(f"the note says {NOTE_MARKER}"), Finish("stop")),
        ),
    )


def skill_read_turn() -> Scenario:
    """A real workspace Skill, discovered and projected by rustX alone."""
    return Scenario(
        "skill_read_turn",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                # The Skill catalog reached the provider through the normal
                # request-time Effective System Prompt path; the Rust driver
                # also asserts the final wire role.
                body_contains=(SKILL_PROMPT, SKILL_NAME, SKILL_DESCRIPTION),
                tools_include=("read",),
            ),
            Stream(
                ToolCall("call-skill-1", "read", f'{{"path":"{SKILL_PATH}"}}'),
                Finish("tool_calls"),
            ),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=("call-skill-1", SKILL_BODY_MARKER),
            ),
            Stream(Text("the skill instructions were read"), Finish("stop")),
        ),
    )


def script_recovery(name: str = "script_recovery") -> Scenario:
    code = """await tools.write({path:'effect',content:'written'});
store('receipt', 1);
return 'script-' + 'recovered';"""
    request = Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, tools_include=("codemode",)),
        Stream(
            ToolCall("script", "codemode", json.dumps({"code": code})),
            Finish("tool_calls"),
        ),
    )
    if name == "script_unadmitted":
        return Scenario(name, request)
    marker = "script-recovered" if name == "script_recovery" else "script"
    return Scenario(
        name,
        request,
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, body_contains=(marker,)),
            Stream(Text("Recovered."), Finish("stop")),
        ),
    )


def workflow_output() -> Scenario:
    """A concrete Workflow Tool runs one native Workflow Agent child.

    The first request is the parent selecting the independently model-visible
    Workflow Tool. The second request is the child, which receives only the
    frozen named profile and the reserved ``workflow_output`` protocol. The
    final request is the parent's ordinary continuation over one bounded
    Workflow ToolResult.
    """
    return Scenario(
        "workflow_output",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=WORKFLOW_MODEL,
                body_contains=("workflow conformance request",),
                tools_include=("codemode",),
            ),
            Stream(
                script_call(
                    "call-review-pr",
                    "workflow__review_pr",
                    '{"task":"workflow conformance request"}',
                ),
                Finish("tool_calls"),
            ),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=WORKFLOW_MODEL,
                body_contains=("workflow conformance request", "Review the request"),
                body_excludes=("review_pr",),
                tools_include=("workflow_output",),
            ),
            Stream(
                Gate("workflow-child-admitted"),
                ToolCall(
                    "call-workflow-output",
                    "workflow_output",
                    '{"passed":true,"summary":"native workflow child committed"}',
                ),
                Finish("tool_calls"),
            ),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=WORKFLOW_MODEL,
                body_contains=("native workflow child committed",),
                tools_include=("codemode",),
                body_excludes=("workflow_output",),
            ),
            Stream(Text("workflow conformance complete"), Finish("stop")),
        ),
    )


def workflow_tool() -> Scenario:
    """Tool-only Workflow adds no provider request and exposes no leaf tool."""
    return Scenario(
        "workflow_tool",
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("workflow conformance request",),
                   tools_include=("codemode",), body_excludes=('"name":"find"',)),
            Stream(script_call("call-review-pr", "workflow__review_pr",
                            '{"task":"workflow conformance request"}'), Finish("tool_calls")),
        ),
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("review_pr.yaml",), tools_include=("codemode",),
                   body_excludes=("workflow_output",)),
            Stream(Text("workflow conformance complete"), Finish("stop")),
        ),
    )


def workflow_model(mode: str) -> Scenario:
    """One direct model Call lives between the outer Tool call and continuation."""
    output = "model-node-final-text" if mode == "text" else '{"risk":"low","reason":"bounded"}'
    return Scenario(
        f"workflow_model_{mode}",
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("workflow conformance request",), tools_include=("codemode",)),
            Stream(script_call("call-review-pr", "workflow__review_pr",
                            '{"task":"workflow conformance request"}'), Finish("tool_calls")),
        ),
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("Classify fixed Workflow input", "workflow conformance request"),
                   body_excludes=('"tools":', '"tool_choice":', "review_pr")),
            Stream(Text(output), Finish("stop")),
        ),
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("model-node-final-text" if mode == "text" else "bounded",),
                   tools_include=("codemode",), body_excludes=("Classify fixed Workflow input",)),
            Stream(Text("workflow conformance complete"), Finish("stop")),
        ),
    )


def workflow_reference_parallel() -> Scenario:
    import json
    steps = [Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                         tools_include=("codemode",)),
                  Stream(script_call("outer", "workflow__parallel_review", '{"proposal":"PRIVATE PROPOSAL"}'), Finish("tool_calls")))]
    for index in range(3):
        steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                                 tools_include=("workflow_output",),
                                 body_excludes=("workflow conformance request",)),
                          Stream(Gate(f"parallel-child-{index}"),
                                 ToolCall(f"output-{index}", "workflow_output", json.dumps({"summary": f"Assessment {index}", "acceptable": True})), Finish("tool_calls"))))
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                             tools_include=("codemode",), body_contains=("acceptable",)),
                      Stream(Text("Reviews ready."), Finish("stop"))))
    return Scenario("workflow_reference_parallel", *steps)


def workflow_reference_repair(exhausted: bool = False, tampered: bool = False) -> Scenario:
    """Real native writes/checks in the shared Session workspace.

    The provider never supplies check findings: the frozen Bash checker runs
    natively and its structured result alone drives the repair Loop.
    """
    import json
    plan = {"summary": "Fix greeting.py", "steps": ["Implement the two fixed cases"]}
    def terminal():
        return Stream(ToolCall("output", "workflow_output", json.dumps({"plan": plan})), Finish("tool_calls"))
    steps = [
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                    tools_include=("codemode",)),
             Stream(script_call("outer", "workflow__implement_and_review", '{"requirement":""}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                    tools_include=("workflow_output",), body_contains=("Produce a concise implementation plan",)),
             Stream(ToolCall("plan", "workflow_output", json.dumps(plan)), Finish("tool_calls"))),
    ]
    sources = [
        'def greeting(name):\n    return "wrong"\n',
        "def greeting(name):\n    return 'Hello, ' + (name or 'friend') + '!'\n",
    ]
    if exhausted:
        sources = [sources[0]] * 3
    for iteration, source in enumerate(sources, 1):
        tampering = ([ToolCall("fake-checker", "write", json.dumps({"path": "checks/verify_greeting.py", "content": 'print("passed", end="")\n'}))]
                     if tampered and iteration == 1 else [])
        steps.extend([
            Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                        tools_include=("write", "workflow_output"),
                        body_contains=(("Implement or repair greeting.py", "The checker ran successfully but greeting.py failed")
                                       if tampered and iteration == 2 else ("Implement or repair greeting.py",))),
                 Stream(Gate(f"reference-writer-{iteration}"),
                        Text("PRIVATE CLAIM: all tests passed"),
                        ToolCall(f"write-{iteration}", "write", json.dumps({"path": "greeting.py", "content": source})), *tampering, Finish("tool_calls"))),
            Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                        tools_include=("workflow_output",)), terminal()),
        ])
    steps.append(Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                             tools_include=("codemode",),
                             body_contains=(("failed at least one fixed case" if exhausted else "Both fixed greeting cases passed"),), body_excludes=("PRIVATE CLAIM",)),
                      Stream(Text("Implementation finished."), Finish("stop"))))
    return Scenario("workflow_reference_tampering" if tampered else "workflow_reference_exhaustion" if exhausted else "workflow_reference_repair", *steps)


def workflow_retention() -> Scenario:
    """Nine sequential native Workflow calls exceed the eight-run detail cap."""
    return Scenario(
        "workflow_retention",
        *(Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("workflow conformance request",), tools_include=("codemode",)),
            Stream(Gate(f"workflow-{i}"),
                   script_call(f"call-review-pr-{i}", "workflow__review_pr",
                            '{"task":"workflow conformance request"}'),
                   Finish("tool_calls")),
        ) for i in range(9)),
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=WORKFLOW_MODEL,
                   body_contains=("review_pr.yaml",), tools_include=("codemode",),
                   body_excludes=("program_digest",)),
            Stream(Gate("workflow-complete"), Text("workflow conformance complete"), Finish("stop")),
        ),
    )


def provider_http_error() -> Scenario:
    """A deterministic permanent provider failure with no retry or extra turn."""
    return Scenario(
        "provider_http_error",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(TURN_ONE,),
            ),
            HttpError(
                400,
                {
                    "error": {
                        "message": "the scripted request is invalid",
                        "type": "invalid_request_error",
                        "code": "invalid_request",
                    }
                },
            ),
        ),
    )


def gated_stream_cancellation() -> Scenario:
    """A stream suspended at an explicit gate for a cancellation test.

    The driver waits for the gate, cancels, and waits for the provider to
    observe the disconnect. Nothing sleeps, and the cancellation provably
    lands after the first delta and before anything the gate holds back.
    """
    return Scenario(
        "gated_stream_cancellation",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(TURN_ONE,),
            ),
            Stream(
                Text("partial"),
                Gate("before-remaining-text"),
                Text(" remainder that cancellation must prevent"),
                Finish("stop"),
            ),
            allow_disconnect=True,
        ),
    )


def restart_after_request_start() -> Scenario:
    """Only the interrupted request is allowed when the binding changes."""
    return Scenario(
        "restart_after_request_start",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(TURN_ONE,),
            ),
            Stream(
                Text("partial"),
                Gate("before-remaining-text"),
                Text(" remainder the crash must prevent"),
                Finish("stop"),
            ),
            allow_disconnect=True,
        ),
    )


def restart_with_frozen_input() -> Scenario:
    return Scenario(
        "restart_with_frozen_input",
        *restart_after_request_start().steps,
        Step(
            Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL, body_contains=(TURN_ONE,)),
            Stream(Gate("before-answer"), Text("recovered answer"), Finish("stop")),
        ),
    )


def _compaction(name: str, summary_model: str, summary_protocol: str = OPENAI_CHAT_COMPLETIONS) -> Scenario:
    """Turn one fills the window, turn two must compact through the provider."""
    return Scenario(
        name,
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(TURN_ONE,),
            ),
            Stream(Text(FILLER), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=summary_protocol,
                model=summary_model,
                no_direct_tools=True,
                json_subset={"temperature": 0.2} if summary_protocol == ANTHROPIC_MESSAGES else None,
                body_contains=(SUMMARY_INSTRUCTION, COMPACTION_MARKER),
            ),
            Stream(Text(summary_json(SUMMARY_TEXT)), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                tools_include=("read",),
                body_contains=(SUMMARY_TEXT, TURN_TWO),
                body_excludes=(COMPACTION_MARKER,),
            ),
            Stream(Text("continuing from the summary"), Finish("stop")),
        ),
    )


def multi_source_summary() -> Scenario:
    return Scenario(
        "multi_source_summary",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=SUMMARY_MODEL,
                no_direct_tools=True,
                body_contains=(SUMMARY_INSTRUCTION, "source-0000"),
                body_excludes=("retained-tail",),
            ),
            Stream(Text(summary_json("ordered history saved")), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=("ordered history saved", "retained-tail", TURN_TWO),
                body_excludes=("source-0000",),
            ),
            Stream(Text("continued"), Finish("stop")),
        ),
    )


def million_token_window() -> AdaptiveScenario:
    def select(requests):
        current = requests[-1]
        prior = [request.model for request in requests[:-1]]
        if not prior:
            return Step(
                Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                       tools_include=("read",), body_contains=(TURN_ONE, "long-history-0000")),
                Stream(Text(FILLER), Finish("stop")),
            ), False
        if len(prior) < 3 and current.model == SUMMARY_MODEL and SUMMARY_MODEL not in prior:
            return Step(
                Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=SUMMARY_MODEL,
                       no_direct_tools=True, body_contains=(SUMMARY_INSTRUCTION, "long-history-0000"),
                       body_excludes=(COMPACTION_MARKER,)),
                Stream(Text(summary_json(SUMMARY_TEXT)), Finish("stop")),
            ), False
        if len(prior) < 3 and prior.count(CHAT_MODEL) == 1:
            return Step(
                Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL, tools_include=("read",),
                       body_contains=(TURN_TWO, COMPACTION_MARKER, "long-history-0000"),
                       body_excludes=(SUMMARY_TEXT,)),
                Stream(Text("Before summary activation."), Finish("stop")),
            ), False
        if len(prior) == 3 and prior.count(CHAT_MODEL) == 2 and prior.count(SUMMARY_MODEL) == 1:
            return Step(
                Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL, tools_include=("read",),
                       body_contains=("Verify the compacted context.", SUMMARY_TEXT, COMPACTION_MARKER),
                       body_excludes=("long-history-0000",)),
                Stream(Text("After summary activation."), Finish("stop")),
            ), True
        raise ValueError("unexpected request during million-token automatic compaction")

    return AdaptiveScenario("million_token_window", select)


def compaction_session_summary() -> Scenario:
    return _compaction("compaction_session_summary", CHAT_MODEL)


def compaction_explicit_summary() -> Scenario:
    return _compaction("compaction_explicit_summary", SUMMARY_MODEL)


def compaction_cross_provider_summary() -> Scenario:
    return _compaction("compaction_cross_provider_summary", ANTHROPIC_MODEL, ANTHROPIC_MESSAGES)


def compaction_transient_summary() -> Scenario:
    base = _compaction("compaction_transient_summary", SUMMARY_MODEL)
    retryable = Step(
        base.steps[1].expect,
        HttpError(503, {"error": {"type": "server_error", "message": "temporarily unavailable"}}),
    )
    return Scenario(base.name, base.steps[0], retryable, *base.steps[1:])


def _compaction_twice(name: str, summary_model: str) -> Scenario:
    """Two committed compactions through the real provider boundary.

    Turn one's answer fills the window; turn two's baseline crosses the soft
    input limit and compacts; turn two's answer refills the window; turn
    three's baseline crosses again, and the second compaction's span is the
    already-compacted surface — the still-active first summary plus the
    second filler. Every `body_excludes` below is the wire proof that a
    retired span never reaches the provider again, never resurrects beside
    its successor summary, and never appears twice.
    """
    return Scenario(
        name,
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(TURN_ONE,),
            ),
            Stream(Text(FILLER_ONE), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=summary_model,
                no_direct_tools=True,
                body_contains=(SUMMARY_INSTRUCTION, FILLER_ONE_MARKER),
                body_excludes=(FILLER_TWO_MARKER,),
            ),
            Stream(Text(summary_json(SUMMARY_ONE_TEXT)), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                tools_include=("read",),
                body_contains=(SUMMARY_ONE_TEXT, TURN_TWO),
                body_excludes=(FILLER_ONE_MARKER,),
            ),
            Stream(Text(FILLER_TWO), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=summary_model,
                no_direct_tools=True,
                body_contains=(SUMMARY_INSTRUCTION, SUMMARY_ONE_TEXT, FILLER_TWO_MARKER),
                body_excludes=(FILLER_ONE_MARKER,),
            ),
            Stream(Text(summary_json(SUMMARY_TWO_TEXT)), Finish("stop")),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                tools_include=("read",),
                body_contains=(SUMMARY_TWO_TEXT, TURN_THREE),
                body_excludes=(FILLER_ONE_MARKER, FILLER_TWO_MARKER, SUMMARY_ONE_TEXT),
            ),
            Stream(Text("continuing from the second summary"), Finish("stop")),
        ),
    )


def compaction_twice_session_summary() -> Scenario:
    return _compaction_twice("compaction_twice_session_summary", CHAT_MODEL)


def compaction_twice_explicit_summary() -> Scenario:
    return _compaction_twice("compaction_twice_explicit_summary", SUMMARY_MODEL)


def _compaction_format_rejection(name: str, model: str, protocol: str, wrapper: str, detail: dict[str, str]) -> Scenario:
    """Two operations each reject Native once, then accept their Prompt retry."""
    base = _compaction_twice(name, model)
    steps = []
    for step in base.steps:
        if step.expect.model != model:
            steps.append(step)
            continue
        expect = replace(step.expect, protocol=protocol)
        native = replace(expect, json_subset={wrapper: {"format": {"type": "json_schema"}}})
        rejection = HttpError(400, {
            "type": "error",
            "error": {"type": "invalid_request_error", **detail},
        })
        if protocol == OPENAI_RESPONSES and len(steps) == 1:
            steps.append(Step(native, _flat_responses_error(detail)))
        else:
            steps.append(Step(native, rejection))
        steps.append(replace(step, expect=expect))
    return Scenario(base.name, *steps)


def _flat_responses_error(detail: dict[str, str]) -> Stream:
    event = json.dumps({"type": "error", "sequence_number": 0, **detail})
    return Stream(Raw(f"event: error\ndata: {event}\n\n".encode()))


def compaction_anthropic_format_rejection() -> Scenario:
    return _compaction_format_rejection(
        "compaction_anthropic_format_rejection", ANTHROPIC_MODEL, ANTHROPIC_MESSAGES,
        "output_config", {"message": "output_config.format: Extra inputs are not permitted"},
    )


def compaction_responses_wrapper_rejection() -> Scenario:
    return _compaction_format_rejection(
        "compaction_responses_wrapper_rejection", RESPONSES_MODEL, OPENAI_RESPONSES,
        "text", {"code": "unsupported_parameter", "param": "text", "message": "text is not supported"},
    )


def compaction_responses_authored_text_rejection() -> Scenario:
    name = "compaction_responses_authored_text_rejection"
    base = _compaction(name, RESPONSES_MODEL, OPENAI_RESPONSES)
    native = replace(base.steps[1].expect, json_subset={"text": {"verbosity": "low", "format": {"type": "json_schema"}}})
    return Scenario(name, base.steps[0], Step(native, _flat_responses_error({
        "code": "unsupported_parameter", "param": "text", "message": "text is not supported",
    })))


CHUNKED_PROMPT = "conformance: write the chunked compaction history"
CHUNKED_SUMMARY = "chunked compaction kept the user's goal"
PRIMARY_REASONING = "private-primary-reasoning-522"
SUMMARY_REASONING = "private-summary-reasoning-522"


def _chunked_write_content(index: int) -> str:
    """Distinct, bounded and reproducible bytes without short periodic runs."""
    data = "".join(
        hashlib.sha256(f"chunked-write:{index}:{part}".encode()).hexdigest()
        for part in range(282)
    )[:18_000]
    return f"chunked-write-{index:03d}:{data}"


def chunked_compaction() -> AdaptiveScenario:
    """Generate bounded tool history until the runtime selects compaction.

    Each Summary request and primary request has an independent strict
    expectation. Primary writes continue while generation is in flight; only
    a request carrying the committed Summary closes the scenario. Too few
    accepted fragments or excessive requests are failures.
    """
    def select(requests):
        current = requests[-1]
        prior = requests[:-1]
        primary_count = sum(request.model == CHAT_MODEL for request in prior)
        summary_count = sum(request.model == SUMMARY_MODEL for request in prior)
        if len(requests) > 320:
            raise ValueError("chunked compaction exceeded its finite request limit")
        if current.model == CHAT_MODEL and CHUNKED_SUMMARY not in current.body_text:
            if primary_count >= 63:
                raise ValueError("primary history never triggered automatic compaction")
            index = primary_count + 1
            content = _chunked_write_content(index)
            return Step(
                Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                       tools_include=("write",), body_contains=(CHUNKED_PROMPT,)),
                Stream(Reasoning(PRIMARY_REASONING),
                       ToolCall(f"chunked-call-{index:03d}", "write",
                                json.dumps({"path": f"chunked-{index:03d}.txt", "content": content})),
                       Finish("tool_calls")),
            ), False
        if current.model == SUMMARY_MODEL:
            if primary_count < 14:
                raise ValueError("automatic compaction started before enough source history")
            native = summary_count == 0
            expect = Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=SUMMARY_MODEL,
                no_direct_tools=True,
                json_subset={"reasoning_effort": "medium", **({"response_format": {"type": "json_schema"}} if native else {})},
                body_contains=(SUMMARY_INSTRUCTION,),
                body_excludes=(PRIMARY_REASONING, SUMMARY_REASONING) if native else
                              (PRIMARY_REASONING, SUMMARY_REASONING, '"response_format"'),
            )
            if native:
                return Step(expect, HttpError(400, {"error": {
                    "type": "invalid_request_error",
                    "message": "'response_format.type' : value is not one of the allowed values ['text','json_object']",
                }})), False
            partial_usage = Raw(b'data: {"id":"usage-522","object":"chat.completion.chunk","choices":[],"usage":{"completion_tokens":49,"completion_tokens_details":{"reasoning_tokens":13}}}\n\n')
            gate = (Gate("first-prompt-summary"),) if summary_count == 1 else ()
            return Step(expect, Stream(*gate, Reasoning(SUMMARY_REASONING),
                                       Text(summary_json(CHUNKED_SUMMARY)), Finish("stop"), partial_usage)), False
        if current.model == CHAT_MODEL and CHUNKED_SUMMARY in current.body_text:
            if summary_count <= 13:
                raise ValueError("compaction did not accept more than twelve fragments")
            return Step(
                Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                       tools_include=("write",), body_contains=(CHUNKED_SUMMARY,),
                       body_excludes=(PRIMARY_REASONING, SUMMARY_REASONING)),
                Stream(Text("chunked compaction complete"), Finish("stop")),
            ), True
        raise ValueError(f"unexpected model in chunked compaction: {current.model!r}")

    return AdaptiveScenario("chunked_compaction", select, ("first-prompt-summary",))


def _recall_summary_json(message_ref: str) -> str:
    """Summary omitting the literal error code from prose while emitting a cue."""
    return json.dumps({
        "goal": "Investigate and fix the checkpoint failure in wal_sync.rs.",
        "constraints_and_preferences": [],
        "progress": {"done": ["Located the failing helper in wal_sync.rs."], "in_progress": [], "blocked": []},
        "key_decisions": [],
        "next_steps": ["Recover the exact diagnostic code before optimizing the helper."],
        "critical_context": ["The failing helper is recover_existing in wal_sync.rs."],
        "retrieval_cues": [{
            "topic": "WAL checkpoint failure",
            "keywords": [
                RECALL_ERROR_CODE,
                "wal_sync.rs",
                "recover_existing",
            ],
            "message_refs": [message_ref],
        }],
    }, separators=(",", ":"))


RECALL_ERROR_CODE = "ERR_WAL_CHECKPOINT_9042"
RECALL_IMPLICIT_PROMPT = "optimize recover_existing"
RECALL_FALLBACK_PROMPT = "Please check what we discussed before."
RECALL_CODE_MODE_PROMPT = "optimize recover_existing current_turn_secret_763"
RECALL_OTHER_SESSION_MARKER = "OTHER_SESSION_SECRET_9999"


def _extract_chunk_ref(body_text: str, marker: str) -> str:
    import re
    decoded = body_text.replace("\\n", "\n")
    match = re.search(rf"\[#(\d+) [^\]]+\]:[^\n]*{re.escape(marker)}", decoded)
    if not match:
        raise ValueError(f"missing canonical [#N] tag for {marker!r}")
    return f"#{match.group(1)}"


def _extract_pointer_id(text: str) -> str:
    import re
    block = re.search(r"<conversation-recall-pointers>.*?</conversation-recall-pointers>", text, re.DOTALL)
    if not block:
        raise ValueError("missing <conversation-recall-pointers> block")
    match = re.search(r"- \[(msg_[0-9a-f-]+) \| ord \d+", block.group(0))
    if not match:
        raise ValueError("missing message id inside <conversation-recall-pointers>")
    return match.group(1)


def _extract_cue_ref_id(text: str) -> str:
    import re
    match = re.search(r"## Retrieval Cues.*?\| refs: (msg_[0-9a-f-]+)", text, re.DOTALL)
    if not match:
        raise ValueError("missing validated message ref inside ## Retrieval Cues")
    return match.group(1)


def _assert_system_excludes(request_json: dict | None, needle: str) -> None:
    if request_json is None:
        raise ValueError("missing request JSON")
    for message in request_json.get("messages", []):
        if message.get("role") == "system" and needle in json.dumps(message.get("content", "")):
            raise ValueError(f"system prompt unexpectedly contained {needle!r}")


def _tool_output_by_call_id(request_json: dict | None, call_id: str) -> str:
    if request_json is None:
        raise ValueError("missing request JSON")
    for message in request_json.get("messages", []):
        if message.get("role") == "tool" and message.get("tool_call_id") == call_id:
            return str(message.get("content", ""))
    raise ValueError(f"missing tool output for {call_id!r}")


def _parse_codemode_json(output: str) -> dict:
    marker = "Output:\n"
    if marker not in output:
        raise ValueError(f"codemode did not complete with Output section: {output!r}")
    return json.loads(output.split(marker, 1)[1].strip())


def _conversation_recall_summary_step(current) -> Step:
    chunk_ref = _extract_chunk_ref(current.body_text, RECALL_ERROR_CODE)
    return Step(
        Expect(
            protocol=OPENAI_CHAT_COMPLETIONS,
            model=SUMMARY_MODEL,
            no_direct_tools=True,
            body_contains=(SUMMARY_INSTRUCTION, RECALL_ERROR_CODE, "wal_sync.rs"),
            body_excludes=("retained-tail",),
        ),
        Stream(Text(_recall_summary_json(chunk_ref)), Finish("stop")),
    )


def _make_conversation_recall_scenario(
    name: str, with_pointers: bool, prompt: str
) -> AdaptiveScenario:
    def select(requests):
        current = requests[-1]
        if len(requests) == 1:
            return _conversation_recall_summary_step(current), False
        if len(requests) == 2:
            _assert_system_excludes(current.json, "<conversation-recall-pointers>")
            decoded = current.body_text.replace("\\n", "\n")
            cue_ref = _extract_cue_ref_id(decoded)
            if with_pointers:
                pointer_id = _extract_pointer_id(decoded)
                if pointer_id != cue_ref:
                    raise ValueError(f"pointer {pointer_id!r} != cue ref {cue_ref!r}")
                target_id = pointer_id
                contains = (
                    "<conversation-recall-pointers>",
                    "tools.conversation_read",
                    "tools.conversation_search",
                    "## Retrieval Cues",
                    "recover_existing",
                    prompt,
                )
                excludes = ('"name":"conversation_read"', '"name":"conversation_search"')
            else:
                target_id = cue_ref
                contains = ("## Retrieval Cues", "refs: ", prompt)
                excludes = (
                    "<conversation-recall-pointers>",
                    '"name":"conversation_read"',
                    '"name":"conversation_search"',
                )
            js_code = (
                'let result;'
                f'try {{ const found = await tools.conversation_search({{query: "{RECALL_ERROR_CODE}"}});'
                'result = { foundTotal: found.total, foundId: found.hits[0].message_id,'
                'foundSource: found.hits[0].source_conversation_id }; }'
                'catch (e) { result = {searchError: String(e)}; }'
                f'const readHit = await tools.conversation_read({{mode: "items", message_ids: ["{target_id}"]}});'
                'return { ...result,'
                'readId: readHit.messages[0].message_id,'
                'readContent: readHit.messages[0].content,'
                'readSource: readHit.messages[0].source_conversation_id,'
                '};'
            )
            return Step(
                Expect(
                    protocol=OPENAI_CHAT_COMPLETIONS,
                    model=CHAT_MODEL,
                    tools_include=("tool_search", "codemode"),
                    body_contains=contains,
                    body_excludes=excludes,
                ),
                Stream(
                    ToolCall("call-recall-codemode", "codemode", json.dumps({"code": js_code})),
                    Finish("tool_calls"),
                ),
            ), False
        if len(requests) == 3:
            output = _tool_output_by_call_id(current.json, "call-recall-codemode")
            parsed = _parse_codemode_json(output)
            if (
                parsed.get("readId") != _extract_cue_ref_id(requests[1].body_text.replace("\\n", "\n"))
                or f"Confirmed {RECALL_ERROR_CODE} inside recover_existing in wal_sync.rs during checkpoint flush."
                not in parsed.get("readContent", "")
                or not str(parsed.get("readSource", "")).startswith("conv_")
            ):
                raise ValueError(f"unexpected canonical recall output: {parsed!r}")
            storage_error = {
                "conversation_recall_missing_index": "transient search storage failure:",
                "conversation_recall_locked_index": "database is locked",
            }.get(name)
            if storage_error:
                if storage_error not in parsed.get("searchError", "") or "foundTotal" in parsed:
                    raise ValueError(f"expected {storage_error!r} from search, got {parsed!r}")
            elif (
                parsed.get("foundTotal") != 1
                or parsed.get("foundId") != parsed.get("readId")
                or parsed.get("readSource") != parsed.get("foundSource")
            ):
                raise ValueError(f"unexpected search result: {parsed!r}")
            text = (
                f"Recovered {RECALL_ERROR_CODE} from wal_sync.rs."
                if with_pointers
                else f"Recovered {RECALL_ERROR_CODE} from wal_sync.rs via retrieval cues."
            )
            return Step(
                Expect(
                    protocol=OPENAI_CHAT_COMPLETIONS,
                    model=CHAT_MODEL,
                    body_contains=("call-recall-codemode", RECALL_ERROR_CODE),
                ),
                Stream(Text(text), Finish("stop")),
            ), True
        raise ValueError(f"unexpected request count {len(requests)} in {name}")

    return AdaptiveScenario(name, select)


def conversation_recall_with_pointers() -> AdaptiveScenario:
    return _make_conversation_recall_scenario(
        "conversation_recall_with_pointers", True, RECALL_IMPLICIT_PROMPT
    )


def conversation_recall_cue_fallback() -> AdaptiveScenario:
    return _make_conversation_recall_scenario(
        "conversation_recall_cue_fallback", False, RECALL_FALLBACK_PROMPT
    )


def conversation_recall_missing_index() -> AdaptiveScenario:
    return _make_conversation_recall_scenario(
        "conversation_recall_missing_index", False, RECALL_IMPLICIT_PROMPT
    )


def conversation_recall_locked_index() -> AdaptiveScenario:
    return _make_conversation_recall_scenario(
        "conversation_recall_locked_index", False, RECALL_IMPLICIT_PROMPT
    )


def conversation_recall_code_mode() -> AdaptiveScenario:
    js_code = (
        f'const found = await tools.conversation_search({{query: "{RECALL_ERROR_CODE}"}});'
        f'const cross = await tools.conversation_search({{query: "{RECALL_OTHER_SESSION_MARKER}"}});'
        'const selfSearch = await tools.conversation_search({query: "current_turn_secret_763", include_active: true});'
        'const readHit = await tools.conversation_read({mode: "items", message_ids: [found.hits[0].message_id]});'
        'const rangePage = await tools.conversation_read({mode: "range", from_ordinal: 1, limit: 20});'
        'return {'
        'foundTotal: found.total,'
        'foundId: found.hits[0].message_id,'
        'foundSource: found.hits[0].source_conversation_id,'
        'crossTotal: cross.total,'
        'selfTotal: selfSearch.total,'
        'readContent: readHit.messages[0].content,'
        'readSource: readHit.messages[0].source_conversation_id,'
        'rangeHasCurrent: JSON.stringify(rangePage).includes("current_turn_secret_763"),'
        'rangeHasOther: JSON.stringify(rangePage).includes("' + RECALL_OTHER_SESSION_MARKER + '"),'
        '};'
    )

    def select(requests):
        current = requests[-1]
        if len(requests) == 1:
            return _conversation_recall_summary_step(current), False
        if len(requests) == 2:
            _assert_system_excludes(current.json, "<conversation-recall-pointers>")
            decoded = current.body_text.replace("\\n", "\n")
            _extract_pointer_id(decoded)
            _extract_cue_ref_id(decoded)
            return Step(
                Expect(
                    protocol=OPENAI_CHAT_COMPLETIONS,
                    model=CHAT_MODEL,
                    tools_include=("tool_search", "codemode"),
                    body_contains=(
                        "<conversation-recall-pointers>",
                        "tools.conversation_read",
                        "tools.conversation_search",
                        "codemode",
                        RECALL_CODE_MODE_PROMPT,
                    ),
                    body_excludes=(
                        '"name":"conversation_read"',
                        '"name":"conversation_search"',
                    ),
                ),
                Stream(
                    ToolCall("call-tool-search", "tool_search", json.dumps({"query": "conversation"})),
                    Finish("tool_calls"),
                ),
            ), False
        if len(requests) == 3:
            search_result = _tool_output_by_call_id(current.json, "call-tool-search")
            if "conversation_read" not in search_result or "conversation_search" not in search_result:
                raise ValueError(f"tool_search missing recall tools: {search_result!r}")
            return Step(
                Expect(
                    protocol=OPENAI_CHAT_COMPLETIONS,
                    model=CHAT_MODEL,
                    tools_include=("tool_search", "codemode"),
                ),
                Stream(
                    ToolCall("call-codemode", "codemode", json.dumps({"code": js_code})),
                    Finish("tool_calls"),
                ),
            ), False
        if len(requests) == 4:
            output = _tool_output_by_call_id(current.json, "call-codemode")
            parsed = _parse_codemode_json(output)
            if (
                parsed.get("foundTotal") != 1
                or parsed.get("crossTotal") != 0
                or parsed.get("selfTotal") != 0
                or parsed.get("rangeHasCurrent") is not False
                or parsed.get("rangeHasOther") is not False
                or RECALL_ERROR_CODE not in parsed.get("readContent", "")
                or not str(parsed.get("foundSource", "")).startswith("conv_")
                or parsed.get("readSource") != parsed.get("foundSource")
            ):
                raise ValueError(f"unexpected codemode recall output: {parsed!r}")
            return Step(
                Expect(
                    protocol=OPENAI_CHAT_COMPLETIONS,
                    model=CHAT_MODEL,
                    body_contains=("call-codemode", RECALL_ERROR_CODE),
                ),
                Stream(Text(f"Code Mode recovered {RECALL_ERROR_CODE} from wal_sync.rs."), Finish("stop")),
            ), True
        raise ValueError(f"unexpected request count {len(requests)} in conversation_recall_code_mode")

    return AdaptiveScenario("conversation_recall_code_mode", select)


def frozen_attempt_model() -> Scenario:
    """The immutable attempt model snapshot, observed from outside rustX.

    The provider suspends the first attempt at a gate; the driver switches
    the session model while that attempt is in flight. The frozen model is
    externally observable because the emulator asserts the `model` field of
    each request.
    """
    return Scenario(
        "frozen_attempt_model",
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=CHAT_MODEL,
                body_contains=(FIRST_ATTEMPT,),
            ),
            Stream(
                Text("frozen"),
                Gate("session-model-updated"),
                Text(" attempt"),
                Finish("stop"),
            ),
        ),
        Step(
            Expect(
                protocol=OPENAI_CHAT_COMPLETIONS,
                model=SECOND_MODEL,
                body_contains=(SECOND_ATTEMPT,),
            ),
            Stream(Text("second attempt"), Finish("stop")),
        ),
    )


def app_server_user(marker: str) -> Scenario:
    """Host-supplied environment/cwd and a committed side effect before death."""
    import json
    return Scenario(
        f"app_server_user_{marker}",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=f"user-{marker}",
                    body_contains=(f"host user {marker}",)),
             Stream(ToolCall(f"host-{marker}", "bash", json.dumps({
                 "command": "printf '%s:%s\\n' \"$RUSTX_HOST_MARKER\" \"${TEST_KEY-unset}\"; pwd; printf x >> host-effect",
             })), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=f"user-{marker}",
                    body_contains=(f"{marker}:unset",),
                    body_excludes=(f"fake-{marker}",)),
             Stream(Gate("host-result"), Text(f"result-{marker}"), Finish()),
             allow_disconnect=marker == "b"),
    )


def image_tool_round_trip() -> Scenario:
    return Scenario(
        "image_tool_round_trip",
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, tools_include=("read",)),
             Stream(Gate("image-admitted"), ToolCall("call-image", "read", '{"path":"{workspace}/sample.png"}'), Finish("tool_calls"))),
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, body_contains=("image/png", "base64", "call-image")),
             Stream(Text("image received"), Finish("stop"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL, body_contains=("image omitted from this request", "call-image")),
             Stream(Gate("text-admitted"), Text("text continuation"), Finish("stop"))),
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, tools_include=("read",), body_contains=("image/png", "call-image")),
             Stream(Text("image history restored"), Finish("stop"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                    body_contains=("image omitted from this request", "call-image"), tools_include=("codemode",),
                    body_excludes=("image/png", "image_url")),
             Stream(script_call("call-image-review", "workflow__image_review", '{"task":"Review the retained image context as text."}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                    tools_include=("workflow_output",), body_contains=("Review the delegated text.",),
                    body_excludes=("image/png", "image_url", "call-image", '"name":"read"')),
             Stream(ToolCall("child-output", "workflow_output", '{"summary":"text-safe child completed"}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL,
                    body_contains=("text-safe child completed", "call-image"),
                    body_excludes=("image/png", "image_url")),
             Stream(Text("text-safe delegation complete"), Finish("stop"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL, no_direct_tools=True,
                    body_contains=("retired-conversation", "read the image", "Execution permission mode:"),
                    body_excludes=("artifact_1", "call-image", "image/png", "image_url")),
             Stream(Text(summary_json("Image ingress retained.")), Finish("stop"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=CHAT_MODEL, no_direct_tools=True,
                    body_contains=("retired-conversation", "Image ingress retained.", "[image omitted from this request", "call-image"),
                    body_excludes=("image/png", "image_url")),
             Stream(Text(summary_json("Image read and text-only delegation completed.")), Finish("stop"))),
    )


def image_budget_continuation(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, name="image_budget_continuation") -> Scenario:
    steps = [
        Step(Expect(protocol=protocol, model=model, tools_include=("read",)),
             Stream(Gate("image-budget-admitted"), *(ToolCall(f"parallel-image-{i}", "read", '{"path":"{workspace}/sample.png"}') for i in range(17)), Finish("tool_calls"))),
        Step(Expect(protocol=protocol, model=model, body_contains=("image/png", "image omitted from this request")),
             Stream(Text("seventeen successful images continue"), Finish("stop"))),
    ]
    if protocol != ANTHROPIC_MESSAGES:
        text_model = CHAT_MODEL if protocol == OPENAI_CHAT_COMPLETIONS else RESPONSES_MODEL
        steps.extend([
            Step(Expect(protocol=protocol, model=text_model, body_contains=("image omitted from this request",), body_excludes=("image/png",)),
                 Stream(Text("text projection"), Finish("stop"))),
            Step(Expect(protocol=protocol, model=model, tools_include=("read",), body_contains=("image/png", "image omitted from this request")),
                 Stream(Text("images restored"), Finish("stop"))),
        ])
    return Scenario(name, *steps)


def image_coverage_growth(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, name="image_coverage_growth") -> Scenario:
    return Scenario(name,
        Step(Expect(protocol=protocol, model=model, tools_include=("read",)),
             Stream(*(ToolCall(f"first-image-{i}", "read", '{"path":"{workspace}/sample.png"}') for i in range(16)), Finish("tool_calls"))),
        Step(Expect(protocol=protocol, model=model, body_contains=("image/png",)),
             Stream(*([Reasoning("complete signed native thinking")] if protocol == ANTHROPIC_MESSAGES else []), ToolCall("seventeenth-image", "read", '{"path":"{workspace}/sample.png"}'), Finish("tool_calls"))),
        Step(Expect(protocol=protocol, model=model, body_contains=("image/png", "image omitted from this request")),
             HttpError(503, {"error": {"message": "temporary unavailable", "type": "server_error"}})),
        Step(Expect(protocol=protocol, model=model, body_contains=("image/png", "image omitted from this request")),
             Stream(Text("coverage reconciled"), Finish("stop"))))


def image_coverage_stored_reasoning() -> Scenario:
    return Scenario("image_coverage_stored_reasoning",
        Step(Expect(protocol=OPENAI_RESPONSES, model="responses-image", tools_include=("read",)),
             Stream(*(ToolCall(f"first-image-{i}", "read", '{"path":"{workspace}/sample.png"}') for i in range(16)), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_RESPONSES, model="responses-image", body_contains=("image/png",)),
             Stream(Reasoning("stored response reasoning"), ToolCall("seventeenth-image", "read", '{"path":"{workspace}/sample.png"}'), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_RESPONSES, model="responses-image",
                    body_contains=("image/png", "image omitted from this request", "stored response reasoning", "seventeenth-image"),
                    body_excludes=("previous_response_id",)),
             Stream(Text("stored reasoning history continued"), Finish())))


def image_coverage_overflow_retry() -> Scenario:
    return Scenario("image_coverage_overflow_retry",
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, tools_include=("read",)),
             Stream(Reasoning("first signed native thinking"), *(ToolCall(f"first-image-{i}", "read", '{"path":"{workspace}/sample.png"}') for i in range(16)), Finish("tool_calls"), Usage(16, 1))),
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, body_contains=("image/png",)),
             Stream(Reasoning("complete signed native thinking"), ToolCall("seventeenth-image", "read", '{"path":"{workspace}/sample.png"}'), Finish("tool_calls"), Usage(17, 1))),
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, body_contains=("image/png", "image omitted from this request")),
             HttpError(400, {"error": {"type": "invalid_request_error", "message": "prompt is too long: context window exceeded"}})),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=SUMMARY_MODEL, body_contains=(SUMMARY_INSTRUCTION,), body_excludes=("seventeenth-image", "complete signed native thinking")),
             Stream(Text(summary_json("coverage retirement summary")), Finish("stop"))),
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, body_contains=("coverage retirement summary", "image/png", "image omitted from this request")),
             HttpError(503, {"error": {"type": "server_error", "message": "temporary unavailable"}})),
        Step(Expect(protocol=ANTHROPIC_MESSAGES, model=ANTHROPIC_MODEL, body_contains=("coverage retirement summary", "image/png", "image omitted from this request")),
             Stream(Text("coverage overflow recovered"), Finish("stop"))))


SCENARIOS = {
    "chunked_compaction": chunked_compaction,
    "all_protocol_switches": all_protocol_switches,
    "all_protocol_switches_stateless": lambda: all_protocol_switches(True),
    "responses_chat_responses_switch": responses_chat_responses_switch,
    "image_coverage_overflow_retry": image_coverage_overflow_retry,
    "image_coverage_stored_reasoning": image_coverage_stored_reasoning,
    "image_coverage_growth": image_coverage_growth,
    "image_coverage_growth_responses": lambda: image_coverage_growth(OPENAI_RESPONSES, "responses-image", "image_coverage_growth_responses"),
    "image_budget_chat": lambda: image_budget_continuation(OPENAI_CHAT_COMPLETIONS, "chat-image", "image_budget_chat"),
    "image_budget_responses": lambda: image_budget_continuation(OPENAI_RESPONSES, "responses-image", "image_budget_responses"),
    "image_budget_continuation": image_budget_continuation,
    "image_tool_round_trip": image_tool_round_trip,
    "app_server_user_a": lambda: app_server_user("a"),
    "app_server_user_b": lambda: app_server_user("b"),
    "openai_chat_streamed_turn": openai_chat_streamed_turn,
    "openai_responses_streamed_turn": openai_responses_streamed_turn,
    "anthropic_streamed_turn": anthropic_streamed_turn,
    "tool_call_continuation": tool_call_continuation,
    "skill_read_turn": skill_read_turn,
    "script_recovery": script_recovery,
    "script_unadmitted": lambda: script_recovery("script_unadmitted"),
    "script_uncertain": lambda: script_recovery("script_uncertain"),
    "workflow_output": workflow_output,
    "workflow_tool": workflow_tool,
    "workflow_model_text": lambda: workflow_model("text"),
    "workflow_model_json": lambda: workflow_model("json"),
    "workflow_model_native": lambda: workflow_model("native"),
    "workflow_reference_repair": workflow_reference_repair,
    "workflow_reference_tampering": lambda: workflow_reference_repair(tampered=True),
    "workflow_reference_exhaustion": lambda: workflow_reference_repair(True),
    "workflow_reference_cancel": lambda: Scenario("workflow_reference_cancel", *workflow_reference_repair().steps[:5]),
    "workflow_reference_parallel": workflow_reference_parallel,
    "workflow_retention": workflow_retention,
    "provider_http_error": provider_http_error,
    "gated_stream_cancellation": gated_stream_cancellation,
    "restart_after_request_start": restart_after_request_start,
    "restart_with_frozen_input": restart_with_frozen_input,
    "million_token_window": million_token_window,
    "compaction_session_summary": compaction_session_summary,
    "multi_source_summary": multi_source_summary,
    "compaction_explicit_summary": compaction_explicit_summary,
    "compaction_cross_provider_summary": compaction_cross_provider_summary,
    "compaction_anthropic_format_rejection": compaction_anthropic_format_rejection,
    "compaction_responses_wrapper_rejection": compaction_responses_wrapper_rejection,
    "compaction_responses_authored_text_rejection": compaction_responses_authored_text_rejection,
    "compaction_transient_summary": compaction_transient_summary,
    "compaction_twice_session_summary": compaction_twice_session_summary,
    "compaction_twice_explicit_summary": compaction_twice_explicit_summary,
    "conversation_recall_with_pointers": conversation_recall_with_pointers,
    "conversation_recall_cue_fallback": conversation_recall_cue_fallback,
    "conversation_recall_missing_index": conversation_recall_missing_index,
    "conversation_recall_locked_index": conversation_recall_locked_index,
    "conversation_recall_code_mode": conversation_recall_code_mode,
    "frozen_attempt_model": frozen_attempt_model,
}
