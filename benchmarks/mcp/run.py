#!/usr/bin/env python3
"""Measure real rustX App Server turns against a controlled MCP peer and provider."""

import argparse
import asyncio
import base64
from collections import Counter
from contextlib import asynccontextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
from resource import RUSAGE_CHILDREN, getrusage
import signal
import statistics
import subprocess
import tempfile
from time import monotonic_ns, time_ns

import websockets

from fixture import EXPECTED, KEYS, MODEL, PAGE_WIDTH, PARALLEL_SERVICE_SECONDS, fixture, require

TOKEN = "mcp-benchmark-local-authentication-" + "x" * 32
READY = b"rustx app-server listening "
REPO = Path(__file__).resolve().parents[2]
PROTOCOL_PATH = "src/app_server/protocol.rs"


def git(source, *args):
    return subprocess.check_output(["git", "-C", source, *args], text=True, timeout=10).strip()


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def identity(binary, source):
    revision = git(source, "rev-parse", "HEAD")
    status = git(source, "status", "--porcelain", "--untracked-files=normal")
    protocol = (Path(source) / PROTOCOL_PATH).read_text()
    version = int(re.search(r"APP_SERVER_PROTOCOL_VERSION: u16 = (\d+)", protocol)[1])
    companions = [*(binary.parent / name for name in ("workflow-renderer", "interactive-supervisor", "bash-supervisor")),
                  *sorted(binary.parent.glob("rustx-*"))]
    return {"revision": revision, "source_dirty": bool(status), "source_changes": status.splitlines(),
            "cargo_lock_sha256": sha256(Path(source) / "Cargo.lock"), "binary_sha256": sha256(binary),
            "binary_bytes": binary.stat().st_size, "protocol_version": version,
            "companions": {path.name: {"sha256": sha256(path), "bytes": path.stat().st_size}
                           for path in companions if path.is_file() and os.access(path, os.X_OK)}}


class Client:
    """Sequential RPC and current session views over the authenticated carrier."""

    def __init__(self, connection, timeout, version):
        self.version = version
        self.connection = connection
        self.timeout = timeout
        self.sequence = 0
        self.registration = None
        self.settled = None
        self.notifications = Counter()

    async def receive(self):
        message = json.loads(await self.connection.recv())
        if "id" in message:
            return message
        method = message["method"]
        self.notifications[method] += 1
        if method == "session/view":
            params = message["params"]
            registration = self.registration
            if not registration or params["registration_id"] != registration["registration_id"] or params["target"] != registration["target"]:
                return None
            view = params["view"]
            if int(view["cursor"]) <= int(registration["after_cursor"]):
                return None
            registration["after_cursor"] = view["cursor"]
            attempt = view["snapshot"].get("attempt")
            if attempt and attempt["phase"]["type"] == "settled" and (not self.settled or self.settled[0]["attempt_id"] != attempt["attempt_id"]):
                terminal = {"attempt_id": attempt["attempt_id"], "outcome": attempt["phase"]["outcome"]}
                self.settled = terminal, monotonic_ns()
        require(method != "session/observationUnavailable", str(message))
        return None

    async def call(self, method, params):
        self.sequence += 1
        request = {"jsonrpc": "2.0", "id": self.sequence, "method": method, "params": params}
        try:
            async with asyncio.timeout(self.timeout):
                await self.connection.send(json.dumps(request))
                while (response := await self.receive()) is None:
                    pass
        except TimeoutError as error:
            raise TimeoutError(f"App Server RPC deadline: {method}") from error
        require(response["id"] == self.sequence and "error" not in response, f"{method}: {response}")
        if method == "session/subscribe":
            self.registration = response["result"].copy()
            self.settled = None
        return response["result"]

    async def settle(self, turn_id):
        try:
            async with asyncio.timeout(self.timeout):
                while not self.settled or self.settled[0]["attempt_id"] != turn_id:
                    require(await self.receive() is None, "unexpected RPC response during settlement")
        except TimeoutError as error:
            raise TimeoutError("native Attempt settlement deadline") from error
        terminal, at = self.settled
        require(terminal["outcome"]["type"] == "completed", f"native turn failed: {terminal}")
        return terminal, at


def process_snapshot(pid):
    """Linux process observations at a named instant, including each process's VmHWM."""
    proc = Path("/proc") / str(pid)
    try:
        fields = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines())
        children = set()
        for task in (proc / "task").iterdir():
            try:
                children.update(map(int, (task / "children").read_text().split()))
            except FileNotFoundError:
                continue
    except (FileNotFoundError, PermissionError, ProcessLookupError):
        return None
    try:
        executable = Path(os.readlink(proc / "exe")).name
    except (FileNotFoundError, PermissionError, ProcessLookupError):
        executable = None
    return {"pid": pid, "name": fields["Name"].strip(), "exe": executable,
            "rss_kib": int(fields["VmRSS"].split()[0]) if "VmRSS" in fields else None,
            "peak_rss_kib": int(fields["VmHWM"].split()[0]) if "VmHWM" in fields else None,
            "children": [child for child_pid in sorted(children) if (child := process_snapshot(child_pid))]}


async def start_endpoint(process, log, timeout):
    async with asyncio.timeout(timeout):
        while line := await process.stderr.readline():
            log.write(line)
            if line.startswith(READY):
                return line.removeprefix(READY).strip().decode(), monotonic_ns()
    raise RuntimeError("App Server exited before readiness")


async def stop(process, timeout):
    if process.returncode is None:
        process.terminate()
    try:
        return await asyncio.wait_for(process.wait(), timeout)
    except TimeoutError:
        os.killpg(process.pid, signal.SIGKILL)
        await asyncio.wait_for(process.wait(), 3)
        raise TimeoutError("App Server exceeded its shutdown deadline")


@asynccontextmanager
async def connection(endpoint, version, timeout):
    bearer = base64.urlsafe_b64encode(TOKEN.encode()).decode().rstrip("=")
    async with websockets.connect(endpoint, compression=None, max_size=1024 * 1024, max_queue=32,
                                  open_timeout=timeout, close_timeout=1,
                                  subprotocols=[f"rustx.app-server.v{version}", f"rustx-token.{bearer}"]) as ws:
        client = Client(ws, timeout, version)
        initialized = await client.call("initialize", {
            "protocol_version": version, "client": {"name": "mcp-benchmark", "version": "1"},
            "presentation": {"images": False, "questionnaires": False, "reviews": False}})
        require(initialized["type"] == "initialized", f"App Server initialize: {initialized}")
        yield client


@asynccontextmanager
async def app_server(binary, root, version, timeout, evidence, trace_dir=None):
    environment = os.environ.copy()
    for key in ("XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "RUST_LOG"):
        environment.pop(key, None)
    environment.update(HOME=str(root / "home"), RUSTX_MCP_BENCH_KEY="fixture", TOKIO_WORKER_THREADS="4")
    command = [str(binary), "app-server", "--listen", "ws://127.0.0.1:0", "--config", str(root / "rustx.toml"),
               "--runtime-root", str(root / "runtime"), "--token-file", str(root / "token"),
               "--local-session-root", str(root / "workspace")]
    if trace_dir:
        trace_dir.mkdir(parents=True, exist_ok=True)
        trace = trace_dir / f"server-{len(evidence) + 1}.trace"
        command = ["strace", "-D", "-f", "-ttt", "-T", "-e", "trace=execve,wait4,waitid,exit_group",
                   "-o", str(trace), *command]
    before_cpu = getrusage(RUSAGE_CHILDREN)
    spawned_ns = monotonic_ns()
    process = await asyncio.create_subprocess_exec(
        *command, cwd=root, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=asyncio.subprocess.PIPE, start_new_session=True)
    measured = {"pid": process.pid, "spawned_ns": spawned_ns}
    if trace_dir:
        measured["process_trace"] = str(trace.relative_to(trace_dir.parent))
    evidence.append(measured)
    drain = None
    log_path = root / f"server-{process.pid}.stderr"
    with log_path.open("wb") as log:
        async def capture():
            while chunk := await process.stderr.read(8192):
                log.write(chunk)

        try:
            endpoint, measured["listening_ns"] = await start_endpoint(process, log, timeout)
            drain = asyncio.create_task(capture())
            async with connection(endpoint, version, timeout) as client:
                client.endpoint = endpoint
                measured["initialized_ns"] = monotonic_ns()
                measured["initialized_ns"] = monotonic_ns()
                measured["ready_process_tree"] = process_snapshot(process.pid)
                yield client
        finally:
            measured["pre_shutdown_process_tree"] = process_snapshot(process.pid)
            try:
                measured["shutdown_requested_ns"] = monotonic_ns()
                measured["exit_code"] = await stop(process, timeout)
                measured["exited_ns"] = monotonic_ns()
                after_cpu = getrusage(RUSAGE_CHILDREN)
                measured["reaped_child_cpu_ms"] = {
                    "user": (after_cpu.ru_utime - before_cpu.ru_utime) * 1000,
                    "system": (after_cpu.ru_stime - before_cpu.ru_stime) * 1000,
                }
            finally:
                if drain:
                    await asyncio.wait_for(drain, 3)
                log.flush()
                with log_path.open("rb") as retained:
                    retained.seek(max(0, log.tell() - 4096))
                    if tail := retained.read().decode(errors="replace").strip():
                        measured["stderr_tail"] = tail
        require(measured["exit_code"] == 0, f"App Server shutdown failed: {measured}")


def configure(root, url, policy, mode):
    workspace = root / "workspace"
    workspace.mkdir()
    # Host-owned HTTP MCP can use loopback under the native dial policy.
    agents = root / "home" / "rustx" / ".agents"
    agents.mkdir(parents=True)
    token = root / "token"
    token.write_text(TOKEN)
    token.chmod(0o600)
    (agents / "mcp.toml").write_text("\n".join(
        f"[mcp_servers.{source}]\nurl = {json.dumps(f'{url}/mcp/{source}')}\n"
        for source in ("fixture", "spare")))
    legacy = policy == "base"
    settings = "\n[agent.tools.sources]\nfixture='all'\nspare='all'\n" if legacy else ""
    (workspace / "rustx.toml").write_text(f"approval_mode='full_access'\n{settings}")
    tools = "[agent.tools]\nbuiltin = []" if legacy else ""
    (root / "rustx.toml").write_text(f'''approval_mode = 'full_access'
[agent.model]
model = "bench/{MODEL}"
{tools}
[providers.bench]
protocol = "openai_chat_completions"
base_url = "{url}/v1"
api_key = "$RUSTX_MCP_BENCH_KEY"
[models."bench/{MODEL}"]
provider = "bench"
id = "{MODEL}"
context_window = 128000
max_output_tokens = 4096
[models."bench/{MODEL}".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."bench/{MODEL}".compat]
chat_reasoning_replay = "omit"
[app_server]
idle_grace_seconds = 1
shutdown_deadline_seconds = 15
''')
    return workspace


async def residency(client, thread):
    snapshot = (await client.call("server/diagnostics", {}))["snapshot"]
    return next((entry for entry in snapshot["sessions"] if entry["conversation_id"] == thread), None)


async def evict(client, target):
    thread = target["conversation_id"]
    began = monotonic_ns()
    await client.call("session/detach", {"target": target})
    checks = 0
    async with asyncio.timeout(client.timeout):
        while True:
            checks += 1
            if await residency(client, thread) is None:
                break
            await asyncio.sleep(0.1)
    return {"detach_started_ns": began, "eviction_observed_ns": monotonic_ns(), "diagnostics_reads": checks}


async def phase(client, journal, collected, workspace, label, task, mode, thread=None):
    journal.begin(label, task, mode)
    marks = {"begin": monotonic_ns()}
    row = {"phase": label, "task": task, "marks_ns": marks}
    collected.append(row)
    if thread is None:
        created = await client.call("thread/start", {"settings": {"cwd": str(workspace)}})
        marks["created"] = monotonic_ns()
        thread = created["thread"]["id"]
        await client.call("session/name", {"session_id": created["session"]["id"], "name": f"Benchmark {label}"})
    row["conversation_id"] = thread
    marks["resume_begin"] = monotonic_ns()
    target = (await client.call("thread/resume", {"threadId": thread}))["target"]
    marks["attached"] = monotonic_ns()
    require(target["conversation_id"] == thread, "attached wrong Conversation")
    before = dict(client.notifications)
    checkpoint = (await client.call("session/checkpoint", {"target": target, "trace_records": []}))["checkpoint"]
    await client.call("session/subscribe", {"target": target, "after_cursor": checkpoint["cursor"]})
    marks["send"] = monotonic_ns()
    input_target = target if client.version <= 108 else {
        key: target[key] for key in ("session_id", "node_id", "conversation_id")}
    accepted = await client.call("turn/start", {"target": input_target, "inputId": label,
                                               "content": [{"type": "text", "text": f"mcp-benchmark:{label}"}]})
    marks["accepted"] = monotonic_ns()
    terminal, marks["settled"] = await client.settle(accepted["turnId"])
    row.update(acknowledged_turn=accepted["turnId"], terminal=terminal,
               notifications=dict(Counter(client.notifications) - Counter(before)))
    require(terminal["attempt_id"] == accepted["turnId"], "settled the wrong Attempt")
    resident = await residency(client, thread)
    require(resident and resident["incarnation"], "attached Conversation has no native incarnation")
    row["incarnation"] = resident["incarnation"]
    journal.end()
    return row, target


def times(row, events, mode, catalog_tools):
    task, marks = row["task"], row["marks_ns"]
    requests = [event for event in events if event["event"] == "model_request"]
    first_chunks = [event for event in events if event["event"] == "model_first_chunk"]
    mcp = [event for event in events if event["event"] == "mcp_request"]
    calls = [event for event in mcp if event["method"] == "tools/call"]
    discovery = [event for event in mcp if event["method"] == "tools/list"]
    finishes = [event for event in events if event["event"] == "mcp_response" and event["method"] == "tools/call"]
    expected = {"unused": 1, "serial": 4 if mode == "direct" else 2}.get(task, 2)
    require(len(requests) == len(first_chunks) == expected, f"expected {expected} model requests for {task}")
    require(len({request["schema_sha256"] for request in requests}) == 1, f"model schema changed during {task}")
    require(first_chunks[-1]["answer"] == EXPECTED[task], f"incorrect {task} result")
    keys = [event["arguments"]["key"] for event in calls]
    require(Counter(keys) == Counter(KEYS[task]) and len(calls) == len(finishes), f"physical {task} calls: {keys}")
    if task == "serial":
        require(tuple(keys) == KEYS[task], f"out-of-order serial chain {keys}")
    require(all(marks["begin"] <= event["ns"] <= marks["settled"] for event in requests + first_chunks + mcp + finishes),
            f"{task} observations outside the measured turn")
    if mode == "direct" and row["phase"] in ("cold-small", "restart-small"):
        for source, expected_pages in (("fixture", math.ceil(catalog_tools / PAGE_WIDTH)), ("spare", 1)):
            source_methods = Counter(event["method"] for event in mcp if event["source"] == source)
            require(source_methods["initialize"] == 1 and source_methods["tools/list"] == expected_pages,
                    f"cold {source} missed discovery or repeated it: {source_methods}")
    if mode == "code_mode":
        require(not any(event["ns"] < requests[0]["ns"] for event in mcp), "Code Mode physical work before model")
        require(not any(event["source"] == "spare" for event in mcp), "unrelated source received Code Mode traffic")
        if task in ("unused", "sources"):
            require(not mcp, f"{task} caused MCP traffic")
    outer_calls = sum(len(chunk["calls"]) for chunk in first_chunks)
    require(outer_calls == (int(task != "unused") if mode == "code_mode" else len(calls)),
            f"incorrect top-level call count for {task}")
    require(not any(event["event"] == "fixture_error" for event in events), "fixture recorded an error")
    per_source = {source: dict(Counter(event["method"] for event in mcp if event["source"] == source))
                  for source in ("fixture", "spare")}
    overlap = active = 0
    for event in sorted(calls + finishes, key=lambda event: event["ns"]):
        active += 1 if event["event"] == "mcp_request" else -1
        overlap = max(overlap, active)
    result_bytes = sum(requests[-1]["result_bytes"])
    response = {"model_requests": len(requests), "first_model_tool_count": len(requests[0]["tool_names"]),
                "peak_peer_business_requests_in_flight": overlap,
                "first_model_schema_bytes": requests[0]["schema_bytes"],
                "first_model_schema_sha256": requests[0]["schema_sha256"],
                "first_model_schema_estimated_tokens": (requests[0]["schema_bytes"] + 3) // 4,
                "top_level_calls": outer_calls,
                "mcp_calls": len(calls), "mcp_call_keys": keys, "mcp_peer_requests": per_source,
                "mcp_business_structured_bytes": sum(event["structured_bytes"] for event in finishes),
                "mcp_payload_sha256_by_key": {event["key"]: event["structured_sha256"] for event in finishes},
                "last_result_message_bytes": result_bytes,
                "last_result_message_estimated_tokens": (result_bytes + 3) // 4,
                "all_request_result_message_bytes": sum(sum(request["result_bytes"]) for request in requests),
                "answer": first_chunks[-1]["answer"]}
    row["counts"] = response
    row["duration_ms"] = {name: (until - start) / 1e6 for name, start, until in (
        ("resume", marks["resume_begin"], marks["attached"]),
        ("send_to_accept", marks["send"], marks["accepted"]),
        ("phase_to_first_model_request", marks["begin"], requests[0]["ns"]),
        ("send_to_first_model_request", marks["send"], requests[0]["ns"]),
        ("phase_to_first_model_chunk", marks["begin"], first_chunks[0]["ns"]),
        ("phase_to_first_model_text_chunk", marks["begin"], first_chunks[-1]["ns"]),
        ("first_model_request_to_chunk", requests[0]["ns"], first_chunks[0]["ns"]),
        ("final_model_text_chunk_to_settle", first_chunks[-1]["ns"], marks["settled"]),
        ("send_to_settle", marks["send"], marks["settled"]),
        ("phase_to_settle", marks["begin"], marks["settled"]),
        *((name, marks["begin"], observed[0]["ns"]) for name, observed in
          [("phase_to_first_mcp_list", discovery), ("phase_to_first_mcp_call", calls)] if observed),
    )}
    if mode == "code_mode" and task == "api":
        row["duration_ms"]["first_outer_dispatch_to_api_result_model_request"] = (requests[1]["ns"] - first_chunks[0]["ns"]) / 1e6


async def trial(side, mode, binary, binary_id, catalog_tools, timeout, row, trace_dir):
    version = binary_id["protocol_version"]
    phases, processes = row["phases"], row["processes"]
    row["clock_anchor_ns"] = {"monotonic": monotonic_ns(), "wall": time_ns()}
    with tempfile.TemporaryDirectory(prefix="rustx-mcp-bench-") as work, fixture(
            catalog_tools, timeout, historical_base=side == "base") as (url, journal):
        root = Path(work)
        workspace = configure(root, url, side, mode)

        def serve():
            return app_server(binary, root, version, timeout, processes, trace_dir)

        try:
            async with serve() as client:
                await phase(client, journal, phases, workspace, "cold-small", "small", mode)
                warm, attachment = await phase(client, journal, phases, workspace, "warm-small", "small", mode)
                row["reload_eviction"] = await evict(client, attachment)
                reload, _ = await phase(client, journal, phases, workspace, "reload-small", "small", mode,
                                        warm["conversation_id"])
                require(reload["incarnation"] != warm["incarnation"], "reload reused the original incarnation")
                await phase(client, journal, phases, workspace, "warm-serial", "serial", mode)
                await phase(client, journal, phases, workspace, "warm-parallel", "parallel", mode)
            async with serve() as client:
                require(await residency(client, warm["conversation_id"]) is None, "replacement server started resident")
                await phase(client, journal, phases, workspace, "restart-small", "small", mode, warm["conversation_id"])
            if mode == "code_mode":
                for task in ("unused", "sources", "api"):
                    async with serve() as client:
                        await phase(client, journal, phases, workspace, f"cold-{task}", task, mode)
        finally:
            row["wire_events"] = journal.snapshot()
        require(len({process["pid"] for process in processes}) == len(processes), "expected separate server processes")
        for sample in phases:
            row["validation_phase"] = sample["phase"]
            events = [event for event in row["wire_events"] if event["phase"] == sample["phase"]]
            times(sample, events, mode, catalog_tools)
        del row["validation_phase"]
        require(not any(event["event"] == "fixture_error" for event in row["wire_events"]), "fixture recorded an error")
        require(not any(event["phase"] is None for event in row["wire_events"]), "fixture traffic without a Conversation")
        require(len({sample["counts"]["first_model_schema_sha256"] for sample in phases}) == 1,
                "model schema changed between turns with the same tool selection")


def summarize(trials):
    groups = {}
    for trial in trials:
        if trial.get("error"):
            continue
        for phase in trial["phases"]:
            group = groups.setdefault(trial["side"] + "/" + trial["mode"] + "/" + phase["phase"], {})
            for name, duration in phase["duration_ms"].items():
                group.setdefault(name, []).append(duration)
    return {group: {name: {"n": len(values), "p50": statistics.median(values),
                          "p95_nearest_rank": sorted(values)[math.ceil(0.95 * len(values)) - 1],
                          "min": min(values), "max": max(values)}
                    for name, values in metrics.items()} for group, metrics in groups.items()}


def save(path, report):
    temp = path.with_suffix(path.suffix + ".tmp")
    temp.write_text(json.dumps(report, indent=2) + "\n")
    temp.replace(path)


async def main(args):
    sides = [("base", "direct", args.base.resolve())]
    identities = {"base": identity(sides[0][2], args.base_source)}
    if args.new:
        binary = args.new.resolve()
        identities["new"] = identity(binary, args.new_source)
        sides.append(("new", "code_mode", binary))
    output = args.output.resolve()
    toolchain = {name: subprocess.check_output([name, "-Vv"], text=True, timeout=10).strip()
                 for name in ("rustc", "cargo")}
    build_env = {name: os.environ.get(name) for name in ("CARGO_BUILD_JOBS", "CARGO_INCREMENTAL", "RUST_TEST_THREADS",
                                                       "CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG")}
    report = {"identities": identities, "requested_repetitions": args.samples, "timeout_s": args.timeout,
              "process_tracing": bool(args.trace_processes), "measurement_toolchain": toolchain,
              "build_environment_declared": build_env,
              "build_profile_declared": args.profile, "fixture_tools": {"fixture": args.catalog_tools, "spare": 1},
              "fixture_parallel_minimum_service_ms": PARALLEL_SERVICE_SECONDS * 1000,
              "harness_sha256": {path.name: sha256(path) for path in
                                 (Path(__file__), Path(__file__).with_name("fixture.py"))},
              "host": {"platform": platform.platform(), "cpu_count": os.cpu_count(),
                       "affinity_count": len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else None,
                       "python": platform.python_version(), "websockets": websockets.__version__},
              "trials": []}
    for repetition in range(1, args.samples + 1):
        shift = (repetition - 1) % len(sides)
        for side, mode, binary in sides[shift:] + sides[:shift]:
            row = {"repetition": repetition, "side": side, "mode": mode, "load_before": os.getloadavg(),
                   "processes": [], "phases": [], "error": None}
            report["trials"].append(row)
            try:
                trace_dir = (args.trace_processes.resolve() / f"{repetition}-{side}-{mode}"
                             if args.trace_processes else None)
                async with asyncio.timeout(args.timeout * 12):
                    await trial(side, mode, binary, identities[side], args.catalog_tools, args.timeout, row, trace_dir)
            except Exception as error:
                row["error"] = f"{type(error).__name__}: {error}"
                row["last_started_phase"] = row["phases"][-1]["phase"] if row["phases"] else None
            row["load_after"] = os.getloadavg()
            report["failed_trials"] = sum(row["error"] is not None for row in report["trials"])
            report["summary_ms"] = summarize(report["trials"])
            save(output, report)
            print(f"{repetition}/{args.samples} {side}/{mode} {row['error'] or 'verified'}", flush=True)
    return int(report["failed_trials"] > 0)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True, type=Path, help="detached base rustx executable")
    parser.add_argument("--base-source", required=True, type=Path, help="checkout that built the base executable")
    parser.add_argument("--new", type=Path, help="final rustx executable alongside its companions")
    parser.add_argument("--new-source", type=Path, default=REPO, help="checkout that built the new executable")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--timeout", type=int, default=30, help="seconds per RPC, settlement, or shutdown")
    parser.add_argument("--catalog-tools", type=int, default=16, help="number of tools published by the used source")
    parser.add_argument("--profile", default="dev --locked --all-features", help="declared build flags for both sides")
    parser.add_argument("--trace-processes", type=Path, help="separate Linux strace diagnostic, excluded from timing comparisons")
    args = parser.parse_args()
    if args.samples < 1 or not 3 <= args.timeout <= 120 or not 2 <= args.catalog_tools <= 64:
        parser.error("need samples >= 1, a 3–120 second timeout, and 2–64 catalog tools")
    raise SystemExit(asyncio.run(main(args)))
