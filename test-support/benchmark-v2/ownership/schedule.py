from pathlib import Path

HERE = Path(__file__).resolve().parent


def instrument(src, case, port, witness):
    runtime = src / "src/runtime"
    if case == "reconcile":
        gate = "BEFORE_WRITE"
        path = runtime / "workflow/scheduled/executor.rs"
        marker = "self.mailbox.schedule_operation("
        hook = f"crate::runtime::conversation_runtime::{gate}.get().unwrap().enter();\n            {marker}"
        if not port:
            witness = (HERE / "historical.rs").read_text() + witness.replace(
                "(0, 64)", "(0, 64), &crate::runtime::types::SystemClock"
            )
    else:
        gate = "AFTER_JOIN"
        path = runtime / "conversation_runtime/drain.rs"
        marker = "tail.completion.notify.notify_waiters();"
        hook = f"{marker}\n                super::{gate}.get().unwrap().enter();"
        if not port:
            witness = witness.replace("seed_manual_compaction_history(runtime);", "").replace(
                "admit_compaction(None, None)", "admit_compaction(None)"
            )
    with (runtime / "conversation_runtime.rs").open("a") as out:
        out.write(
            f"\n#[cfg(test)]\npub(crate) static {gate}: std::sync::OnceLock<Arc<probe::Gate>> = std::sync::OnceLock::new();\n"
        )
    text = path.read_text()
    assert text.count(marker) == 1
    path.write_text(text.replace(marker, hook))
    return witness
