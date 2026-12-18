"""One explicitly requested, in-process FastMCP trial in a supervised subprocess."""
import asyncio
import contextlib
import json
import logging
import runpy
import sys
import traceback
from pathlib import Path


def diagnostic(exc):
    frames = [
        (Path(frame.filename).name, frame.lineno, frame.name)
        for frame in traceback.extract_tb(exc.__traceback__)
        if Path(frame.filename).parent == root
    ]
    if isinstance(exc, SyntaxError) and exc.filename:
        frames.append((Path(exc.filename).name, exc.lineno, "compile"))
    details = f"{type(exc).__name__}: {exc}"
    if frames:
        name, line, _ = frames[-1]
        details = f"{name}:{line}: {details}" + "".join(
            f"\n{file}:{number} in {function}" for file, number, function in frames
        )
    return details[:4096]


class TrialErrors(logging.Handler):
    # FastMCP turns the original exception into a protocol error. Keep only
    # package locations for the editor, without forwarding framework logs.
    message = None

    def emit(self, record):
        if record.exc_info and record.exc_info[1]:
            self.message = diagnostic(record.exc_info[1])


async def trial(directory, request):
    for file in directory.glob("*.py"):
        compile(file.read_bytes(), file.name, "exec")
    from fastmcp import Client, FastMCP

    logging.getLogger("fastmcp.server.server").addHandler(errors)

    sys.path.insert(0, str(directory))
    server = runpy.run_path(str(directory / "server.py"))["mcp"]
    if not isinstance(server, FastMCP):
        raise TypeError("server.py must export a FastMCP instance named mcp")
    async with Client(server) as client:
        if request["kind"] == "inspect":
            tools = await client.list_tools()
            return {
                "kind": "tools",
                "tools": [
                    dict(name=t.name, description=t.description, input_schema=t.input_schema)
                    for t in tools
                ],
            }
        result = await client.call_tool(request["tool"], request["arguments"])
        data = result.structured_content
        if data is None:
            data = [item.model_dump(mode="json") for item in result.content]
        return {"kind": "output", "output": json.dumps(data, ensure_ascii=False, indent=2)}


root = Path(sys.argv[1])
errors = TrialErrors()
with contextlib.redirect_stdout(sys.stderr):
    try:
        response = asyncio.run(trial(root, json.loads(Path(sys.argv[2]).read_bytes())))
    except Exception as exc:
        response = {"kind": "error", "message": errors.message or diagnostic(exc)}
print(json.dumps(response, ensure_ascii=False))
