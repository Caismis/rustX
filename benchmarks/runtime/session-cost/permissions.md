# Permission checks and catalog size

The runtime applies [permission policy](../../../docs/permission-modes.md)
to each prepared invocation. A wrapper, a previous approval and a stored
decision cannot grant a new dispatch.

- [#766](https://github.com/Caismis/rustX/issues/766).
  The [Automatic test](../../../tests/scripted/agent/automatic.rs) ran each
  operation 100 times. Writes to distinct paths and to the same path, edits,
  `git status`, Cargo tests, Cargo builds and unannotated MCP calls each
  started 100 times without review or a prompt. Write and Edit used real
  files. Bash and MCP used counting executors. A compound command ending
  in a push reached review once and started zero times.
- [#767](https://github.com/Caismis/rustX/issues/767).
  The [installed cases](../../../tests/process/app_server/code_mode_permissions.rs)
  ran 100 Writes and 100 Bash commands in one script and 100 MCP visits in
  a Workflow. Each operation has its own decision. The
  [restart cases](../../../tests/boundary/durable/process_death/)
  exercise pending and settled requests.
- [#768](https://github.com/Caismis/rustX/issues/768).
  An [Automatic Write](../../../tests/process/app_server/code_mode_permissions/contracts.rs)
  to a protected file carried the same 16 KiB body through one review and
  one prompt. Allow wrote it once. Denial and cancellation left it absent.
  The catalog stayed the same across modes. An external tool can still
  declare `elevation_reason` as a business field. The
  [Web](../../../web-console/test/trajectory-tool-arguments.test.tsx) and
  [terminal](../../../tui/test/hitl.test.ts) tests include large integers.

## Fixture comparison

Each cell gives UTF-8 bytes and `o200k_base` tokens. The comparison covers
the [request](../../../tests/conformance/agent_loop/runtime_benchmark/expected_tools.json)
and [registrations](../../../tests/fixtures/tool-schemas.json). These
measurements exclude the rest of a provider request and any billing rules.

| Fixture | Before | After #767 | After #768 |
| --- | ---: | ---: | ---: |
| Eight request tools | 7,733 / 1,634 | 7,623 / 1,611 | 7,293 / 1,541 |
| Original 30 registrations | 16,314 / 3,569 | 16,204 / 3,546 | 14,495 / 3,173 |
| All 32 registrations including #765 | 18,895 / 4,205 | 18,785 / 4,182 | 17,076 / 3,809 |

The wrapper change accounts for 110 bytes and 23 tokens in every row.
Removing just the field definitions from the original 30 schemas gives
3,186 tokens. Shortening the description of `job_kill.reason` removed
nine more. Omitting the empty `update_goal.properties` removed four.

To reproduce, run this at the repository root with the PR history present.
Each snapshot uses the same names in the same order within a row.

```sh
uv run --with tiktoken==0.12.0 python - <<'PY'
import json, subprocess, tiktoken

encoding = tiktoken.get_encoding("o200k_base")
request = "tests/conformance/agent_loop/runtime_benchmark/expected_tools.json"
schemas = "tests/fixtures/tool-schemas.json"

def load(revision, path):
    return json.loads(subprocess.check_output(["git", "show", f"{revision}:{path}"]))

def size(value):
    raw = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    return len(raw.encode()), len(encoding.encode_ordinary(raw))

original = load("928fbc1d0", schemas)
for revision in ("928fbc1d0", "7d35c999", "637c432ff", "91ac0bfef", "HEAD"):
    tools = load(revision, schemas)
    print(revision, size(load(revision, request)),
          size({k: tools[k] for k in original}), len(tools), size(tools))
PY
```

The first two rows start at `928fbc1d0`. At the
[series baseline](baseline.md) (`7d35c999`), the only additions were
`conversation_read` and `conversation_search`. The last row starts there.
