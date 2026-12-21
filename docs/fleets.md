# Group existing Sessions in a Fleet

Open **Fleets** in the Web Console. Enter a name and a positive member limit,
then select **Create Fleet**. The Fleet stays stopped. It does not send messages,
start work, or grant access to another Session.

1. Select **Add session** and choose an existing Root Session. Repeat to add a second member.
2. Expand **Outgoing connections** on the sender. Select **Connect** beside the recipient.
   Add the reverse connection separately if you want both directions.
3. To change capacity, enter a **Member limit** and select **Save limit**.
   Every member counts, including unloaded and disconnected Sessions.
4. Select **Remove member** to release one Session. Review the connections that will disappear.
   Other members keep their connections to each other. Rejoining creates a fresh membership.
5. Select **Disband Fleet** to release all members and delete the topology.
   Sessions keep their files, history, settings, and running work.

Use **Refresh** to see edits from another client. A Session can belong to only
one Fleet in a ProductRoot. Remove it before switching nodes, creating a branch,
archiving its bound Conversation, or deleting the Session. You can still read
history, fork an independent Session, and unload and reopen the bound Conversation.

## App Server commands

Read the roster with `fleet/list` and empty parameters. The `fleets` result includes
each team's ID, revision, name, limit, members, and directed edges. Send `fleet/command`
with a unique `command_id` and a tagged action. For example, to create a team,
send these parameters.

```json
{
  "command": {
    "command_id": "2165b649-1d4e-4402-b45b-0d43b0380771",
    "action": { "kind": "create", "name": "Review", "max_active_members": 2 }
  }
}
```

| Action | Fields |
| --- | --- |
| `create` | `name`, `max_active_members` |
| `join` | `fleet_id`, `session_id`, `conversation_id` of the current unarchived node |
| `remove` | `fleet_id`, `membership_id`, `expected_revision` |
| `set_edge` | `fleet_id`, `expected_revision`, distinct membership IDs `source` and `target`, boolean `enabled` |
| `set_limit` | `fleet_id`, positive `max_active_members` at least as large as the roster |
| `disband` | `fleet_id`, `expected_revision` |

For edge edits, removal, and disband, pass the `revision` you reviewed as `expected_revision`.
If another client edits the team first, refresh and review the changes again.

The `fleet_command` result contains an `outcome` with the Fleet ID and, for
a join, the new membership ID. Read the roster again after a change.
If a reply is lost, resend the same command with the same ID. A JSON-RPC request
ID only correlates the reply. The ProductRoot user shares command IDs across
clients. Reusing an ID for a different action fails. Use a fresh ID for a new
decision after a rejection.

## Commit and recovery

All Fleets under one ProductRoot share `fleet.sqlite3`. A partial unique index
covers active memberships by Session. The Session catalog serializes native
publication with a join. The manager checks residency and retirement under
the registry mutex, then releases that mutex before the SQLite write. A writable
claim checks the stored binding again under catalog protection. The same check
applies on the first claim after restart.

SQLite commits the command receipt and the edit together. Disband deletes the
team, memberships, and edges in that transaction. A crash rolls back the entire
edit or leaves the committed receipt available for replay. No Session cleanup
runs. Receipts survive disband so a retry cannot recreate a deleted Fleet.
