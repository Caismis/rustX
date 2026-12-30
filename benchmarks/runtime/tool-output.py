#!/usr/bin/env python3
"""Measure the real Agent Bash route. The optional syscall pass requires Linux strace."""

import argparse
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

SIZES = (0, 1024, 10240, 16383, 16384, 16385, 51200, 1 << 20, 10 << 20, 100 << 20)
TEST = "boundary_suites::background::text_spill::measure_bash_capture_publication"
SYSCALLS = "read,readv,write,writev,pread64,pwrite64,sendto,openat,fsync,fdatasync"


def calls(log, marker):
    pending = {}
    for line in log:
        if marker in line:
            return
        parts = line.strip().split(maxsplit=2)
        if len(parts) < 3:
            continue
        thread, _, call = parts
        if call.endswith("<unfinished ...>"):
            pending[thread] = call.removesuffix("<unfinished ...>").rstrip()
            continue
        if call.startswith("<... ") and " resumed>" in call:
            call = pending.pop(thread, "") + call.split(" resumed>", 1)[1]
        match = re.search(r" = (\d+)", call)
        if match:
            yield call.split("(", 1)[0], call, int(match[1])
    raise ValueError(f"strace did not capture {marker.strip()}")


def count_calls(log, marker):
    counts = dict.fromkeys(
        (
            "opens",
            "creates",
            "syncs",
            "stored_read_bytes",
            "stored_write_bytes",
            "client_read_bytes",
            "client_write_bytes",
            "session_requests",
            "range_replies",
            "session_request_bytes",
            "range_reply_bytes",
            "process_reply_bytes",
        ),
        0,
    )
    for name, line, n in calls(log, marker):
        if name == "sendto":
            for tag, key in (
                ("session", "session_request"),
                ("range", "range_reply"),
                ("process", "process_reply"),
            ):
                if r'"{\"' + tag + r"\":" in line:
                    if tag == "session":
                        counts["session_requests"] += 1
                    elif tag == "range":
                        counts["range_replies"] += 1
                    size = re.search(r'",?\.{0,3}, (\d+), MSG_', line)
                    if not size:
                        raise ValueError("Cannot measure execution frame")
                    counts[key + "_bytes"] += int(size[1]) + 4
            continue
        client = ".output>" in line
        if not client and "/artifacts/" not in line and "/artifacts>" not in line:
            continue
        if name == "openat":
            counts["opens"] += 1
            counts["creates"] += int("O_CREAT" in line)
        elif name in ("fsync", "fdatasync"):
            counts["syncs"] += 1
        elif client or ".bin>" in line:
            owner = "client" if client else "stored"
            direction = "read" if "read" in name else "write"
            counts[f"{owner}_{direction}_bytes"] += n
    return counts


def run(binary, size, trace):
    with tempfile.TemporaryDirectory() as temp, tempfile.TemporaryFile() as output:
        log = Path(temp) / "calls.log"
        command = [
            binary,
            "--ignored",
            "--exact",
            TEST,
            "--test-threads=1",
            "--nocapture",
        ]
        if trace:
            command = [
                "strace",
                "-f",
                "-ttt",
                "-y",
                "-s",
                "32",
                "-e",
                "trace=" + SYSCALLS,
                "-o",
                str(log),
                *command,
            ]
        env = dict(
            os.environ,
            RUSTX_CAPTURE_BYTES=str(size),
            RUSTX_REQUIRE_PROVIDER_EMULATOR="1",
        )
        env.pop("RUSTX_CAPTURE_REUSE", None)
        if trace:
            env["RUSTX_CAPTURE_REUSE"] = "1"
        with subprocess.Popen(command, env=env, stdout=output, stderr=subprocess.STDOUT) as child:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        output.seek(0)
        text = output.read().decode(errors="replace")
        marker = re.search(r"capture_measurement (\{[^\n]+\})", text)
        if child.returncode or not marker:
            raise RuntimeError(text[-3000:])
        if trace:
            with log.open(errors="replace") as lines:
                counts = count_calls(lines, "capture_measurement ")
                if "receipt_measurement " in text:
                    counts["reuse"] = count_calls(lines, "receipt_measurement ")
                return counts
        return dict(
            json.loads(marker[1]),
            cpu_ms=round(1000 * (usage.ru_utime + usage.ru_stime), 1),
            max_rss_kib=usage.ru_maxrss,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "binary", help="all-features RustX lib test executable with staged siblings"
    )
    parser.add_argument("--sizes", type=int, nargs="+", default=SIZES)
    parser.add_argument(
        "--strace",
        action="store_true",
        help="run a separate invocation for syscall counts",
    )
    parser.add_argument("--samples", type=int, default=1)
    parser.add_argument("--warmups", type=int, default=0)
    args = parser.parse_args()
    if args.samples < 1 or args.warmups < 0 or min(args.sizes) < 0:
        parser.error("Use at least one sample and nonnegative byte and warmup counts")
    for size in args.sizes:
        for sample in range(-args.warmups, args.samples):
            row = run(args.binary, size, False)
            row["sample"] = sample
            print(json.dumps(row), flush=True)
        if args.strace:
            print(
                json.dumps({"bytes": size, "calls": run(args.binary, size, True)}),
                flush=True,
            )


if __name__ == "__main__":
    main()
