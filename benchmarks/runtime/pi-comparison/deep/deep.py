import asyncio
import base64
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
import uuid
from contextlib import asynccontextmanager
from pathlib import Path
from time import perf_counter as clock

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here.parent))
from run import AnswerClient, configuration, reply, rpc, visible_answer

side, binary, directory, size, mode = sys.argv[1:]
binary = Path(binary).resolve()
root = Path(directory).resolve()
work = root.parent / "work"
work.mkdir(exist_ok=True)
runtime = root / "runtime"
rpc.PROTOCOL_VERSION = 108 if side == "base" else rpc.PROTOCOL_VERSION
requests = []


async def handle(reader, writer):
    header = await reader.readuntil(b"\r\n\r\n")
    arrival = clock()
    n = int(re.search(rb"content-length: (\d+)", header, re.IGNORECASE)[1])
    raw = await reader.readexactly(n)
    answer = 0 if mode == "seed" else 1
    h, b = reply(1, answer, "answer")
    requests.append((arrival, raw, len(b)))
    writer.write(h + b)
    await writer.drain()
    writer.close()


@asynccontextmanager
async def server():
    async with await asyncio.start_server(handle, "127.0.0.1", 0) as http:
        config, token = configuration(
            root, f"http://127.0.0.1:{http.sockets[0].getsockname()[1]}"
        )
        proc = await asyncio.create_subprocess_exec(
            binary,
            "app-server",
            "--listen",
            "ws://127.0.0.1:0",
            "--config",
            config,
            "--runtime-root",
            runtime,
            "--token-file",
            token,
            "--local-session-root",
            work,
            cwd=root,
            env=os.environ
            | {
                "PATH": str(binary.parent) + os.pathsep + os.environ["PATH"],
                "RUSTX_CAPACITY_KEY": "fixture",
            },
            stderr=asyncio.subprocess.PIPE,
        )
        client = None
        try:
            while line := await proc.stderr.readline():
                if line.startswith(b"rustx app-server listening "):
                    break
                print(line.decode(), file=sys.stderr)
            assert line
            client = await AnswerClient.open(
                line.decode().split()[-1],
                root / "rpc.log",
                rpc.SessionCost(root / "cost.json"),
            )
            yield client
        finally:
            for i, (_, raw, _) in enumerate(requests):
                (root / f"provider-{i}.json").write_bytes(raw)
            if client:
                await client.close()
            if proc.returncode is None:
                proc.terminate()
            await asyncio.wait_for(proc.wait(), 30)
            (root / "stderr").write_bytes(await proc.stderr.read())


async def attach(c, thread):
    row = await c.call("thread/resume", {"threadId": thread})
    t = row["target"]
    cp = (await c.call("session/checkpoint", {"target": t, "trace_records": []}))[
        "checkpoint"
    ]
    c.checkpoint_at = clock()
    if c.expected and visible_answer(cp["snapshot"], c.expected):
        c.observed = c.checkpoint_at * 1000
    await c.call("session/subscribe", {"target": t, "after_cursor": cp["cursor"]})
    return t, cp


async def send(c, t, text):
    target = (
        t
        if side == "base"
        else {k: t[k] for k in ["session_id", "conversation_id", "node_id"]}
    )
    return (
        await c.call(
            "turn/start",
            {
                "target": target,
                "inputId": str(uuid.uuid4()),
                "content": [{"type": "text", "text": text}],
            },
        )
    )["turnId"]


async def seed():
    assert not runtime.exists()
    async with server() as c:
        row = await c.call("thread/start", {"settings": {"cwd": str(work)}})
        sid = row["session"]["id"]
        await c.call("session/name", {"session_id": sid, "name": "Deep"})
        thread = row["thread"]["id"]
        t, _ = await attach(c, thread)
        turn = await send(c, t, "original")
        assert (await c.wait_for_turn(thread, turn, "settled", 30))["outcome"][
            "type"
        ] == "completed"
        entries = (
            await c.call(
                "session/history",
                {
                    "session_id": sid,
                    "node_id": None,
                    "at": {"type": "latest"},
                    "limit": 32,
                },
            )
        )["window"]["page"]["entries"]
        response = next(
            e["completed_response"] for e in entries if e.get("completed_response")
        )
        (root / "ids").write_text(json.dumps([thread, sid, response]))
    assert len(requests) == 1
    db = runtime / "sessions" / sid / "store.sqlite"
    assert db.is_file()
    count = "select count(*) from entries where kind='message'"
    with sqlite3.connect(db) as con:
        missing = int(size) - con.execute(count).fetchone()[0]
        assert missing > 0
        await asyncio.to_thread(
            subprocess.run,
            [Path("seed-" + side).resolve(), thread, db, str(missing)],
            check=True,
        )
        assert con.execute(count).fetchone()[0] == int(size)


async def sample():
    thread, sid, response = json.loads((root / "ids").read_text())
    async with server() as c:
        t, _ = await attach(c, thread)
        summary = (await c.call("session/summary", {"session_id": sid}))["summary"]
        node_id = summary["active_node"]
        p = {
            "session_id": sid,
            "node_id": node_id,
            "boundary": response["retry_locator"],
        }

        rev = response["surface_revision"]
        c.expected = "answer-1."
        expected = {"edit": "changed", "regen": "original", "send": "ordinary"}[mode]
        start = clock()
        turn = None
        if mode == "send":
            turn = await send(c, t, expected)
            branch = clock()
        else:
            if side == "base":
                if mode == "edit":
                    rev = (await c.call("session/messageBoundary", p))["boundary"][
                        "surface_revision"
                    ]
                result = await c.call(
                    "session/branch", dict(**p, side="before", surface_revision=rev)
                )
                branch = clock()
                page = (
                    await c.call(
                        "session/editorRead",
                        {
                            "locator": result["editor"],
                            "block_index": 0,
                            "offset": 0,
                            "max_bytes": 65536,
                        },
                    )
                )["page"]
                assert base64.b64decode(page["chunk"]["data_base64"]) == b"original"
                node = result["session"]["active_node"]
                await c.call("session/switchNode", {"target": t, "node_id": node})
                await c.call(
                    "session/submissionIntent", {"session_id": sid, "node_id": node}
                )
            else:
                params = {
                    "target": dict(session_id=sid, node_id=node_id, conversation_id=thread),
                    "ownership_generation": summary["ownership_generation"],
                    "boundary": p["boundary"],
                    "correlation": str(uuid.uuid4()),
                }
                if mode == "edit":
                    params["replacement"] = expected
                else:
                    params["surface_revision"] = rev
                result = await c.call("session/submitBranch", params)
                branch = clock()
            assert result["session"]["active_conversation_id"] != thread
            thread = result["session"]["active_conversation_id"]
            t, cp = await attach(c, thread)
            if side == "base":
                turn = await send(c, t, expected)
        ack = clock() if side == "base" else branch
        async with asyncio.timeout(60):
            if not turn:
                a = cp["snapshot"].get("attempt")
                if a and a["phase"]["type"] == "settled":
                    progress = {"outcome": a["phase"]["outcome"]}
                else:
                    while thread not in c.progress:
                        c.changed[thread].clear()
                        await c.changed[thread].wait()
                    progress = await c.wait_for_turn(
                        thread, c.progress[thread]["attempt_id"], "settled", 60
                    )
            else:
                progress = await c.wait_for_turn(thread, turn, "settled", 60)
        finish = progress["settled"] / 1e9 if "settled" in progress else c.checkpoint_at
        history = await c.call(
            "session/history",
            {"session_id": sid, "node_id": None, "at": {"type": "latest"}, "limit": 8},
        )
        entries = history["window"]["page"]["entries"]
        messages = [e["item"]["message"] for e in entries if e["item"].get("message")]
        texts = [
            (m["role"], b["text"])
            for m in messages
            for b in m.get("content", [])
            if "text" in b
        ]
        assert texts[-2:] == [("user", expected), ("assistant", c.expected)], texts
        assert progress["outcome"]["type"] == "completed", progress
        assert c.observed is not None and c.observed >= start * 1000
    assert len(requests) == 1, len(requests)
    arrival, raw, out = requests[0]

    msgs = json.loads(raw)["messages"]
    user_text = [
        block["text"]
        for m in msgs
        if m["role"] == "user"
        for block in m["content"]
        if block["type"] == "text" and not block["text"].startswith("<system-reminder>")
    ]
    assert user_text == (["seed", expected] if mode == "send" else [expected]), str(
        user_text
    )[:500]
    assert all(m["role"] in ("system", "user") for m in msgs)
    assert b"unselected" not in raw
    print(
        json.dumps(
            {
                "side": side,
                "mode": mode,
                "size": int(size),
                "branch_ms": (branch - start) * 1000,
                "admission_ms": (ack - start) * 1000,
                "http_ms": (arrival - start) * 1000,
                "visible_ms": c.observed - 1000 * start,
                "settled_ms": (finish - start) * 1000,
                "provider_bytes": len(raw),
                "response_bytes": out,
                "messages": len(msgs),
                "user_text": user_text,
                "body_sha256": hashlib.sha256(raw).hexdigest(),
            }
        )
    )


async def main():
    async with asyncio.timeout(600):
        await (seed() if mode == "seed" else sample())


if not __debug__:
    sys.exit("Validation requires Python assertions")
asyncio.run(main())
