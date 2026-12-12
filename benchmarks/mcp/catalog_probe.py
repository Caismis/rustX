#!/usr/bin/env python3
"""Verify catalog paging and source independence outside the timing benchmark."""

import argparse
import asyncio
from collections import Counter
from pathlib import Path
import tempfile
from threading import Event
from time import monotonic_ns

from fixture import PAGE_WIDTH, encode, fixture, require
from run import app_server, configure, connection, identity, save

TOOLS = 64
PADDING = " catalog-fixture" * 320
TIMEOUT = 30


def calls(journal, source=None):
    return Counter(event["method"] for event in journal.snapshot()
                   if event["event"] == "mcp_request" and (source is None or event["source"] == source))


async def verify(args, report):
    entered, release = Event(), Event()

    def before_list(source):
        if source == "spare":
            entered.set()
            require(release.wait(TIMEOUT), "spare discovery barrier timed out")

    with tempfile.TemporaryDirectory(prefix="rustx-mcp-catalog-") as work, fixture(
            TOOLS, TIMEOUT, description_padding=PADDING, before_list=before_list) as (url, journal):
        root = Path(work)
        workspace = configure(root, url, "new", "code_mode")
        version = report["identity"]["protocol_version"]
        target = {"kind": "workspace", "directory": str(workspace)}

        async def catalog(client, label, **query):
            began = monotonic_ns()
            result = (await client.call("tools/catalog", {"target": target, **query}))["catalog"]
            report["requests"].append({
                "operation": label, "begin_ns": began, "end_ns": monotonic_ns(),
                "bytes": len(encode(result)), "next_offset": result.get("next", {}).get("offset"),
                "sources": [{"source_id": source["source_id"], "state": source["state"],
                             "tools": [entry["name"] for entry in source["tools"]]}
                            for source in result["sources"]],
                "peer_calls_at_completion": dict(calls(journal)),
            })
            return result

        try:
            async with app_server(args.binary.resolve(), root, version, TIMEOUT, report["processes"]) as reader:
                baseline = (await reader.call("server/diagnostics", {}))["snapshot"]["sessions"]
                require(not baseline and not calls(journal), "traffic or residency before any catalog request")
                directory = await catalog(reader, "enumerate")
                require({source["source_id"] for source in directory["sources"]} == {"fixture", "spare"}
                        and not calls(journal), "source enumeration started discovery")

                async with connection(reader.endpoint, version, TIMEOUT) as blocked_reader:
                    spare = asyncio.create_task(catalog(blocked_reader, "slow-spare", source="spare"))
                    try:
                        require(await asyncio.to_thread(entered.wait, TIMEOUT), "spare never reached its list barrier")
                        first = await catalog(reader, "cold-fixture", source="fixture", expected_scope="user")
                        require(first.get("next"), "fixture did not reach the UI catalog page limit")
                        discovered = calls(journal, "fixture")
                        require(discovered["initialize"] == 1 and discovered["tools/list"] == TOOLS // PAGE_WIDTH,
                                f"wrong cold discovery counts: {discovered}")
                        repeated = await catalog(reader, "warm-fixture", source="fixture", expected_scope="user")
                        require(first == repeated, "warm browse returned a different snapshot")
                        names = [entry["name"] for entry in first["sources"][0]["tools"]]
                        page = first
                        while cursor := page.get("next"):
                            page = await catalog(reader, "continue-fixture", source="fixture",
                                                 expected_scope="user", cursor=cursor)
                            names.extend(entry["name"] for entry in page["sources"][0]["tools"])
                        require(Counter(names) == Counter(["lookup", *(f"unused_{i:02}" for i in range(TOOLS - 1))]),
                                "presentation pages did not cover the actual catalog exactly once")
                        require(calls(journal, "fixture") == discovered, "warm browse or cursor added remote work")
                        require(not spare.done(), "spare finished before the barrier release")
                    finally:
                        report["spare_released_ns"] = monotonic_ns()
                        release.set()
                        result = await spare
                    require(result["sources"][0]["state"] == "listed", "spare discovery failed after release")
                report["resident_sessions_after"] = (await reader.call("server/diagnostics", {}))["snapshot"]["sessions"]
                require(not report["resident_sessions_after"], "browsing produced a resident Session")
        finally:
            report["wire_events"] = journal.snapshot()
        require(not any(event["event"] == "fixture_error" for event in report["wire_events"]), "fixture error")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    report = {"identity": identity(args.binary.resolve(), args.source), "requests": [], "processes": [], "error": None}
    try:
        asyncio.run(verify(args, report))
    except Exception as error:
        report["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        save(args.output, report)
