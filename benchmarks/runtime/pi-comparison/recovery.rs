// From benchmarks/runtime/pi-comparison with Node 26 and a built Pi checkout:
// rustc --edition 2024 recovery.rs -o /tmp/recovery && timeout 30 /tmp/recovery /path/to/pi
#[allow(dead_code, unused_attributes)]
#[path = "../../../crates/rustx-kernel/src/lib.rs"]
mod kernel;

use kernel::{ToolAction, Wake, model_interruption, tool_recovery, wake};
use std::{env, path::Path, process::Command};

fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

fn main() {
    let pi = env::args().nth(1).expect("Pi checkout");
    let pi = Path::new(&pi).canonicalize().unwrap();
    assert_eq!(
        run(Command::new("git")
            .current_dir(&pi)
            .args(["rev-parse", "HEAD"]))
        .trim(),
        "d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb"
    );
    // Poll and cancel exercise only the kernel on the Rust side. No adapter handle.
    let trace = run(Command::new("node")
        .args(["--conditions=source", "recovery.mjs"])
        .arg(&pi));
    assert_eq!(trace.lines().count(), 6);
    for line in trace.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let action = model_interruption(
            fields[0].parse().unwrap(),
            fields[1].parse().unwrap(),
            fields[2].parse().unwrap(),
        );
        assert_eq!(fields[3], format!("{action:?}"));
        println!("{line}");
    }

    let test_dir = pi.join("apps/roam/plugins/harness/test");
    let tests = run(Command::new("node")
        .args([
            "--conditions=source",
            "--test",
            "--test-reporter=tap",
            "--test-name-pattern=resumes: finished calls|a due sleep waits",
        ])
        .arg(test_dir.join("codemode.test.ts"))
        .arg(test_dir.join("runtime.test.ts")));
    assert!(tests.lines().any(|line| line == "# pass 2"), "{tests}");
    assert_eq!(tool_recovery(true, false, false, true), ToolAction::Reuse);
    assert_eq!(
        tool_recovery(false, false, false, true),
        ToolAction::Interrupt
    );
    assert_eq!(tool_recovery(false, true, true, true), ToolAction::Replay);
    assert_eq!(wake(false, false, Some(300), 0), Wake::SleepUntil(300));
    assert_eq!(wake(false, false, Some(300), 500), Wake::Run);
    println!("Roam reload and deadline cases passed");
}
