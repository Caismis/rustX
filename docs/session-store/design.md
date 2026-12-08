# Session store: one SQLite file per Session

Status: synthesized design, signed off by the operator on 2026-12-05. Candidate designs, grounding
and the version inventory live next to this file.

## Goal

rustX stores each Conversation, fork node and child agent in its own `conversation.sqlite` with 72 tables. A text turn
makes 7 commits in the store fixture and a one-tool turn makes 13. pi durable keeps one store per Session with generic
records and makes 4 and 11. This design moves rustX to `sessions/<sid>/store.sqlite` with pi's record families, stores
no format version, and cuts commits per turn below pi's.

## Synthesis decision

Base: candidate 2 (`candidates/design-2-claude-opus-5-5.md`). Grafted from candidate 1
(`candidates/design-1-gpt-6.2-astra.md`): artifacts keep a whole-file seal, and request start stays durable before the
provider call. Operator decisions override both candidates on forks: `/fork` keeps creating a separate Session by
copying the selected history into the new Session's file, `/clone` is removed because `/fork` does the same job, and
only `/tree` nodes inside one Session are pointer forks.

Candidate 2 wins on three structural points.

- The runtime event journal becomes the `entries` table, keyed `(conversation_id, position)`. `RuntimeEventEnvelope`
  sequences stay gap-free on the wire, so App Server, Runtime Client, TUI and Web Console keep their event contract.
  Candidate 1 re-expresses all 67 event variants as tasks, entries and documents, which rewrites every observer.
- Each Conversation has one writer, enforced by an exclusive lease file. Positions are allocated in memory, so there
  is no shared `next_seq` row. Child processes open the same file under their own lease and keep running if the parent
  dies. Candidate 1 routes every child write through a parent IPC codec.
- Six tables and eight indexes. A text turn writes about 10 index entries instead of 58 in `events` alone.

## Schema

`conversations`, `entries`, `submissions`, `tasks`, `documents`, `document_revisions`. DDL is in candidate 2,
section "DDL". It runs as `CREATE ... IF NOT EXISTS` on every open. WAL, `synchronous=NORMAL`, `foreign_keys=ON`,
default page size. No version row, shape check or file identity binding.

Tree nodes are pointer forks: a row with `parent_id` and `parent_through`. A fork's positions start after
`parent_through`, and one recursive query reads the chain. Child agents are rows with `owner_id`.

## Writer

One writer thread per Session file per process. Conversation writers send batches over a channel. The thread drains
up to 256 queued batches into one `BEGIN IMMEDIATE` transaction, one savepoint per batch, then replies in admission
order. A SQL error poisons the Session store, as in pi. Live partials and tool progress are held in memory, published
to watchers every 100 ms and stored with the next commit or after `PERSIST_WITHIN` (1 s), as pi does.

## Commits per turn

| Turn | rustX fixture today | pi durable | This design |
|---|---:|---:|---:|
| Text | 7 (production Agent Loop: 9) | 4 | 3 |
| One tool | 13 (production Agent Loop: 25) | 11 | 6 |

Text: accept and adopt input with attempt and turn start; request start before the provider call; settlement.
One tool: accept; request start; settlement with tool start; tool result with next turn start; request start;
settlement.

## Guarantees dropped

Candidate 2 lists 15 with replacements. The ones that change user-visible behavior:

1. Model requests are rebuilt from entries, not stored as sent bytes.
2. The publication audit trail (P<U<C frame log, proposals) is gone; only the settled message remains.
3. A crash can lose up to 1 s of streamed output that clients saw (today 100 ms).
4. Intermediate tool progress values are not stored.
5. A tree node needs its parent rows. A node with descendants is retired as a tombstone, not deleted.
6. Conversation ids are no longer reserved forever; UUIDv7 and the primary key replace the marker files.
7. Reads decode whole entries instead of 64 KiB slices; content-addressed dedup of tool catalogs is gone.

## Landing sequence

Each unit leaves the product working end to end and lands as its own commit on `pi-durable-store`.

| Unit | Change | Check |
|---|---|---|
| L1 | Remove on-disk version gates | Done in `e96ae0dbd` |
| L0 | Commit-counter test over the real Agent Loop, recording today's counts | Test asserts current numbers |
| L2 | Delete the 29 derived index tables and readiness commits | L0 counts drop; observation suites pass |
| L3 | Fuse commits and add held state, still one file per Conversation | L0 asserts 3 and 6 |
| L4 | Reshape each domain onto the six generic tables | Domain suites pass on new tables |
| L5 | One file per Session, group-commit writer, leases; children open the same file | One `store.sqlite` per Session with forks and children |
| L6 | Pointer tree nodes; `/fork` copies into a new Session file; remove `/clone`; delete remap, seed and inherited tables | Tree, fork and deletion suites |

## Operator decisions (2026-12-05)

1. Request start is durable before the provider call.
2. `/fork` creates a separate Session; `/clone` is removed.
3. The seven dropped guarantees are accepted.
4. Units L0 to L6 run autonomously, each verified, committed and pushed.
5. Durability matches pi durable. Everything beyond that is kept as light as possible: when a rustX guarantee exceeds
   pi's, delete it rather than port it.
6. The inbox follows pi durable: input accepted while busy is stored once as a queued submission and placed into
   the conversation inside the next request-start or settlement commit, never by a standalone adopt commit.
7. User-visible UI features are removed only after the operator approves each one from a list naming where it appears
   in the Web Console and TUI.
8. Development and review subagents do not use Claude-family models; use `magpie/group/pro` and retry once on error.
9. The trajectory view keeps complete UI and UX parity with `../deepseek-harness/packages/client/ui-trajectory`,
   from which it was ported. Storage must keep whatever data that view shows, including each tool call's schema at
   call time and request inspection.
10. UI decisions (see `ui-impact.md`): an interrupted response keeps its last committed partial as an aborted assistant
    entry, as pi's `convertPartial` does, and the publication audit store goes; the itemized historical projection
    (`/context projection`) is removed; original-content reads decode whole entries; paging uses one seq/ordinal bound;
    the export archive keeps conversation, messages, tool results, attachments and whatever the trajectory keeps.
11. Trajectory storage: events stay entries; each model request stores one frozen request document (options,
    selected input, context order, references to its system prompt and tool catalog); the system prompt and the tool
    catalog are documents stored once per change. All derived request/trace index tables go. The ten parity gaps in
    `trajectory-parity.md` section 3 are closed in the same effort, each with the lightest implementation: provider id,
    max retries and cache-write tokens as request/usage fields; server-side search over stored entries; live partials
    and first-token time from the in-memory live state; live raw tool result as a watch without storage; nested call
    schemas from the owning request's catalog; system and context rows at their event position; full request options.
