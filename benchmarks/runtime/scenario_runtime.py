import asyncio
import os
import runpy
from contextlib import AsyncExitStack, asynccontextmanager
from pathlib import Path

from fake_provider.control import ScenarioRun
from fake_provider.server import ProviderServer

CAPACITY = runpy.run_path(str(Path(__file__).with_name("app-server-capacity.py")))


@asynccontextmanager
async def app(binary, out, workspaces, scenario, *, protocol="openai_chat_completions"):
    compat = (
        '[models."fixture/preparation".compat]\nchat_reasoning_replay = "omit"'
        if protocol == "openai_chat_completions"
        else ""
    )
    async with AsyncExitStack() as stack:
        state = ScenarioRun(scenario)
        fake = ProviderServer(state)
        _, port = await fake.start("127.0.0.1", 0)
        stack.push_async_callback(fake.serve_until_shutdown)
        stack.callback(state.shutdown_requested.set)
        config = out / "config.toml"
        config.write_text(f"""approval_mode = "full_access"
    [agent.model]
    model = "fixture/preparation"
    [providers.fixture]
    protocol = "{protocol}"
    base_url = "http://127.0.0.1:{port}/v1"
    api_key = "$RUSTX_CAPACITY_KEY"
    [models."fixture/preparation"]
    provider = "fixture"
    id = "preparation"
    context_window = 256000
    max_output_tokens = 4096
    [models."fixture/preparation".capabilities]
    input_modalities = ["text"]
    output_modalities = ["text"]
    {compat}
    [app_server]
    max_resident_runtimes = 8
    idle_grace_seconds = 1
    shutdown_deadline_seconds = 30
        """)
        token = out / "token"
        token.write_text(CAPACITY["TOKEN"])
        token.chmod(0o600)
        home = out / "home"
        home.mkdir(exist_ok=True)
        environment = os.environ | {
            "HOME": str(home),
            "RUSTX_CAPACITY_KEY": "fixture",
            "TOKIO_WORKER_THREADS": "4",
        }
        with (out / "server.stderr").open("wb") as log:
            process = await asyncio.create_subprocess_exec(
                str(binary.resolve()),
                "app-server",
                "--listen",
                "ws://127.0.0.1:0",
                "--config",
                str(config),
                "--runtime-root",
                str(out / "runtime"),
                "--token-file",
                str(token),
                *(a for w in workspaces for a in ("--local-session-root", str(w))),
                cwd=out,
                env=environment,
                stdout=asyncio.subprocess.DEVNULL,
                stderr=asyncio.subprocess.PIPE,
            )
            reading = None
            try:
                while line := await asyncio.wait_for(process.stderr.readline(), 60):
                    log.write(line)
                    if line.startswith(b"rustx app-server listening "):
                        endpoint = line.decode().strip().split()[-1]
                        break
                else:
                    raise RuntimeError("Server exited before readiness")

                async def drain():
                    async for line in process.stderr:
                        log.write(line)

                reading = asyncio.create_task(drain())
                session_cost = CAPACITY["SessionCost"](out / "session-cost.json")
                client = await CAPACITY["Client"].open(
                    endpoint, out / "request.jsonl", session_cost
                )
                try:
                    yield state, client, process.pid
                    assert state.report()["ok"], state.report()["failures"]
                finally:
                    await client.close()
            finally:
                if process.returncode is None:
                    process.terminate()
                    try:
                        await asyncio.wait_for(process.wait(), 45)
                    except TimeoutError:
                        process.kill()
                        await process.wait()
                if reading is not None:
                    await reading
            assert process.returncode == 0, process.returncode


async def start(client, workspace):
    session = await client.call("thread/start", {"settings": {"cwd": str(workspace)}})
    await client.call("session/name", {"session_id": session["session"]["id"], "name": "Test"})
    target = (await client.call("thread/resume", {"threadId": session["thread"]["id"]}))["target"]
    checkpoint = (await client.call("session/checkpoint", {"target": target, "trace_records": []}))[
        "checkpoint"
    ]
    await client.call("session/subscribe", {"target": target, "after_cursor": checkpoint["cursor"]})
    return target


async def turn(client, target, text, identifier):
    ack = await client.call(
        "turn/start",
        {"target": CAPACITY["input_target"](target), "inputId": identifier, "content": [{"type": "text", "text": text}]},
    )
    progress = await client.wait_for_turn(target["conversation_id"], ack["turnId"], "settled", 180)
    assert progress["outcome"]["type"] == "completed", progress
    async with asyncio.timeout(60):
        while True:
            status = await client.call(
                "thread/read", {"threadId": target["conversation_id"]}, allow_unavailable=True
            )
            if status and status["thread"]["status"]["type"] == "idle":
                return progress
            await asyncio.sleep(0)
