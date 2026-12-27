"""Shared App Server callbacks through the production provider boundary."""
import json
from fake_provider.scenario import Expect, Finish, Gate, Scenario, Step, Stream, Text, ToolCall, OPENAI_CHAT_COMPLETIONS


def lookup(call_id: str) -> ToolCall:
    # The native callback owns the original. Echo only its preview edges so the
    # script does not publish a second managed file in the same storage test.
    code = (
        "const value = await tools.business.lookup({key:'invoice'});"
        "return value.length > 1024 ? value.slice(0,512) + '...' + value.slice(-512) : value;"
    )
    return ToolCall(call_id, "codemode", json.dumps({"code": code}))


def host_dispatch() -> Step:
    return Step(
        Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("shared host request",), tools_include=("codemode", "tool_search"), body_excludes=('"name":"host_',)),
        Stream(Gate("host-call"), lookup("host-call-1"), Finish("tool_calls")),
    )


def host_broadcast() -> Scenario:
    return Scenario(
        "app_server_host_broadcast",
        host_dispatch(),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("host-call-1",), body_excludes=("late-result",)),
             Stream(Text("host continuation complete"), Finish())),
    )

def host_save_cancel() -> Scenario:
    return Scenario("app_server_host_save_cancel", host_dispatch())


def shared_control() -> Scenario:
    return Scenario(
        "app_server_shared_control",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("start-one",)),
             Stream(Gate("active-request"), Text("initial reply"), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("start-two", "steer-after-queue"), body_excludes=("queued-next",)),
             Stream(Gate("steered-request"), Text("steered done"), Finish())),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("queued-next",)),
             Stream(Gate("queued-request"), Text("queued done"), Finish())),
    )

def host_crash() -> Scenario:
    return Scenario(
        "app_server_host_crash",
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("crash-host",), tools_include=("codemode", "tool_search")),
             Stream(lookup("uncertain-host-call"), Finish("tool_calls"))),
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("uncertain-host-call", "without a recoverable result")),
             Stream(Text("Verify the uncertain result before retrying."), Finish())),
    )

SCENARIOS = {
    "app_server_host_broadcast": host_broadcast,
    "app_server_host_save_cancel": host_save_cancel,
    "app_server_shared_control": shared_control,
    "app_server_host_crash": host_crash,
}


def measure_no_host() -> Scenario:
    return Scenario("app_server_measure_no_host", *[
        Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("measure-input",)), Stream(Text("measured"), Finish()))
        for _ in range(20)
    ])


def measure_host() -> Scenario:
    steps = []
    for index in range(20):
        call_id = f"measure-call-{index}"
        steps.extend([
            Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=("measure-input",), tools_include=("codemode", "tool_search")),
                 Stream(lookup(call_id), Finish("tool_calls"))),
            Step(Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="chat-model", body_contains=(call_id,)), Stream(Text("measured"), Finish())),
        ])
    return Scenario("app_server_measure_host", *steps)


SCENARIOS.update({"app_server_measure_no_host":measure_no_host,"app_server_measure_host":measure_host})
