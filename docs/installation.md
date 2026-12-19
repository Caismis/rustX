# Installing rustX

Build natively on Linux or macOS. Use the Linux build under WSL. The
archives target the OS and architecture named in their filenames. Builds
use the locked Rust toolchain and dependencies. Building either Client layout
also requires Corepack and the official native Node.js 24 binary distribution
(x64 or arm64) with its top-level `LICENSE`.
The single-machine bundle additionally needs native build tools for its Web
carrier dependencies. The packager invokes the pinned pnpm release. See [DEVELOPMENT.md](../DEVELOPMENT.md).

```sh
python3 release/package.py rustx-server --out /absolute/path/to/packages
python3 release/package.py rustx-client --out /absolute/path/to/packages
python3 release/package.py rustx --out /absolute/path/to/packages
```

`all` builds the three layouts in one command. The Server and Client use
separate Cargo target directories. Use paths outside the checkout or Git-ignored
directories without tracked files for `--out`, `--server-target`, and
`--client-target`. The bundle builds its Web and TUI assets
in a temporary source tree, so it can run alongside a live checkout preview.
Each archive has a sibling SHA-256 file
and an internal `manifest.json` with its source commit, Execution Protocol
revision and installed file hashes, modes and links. Verify the checksum
and extract into a directory you control. Keep the installation directory
intact when adding its `bin` to `PATH` or creating a symlink into it.

| Archive | Entry point | Other executables |
| --- | --- | --- |
| `rustx-server` | `bin/rustx-server` | `bin/workflow-renderer`, `bin/rustx-code-mode-worker`, `bin/interactive-supervisor` |
| `rustx-client` | `bin/rustx-client` | `bin/bash-supervisor`, `bin/interactive-supervisor`, `bin/python-guard/` |
| `rustx` | `bin/rustx` | All of the above companions, with the local Client named `bin/rustx-execution-client` |

The Server-only layout can serve committed history, Server-side tools and
model work before an Execution Client is present. Its `app-server --help`
lists transport and bootstrap options. Starting an independent Client requires a
private machine bootstrap issued by the Server. The Client owns Workspace
filesystem access, supervisors, stdio MCP and Managed Python. Python/uv
requirements belong to the Client workflows that use them. Provider configuration
and the canonical Session store live on the Server. Code Mode starts
`rustx-code-mode-worker` through `interactive-supervisor`. Both are resolved
beside the installed Server executable, including when you launch it through
a symlink. If a Code Mode call reports a missing worker, restore the companion
from the same Server or single-machine archive.

Both Client layouts include a private Node.js runtime and the pinned
LibreOffice kit under `share/rustx` for DOCX and PPTX previews. Conversion runs
on the Client machine without downloading packages. Linux requires glibc,
a systemd user manager with cgroup v2, bubblewrap with user namespaces,
`prlimit`, fontconfig and system fonts. macOS uses `sandbox-exec`. Keep these
sandbox facilities available for previews and the installed conformance tests.

## Standalone Server and Client

For a loopback remote example, run the Server as follows, using a private
directory for the bootstrap file.

```sh
/path/to/rustx-server/bin/rustx-server app-server --listen stdio \
  --execution-ws-listen 127.0.0.1:0 \
  --execution-bootstrap-out /private/directory/execution.json
```

`--execution-ws-listen` accepts any numeric address. When it binds a
wildcard address such as `0.0.0.0:0`, also pass `--execution-advertise-ip
<IP>`: that address is what Clients dial and the certificate IP SAN.

Use the private bootstrap with the separately installed Client.

```sh
/path/to/rustx-client/bin/rustx-client --binding-file /private/directory/execution.json
```

See `rustx-client --help` and the [Execution Protocol](execution-protocol.md)
for the transport, enrollment, and recovery contracts. Keep the bootstrap
private when transferring it to the Client machine. A stale or incompatible
bootstrap requires operator attention. Registrations persist on the Server.
To expose the remote Client in the installed Web picker, use the same listener
and bootstrap options on `rustx web --no-open`.

## Single-machine bundle

```sh
/path/to/rustx/bin/rustx web
/path/to/rustx/bin/rustx tui --workspace /absolute/workspace
```

Installed Web binds its WebUI carrier to `127.0.0.1:7217` and keeps the App Server
WebSocket on `127.0.0.1:7218` by default. The WebUI carrier relays the App Server
WebSocket, upload capability sockets and archive downloads at the same origin, so
URLs, bookmarks and SSH tunnels stay predictable and the browser needs only the
WebUI port. Pass `--port <N>` or `--app-server-port <N>`
to override either port; `0` asks the OS for a free ephemeral port. `--host <IP>`
and `--app-server-host <IP>` choose the bind addresses (default loopback). A
non-loopback bind is plaintext and prints a warning; a wildcard bind also prints
a startup URL for each dialable non-internal interface (link-local addresses are
skipped). A busy port stops startup with one
actionable message instead of selecting another port. The WebUI accepts only an
IP-literal Host for the listening socket (or `localhost` on loopback), and an
`http:` or `https:` Origin naming that Host, so a reverse proxy must preserve an
IP-literal Host; use SSH or a TLS reverse proxy on
untrusted networks. When reaching the machine over SSH, forward one port:
`ssh -L 7217:127.0.0.1:7217 <host>`. Port 7218 stays loopback for the Product
Host and direct clients such as `rustx tui --connect`.

The installed Web Server or self-hosted TUI starts one sibling Client for the
local machine on demand. Sessions open independent execution contexts on its
paired Unix connection. The Client validates the registered directory identity
and serves each Session's configuration and resources from its filesystem.
Deleting a Session settles its context. Other contexts continue to use the pair.
The Server reaps the sibling on shutdown. Recovery fences keep execution with
unconfirmed physical settlement from being readmitted.

**Add Workspace** opens at the connected Client's HOME. Browse upward, enter an
absolute directory, filter the directory names, or create a child directory.
Adding a directory registers it on the Server. An empty directory is ready for
use immediately. A local `rustx web --workspace /absolute/workspace` registers
and selects an initial workspace through that same flow. Workspace settings
write `rustx.toml` in the chosen directory and resource settings write to its
`.agents` tree. These settings and the picker work before there is a Session.

Directory browsing is a file request on the machine pair. MCP, Skill and
Workflow discovery use the same machine through the registration's management
context. With an explicitly selected Session, discovery stays on that Session's
context. Stdio MCP and Managed Python start only for operations that need them.

Web and TUI need Node.js 24 on `PATH`. Run `rustx app-server --help` for
headless startup with the installed binaries. On Linux, local recovery
checks also require `bwrap`.

The Server and single-machine archives include the existing third-party
App Server example at `share/examples/app-server/connect.mjs`. With Node.js
24, run it with the App Server WebSocket URL and the protected App Server
token file. It uses the public control protocol independently of the
Execution Client connection.

Normal shutdown fences execution and reaps the owned sibling. Local
diagnostics distinguish an unconfirmed execution domain from a cleanup
receipt. Existing committed history remains available if physical settlement
is unconfirmed.
The protocol's same-instance recovery and physical-settlement rules govern
any subsequent execution admission.

## Verifying extracted packages

Run `release/conformance.py` with Python 3.12 or later and one archive of
each layout. It checks the archive checksums, file inventory, version agreement,
standalone help and Office conversion in both Client layouts with a restricted
`PATH`, and installed Web and TUI entry points.
The verifier checks the built Web assets and loopback browser authentication
from a temporary directory outside the checkout. It runs the packaged
third-party example and exercises both the connected TUI and the self-hosted
TUI's new Session and tools in a PTY. For the installed browser regression,
install Chromium with `pnpm --dir web-console exec playwright install chromium`
and pass `--browser-proof`. The Chromium run creates and deletes real Sessions
on one shared Client and checks directory registration with an empty
`environment_roots` list.
The local Fake Provider fixtures require no paid credentials.

```sh
python3 release/conformance.py /absolute/path/to/packages/*.tar.gz
```

To replay the real-process checks against the extracted executables, prepare
and pass the current `process` test harness. The harness runs a real MCP call
through QuickJS in the installed Server, then checks the diagnostic when its
worker is missing. On Linux it also verifies that cancellation reaps the worker
and its supervisors before turn settlement. Add `--mount-proof` on Linux to
include the Client-only filesystem and Managed Python cases. Pass the
`rustx-execution-client` package's `bootstrap` test executable with
`--client-harness` to exercise same-instance reattachment against the
installed Client. Use the native
platform dependencies described in [the test index](../tests/README.md).

```sh
PYTHONPATH=test-support python3 - <<'PYCODE'
from prepare_native_tests import prepare
_, harnesses = prepare(['prepare_native_tests.py', '--', 'cargo', 'test', '--locked',
                        '--all-features', '--test', 'process', '--no-run'])
print(harnesses[0])
PYCODE
python3 release/conformance.py /absolute/path/to/packages/*.tar.gz \
  --browser-proof --process-harness /absolute/path/to/process-test-executable --mount-proof
```

The [machine-level Client ADR](execution-client-machine-model.md)
includes the current directory RPC benchmark.

The macOS packager builds the optimized Server with 16 Cargo codegen units
for the `rustx` package. The partitioning bounds the native runner's single
LLVM-unit workload during the release build.

For the native macOS release check, run the same packager and verifier through
`python3 release/verify_macos.py --out /absolute/path/to/packages`. The
local run needs the Fake Provider fixture initialized with
`uv sync --frozen` in `test-support/fake-provider`. The verifier
checks strict Clippy, compiles the native lib test target, builds the
three archives, and runs the installed process and Client reattachment
cases, including Code Mode through a symlink to the extracted Server and the
missing-worker diagnostic. On GitHub, dispatch
`CI` with `installed_macos=true` for the desired release branch. This job
runs only by explicit dispatch and has its own result and installation
manifests.
