# Local development

Use Node 24+, the pinned pnpm (Corepack), and the repository's Rust toolchain.
The native runtime currently supports Unix (Linux/macOS; use WSL on Windows).
Install libclang 9 or newer before building: `sudo apt install libclang-dev`
on Debian/Ubuntu, or `brew install llvm` and
`export LIBCLANG_PATH="$(brew --prefix llvm)/lib"` on macOS.
The bundled SQLite build uses rusqlite's safe preupdate-hook bindings to
invalidate native selection certificates on same-transaction mutations;
[bindgen requires libclang](https://rust-lang.github.io/rust-bindgen/requirements.html).
From the repository root:

```sh
cargo build --workspace --bins
pnpm --dir dev install --frozen-lockfile
pnpm --dir tui install --frozen-lockfile
pnpm --dir protocol/app-server install --frozen-lockfile
pnpm --dir web-console install --frozen-lockfile
```

Configure rustX through its native configuration commands and
[launch contract](docs/launch-configuration.md). The launcher never reads user
configuration or provider/MCP credentials, or merges configuration.
Build explicitly after native changes; the launcher never builds implicitly.
`--binary /absolute/path/rustx` selects another executable. Missing binaries produce
an actionable error before any process starts. For the combined Web and TUI
compositions, `bash-supervisor`,
`interactive-supervisor` and `workflow-renderer` must be executable beside the resolved `rustx` binary;
`cargo build --workspace --bins` builds them together. The supervisor helpers are the
independently buildable `rustx-process-supervisor` package
(`cargo build -p rustx-process-supervisor --bins --locked`): it owns the
physical process-supervision halves (dedicated `bash-supervisor` and
`interactive-supervisor` binaries plus their shared supervised-unit core,
the `waitid` adapter, and the child-subreaper prerequisite) without a
dependency on the Agent runtime. The Execution Client runs the physical
driver for Agent Bash and App Server `command/exec`. The Server owns
Agent admission and canonical settlement. A standalone Server needs no
siblings to start. `cargo build -p rustx --bin rustx --locked` is sufficient
to run `rustx app-server` and list cold Sessions without mounting their
Workspaces. Native paths/values pass through unchanged; native parsers own validation.
User configuration and runtime-root bindings require absolute paths. Use an
absolute Workspace path too (pnpm runs scripts in `dev/`).
`--config` rebinds only the User document; User resources stay at `~/rustx/.agents`.

## Canonical commands

**App Server** — real native process, with source bindings passed through:

```sh
pnpm --dir dev app-server -- \
  --config /absolute/path/rustx.toml \
  --runtime-root /absolute/path/runtime
```

This defaults to `--listen stdio`, with owned pipes and unmodified protocol stdout.
Launcher stdin EOF is an owner shutdown request: the launcher explicitly requests
native shutdown and waits for settlement (exit 0 if EOF wins). For an external
WebSocket client, pass native `--listen ws://127.0.0.1:8080 --token-file /private/token`.
In explicit WebSocket mode, stdin is not the ownership lifetime; process signals
and child exit govern launcher lifetime. Exact `app-server -- --help` delegates
to native help without adding transport arguments. The native parser validates
these arguments and the native exit status propagates.
For headless/integration use without pnpm, use `target/debug/rustx app-server`
with an explicit native transport; see [App Server](docs/app-server-protocol.md).

**Local Execution Client composition** — explicit opt-in, never a default:

```sh
cargo build --locked -p rustx --bin rustx
cargo build --locked -p rustx-process-supervisor --bins
cargo build --locked -p rustx-execution-client --bin rustx-execution-client
target/debug/rustx app-server \
  --runtime-root /absolute/path/runtime \
  --listen stdio \
  --local-execution-session ses_01900000-0000-7000-8000-000000000001 \
  --local-execution-workspace /authorized/workspace
```

These flags launch exactly one Client for the named Session. Supplying only
`--local-execution-workspace` first enrolls a minimal Session under a
configured environment root. Bare `app-server` discovers and spawns
nothing. The authorized Workspace path is validated lexically and must match
the Session's reserved binding byte for byte. The Client executable is the
`rustx-execution-client` built beside the `rustx` binary. Trusted `HOME`,
`PATH` and `XDG_DATA_HOME` are inherited for Client runtime discovery.
The Client receives the binding file and Workspace, starts in `/`, and
has no access to the App Server protocol pipes.

Linux local composition requires `/usr/bin/bwrap` and a host policy that
allows its user and PID namespace setup. On Ubuntu, load the distribution's
Bubblewrap AppArmor profile and retain the system-wide namespace restriction.
The sibling supervisor owns the original namespace through a private lease.
The Server requires its independent settlement receipt before readmitting a
Session after an unclean exit.

**Remote WebSocket composition** — explicit opt-in, operator-provisioned
Client:

```sh
rustx app-server \
  --runtime-root /absolute/path/runtime \
  --listen stdio \
  --execution-session ses_01900000-0000-7000-8000-000000000001 \
  --execution-ws-listen 127.0.0.1:0 \
  --execution-bootstrap-out /private/dir/bootstrap
# A wildcard --execution-ws-listen (0.0.0.0:0 or [::]:0) requires
# --execution-advertise-ip <IP>: the address Clients dial and the
# certificate IP SAN.
# Optionally add --execution-public-url wss://IP:PORT/execution/v10 when a
# trusted ingress terminates TLS and forwards to the listener.

# On the Client host, out of band:
rustx-execution-client --binding-file /private/dir/bootstrap \
  --workspace /independently/trusted/workspace \
  [--tls-ca-file /private/dir/ca.pem]
```

The three `--execution-*` flags conflict with `--local-execution-*` and
never launch a Client; the workspace is resolved only from the Session's
trusted catalog. `--execution-ws-listen` accepts any numeric `IP:PORT`.
A direct binding advertises the listen IP by default, or
`--execution-advertise-ip` for a wildcard listener, and publishes a `wss`
URL and its own certificate in the `0600` bundle. The Client uses that
certificate as its only trust anchor. With `--execution-public-url`, the
operator provides and secures the ingress and its cleartext hop to the
listener; `--execution-advertise-ip` conflicts with it. The Client may use
`--tls-ca-file` for that ingress. It validates the numeric IP and the
exact `/execution/v10` path and completes TLS before sending a credential.


**TUI** — existing TUI composition root and `AppServerHost.spawnLocal`:

```sh
pnpm --dir dev tui -- \
  --config /absolute/path/rustx.toml \
  --workspace /absolute/path/workspace
```

TUI arguments pass through to its own parser. `--workspace` supplies the Session's
initial cwd through `session/create`; native `SessionPersistentState.cwd` remains
its durable authority. `--runtime-root`, `--model`, `--resume`, and other documented
[TUI options](tui/README.md) remain available. The TUI owns and reaps its stdio
App Server child. Direct `pnpm --dir tui start --connect ...` serves the distinct
case of attaching to an externally owned App Server.

**Web** — complete normal local composition:

```sh
pnpm --dir dev web -- \
  --config /absolute/path/rustx.toml \
  --runtime-root /absolute/path/runtime \
  --workspace /absolute/path/workspace \
  --workspace /absolute/path/another-workspace
```

At least one explicit absolute Workspace root is required. By default, the Web
launcher passes each canonical root to the App Server for local Session execution.
New and resumed Sessions in those Workspaces use the sibling `rustx-execution-client`
for filesystem and shell tools. An explicit native execution binding selects its own scope.
The launcher starts the
real App Server on `ws://127.0.0.1:7218`, waits for its bound-listener announcement,
and starts the normal Vite carrier on `http://127.0.0.1:7217` with one ephemeral
Product Host configuration. The WebUI carrier relays the App Server WebSocket,
the upload capability socket and archive capability GET/HEAD at the same origin,
so the browser reaches the web assets and every App Server transfer through port
7217. Ports and bind addresses come from the service table in
`dev/src/arguments.ts`; `--app-server-port <N>`, `--port <N>`, `--host <IP>` and
`--app-server-host <IP>` override them, and `0` asks the OS for a free ephemeral
port. Both hosts default to `127.0.0.1`; a non-loopback bind is plaintext and
prints a warning. A wildcard bind also prints one startup URL per non-internal
interface address. A busy port fails startup with one actionable line naming the
conflicting address and both ways out; the launcher never shifts to another port.
Vite binds with `strictPort` and reports readiness through IPC only after
`listen()` completes. There are no readiness sleeps or port reservations.
The launcher prints one authenticated startup URL and opens the default browser.
The browser exchanges its launch credential for a random, origin-scoped session
proof stored only in sessionStorage. A resource-free, no-store exchange page uses
`location.replace('/')` before application resources load. The proof explicitly
authenticates same-origin bootstrap and Product Host APIs; no auth Cookie is used.
The clean-root app automatically connects to the exact native App Server. Reload
repeats authenticated bootstrap without credential entry. Use `--no-open` to print
the URL without opening a browser; SSH launches also suppress automatic opening.
When reaching the machine over SSH, forward the WebUI port; the carrier relays
the App Server WebSocket, upload sockets and archive downloads at the same
origin: `ssh -L 7217:127.0.0.1:7217 <host>`. Port 7218 stays loopback for the
Product Host and direct clients such as `rustx tui --connect`. The WebUI accepts
a Host header only when it is an IP literal for the listening socket (or
`localhost` on loopback); DNS names are refused. An Origin, when present, must be
`http:` or `https:` and name that Host's authority, so a TLS-terminating proxy
that preserves the IP-literal Host works. For access from untrusted networks, use
SSH forwarding or such a proxy.
Browser opener failure leaves the composition running and points to the printed URL.
The opener receives only a bounded desktop environment, never provider/MCP credentials.
It observes OS handoff, not browser lifetime. Only Windows waits for the short-lived
PowerShell launcher; Linux/macOS/WSL return after `open()` accepts the URL.
App Server credentials never appear in the URL or browser persistent storage.
Authenticated bootstrap also supplies a distinct Delivery Access credential for
temporary-question results. The app keeps both native credentials in page memory;
reconnect reuses them and reload obtains them again from authenticated bootstrap.

For the minimal local launch, use:

```sh
pnpm --dir dev web -- --workspace /absolute/path/to/project
```

Externally managed App Servers use **Settings → Connection → Remote App Server**.
Select Remote explicitly and enter its endpoint and transport token there. Failed
local startup never chooses Remote; failed Remote never chooses Local. Remote
attachment grants no Product Host filesystem authority. See [connection security](web-console/CONNECTION.md).

The Product Host owns Workspace navigation and registration. **Add Workspace**
in the sidebar or Composer lists only operator-configured roots. To browse
descendants, give the App Server corresponding `app_server.environment_roots`.
The launcher enables the private, loopback-only Workspace picker over the
Product Host credential. Each query admits a minimal Session on the sibling
Execution Client. It verifies the Client directory revision before registering
a folder and settles the Client before responding. Closing the dialog cancels
the query. Browsing opens no Agent, provider or Managed Python runtime.

Dev Host registrations, names, order and the manually selected Workspace persist
in `$XDG_STATE_HOME/rustx/web/<profile>/workspaces.json` (defaulting to
`~/.local/state`). The profile hashes the canonical Workspace root set and opaque
forwarded native arguments; location handles hash canonical root paths. Restarting
with the same launch profile preserves registration identity even when native/Web
ports or CLI root order change. The browser remembers an accepted selection
immediately, while the Host persists it independently of the browser origin and
before any message is sent. Folder registrations also retain the selected
directory's filesystem identity across Host restarts.

## Ownership and shutdown

`dev/src/launcher.ts` is the sole development composition owner. It owns direct
native/TUI/carrier processes, sequencing, readiness, and its `rustx-dev-*` scratch
root. `web-console/scripts/dev-carrier.ts` adapts Vite's listening/close APIs to
owner IPC; it never starts an App Server or supplies a second composition.

The first terminal cause synchronously fences every subsequent spawn and scratch
allocation. SIGINT, SIGHUP, SIGTERM, stdio owner EOF, startup failures and unexpected
child exits converge on the same settlement promise. Cleanup stops and waits for all children before
removing scratch, then reports one exit status. Direct executables avoid package
manager grandchildren. Each child gets an owned process group; graceful native
shutdown or carrier/TUI IPC comes first, followed by bounded escalation for a stuck
group. Native runtime/tool settlement remains native-owned.

The process owner also observes process-group disappearance after escalation;
delivering a kill signal alone is not treated as settlement.

Scratch contains separate random transport, Product Host and Delivery Access tokens
(0600), one Host config (0600), a private Web bootstrap config (0600, referencing the
transport and Delivery Access token files), beneath a private temporary directory
(0700). User configuration, runtime roots, Workspace files and persistent Host metadata
are never launcher scratch and are never removed. Launcher SIGINT/SIGHUP/SIGTERM
return 130/129/143;
the TUI retains its own raw-key Ctrl+C behavior and ordinary clean exit status.
A native standalone/TUI exit preserves its status. A Web child exiting unexpectedly,
even successfully, ends the composition with a failure status.

## Focused component work and acceptance fixtures

- `pnpm --dir web-console dev` and `preview` serve only the Web component, for
  focused presentation work or attachment to an independently managed Host/runtime.
  They do not compose a local runtime. Normal local work uses `pnpm --dir dev web`.
- [Strict Web dogfooding](web-console/DOGFOODING.md) and `pnpm --dir web-console
  test:e2e` are acceptance fixtures. Their fake providers, scripted scenarios,
  isolated CFG3 sources and test Workspaces remain fixture-only. The normal launcher imports
  none of these. Both reuse only the bounded native listener-announcement parser;
  fixture lifecycle and provider assertions stay fixture-owned. The browser suite also exercises the real development launcher
  without fake providers or a Workspace Host proxy.
- `protocol/app-server` owns protocol generation/checking only. Launchers do not
  change protocol semantics or generated files.

## Validation

```sh
pnpm --dir dev typecheck
pnpm --dir dev test
pnpm --dir tui typecheck
pnpm --dir tui test
pnpm --dir web-console typecheck
pnpm --dir web-console test
pnpm --dir web-console build
pnpm --dir web-console exec playwright test dev-launcher.spec.ts
```

The dev package runs directly under Node type stripping and has no build artifact.
Launcher tests use controlled readiness/reap promises and real process handshakes;
they prove terminal races without sleep-based coordination. See
[CI](.github/workflows/ci.yml) and [native test guide](tests/README.md) for the full
Rust, provider-emulator, browser acceptance, formatting and Clippy gates.
