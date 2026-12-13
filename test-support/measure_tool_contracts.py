# /// script
# requires-python = ">=3.10"
# dependencies = ["tiktoken==0.12.0"]
# ///
"""Report a measure_tool_contracts capture with `uv run --script measure_tool_contracts.py CAPTURE`.

Counts use compact UTF-8 JSON from the first Chat Completions request. They
exclude provider-internal chat framing. Only the normalized counts substitute
<WORKSPACE> for the random absolute fixture directory.
"""

import argparse
import json
from importlib.metadata import version
from pathlib import Path

import tiktoken


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    args = parser.parse_args()
    capture = json.loads(args.capture.read_text(encoding="utf-8"))
    encoding = tiktoken.get_encoding("o200k_base")
    report = {
        "environment": capture["environment"],
        "tokenizer": f"tiktoken {version('tiktoken')} / {encoding.name}",
        "units": "compact JSON tokens, wall-clock microseconds, cumulative MCP TCP accepts and RPC counts",
        "cases": {},
    }

    def count(value, workspace=None):
        text = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
        if workspace:
            text = text.replace(workspace, "<WORKSPACE>")
        return len(encoding.encode_ordinary(text))

    for case in ("direct", "deferred", "only", "no_mcp"):
        run = capture[case]
        tools = run["tools"]
        messages = run["messages"]
        names = [tool["function"]["name"] for tool in tools]
        report["cases"][case] = {
            "declared_names": names,
            "declared_count": len(names),
            "parameter_schemas_tokens": count([t["function"]["parameters"] for t in tools]),
            "tools_tokens": count(tools),
            "messages_tokens": count(messages),
            "prompt_tokens": count({"messages": messages, "tools": tools}),
            "normalized_messages_tokens": count(messages, run["workspace"]),
            "normalized_prompt_tokens": count(
                {"messages": messages, "tools": tools}, run["workspace"]
            ),
            "spawn_to_first_request_us": run["spawn_to_first_request_us"],
            "samples": run["samples"],
        }
    print(json.dumps(report, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
