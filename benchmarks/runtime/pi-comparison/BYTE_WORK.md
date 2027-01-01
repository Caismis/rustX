# Necessary byte probes

Run on Linux with writable /proc/PID/clear_refs, the run.py dependencies and two
matching release profiles. Each JSON line checks one fresh stdio App Server,
workspace and session with one synthetic ASCII prompt sent to a loopback model.

    python3 benchmarks/runtime/pi-comparison/byte_work.py /path/to/108/rustx /path/to/109/rustx --pairs 2 --sizes 4096 65536 > pairs.jsonl

Pairs alternate AB and BA. Compare like sizes and operations. Times are cumulative
from each operation start. peak_kib is App Server VmHWM reset immediately before
the operation, including resident baseline and excluding provider and driver.

* Input measures turn ACK, full request arrival (including selection,
  serialization and transport together), and observed completion in history
  (100 ms polling granularity). request_bytes counts the HTTP body.
* Fork measures ACK and first completed child history. input_bytes is verified
  logical prompt length retained, independent of physical storage. An untimed
  child export checks full text because history can return references.
* Export measures preparation, first HTTP body byte and complete ZIP download
  on the original alone. archive_bytes counts compressed bytes. Verify CRCs,
  manifest, full prompt, answer and presence of request records.

This single-turn text workload excludes attachments, tools, branch resets and
source deletion. Keep separate dependency and lifecycle tests for those cases.
