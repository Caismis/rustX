# HTTP MCP sign-in

In **MCP servers**, open **Connection settings** or create a server. Choose
**URL** and select an authentication method.

- **None** sends no automatic Authorization header.
- **Bearer token** accepts a token without the Bearer prefix or an environment
  variable reference such as `$MCP_TOKEN`. The Server adds the prefix. Workspace
  variables still require explicit Client grants. The password field masks
  pasted tokens. After saving, the editor shows a placeholder and the JSON
  view contains only a reference. Enter a new token to replace it or select
  **None** and save to remove it. Changing the server URL requires a new token.
  The Server stores tokens in its private credentials file described below.
  Connections with stored tokens cannot be copied or moved across scopes.
- **OAuth** lets you sign in after saving the server. New OAuth servers
  open directly in **Connection settings**. Under **Account**, choose
  **Connect and authorize**. If the browser blocks the popup, use **Open
  sign-in page**. The form asks for a public client ID if registration is
  unavailable. Enter specific scopes only when needed.

Use the account menu to reauthorize or disconnect. Canceling a sign-in
leaves an earlier grant intact. Disconnect
removes the local grant first and tries to revoke the refresh and access tokens
when the provider advertises a revocation endpoint on the token endpoint's
origin. If revocation could not be confirmed, remove access at the provider.

## Additional permissions

If an operation fails with HTTP 403 and a Bearer `insufficient_scope`
challenge, reopen **Connection settings** in the Console. Under **Account**,
review the combined list of existing and requested permissions. Choose
**Account actions → Reauthorize** only if you want to grant that access.
Leave the client ID blank to keep the same registration. You can enter a
different public client ID or add scopes. Canceling keeps the existing grant.
If the requested permissions change during sign-in, reopen the settings
and review them again. The Server checks the previous issuer, authorization
and token endpoints and rejects a partial grant. After authorizing, check the remote outcome before deciding
whether to retry the operation. rustX never resends it automatically.

Only a challenge with valid scope names for the current account token
creates this suggestion. The Server ignores challenge descriptions and
metadata URLs. Other HTTP 403 responses do not trigger sign-in or refresh.
The same recovery applies to calls initiated from the terminal.

## Client registration

An explicit public client ID takes priority. Otherwise rustX uses dynamic
registration when the provider advertises a registration endpoint. This
registers the exact loopback callback without requiring the provider to
fetch a hosted document. If only `client_id_metadata_document_supported`
is advertised, rustX uses
[its public client metadata](https://caismis.github.io/rustX/oauth/client.json)
as the client ID. This requires the document to be publicly available.
If neither is available, supply a public client ID from the provider.
If the provider advertises token endpoint authentication methods, it must
include `none` for public clients.

For maintainers, select **GitHub Actions** as the repository's Pages source.
The OAuth Pages workflow publishes only `pages/` on relevant pushes to
`main` or manual runs from that branch. Verify the public JSON URL returns
the exact same `client_id`. The native callback uses the declared loopback
host and path with a dynamically assigned port. Pages never receives a
callback, authorization code or token.

## Browser on another machine

Use an authenticated, encrypted connection to the Console. The Server binds a
random port on its own IPv4 loopback interface for up to three minutes. Keep
the editor open. If the browser lands on an unreachable loopback address, copy
the **entire** address into **Signing in on another device?** and finish sign-in.
Do not send that address to anyone or put it in a ticket. No inbound port,
public callback service or desktop on the Server is needed.

The Server uses rmcp for discovery, client registration, PKCE, issuer
validation, code exchange and refresh. The pasted callback
must match the active connection, grant, flow, exact loopback URI and state.
Closing the Console connection cancels the pending exchange. Reconnect and
start again. The Console sees a login URL and status, never the OAuth tokens.
Use a fixed HTTPS resource URL without variable interpolation. A User definition
may also use HTTP on 127.0.0.1 for local development. Providers must permit
loopback redirects with a dynamic port. Client secrets are not entered in the UI.

## Authority and persistence

The Server's captured home selects `~/rustx/credentials/mcp-auth.json`.
Changing the launch directory, config file or runtime root does not redirect
the store. Keep this directory on a persistent local volume in containers.
The file holds plaintext credentials, token timing, registration and provider
metadata. Do not include it in configuration exports, logs or workspace sync.

A User entry is shared by already authorized workspaces. A Workspace entry
also binds the Server registration, environment, canonical directory and
filesystem identity. Remote entries additionally bind the admitted Client
instance. Reconnecting the same admission keeps the grant. A new remote
bootstrap, including a fresh pairing after restart, requires sign-in again.
The Server child process receives its selected bindings and trusted runtime
identity through private IPC. The Execution Client never receives OAuth tokens.

An entry also requires the exact URL, MCP name and a fresh reference. The
reference in `mcp.toml` alone cannot retrieve credentials. Copy and move
create new references. Saving a description or tool policy preserves access.
Deleting, moving away or replacing a connection in the editor retires the old
entry. Direct filesystem edits bypass retirement. Disconnect before editing
files or removing a workspace. Local removal cannot invalidate an HTTP
request already sent or undo a provider-side grant.

Starting a sign-in supersedes any earlier attempt on that Console connection,
even while provider discovery is running. Before discovery the Server records
a random revision for the account if one does not already exist. A successful
sign-in replaces the revision. Disconnecting or removing the definition deletes
it along with the credentials, so an old callback cannot restore access.

The first byte of the account hash selects one of 256 file locks, created on
demand and reused across processes. Refresh and token rotation hold that lock.
Accounts that share a lock wait for one another. A separate short-lived lock
protects updates to the shared document. Removing or replacing a configuration
uses only this document lock. A refresh checks its original account revision
under the same lock before writing, so deletion can finish while the provider
is responding and the retired credentials stay deleted. The transport looks up credentials on each
request and marks a rejected token for refresh without replaying a tool call.
A rejected refresh requires sign-in again. If the Server exits between provider
rotation and durable publication, the previous refresh token may no longer
work. Reauthorize in that case.

## Operations and trust boundary

On Linux and macOS the Server checks ownership and refuses symlinks when
opening the home and rustx directories. It does not restrict their modes or
change existing permissions. For example, 0775 is accepted for ~/rustx.
Other writers of the parent directory may rename or remove the credentials
directory, so share write access only with trusted users. The credentials
directory must be 0700 and its regular, single-link files 0600. Inspect ownership
and any sharing requirements before changing permissions. Refuse symlinks.
The writer syncs the staged file, renames it within the directory and syncs
the directory. The next open removes an abandoned staging file under lock.
Use a filesystem supporting advisory locks and atomic rename.

If access fails, check the Server account, ownership, modes, free space and
volume mount. A malformed document is never silently overwritten. Stop Server
processes, quarantine the damaged file privately and restore a known good backup
or sign in again. Revoke old access at the provider if necessary.

These permissions protect against other OS users. Native file tools accept
absolute paths, and shell commands can read files accessible to their account.
A local Execution Client or MCP process running as the Server user can read
the file. For untrusted execution, use a separate OS identity or host and keep
the credentials volume out of its mounts. A workspace path alone provides no
process isolation. Only connect to trusted MCP services. Literal token redaction
cannot prevent a malicious peer from encoding data in tool output.
