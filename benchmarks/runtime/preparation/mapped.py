import asyncio
import mmap
import sys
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
    Usage,
)
from scenario_runtime import app, start, turn


async def check(binary, out, padded):
    workspace = out / "project"
    root = workspace / ".agents/skills"
    padding = "# " + "x" * (1024 * 1024) + "\r\n" if padded else ""

    def write(name, description):
        path = root / name / "SKILL.md"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(
            f"\ufeff---\r\n{padding}name: {name}\r\ndescription: {description}\r\n---\r\nBody\r\n"
        )
        return path

    path = write("alpha", "Initial")
    write("beta", "Second")
    expect = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model="preparation")
    step = Step(expect, Stream(Text("Checked"), Finish(), Usage(16, 1)))

    def stamp():
        stat = path.stat()
        return stat.st_mtime_ns, stat.st_ctime_ns

    with path.open("r+b") as file, mmap.mmap(file.fileno(), 0) as data:
        pos = data.find(b"Initial")
        assert pos >= 0
        data[pos : pos + 7] = b"BeforeX"
        previous = stamp()
        async with app(binary, out, [workspace], Scenario("mapped", step, step)) as (
            state,
            client,
            _pid,
        ):
            target = await start(client, workspace)

            async def revision():
                state = await client.call(
                    "session/checkpoint", {"target": target, "trace_records": []}
                )
                return state["checkpoint"]["snapshot"]["resources"]["revision"]

            async def descriptions(target, label):
                await turn(client, target, "List Skills", label)
                return state.requests[-1].body_text

            initial = await descriptions(target, "initial")
            assert "<description>BeforeX</description>" in initial
            old = await revision()
            data[pos : pos + 7] = b"AfterXX"
            if not padded:
                assert stamp() == previous, "the filesystem changed the stamp for this write"
            write("beta", "Updated")
            async with asyncio.timeout(15):
                while old == await revision():
                    await asyncio.sleep(0.05)
            refreshed = await descriptions(await start(client, workspace), "updated")
            assert "<description>Updated</description>" in refreshed
            assert "<description>AfterXX</description>" in refreshed, "reused stale Skill header"


if __name__ == "__main__":
    for padded in (False, True):
        with tempfile.TemporaryDirectory() as out:
            asyncio.run(check(Path(sys.argv[1]), Path(out), padded))
