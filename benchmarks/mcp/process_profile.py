#!/usr/bin/env python3
"""Collect worker RSS and OS lifecycles in a separate, instrumented repetition."""

import argparse
import asyncio
from contextlib import asynccontextmanager, suppress
from decimal import Decimal
import json
from pathlib import Path
import re
from time import monotonic_ns

from fixture import require
import run

WORKER = "rustx-code-mode-worker"
TRACE_LINE = re.compile(r"(\d+)\s+(\d+\.\d+)\s+(.*)")
SAMPLE_SECONDS = 0.005


def workers(tree):
    if tree:
        if tree["exe"] == WORKER:
            yield tree
        for child in tree["children"]:
            yield from workers(child)


async def observe(pid, samples):
    while True:
        at = monotonic_ns()
        for child in workers(run.process_snapshot(pid)):
            samples.append({"ns": at, "pid": child["pid"], "rss_kib": child["rss_kib"],
                            "peak_rss_kib": child["peak_rss_kib"]})
        await asyncio.sleep(SAMPLE_SECONDS)


@asynccontextmanager
async def observe_server(serve, binary, root, version, timeout, evidence, trace_dir=None):
    async with serve(binary, root, version, timeout, evidence, trace_dir) as client:
        process = evidence[-1]
        observations = process["worker_rss_samples"] = []
        sampler = asyncio.create_task(observe(process["pid"], observations))
        try:
            yield client
        finally:
            sampler.cancel()
            with suppress(asyncio.CancelledError):
                await sampler


def read_trace(path):
    """Match kernel child PIDs and retain the original syscall lines."""
    entries = {}
    for raw in path.read_text().splitlines():
        line = TRACE_LINE.fullmatch(raw)
        if not line:
            continue
        pid, epoch, syscall = line.groups()
        event = {"wall_ns": int(Decimal(epoch) * 1_000_000_000), "trace": raw}
        row = entries.setdefault(int(pid), {})
        if syscall.startswith("execve(") and f'/{WORKER}"' in syscall and not re.search(r"= -1\b", syscall):
            row["exec"] = event
        if syscall.startswith("exit_group("):
            row["exit_group"] = event
        if re.search(r"(?:waitid\(|waitid resumed>)", syscall) and "WNOWAIT" not in syscall and "CLD_EXITED" in syscall:
            child = re.search(r"si_pid=(\d+)", syscall)
            if child and re.search(r"= 0\s", syscall):
                entries.setdefault(int(child[1]), {})["reap"] = event
        if re.search(r"(?:wait4\(|wait4 resumed>)", syscall):
            child = re.search(r"= (\d+)\s", syscall)
            if child and int(child[1]) > 0:
                entries.setdefault(int(child[1]), {})["reap"] = event
    return {pid: events for pid, events in entries.items() if "exec" in events}


def summarize_profile(report, directory):
    for trial in report["trials"]:
        if trial["error"]:
            continue
        anchor = trial["clock_anchor_ns"]
        worker_by_phase = {}
        for process in trial["processes"]:
            observed = read_trace(directory / process["process_trace"])
            for pid, events in observed.items():
                exec_ns = events["exec"]["wall_ns"] - anchor["wall"] + anchor["monotonic"]
                phase = next((sample for sample in trial["phases"]
                              if sample["marks_ns"]["send"] <= exec_ns <= sample["marks_ns"]["settled"]), None)
                require(phase, f"worker {pid} started outside a measured Attempt")
                require(phase["phase"] not in worker_by_phase, f"multiple workers in {phase['phase']}")
                dispatch = next(event["ns"] for event in trial["wire_events"]
                                if event["phase"] == phase["phase"] and event["event"] == "model_first_chunk")
                rss = [sample["peak_rss_kib"] for sample in process["worker_rss_samples"]
                       if sample["pid"] == pid and sample["peak_rss_kib"] is not None]
                require({"exec", "exit_group", "reap"} <= events.keys(), f"worker {pid} missing a traced exit or reap: {events}")
                worker_by_phase[phase["phase"]] = {"pid": pid, "events": events,
                    "dispatch_to_exec_ms": (exec_ns - dispatch) / 1e6,
                    "exec_to_exit_group_ms": (events["exit_group"]["wall_ns"] - events["exec"]["wall_ns"]) / 1e6,
                    "exit_group_to_reap_ms": (events["reap"]["wall_ns"] - events["exit_group"]["wall_ns"]) / 1e6,
                    "observed_peak_rss_kib": max(rss, default=None)}
        expected = ({phase["phase"] for phase in trial["phases"] if phase["task"] != "unused"}
                    if trial["mode"] == "code_mode" else set())
        require(worker_by_phase.keys() == expected, f"incorrect worker launches: {worker_by_phase.keys()}, expected {expected}")
        trial["workers_by_phase"] = worker_by_phase


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("base", "base-source", "new", "new-source", "output", "trace-processes"):
        parser.add_argument(f"--{option}", required=True, type=Path)
    args = parser.parse_args()
    args.samples = 1
    args.catalog_tools = 16
    args.timeout = 30
    args.profile = "dev --locked --all-features; strace process events and /proc worker samples"
    serve = run.app_server
    run.app_server = lambda *params: observe_server(serve, *params)
    status = asyncio.run(run.main(args))
    report = json.loads(args.output.read_text())
    report["profile_rss_sampling_interval_ms"] = SAMPLE_SECONDS * 1000
    report["profile_harness_sha256"] = run.sha256(Path(__file__))
    try:
        summarize_profile(report, args.trace_processes)
    except ValueError as error:
        report["profile_error"] = str(error)
        raise
    finally:
        run.save(args.output, report)
    raise SystemExit(status)
