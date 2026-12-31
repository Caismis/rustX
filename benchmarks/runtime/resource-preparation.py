"""Trace a pair of local Sessions sharing a workspace and an MCP server."""

import argparse
import asyncio
import html
import json
import os
import re
import tempfile
import time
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
from fixture import PAGE_WIDTH, fixture
from scenario_runtime import app, start, turn


def marker(root, i, version):
    name = f"probe-{i:04}"
    path = root / name / "SKILL.md"
    path.parent.mkdir(exist_ok=True, parents=True)
    path.write_text(f"---\nname: {name}\ndescription: {version} {i}.\n---\nRun {i}.\n")
    return path


def check_skills(request, initial, latest, phase):
    messages = request.json["messages"]
    system = "\n".join(m["content"] for m in messages if m["role"] == "system")
    entries = re.findall(
        r"<name>(probe-\d+)</name>\s*<description>([^<]*)</description>\s*<location>([^<]*)</location>",
        system,
    )
    catalog = [(name, description, html.unescape(path)) for name, description, path in entries]
    assert catalog == initial, (phase, "initial Skill catalog changed")
    updates = [
        line
        for m in messages
        if m["role"] == "user"
        for block in m["content"]
        for line in block["text"].splitlines()
        if "probe-" in line
    ]
    assert all("probe-0000" in line for line in updates), (phase, updates)
    current = updates[-1] if updates else None
    if current and "{" in current:
        current = json.loads(current[current.index("{") :])
    fresh = current == latest
    assert fresh, (phase, latest, current)
    return len(entries), fresh


def family(pid):
    todo = {pid}
    seen = set()
    while todo:
        parent = todo.pop()
        if parent in seen:
            continue
        seen.add(parent)
        try:
            yield process(parent)
            for f in Path(f"/proc/{parent}/task").glob("*/children"):
                todo.update(int(child) for child in f.read_text().split())
        except (FileNotFoundError, ProcessLookupError):
            pass


def process(pid):
    base = Path("/proc") / str(pid)
    status = (base / "status").read_text()
    sizes = dict(re.findall(r"^(VmRSS|VmHWM|RssAnon|RssFile):\s+(\d+)", status, re.MULTILINE))
    rss, peak = (int(sizes.get(key, 0)) for key in ("VmRSS", "VmHWM"))
    stat = (base / "stat").read_text().split()
    return {
        "rss_kib": rss,
        "peak_kib": peak,
        "anon_kib": int(sizes.get("RssAnon", 0)),
        "file_kib": int(sizes.get("RssFile", 0)),
        "cpu_ticks": int(stat[13]) + int(stat[14]),
    }


async def wait_until_quiet(pid):
    previous = process(pid)["cpu_ticks"]
    quiet = 0
    async with asyncio.timeout(120):
        while quiet < 2:
            await asyncio.sleep(0.5)
            current = process(pid)["cpu_ticks"]
            quiet = quiet + 1 if (current - previous) * 40 <= os.sysconf("SC_CLK_TCK") else 0
            previous = current


async def exercise(binary, out, size, tools, changes, fixed, idle):
    workspace = out / "project"
    root = workspace / ".agents/skills"
    initial = []
    for i in range(size):
        path = marker(root, i, "Initial")
        initial.append((path.parent.name, f"Initial {i}.", str(path)))
    config = out / "home/rustx/.agents"
    config.mkdir(parents=True)
    steps = []
    phases = ["cold", "second", "prime", "observed"] + ["warm"] * 5
    phases += (
        ["fixed"] * changes
        if fixed
        else ["edit", "other", "rename", "delete", "restore"]
        + [f"change-{k}" for k in range(changes)]
    )
    for i in range(len(phases)):
        expect = Expect(
            protocol=OPENAI_CHAT_COMPLETIONS, model="preparation", tools_include=("tool_search",)
        )
        call = ToolCall(
            f"find-{i}", "tool_search", json.dumps({"namespace": "mcp__fixture", "query": "lookup"})
        )
        steps.extend(
            [
                Step(expect, Stream(call, Finish("tool_calls"), Usage(16, 1))),
                Step(expect, Stream(Text("Checked"), Finish(), Usage(16, 1))),
            ]
        )
    with fixture(tools, 120) as (endpoint, journal):
        (config / "mcp.toml").write_text(f'[mcp_servers.fixture]\nurl="{endpoint}/mcp/fixture"\n')
        async with app(binary, out, [workspace], Scenario("preparation", *steps)) as (
            state,
            client,
            pid,
        ):

            def note(phase, **details):
                events = journal.snapshot()
                listing = [
                    e
                    for e in events
                    if e["event"] == "mcp_response" and e["method"] == "tools/list"
                ]
                tree = list(family(pid))
                print(
                    json.dumps(
                        dict(
                            phase=phase,
                            skills=size,
                            tools=tools,
                            time_ns=time.time_ns(),
                            server=tree[0],
                            processes=len(tree),
                            tree_rss_kib=sum(p["rss_kib"] for p in tree),
                            tree_cpu_us=sum(p["cpu_ticks"] for p in tree)
                            * 1_000_000
                            // os.sysconf("SC_CLK_TCK"),
                            list_pages=len(listing),
                            mcp_bytes=sum(e["bytes"] for e in listing),
                            **details,
                        )
                    ),
                    flush=True,
                )

            note("open")
            targets = await asyncio.gather(start(client, workspace), start(client, workspace))
            assert targets[0]["conversation_id"] != targets[1]["conversation_id"]

            async def revisions():
                result = []
                for target in targets:
                    checkpoint = (
                        await client.call(
                            "session/checkpoint", {"target": target, "trace_records": []}
                        )
                    )["checkpoint"]
                    result.append(checkpoint["snapshot"]["resources"]["revision"])
                return result

            note("attached")
            original = root / "probe-0000"
            location = original
            version = "Initial"
            latest = None
            for i, phase in enumerate(phases):
                refresh_us = None
                mutation = phase in (
                    "prime",
                    "edit",
                    "rename",
                    "delete",
                    "restore",
                ) or phase.startswith("change-")
                if mutation:
                    previous = await revisions()
                    changed = time.monotonic_ns()
                if phase in ("prime", "edit", "restore") or phase.startswith("change-"):
                    location = original
                    version = phase
                    marker(root, 0, phase)
                elif phase == "rename":
                    location = location.rename(root / "renamed")
                elif phase == "delete":
                    (location / "SKILL.md").unlink()
                if mutation:
                    latest = (
                        "- Skill probe-0000 is unavailable. Do not load it."
                        if phase == "delete"
                        else {
                            "name": original.name,
                            "description": f"{version} 0.",
                            "location": str(location / "SKILL.md"),
                        }
                    )
                    async with asyncio.timeout(120):
                        while any(a == b for a, b in zip(previous, await revisions(), strict=True)):
                            await asyncio.sleep(0.1)
                    refresh_us = (time.monotonic_ns() - changed) // 1000
                elapsed = time.monotonic_ns()
                await turn(client, targets[i % 2], "Search lookup", f"turn-{i}")
                elapsed = (time.monotonic_ns() - elapsed) // 1000
                assert len(state.requests) == 2 * i + 2, state.report()["failures"]
                check_skills(state.requests[-2], initial, latest, phase)
                visible, fresh = check_skills(state.requests[-1], initial, latest, phase)
                messages = state.requests[-1].json["messages"]
                tool = next(m for m in reversed(messages) if m["role"] == "tool")
                assert (
                    tool["tool_call_id"] == f"find-{i}"
                    and "mcp__fixture__lookup" in tool["content"]
                ), tool
                note(
                    phase,
                    elapsed_us=elapsed,
                    refresh_us=refresh_us,
                    visible=visible,
                    fresh=fresh,
                    request_bytes=len(state.requests[-1].body_text.encode()),
                )
                if phase == "observed":
                    await wait_until_quiet(pid)
                    note("drain")
                    if idle:
                        await asyncio.sleep(6)
                        note("idle")
            assert (
                len(
                    [
                        e
                        for e in journal.snapshot()
                        if e["event"] == "mcp_response" and e["method"] == "tools/list"
                    ]
                )
                == (tools + PAGE_WIDTH - 1) // PAGE_WIDTH
            )
            assert len(state.requests) == len(steps)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("skills", type=int)
    parser.add_argument("tools", type=int)
    parser.add_argument("--changes", type=int, default=0)
    parser.add_argument("--fixed", action="store_true")
    parser.add_argument("--idle", action="store_true", help="observe six seconds without any turns")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as out:
        asyncio.run(
            exercise(
                args.binary, Path(out), args.skills, args.tools, args.changes, args.fixed, args.idle
            )
        )
