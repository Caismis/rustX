import argparse
import asyncio
import hashlib
import json
import tempfile
from pathlib import Path

from fake_provider.scenario import (
    OPENAI_RESPONSES,
    PROTOCOLS,
    Expect,
    Finish,
    Scenario,
    Step,
    Stream,
    Text,
    ToolCall,
    Usage,
)
from scenario_runtime import app, start, turn


async def exercise(binary, out, protocol, n):
    ws = out / "project"
    ws.mkdir()
    wire_path = json.dumps(str(ws), ensure_ascii=False)[1:-1]
    marker = "READ-SUCCESS"
    (ws / "note.txt").write_text(marker + "\n")
    length = 4 * n
    history = "BEGIN-PREP" + ("x" * (length - 18)) + "END-PREP"
    prompt = "Read note.txt and confirm."
    tool_id = "call_01_read"

    def expect(*text):
        return Expect(
            protocol=protocol,
            model="preparation",
            tools_include=("read",),
            body_contains=("BEGIN-PREP", "END-PREP", *text),
        )

    continuation = (
        Expect(
            protocol=protocol,
            model="preparation",
            json_subset={"previous_response_id": "resp_fake_provider"},
            body_contains=(marker, tool_id),
        )
        if protocol == OPENAI_RESPONSES
        else expect(prompt, marker, tool_id)
    )
    scenario = Scenario(
        "selected",
        Step(expect(), Stream(Text("History saved."), Finish(), Usage(n, 6))),
        Step(
            expect("History saved.", prompt),
            Stream(
                ToolCall(tool_id, "read", '{"path":"note.txt"}'),
                Finish("tool_calls"),
                Usage(n + 5, 10),
            ),
        ),
        Step(continuation, Stream(Text("Read verified."), Finish(), Usage(n + 70, 6))),
    )
    async with app(binary, out, [ws], scenario, protocol=protocol) as (state, client, _pid):
        target = await start(client, ws)
        try:
            await turn(client, target, history, "history")
            await turn(client, target, prompt, "lookup")
        except Exception:
            print(state.report()["failures"])
            raise
        assert len(state.requests) == 3
        entries = []
        for i, call in enumerate(state.requests):
            data = call.json
            payload = json.dumps(data, ensure_ascii=False)
            delta = i == 2 and protocol == OPENAI_RESPONSES
            assert payload.count(history) == (0 if delta else 1)
            assert ("previous_response_id" in data) == delta
            if delta:
                assert len(data["input"]) == 1
                assert data["input"][0]["type"] == "function_call_output"
                assert data["input"][0]["call_id"] == tool_id
            assert (marker in payload) == (i == 2) and (tool_id in payload) == (i == 2)
            if i and not delta:
                assert (
                    payload.index(history) < payload.index("History saved.") < payload.index(prompt)
                )
                assert data["tools"] == state.requests[0].json["tools"]
            if i == 2 and not delta:
                assert payload.index(prompt) < payload.index(tool_id) < payload.index(marker)
            assert call.body_text.count(wire_path) == 1
            normalized = call.body_text.replace(wire_path, "<workspace>").encode()
            entries.append(
                [
                    len(call.body_text.encode()),
                    len(data["tools"]),
                    hashlib.sha256(normalized).hexdigest(),
                ]
            )
        print(
            json.dumps({"protocol": protocol, "prompt_bytes": length, "requests": entries}),
            flush=True,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("sizes", type=int, nargs="*", default=[10000, 50000, 100000])
    args = parser.parse_args()
    for n in args.sizes:
        for protocol in PROTOCOLS:
            with tempfile.TemporaryDirectory() as out:
                asyncio.run(exercise(args.binary, Path(out), protocol, n))
