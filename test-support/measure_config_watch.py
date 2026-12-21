#!/usr/bin/env python3
"""Controlled Linux Docker benchmark and validation fixture for issue #673.

Runs the release `rustx app-server` on the host and `rustx-execution-client`
inside a Linux Docker container (`ubuntu:24.04`) with fixed resource limits,
two sessions bound to one workspace, and nested `.agents/skills` directories.
Separates startup from the timed idle window and reads `/proc/<pid>` counters
without perturbing the reported CPU run.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

CLK_TCK = os.sysconf("SC_CLK_TCK")
APP_SERVER_PROTOCOL_VERSION = 102


def git_head(repo: Path) -> str:
    return subprocess.check_output(
        ["git", "-C", str(repo), "rev-parse", "--short", "HEAD"], text=True
    ).strip()


def file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()[:16]


def build_skill_fixture(workspace: Path, total_dirs: int) -> Path:
    assert total_dirs >= 2
    skills_root = workspace / ".agents" / "skills"
    skills_root.mkdir(parents=True, exist_ok=True)
    remaining = total_dirs - 1
    group_count = min(max(1, remaining // 10), 25)
    if remaining <= group_count:
        group_count = 0
    skill_count = remaining - group_count
    first_skill_md: Path | None = None
    groups: list[Path] = []
    for g in range(group_count):
        gp = skills_root / f"group-{g:02d}"
        gp.mkdir()
        groups.append(gp)
    for i in range(skill_count):
        parent = groups[i % group_count] if groups else skills_root
        sd = parent / f"skill-{i:04d}"
        sd.mkdir()
        md = sd / "SKILL.md"
        md.write_text(
            f"---\nname: skill-{i:04d}\ndescription: Initial description {i}\n---\nBody {i}\n",
            encoding="utf-8",
        )
        if first_skill_md is None:
            first_skill_md = md
    actual_dirs = sum(1 for p in [skills_root, *skills_root.rglob("*")] if p.is_dir())
    assert actual_dirs == total_dirs, f"expected {total_dirs} dirs, got {actual_dirs}"
    assert first_skill_md is not None
    return first_skill_md


def read_proc_cpu_ticks(pid: int) -> tuple[int, dict[int, tuple[str, int]]]:
    stat_text = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    rparen = stat_text.rfind(")")
    fields = stat_text[rparen + 2 :].split()
    proc_ticks = int(fields[11]) + int(fields[12])
    threads: dict[int, tuple[str, int]] = {}
    task_dir = Path(f"/proc/{pid}/task")
    for tid_dir in task_dir.iterdir():
        try:
            tid = int(tid_dir.name)
            tstat = (tid_dir / "stat").read_text(encoding="utf-8")
            lp = tstat.find("(")
            rp = tstat.rfind(")")
            comm = tstat[lp + 1 : rp]
            tfields = tstat[rp + 2 :].split()
            threads[tid] = (comm, int(tfields[11]) + int(tfields[12]))
        except OSError:
            continue
    return proc_ticks, threads


def count_inotify_watches(pid: int) -> tuple[int, int]:
    inotify_fds = 0
    total_wds = 0
    fdinfo_dir = Path(f"/proc/{pid}/fdinfo")
    for entry in fdinfo_dir.iterdir():
        try:
            text = entry.read_text(encoding="utf-8")
        except OSError:
            continue
        wds = sum(1 for line in text.splitlines() if line.startswith("inotify wd:"))
        if wds > 0:
            inotify_fds += 1
            total_wds += wds
        else:
            try:
                target = os.readlink(f"/proc/{pid}/fd/{entry.name}")
                if "inotify" in target:
                    inotify_fds += 1
            except OSError:
                continue
    return inotify_fds, total_wds


def count_open_fds(pid: int) -> int:
    try:
        return sum(1 for _ in Path(f"/proc/{pid}/fd").iterdir())
    except OSError:
        return -1


def wait_for_watches_settled(
    pid: int, min_wait: float = 2.0, stable_for: float = 2.0, timeout: float = 15.0
) -> tuple[int, int]:
    start = time.monotonic()
    last = count_inotify_watches(pid)
    last_change = start
    while True:
        time.sleep(0.25)
        now = time.monotonic()
        cur = count_inotify_watches(pid)
        if cur != last:
            last = cur
            last_change = now
        if now - start >= min_wait and cur[1] > 0 and now - last_change >= stable_for:
            return cur
        if now - start >= timeout:
            return cur


class StdioRpc:
    def __init__(self, proc: subprocess.Popen[str]):
        self.proc = proc
        self.next_id = 1
        self.notifications: list[dict] = []
        self._lock = threading.Lock()
        self._responses: dict[int, dict] = {}
        self._cond = threading.Condition(self._lock)
        self._closed = False
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _read_loop(self) -> None:
        assert self.proc.stdout is not None
        try:
            for line in self.proc.stdout:
                line = line.strip()
                if not line:
                    continue
                msg = json.loads(line)
                with self._cond:
                    if "id" in msg and ("result" in msg or "error" in msg):
                        self._responses[msg["id"]] = msg
                        self._cond.notify_all()
                    else:
                        self.notifications.append(msg)
                        self._cond.notify_all()
        finally:
            with self._cond:
                self._closed = True
                self._cond.notify_all()

    def call(self, method: str, params: dict, timeout: float = 30.0) -> dict:
        assert self.proc.stdin is not None
        with self._lock:
            req_id = self.next_id
            self.next_id += 1
        payload = json.dumps(
            {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params},
            separators=(",", ":"),
        )
        self.proc.stdin.write(payload + "\n")
        self.proc.stdin.flush()
        deadline = time.monotonic() + timeout
        with self._cond:
            while req_id not in self._responses:
                if self._closed:
                    raise RuntimeError(f"RPC stream closed waiting for {method}")
                rem = deadline - time.monotonic()
                if rem <= 0:
                    raise TimeoutError(f"Timed out waiting for {method}")
                self._cond.wait(rem)
            resp = self._responses.pop(req_id)
        if "error" in resp:
            raise RuntimeError(f"RPC {method} error: {resp['error']}")
        return resp["result"]

    def notification_count(self) -> int:
        with self._lock:
            return len(self.notifications)


def init_user_config(rustx_bin: Path, home: Path) -> None:
    (home / "rustx").mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["HOME"] = str(home)
    env.pop("XDG_CONFIG_HOME", None)
    env.pop("XDG_STATE_HOME", None)
    subprocess.run(
        [
            str(rustx_bin),
            "init",
            "--template",
            "openai-chat",
            "--provider",
            "local",
            "--model-id",
            "test",
            "--endpoint",
            "http://127.0.0.1:9/v1",
            "--credential-env",
            "TEST_KEY",
            "--context-window",
            "128000",
            "--max-output",
            "4096",
            "--compat",
            'chat_reasoning_replay = "omit"',
        ],
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )


def find_container_pid(container_name: str, timeout: float = 15.0) -> int:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        out = subprocess.run(
            ["docker", "inspect", "-f", "{{.State.Pid}}", container_name],
            capture_output=True,
            text=True,
        )
        if out.returncode == 0:
            pid = int(out.stdout.strip() or "0")
            if pid > 0 and Path(f"/proc/{pid}/stat").exists():
                return pid
        time.sleep(0.1)
    raise RuntimeError(f"Could not resolve host PID for container {container_name}")


def get_skill_description(
    rpc: StdioRpc, workspace: Path, session_id: str, skill_name: str
) -> str | None:
    offset = 0
    while True:
        res = rpc.call(
            "skills/list",
            {
                "target": {"kind": "workspace", "directory": str(workspace)},
                "execution_session": session_id,
                "offset": offset,
                "limit": 32,
                "expected_revision": None,
            },
            timeout=30.0,
        )
        page = res["page"]
        for row in page["data"]:
            if row["catalog"]["name"] == skill_name:
                return row["catalog"]["description"]
        if not page.get("has_more"):
            return None
        offset += len(page["data"])


def attach_session(rpc: StdioRpc, session_id: str) -> dict:
    info = rpc.call("session/read", {"session_id": session_id}, timeout=30.0)
    session = info["session"]
    thread_id = (
        session.get("active_conversation_id")
        or session.get("conversation_id")
        or (session.get("active_node") or {}).get("conversation_id")
    )
    if not thread_id:
        nodes = info.get("nodes") or session.get("nodes") or []
        if nodes:
            thread_id = nodes[0].get("conversation_id")
    if not thread_id:
        threads = rpc.call(
            "thread/list", {"offset": 0, "limit": 64, "archived": False}, timeout=30.0
        )
        for row in threads.get("threads") or threads.get("data") or []:
            if row.get("session_id") == session_id:
                thread_id = row.get("id") or row.get("thread_id") or row.get("conversation_id")
                break
    assert thread_id, f"could not find threadId for session {session_id}: {info}"
    return rpc.call("thread/resume", {"threadId": thread_id}, timeout=60.0)


def get_config_version(rpc: StdioRpc, session_id: str) -> tuple[int, int]:
    res = rpc.call("session/configuration", {"session_id": session_id}, timeout=30.0)
    proj = res.get("projection")
    if proj is None:
        return (0, 0)
    inline = proj.get("inline") or proj
    return int(inline["version"]), int(inline["desired"]["attempt"])


def run_benchmark(args: argparse.Namespace) -> dict:
    repo = Path(args.repo).resolve()
    rustx_bin = Path(args.rustx_bin).resolve()
    client_bin = Path(args.client_bin).resolve()
    assert rustx_bin.is_file(), f"missing {rustx_bin}"
    assert client_bin.is_file(), f"missing {client_bin}"

    tmp_root = Path(tempfile.mkdtemp(prefix="rustx-watch-bench-")).resolve()
    container_name = f"rustx-watch-bench-{os.getpid()}-{int(time.time())}"
    server_proc: subprocess.Popen[str] | None = None
    docker_proc: subprocess.Popen[str] | None = None
    stderr_lines: list[str] = []

    try:
        server_home = tmp_root / "server-home"
        client_home = tmp_root / "client-home"
        runtime_root = tmp_root / "runtime"
        private_dir = tmp_root / "private"
        workspace = tmp_root / "workspace"
        for d in (server_home, client_home, runtime_root, workspace):
            d.mkdir(parents=True)
        private_dir.mkdir(mode=0o700)
        os.chmod(private_dir, 0o700)
        bootstrap = private_dir / "bootstrap"

        init_user_config(rustx_bin, server_home)
        first_skill_md = build_skill_fixture(workspace, args.dirs)
        first_skill_name = first_skill_md.parent.name

        env = os.environ.copy()
        env["HOME"] = str(server_home)
        env["TEST_KEY"] = "fixture"
        env.pop("XDG_CONFIG_HOME", None)
        env.pop("XDG_STATE_HOME", None)

        startup_t0 = time.monotonic()
        server_proc = subprocess.Popen(
            [
                str(rustx_bin),
                "app-server",
                "--runtime-root",
                str(runtime_root),
                "--listen",
                "stdio",
                "--execution-ws-listen",
                "127.0.0.1:0",
                "--execution-bootstrap-out",
                str(bootstrap),
                "--execution-workspace",
                str(workspace),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )

        def drain_stderr(stream):
            for line in stream:
                stderr_lines.append(line.rstrip())

        threading.Thread(
            target=drain_stderr, args=(server_proc.stderr,), daemon=True
        ).start()

        rpc = StdioRpc(server_proc)
        rpc.call(
            "initialize",
            {
                "protocol_version": args.protocol_version,
                "client": {"name": "measure-config-watch", "version": "1.0"},
                "presentation": {
                    "images": False,
                    "questionnaires": False,
                    "reviews": False,
                },
            },
        )

        deadline = time.monotonic() + 15.0
        while not bootstrap.exists():
            if time.monotonic() > deadline:
                raise TimeoutError(f"bootstrap file not created; stderr={stderr_lines}")
            time.sleep(0.05)

        if args.docker:
            uid, gid = os.getuid(), os.getgid()
            docker_cmd = [
                "docker",
                "run",
                "--rm",
                "--name",
                container_name,
                "--network=host",
                f"--cpus={args.cpus}",
                f"--memory={args.memory}",
                "--user",
                f"{uid}:{gid}",
                "-v",
                f"{client_bin}:{client_bin}:ro",
                "-v",
                f"{private_dir}:{private_dir}:ro",
                "-v",
                f"{workspace}:{workspace}",
                "-v",
                f"{client_home}:{client_home}",
                "-e",
                f"HOME={client_home}",
                args.docker_image,
                str(client_bin),
                "--binding-file",
                str(bootstrap),
            ]
            docker_proc = subprocess.Popen(
                docker_cmd,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            client_pid = find_container_pid(container_name)
        else:
            client_env = os.environ.copy()
            client_env["HOME"] = str(client_home)
            docker_proc = subprocess.Popen(
                [str(client_bin), "--binding-file", str(bootstrap)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                env=client_env,
            )
            client_pid = docker_proc.pid

        session1 = None
        deadline = time.monotonic() + 30.0
        while session1 is None:
            listed = rpc.call("session/list", {"query": None, "offset": 0, "limit": 32})
            sessions = listed.get("sessions") or listed.get("data") or []
            if sessions:
                session1 = sessions[0]["id"]
                break
            if time.monotonic() > deadline:
                raise TimeoutError(f"Session 1 did not enroll; list={listed}")
            time.sleep(0.1)

        attach_session(rpc, session1)
        s1_desc = get_skill_description(rpc, workspace, session1, first_skill_name)
        assert s1_desc == "Initial description 0", f"unexpected s1_desc={s1_desc}"

        one_sub_inotify = wait_for_watches_settled(
            client_pid, min_wait=args.settle_seconds, stable_for=2.0, timeout=20.0
        )
        one_sub_fds = count_open_fds(client_pid)

        created = rpc.call(
            "thread/start",
            {
                "settings": {"cwd": str(workspace)},
                "submission": False,
            },
            timeout=60.0,
        )
        session2 = created["session"]["id"]
        attach_session(rpc, session2)
        s2_desc = get_skill_description(rpc, workspace, session2, first_skill_name)
        assert s2_desc == "Initial description 0", f"unexpected s2_desc={s2_desc}"

        two_sub_inotify = wait_for_watches_settled(
            client_pid, min_wait=max(args.settle_seconds, 8.0), stable_for=3.0, timeout=25.0
        )
        startup_elapsed = time.monotonic() - startup_t0
        two_sub_fds = count_open_fds(client_pid)

        t0 = time.monotonic()
        proc_ticks_0, threads_0 = read_proc_cpu_ticks(client_pid)
        cfg_s1_before = get_config_version(rpc, session1)
        cfg_s2_before = get_config_version(rpc, session2)

        time.sleep(args.idle_seconds)

        proc_ticks_1, threads_1 = read_proc_cpu_ticks(client_pid)
        wall_s = time.monotonic() - t0
        after_idle_inotify = count_inotify_watches(client_pid)
        after_idle_fds = count_open_fds(client_pid)
        cfg_s1_after = get_config_version(rpc, session1)
        cfg_s2_after = get_config_version(rpc, session2)

        cpu_s = (proc_ticks_1 - proc_ticks_0) / CLK_TCK
        cpu_pct = (cpu_s / wall_s) * 100.0
        thread_breakdown = []
        for tid, (comm, t1) in sorted(threads_1.items()):
            t0_ticks = threads_0.get(tid, (comm, 0))[1]
            dt = max(0, t1 - t0_ticks)
            t_pct = ((dt / CLK_TCK) / wall_s) * 100.0
            thread_breakdown.append({"tid": tid, "comm": comm, "cpu_pct": round(t_pct, 3)})
        thread_breakdown.sort(key=lambda r: r["cpu_pct"], reverse=True)

        result: dict = {
            "commit": git_head(repo),
            "protocol_version": args.protocol_version,
            "kernel": platform.release(),
            "cpus_host": os.cpu_count(),
            "docker": args.docker,
            "docker_image": args.docker_image if args.docker else None,
            "docker_limits": {"cpus": args.cpus, "memory": args.memory}
            if args.docker
            else None,
            "rustx_sha256": file_sha256(rustx_bin),
            "client_sha256": file_sha256(client_bin),
            "dirs": args.dirs,
            "startup_s": round(startup_elapsed, 2),
            "idle_window_s": round(wall_s, 2),
            "idle_cpu_pct": round(cpu_pct, 3),
            "idle_cpu_s": round(cpu_s, 4),
            "thread_breakdown": thread_breakdown,
            "inotify_1_sub": {
                "fds": one_sub_inotify[0],
                "watches": one_sub_inotify[1],
                "open_fds": one_sub_fds,
            },
            "inotify_2_sub": {
                "fds": two_sub_inotify[0],
                "watches": two_sub_inotify[1],
                "open_fds": two_sub_fds,
            },
            "inotify_after_idle": {
                "fds": after_idle_inotify[0],
                "watches": after_idle_inotify[1],
                "open_fds": after_idle_fds,
            },
            "idle_config_versions": {
                "s1_before": cfg_s1_before,
                "s1_after": cfg_s1_after,
                "s2_before": cfg_s2_before,
                "s2_after": cfg_s2_after,
            },
        }

        if args.strace_seconds > 0:
            strace_out = subprocess.run(
                [
                    "timeout",
                    f"{args.strace_seconds}s",
                    "strace",
                    "-f",
                    "-c",
                    "-e",
                    "trace=openat,newfstatat,statx,inotify_add_watch,inotify_rm_watch,read,write",
                    "-p",
                    str(client_pid),
                ],
                capture_output=True,
                text=True,
            )
            result["strace_summary"] = strace_out.stderr.strip()

        if args.run_behaviors:
            ro_s1_before = get_config_version(rpc, session1)
            ro_s2_before = get_config_version(rpc, session2)
            skill_files = sorted((workspace / ".agents" / "skills").rglob("SKILL.md"))
            reads = 0
            for _ in range(3):
                for sf in skill_files:
                    _ = sf.read_text(encoding="utf-8")
                    reads += 1
            time.sleep(1.5)
            ro_s1_after = get_config_version(rpc, session1)
            ro_s2_after = get_config_version(rpc, session2)
            result["readonly_workload"] = {
                "files_opened": reads,
                "s1_version_delta": ro_s1_after[0] - ro_s1_before[0],
                "s1_attempt_delta": ro_s1_after[1] - ro_s1_before[1],
                "s2_version_delta": ro_s2_after[0] - ro_s2_before[0],
                "s2_attempt_delta": ro_s2_after[1] - ro_s2_before[1],
            }

            edit_t0 = time.monotonic()
            first_skill_md.write_text(
                f"---\nname: {first_skill_name}\ndescription: Updated once\n---\nBody updated\n",
                encoding="utf-8",
            )
            edit_deadline = time.monotonic() + 10.0
            s1_ms = None
            s2_ms = None
            while time.monotonic() < edit_deadline and (s1_ms is None or s2_ms is None):
                if s1_ms is None:
                    if (
                        get_skill_description(rpc, workspace, session1, first_skill_name)
                        == "Updated once"
                    ):
                        s1_ms = round((time.monotonic() - edit_t0) * 1000.0, 1)
                if s2_ms is None:
                    if (
                        get_skill_description(rpc, workspace, session2, first_skill_name)
                        == "Updated once"
                    ):
                        s2_ms = round((time.monotonic() - edit_t0) * 1000.0, 1)
                if s1_ms is None or s2_ms is None:
                    time.sleep(0.02)
            result["isolated_edit_ms"] = {"session1": s1_ms, "session2": s2_ms}

            burst_s1_before = get_config_version(rpc, session1)
            burst_s2_before = get_config_version(rpc, session2)
            tmp_stage = first_skill_md.parent / ".SKILL.md.tmp"
            for i in range(20):
                content = f"---\nname: {first_skill_name}\ndescription: Burst edit {i}\n---\nBody {i}\n"
                if i % 2 == 0:
                    first_skill_md.write_text(content, encoding="utf-8")
                else:
                    tmp_stage.write_text(content, encoding="utf-8")
                    os.replace(tmp_stage, first_skill_md)
                time.sleep(0.005)
            burst_deadline = time.monotonic() + 10.0
            final_s1 = None
            final_s2 = None
            while time.monotonic() < burst_deadline:
                final_s1 = get_skill_description(rpc, workspace, session1, first_skill_name)
                final_s2 = get_skill_description(rpc, workspace, session2, first_skill_name)
                if final_s1 == "Burst edit 19" and final_s2 == "Burst edit 19":
                    break
                time.sleep(0.05)
            time.sleep(0.5)
            burst_s1_after = get_config_version(rpc, session1)
            burst_s2_after = get_config_version(rpc, session2)
            result["burst_edits"] = {
                "edits": 20,
                "final_s1": final_s1,
                "final_s2": final_s2,
                "s1_version_delta": burst_s1_after[0] - burst_s1_before[0],
                "s1_attempt_delta": burst_s1_after[1] - burst_s1_before[1],
                "s2_version_delta": burst_s2_after[0] - burst_s2_before[0],
                "s2_attempt_delta": burst_s2_after[1] - burst_s2_before[1],
            }

            for sid in (session1, session2):
                prev = rpc.call("session/deletePreview", {"session_id": sid})
                inner = prev.get("result", prev)
                preview = inner.get("preview", inner)
                rpc.call(
                    "session/delete",
                    {
                        "session_id": sid,
                        "expected_target_revision": preview["target_revision"],
                    },
                )
            time.sleep(1.5)
            zero_sub_inotify = count_inotify_watches(client_pid)
            zero_sub_fds = count_open_fds(client_pid)
            result["inotify_0_sub"] = {
                "fds": zero_sub_inotify[0],
                "watches": zero_sub_inotify[1],
                "open_fds": zero_sub_fds,
            }

        return result
    finally:
        if server_proc is not None and server_proc.poll() is None:
            server_proc.send_signal(signal.SIGTERM)
            try:
                server_proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server_proc.kill()
        if args.docker:
            subprocess.run(
                ["docker", "rm", "-f", container_name],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        elif docker_proc is not None and docker_proc.poll() is None:
            docker_proc.terminate()
            try:
                docker_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                docker_proc.kill()
        shutil.rmtree(tmp_root, ignore_errors=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default=".")
    parser.add_argument("--rustx-bin", default="target/release/rustx")
    parser.add_argument("--client-bin", default="target/release/rustx-execution-client")
    parser.add_argument(
        "--protocol-version", type=int, default=APP_SERVER_PROTOCOL_VERSION
    )
    parser.add_argument("--dirs", type=int, default=118)
    parser.add_argument("--idle-seconds", type=float, default=60.0)
    parser.add_argument("--settle-seconds", type=float, default=2.0)
    parser.add_argument("--strace-seconds", type=float, default=0.0)
    parser.add_argument("--docker", action=argparse.BooleanOptionalAction, default=True)
    parser.add_argument("--docker-image", default="ubuntu:24.04")
    parser.add_argument("--cpus", default="4")
    parser.add_argument("--memory", default="2g")
    parser.add_argument(
        "--run-behaviors", action=argparse.BooleanOptionalAction, default=True
    )
    parser.add_argument("--out", default=None)
    args = parser.parse_args()
    data = run_benchmark(args)
    encoded = json.dumps(data, indent=2)
    if args.out:
        Path(args.out).write_text(encoded + "\n", encoding="utf-8")
    print(encoded)


if __name__ == "__main__":
    main()
