"""Check the provider-visible Bash result at the preview and spill limits."""

import argparse
import asyncio
import json
import re
import tempfile
from pathlib import Path

from fake_provider.scenario import (
    OPENAI_CHAT_COMPLETIONS,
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


async def check(binary, out, sizes, escaped):
    workspace = out / "project"
    workspace.mkdir()
    mismatches = []
    steps = []
    expected = Expect(
        protocol=OPENAI_CHAT_COMPLETIONS, model="preparation", tools_include=("bash",)
    )
    for size in sizes:
        command = f"head -c {size} /dev/zero"
        if not escaped:
            command += " | tr '\\000' x"
        args = json.dumps(
            {
                "command": command,
                "timeout_seconds": 300,
                "run_in_background": False,
            }
        )
        call = ToolCall("capture-" + str(size), "bash", args)
        steps.extend(
            [
                Step(expected, Stream(call, Finish("tool_calls"), Usage(16, 1))),
                Step(expected, Stream(Text("Checked"), Finish(), Usage(16, 1))),
            ]
        )
    async with app(binary, out, [workspace], Scenario("output", *steps)) as (state, client, _):
        target = await start(client, workspace)
        for i, size in enumerate(sizes):
            await turn(client, target, "Inspect output " + str(size), "output-" + str(i))
            assert len(state.requests) == 2 * i + 2, state.report()["failures"]
            tool = next(
                m for m in reversed(state.requests[-1].json["messages"]) if m["role"] == "tool"
            )
            text = tool["content"]
            if isinstance(text, list):
                text = "".join(b["text"] for b in text)
            result, end = json.JSONDecoder().raw_decode(text)
            overflow = escaped or size > 16384
            assert result["status"] == "completed" and result["exit_code"] == 0
            assert result["truncated"] == overflow
            assert ("Complete output:" in text[end:]) == overflow
            actual = reported = 0
            if not overflow:
                assert result["output"] == "x" * size
            else:
                preview = result["output"]
                marker = re.fullmatch(r"(.+)\n\.\.\.\[truncated (\d+) bytes]\.\.\.\n(.+)", preview)
                assert marker
                payload = marker[1] + marker[3]
                assert payload == ("\0" if escaped else "x") * len(payload)
                if escaped:
                    assert len(preview) < 16384
                    assert Path(result["full_output_path"]).read_bytes() == bytes(size)
                else:
                    assert len(preview) == 16384
                actual = size - len(marker[1]) - len(marker[3])
                reported = int(marker[2])
                if reported != actual:
                    mismatches.append((size, reported, actual))
            assert tool["tool_call_id"] == f"capture-{size}"
            print(
                json.dumps(
                    {
                        "bytes": size,
                        "tool_content_bytes": len(text.encode()),
                        "continued": overflow,
                        "reported_omitted": reported,
                        "actual_omitted": actual,
                        "preview_bytes": len(result["output"].encode()),
                    }
                ),
                flush=True,
            )
    assert not mismatches, mismatches


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="rustx executable with staged siblings")
    parser.add_argument("--escaped", action="store_true", help="emit NUL bytes at the JSON limit")
    args = parser.parse_args()
    sizes = [16384, 16385] if args.escaped else [0, 1024, 16384, 16385, 51200, 1048576, 104857600]
    with tempfile.TemporaryDirectory() as out:
        asyncio.run(check(args.binary, Path(out), sizes, args.escaped))
