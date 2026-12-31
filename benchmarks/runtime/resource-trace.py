import json
import re
import sys
from collections import Counter
from pathlib import Path

SEND = re.compile(
    r'sendto\(\d+<UNIX-STREAM:\[(\d+)->\d+.*?\]>, "({.*)"(?:\.\.\.)?, (\d+), MSG_NOSIGNAL'
)
PEER = re.compile(r"UNIX-STREAM:\[\d+->(\d+)")
REQUEST = re.compile(r'"request":\{"([^"]+)"')
WATCH = re.compile(r"inotify_(add|rm)_watch\((\d+)<anon_inode:inotify>, (.+)\) = (-?\d+)")


def trace(stages, lines):
    current = next(stages)
    live = set()
    outstanding = {}
    interrupted = {}
    counts = Counter()
    for line in lines:
        fields = line.split(maxsplit=2)
        if len(fields) != 3 or not fields[1][0].isdigit():
            continue
        thread, stamp, action = fields
        if "inotify_" in action or "SKILL.md" in action or thread in interrupted:
            if " <unfinished ...>" in action:
                interrupted[thread] = action.split(" <unfinished ...>")[0]
                continue
            if " resumed>" in action and thread in interrupted:
                action = interrupted.pop(thread) + action.split(" resumed>")[1]
        when = int(float(stamp) * 1_000_000_000)
        while current and when > current["time_ns"]:
            yield dict(phase=current["phase"], live=len(live), **counts)
            counts.clear()
            current = next(stages, None)
        if event := WATCH.search(action):
            operation, fd, arg, result = event.groups()
            if operation == "add" and int(result) >= 0:
                live.add((fd, result))
                counts["watch_adds"] += 1
            elif operation == "rm" and (fd, arg) in live:
                live.remove((fd, arg))
                counts["watch_removals"] += 1
        elif "openat(" in action and "/SKILL.md" in action and "O_RDONLY" in action:
            counts["marker_opens"] += 1
        elif action.startswith("read(") and "/SKILL.md>" in action:
            if result := re.search(r" = (\d+)$", action):
                counts["marker_read_bytes"] += int(result[1])
        elif packet := SEND.search(action):
            socket, payload, size = packet.groups()
            payload = payload.replace(r"\"", '"')
            if socket in outstanding:
                name = outstanding.pop(socket)
                counts["reply_bytes"] += int(size)
                if name == "read-range":
                    counts["range_reply_bytes"] += int(size)
                elif name == "check-resource-revisions":
                    matches = json.loads(payload)["resource-revisions"]["matches"]
                    counts["matched"] += sum(matches)
                    counts["unconfirmed"] += len(matches) - sum(matches)
                continue
            request = REQUEST.search(payload)
            if not request or ".agents/skills" not in payload:
                continue
            name = request[1]
            peer = PEER.search(action)[1]
            assert peer not in outstanding
            outstanding[peer] = name
            counts[name] += 1
            counts["requests"] += 1
            counts["request_bytes"] += int(size)
    assert not current and not outstanding and not interrupted, (current, outstanding, interrupted)
    yield dict(phase="close", live=len(live), **counts)
    assert not live, live


if __name__ == "__main__":
    with Path(sys.argv[1]).open() as stages, Path(sys.argv[2]).open(errors="replace") as lines:
        for row in trace(map(json.loads, stages), lines):
            print(json.dumps(row))
