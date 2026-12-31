# One display for 50 tabs

The [browser and client records](visibility.jsonl) use the [#779 drivers](README.md).
Chrome visited 50 seeded conversations twice. All 100 visits reached the
selected title, editable composer and expected history. Rapid visits can
move on before the display finishes attaching. Each sample below includes
a one-second settling interval and a garbage collection.

| Sample | Saved tabs | Display attachments | Loaded runtimes | Used JS heap in bytes |
| --- | ---: | ---: | ---: | ---: |
| [Baseline](baseline.md) after the first pass | 38 | 32 | 45 | 37,117,408 |
| First pass | 50 | 1 | 50 | 34,360,212 |
| First reconnect | 50 | 1 | 50 | 30,860,748 |
| Second pass | 50 | 1 | 50 | 34,586,316 |
| Second reconnect | 50 | 1 | 50 | 30,860,564 |
| Idle after restoring one tab | 1 | 1 | 50 | 27,934,888 |
| Idle after restoring five | 5 | 1 | 50 | 27,880,776 |
| Idle after restoring 20 | 20 | 1 | 50 | 27,931,976 |
| Idle after restoring 50 | 50 | 1 | 50 | 27,860,108 |

The baseline lost tabs at every restore size above one. It recorded six
attachment capacity errors and six unavailable Thread reads. The revised
run recorded zero RPC errors, zero lost tabs and zero delivery failures.
The clients made 68 batched status reads and zero `thread/read` requests.
Each reconnect added one resume and one status read. The four one-second
idle windows added no requests. The observed heap spread across restores
was 74,780 bytes. A single run cannot resolve a per-tab heap slope.

All visits fell within the default five-minute idle grace. The 50 loaded
runtimes include detached work. The native `residency_policy` suite checks
the deadline against attachment, activity, inbound and operation ownership.
The 32-display limit is unchanged.

The Web fixture visits 1, 5, 20 and 50 tabs with idle work, unread completions
and a lost detach acknowledgement. At 50 tabs each case records 49 releases,
one held display and one resume on reconnect. The TUI
[focus test](../../../tui/test/session-focus.test.ts) visits 50 running
sessions. Each settled visit leaves one display, one close listener and one
callback listener. Disconnect removes both listeners.
