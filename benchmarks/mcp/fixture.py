"""Loopback MCP peer and deterministic Chat Completions provider for the benchmark."""

from collections import Counter
from contextlib import contextmanager
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
import socket
from threading import Lock, Thread
from time import monotonic_ns, sleep

MODEL = "mcp-benchmark"
MARKER = re.compile(r"\bmcp-benchmark:([a-z0-9-]+)\b")
PARALLEL_KEYS = ("fan-0", "fan-1", "fan-2", "fan-3")
SERIAL_KEYS = ("chain", "chain-b", "chain-c")
KEYS = {"small": ("one",), "serial": SERIAL_KEYS, "parallel": PARALLEL_KEYS,
        "unused": (), "sources": (), "api": ()}
EXPECTED = {"small": 31, "serial": 73, "parallel": [84, 85, 86, 87],
            "unused": "unused", "sources": "sources", "api": "api"}
PAGE_WIDTH = 8
PARALLEL_SERVICE_SECONDS = 0.025


def encode(value):
    return json.dumps(value, ensure_ascii=True, separators=(",", ":")).encode()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def tool(name):
    return {"name": name, "description": f"Benchmark lookup {name} by key",
            "inputSchema": {"type": "object", "properties": {"key": {"type": "string"}},
                            "required": ["key"], "additionalProperties": False}}


def data(key):
    if key in PARALLEL_KEYS:
        rows = [{"keep": False, "value": index, "note": "fixture-data-" * 6}
                for index in range(112)]
        rows.append({"keep": True, "value": 84 + PARALLEL_KEYS.index(key)})
        return {"key": key, "rows": rows}
    if key in SERIAL_KEYS[:-1]:
        return {"key": key, "next": SERIAL_KEYS[SERIAL_KEYS.index(key) + 1]}
    return {"key": key, "value": 31 if key == "one" else 73}


def direct_result(message):
    content = message["content"]
    if isinstance(content, list):
        content = "\n".join(block.get("text", "") for block in content)
    # Adapters may wrap structured MCP JSON in textual tool-result framing.
    # Require a complete object containing the actual data, including its tail.
    for match in re.finditer(r'\{\s*"(?:key|next|rows|value)"\s*:', content):
        try:
            decoded, _ = json.JSONDecoder().raw_decode(content[match.start():])
        except ValueError:
            continue
        if "key" in decoded and decoded == data(decoded["key"]):
            return decoded
    raise ValueError(f"missing complete MCP result ({len(content)} characters): {content[:400]!r}")


def script(task):
    if task == "small":
        return 'return {answer:(await tools.mcp__fixture__lookup({key:"one"})).structuredContent.value};'
    if task == "serial":
        return ('const a = await tools.mcp__fixture__lookup({key:"chain"});'
                'const b = await tools.mcp__fixture__lookup({key:a.structuredContent.next});'
                'const c = await tools.mcp__fixture__lookup({key:b.structuredContent.next});'
                'return {answer:c.structuredContent.value};')
    if task == "parallel":
        return (f'const keys = {encode(PARALLEL_KEYS).decode()};'
                'const result = await Promise.all(keys.map(key => tools.mcp__fixture__lookup({key})));'
                'return {answer:result.map(r => r.structuredContent.rows.find(row => row.keep).value)};')
    raise ValueError(task)


def code_result(message, task):
    content = message["content"]
    if isinstance(content, list):
        content = "\n".join(block.get("text", "") for block in content)
    if task in ("sources", "api"):
        return json.loads(content)
    match = re.search(r'\{\s*"answer"\s*:', content)
    require(match, f"missing Code Mode answer: {content[:400]!r}")
    decoded, _ = json.JSONDecoder().raw_decode(content[match.start():])
    return decoded["answer"]


def model_reply(task, mode, results):
    """Respond from provider-visible tool data, never from the expected answer."""
    if task == "unused":
        return [], "unused"
    if mode == "code_mode":
        if not results:
            if task in ("sources", "api"):
                args = {"query": "lookup"}
                if task == "api":
                    args["namespace"] = "mcp__fixture"
                return [("tool_search", args)], None
            return [("codemode", {"code": script(task)})], None
        require(len(results) == 1, f"expected one outer Code Mode result: {len(results)}")
        return [], code_result(results[0], task)
    observed = [direct_result(message) for message in results]
    keys = [result["key"] for result in observed]
    if task == "parallel":
        if not results:
            return [("lookup", {"key": key}) for key in PARALLEL_KEYS], None
        require(Counter(keys) == Counter(PARALLEL_KEYS), f"parallel results {keys}")
        by_key = {result["key"]: result for result in observed}
        return [], [next(row["value"] for row in by_key[key]["rows"] if row["keep"])
                    for key in PARALLEL_KEYS]
    require(keys == list(KEYS[task][:len(keys)]), f"incorrect {task} dependency order: {keys}")
    if not results:
        return [("lookup", {"key": KEYS[task][0]})], None
    if "next" in observed[-1]:
        return [("lookup", {"key": observed[-1]["next"]})], None
    require(len(observed) == len(KEYS[task]), f"incomplete {task} chain")
    return [], observed[-1]["value"]


class Journal:
    def __init__(self):
        self.lock = Lock()
        self.active = None
        self.events = []

    def begin(self, label, task, mode):
        with self.lock:
            self.active = (label, task, mode)

    def end(self):
        with self.lock:
            self.active = None

    def record(self, kind, **details):
        with self.lock:
            self.events.append({"phase": self.active[0] if self.active else None,
                                "event": kind, "ns": monotonic_ns(), **details})

    def snapshot(self):
        with self.lock:
            return list(self.events)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def setup(self):
        self.request.settimeout(self.server.timeout_seconds)
        self.request.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        super().setup()

    def log_message(self, *_args):
        pass

    def reply(self, status, body=b"", content_type="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)
            self.wfile.flush()

    def do_GET(self):
        # Streamable HTTP permits a 405 when the peer offers no standalone SSE stream.
        self.server.journal.record("mcp_http", source=self.path, method="GET", status=405)
        self.reply(405)

    def do_POST(self):
        try:
            size = int(self.headers["Content-Length"])
            require(0 < size <= 8 * 1024 * 1024, f"invalid request size {size}")
            body = json.loads(self.rfile.read(size))
            if self.path == "/v1/chat/completions":
                self.provider(body, size)
            else:
                self.mcp(body)
        except Exception as error:
            self.server.journal.record("fixture_error", path=self.path, error=str(error))
            self.reply(400, encode({"error": {"message": str(error)}}))

    def mcp(self, body):
        method, params = body["method"], body.get("params") or {}
        source = self.path.removeprefix("/mcp/")
        require(source in ("fixture", "spare"), f"unexpected source {source}")
        journal = self.server.journal
        journal.record("mcp_request", source=source, method=method, cursor=params.get("cursor"),
                       tool=params.get("name"), arguments=params.get("arguments"),
                       peer_port=self.client_address[1])
        if method == "server/discover":
            self.reply(200, encode({"jsonrpc": "2.0", "id": body["id"],
                                   "error": {"code": -32601, "message": "legacy lifecycle"}}))
            return
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                      "serverInfo": {"name": f"benchmark-{source}", "version": "1"}}
        elif method == "notifications/initialized":
            self.reply(202)
            return
        elif method == "tools/list":
            if self.server.before_list:
                self.server.before_list(source)
            names = (["lookup", *(f"unused_{i:02}" for i in range(self.server.catalog_tools - 1))]
                     if source == "fixture" else ["spare_lookup"])
            cursor = int(params.get("cursor") or 0)
            require(cursor % PAGE_WIDTH == 0 and 0 <= cursor < len(names), f"invalid cursor {cursor}")
            tools = [tool(name) for name in names[cursor:cursor + PAGE_WIDTH]]
            for entry in tools:
                entry["description"] += self.server.description_padding
            result = {"tools": tools}
            if cursor + PAGE_WIDTH < len(names):
                result["nextCursor"] = str(cursor + PAGE_WIDTH)
        elif method == "tools/call":
            _, task, _ = journal.active
            key = params["arguments"]["key"]
            require(source == "fixture" and params["name"] == "lookup" and key in KEYS[task],
                    f"unexpected physical call for {task}: {source}/{params}")
            value = data(key)
            if key in PARALLEL_KEYS:
                sleep(PARALLEL_SERVICE_SECONDS)
            result = {"content": [], "structuredContent": value, "isError": False}
        elif method == "ping":
            result = {}
        else:
            raise ValueError(f"unexpected MCP method {method}")
        wire = encode({"jsonrpc": "2.0", "id": body["id"], "result": result})
        journal.record("mcp_response", source=source, method=method, bytes=len(wire),
                       structured_bytes=len(encode(value)) if method == "tools/call" else None,
                       structured_sha256=sha256(encode(value)).hexdigest() if method == "tools/call" else None,
                       key=key if method == "tools/call" else None)
        self.reply(200, wire)

    def provider(self, body, size):
        journal = self.server.journal
        label, task, mode = journal.active
        require(body["model"] == MODEL and body.get("stream") is True, "wrong provider protocol/model")
        messages = body["messages"]
        user_markers = [(i, MARKER.search(encode(msg["content"]).decode()))
                        for i, msg in enumerate(messages) if msg["role"] == "user"]
        matched = [(i, marker[1]) for i, marker in user_markers if marker]
        require(matched and matched[-1][1] == label, f"wrong provider user marker for {label}: {matched}")
        latest_user = matched[-1][0]
        results = [msg for msg in messages[latest_user + 1:] if msg["role"] == "tool"]
        schema = body.get("tools") or []
        functions = {entry["function"]["name"]: entry["function"] for entry in schema}
        names = list(functions)
        if mode == "code_mode":
            require(set(names) == {"read", "write", "edit", "bash", "ask_user_question", "present", "tool_search", "codemode"}, f"wrong Code Mode schema {names}")
        else:
            authorized = {"lookup", "spare_lookup", *(f"unused_{i:02}" for i in range(self.server.catalog_tools - 1))}
            require("codemode" not in names and authorized <= set(names), f"incomplete Direct schema {names}")
        schema_bytes = encode(schema)
        journal.record("model_request", model_requests_bytes=size, schema_bytes=len(schema_bytes),
                       schema_sha256=sha256(encode(sorted(schema, key=lambda row: row["function"]["name"]))).hexdigest(),
                       tool_names=names, result_count=len(results),
                       result_bytes=[len(encode(result["content"])) for result in results],
                       result_content_bytes=[len(result["content"].encode())
                                             if isinstance(result["content"], str) else None for result in results])
        calls, answer = model_reply(task, mode, results)
        require(all(name in names for name, _ in calls), f"provider selected absent tool: {names}")
        if not calls:
            if task == "sources":
                require(set(answer["pending"]) == {"mcp__fixture", "mcp__spare"}, f"wrong cold sources: {answer}")
            if task == "api":
                match = answer["tools"][0]
                require(match["name"] == "mcp__fixture__lookup" and "key: string" in match["signature"],
                        f"wrong lookup declaration: {match}")
            if task in ("sources", "api"):
                journal.record("model_discovery_result", decoded=answer, decoded_bytes=len(encode(answer)))
                answer = task
            require(answer == EXPECTED[task], f"wrong answer for {task}: {answer!r}")
        prior_calls = sum(len(msg.get("tool_calls") or []) for msg in messages[latest_user + 1:])
        delta = {"role": "assistant"}
        if calls:
            wire_calls = []
            for i, (name, args) in enumerate(calls):
                if self.server.historical_base:
                    args = {"arguments": args}
                parameters = functions[name]["parameters"]
                required = set(parameters.get("required", []))
                alternatives = parameters.get("anyOf", [{}])
                require(required <= set(args) <= parameters["properties"].keys()
                        and any(set(branch.get("required", [])) <= set(args) for branch in alternatives),
                        f"wrong {name} input schema: {parameters}")
                wire_calls.append({"index": i, "id": f"call_{label}_{prior_calls+i}", "type": "function",
                                   "function": {"name": name, "arguments": encode(args).decode()}})
            delta["tool_calls"] = wire_calls
        else:
            delta["content"] = "benchmark-answer " + encode(answer).decode()
        chunks = [{"index": 0, "delta": delta, "finish_reason": None},
                  {"index": 0, "delta": {}, "finish_reason": "tool_calls" if calls else "stop"}]
        records = [{"id": f"completion-{label}-{len(results)}", "object": "chat.completion.chunk",
                    "created": 0, "model": MODEL, "choices": [choice]} for choice in chunks]
        tokens = [b"data: " + encode(record) + b"\n\n" for record in records]
        body = b"".join(tokens) + b"data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        journal.record("model_first_chunk", calls=[name for name, _ in calls], answer=answer,
                       first_chunk_kind="tool_call" if calls else "text")
        self.wfile.write(tokens[0])
        self.wfile.flush()
        self.wfile.write(body[len(tokens[0]):])
        self.wfile.flush()


@contextmanager
def fixture(catalog_tools, timeout, *, historical_base=False, description_padding="", before_list=None):
    # A single controlled HTTP fixture, in a sibling thread of the driver.
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.journal = Journal()
    server.catalog_tools = catalog_tools
    server.historical_base = historical_base
    server.timeout_seconds = timeout
    server.description_padding = description_padding
    server.before_list = before_list
    thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", server.journal
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout)
