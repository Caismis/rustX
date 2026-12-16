//! Kill an admitted script with a real provider and one observable Write.
use super::{
    child,
    harness::{Lab, runtime_json},
};
use crate::boundary_suites::common::provider_emulator::ProviderEmulator;
use crate::events::types::RuntimeEvent;
use crate::message::types::MessageBlock;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn script_receipts_survive_process_death() {
    for (gate, written) in [
        ("after:script_admission", false),
        ("after:script_issued", false),
        ("after:script_ready", true),
        ("after:script_delivery", true),
        ("after:script_candidate", true),
        ("after:append_canonical_batch", true),
    ] {
        let Some(emulator) = ProviderEmulator::start("script_recovery").await else {
            return;
        };
        let lab = kill_script(&emulator, gate);
        let effect = lab.workspace().join("effect");
        assert_eq!(effect.exists(), written, "{gate}");
        if written {
            assert_eq!(std::fs::read_to_string(&effect).unwrap(), "written");
            std::fs::rename(&effect, lab.workspace().join("original")).unwrap();
        }
        assert_eq!(emulator.requests().await.len(), 1, "{gate}");
        if gate == "after:script_ready" {
            let mut second = lab.spawn(child::SCRIPT_RESUME, Some("after:script_delivery"));
            second.wait_reached("after:script_delivery");
            second.sigkill();
            assert!(!effect.exists());
            assert_eq!(emulator.requests().await.len(), 1);
        }
        let mut resumed = lab.spawn(child::SCRIPT_RESUME, None);
        resumed.wait_note("settled");
        resumed.sigkill();
        assert_eq!(effect.exists(), !written, "{gate}");
        let durable = lab.durable();
        let snapshot = durable.store().code_mode_store().unwrap();
        assert_eq!(snapshot.values["receipt"], 1, "{gate}");
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::ToolExecutionStarted { .. })),
            1,
            "{gate}"
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::ToolExecutionCompleted { .. })),
            1,
            "{gate}"
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptStarted { .. })),
            1,
            "{gate}"
        );
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptCompleted { .. })),
            1,
            "{gate}"
        );
        assert_eq!(
            durable
                .canonical()
                .iter()
                .filter(|b| matches!(b, MessageBlock::Tool(_)))
                .count(),
            1,
            "{gate}"
        );
        assert_eq!(emulator.requests().await.len(), 2, "{gate}");
        if matches!(
            gate,
            "after:script_candidate" | "after:append_canonical_batch"
        ) {
            assert_eq!(
                std::fs::read_to_string(lab.workspace().join("hook-count")).unwrap(),
                "pre\npost\n"
            );
        }
        emulator.finish().await;
    }
}

fn kill_script(emulator: &ProviderEmulator, gate: &str) -> Lab {
    let lab = Lab::new();
    let mut doc: toml::Value = toml::from_str(&runtime_json(false, false)).unwrap();
    doc["providers"]["fixture"]["base_url"] = emulator.openai_base_url().into();
    doc["agent"]["tools"] = toml::Value::try_from(
        serde_json::json!({"mode":"code_only","native":{"write":"code_mode"}}),
    )
    .unwrap();
    doc["agent"]["agents"] = toml::Value::Array(vec![]);
    crate::launch_fixture::write_document(
        &lab.root().join("rustx.toml"),
        &toml::to_string_pretty(&doc).unwrap(),
    );
    if matches!(
        gate,
        "after:script_candidate" | "after:append_canonical_batch"
    ) {
        use std::io::Write as _;
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(lab.root().join("rustx.toml"))
            .unwrap();
        config.write_all(br#"
[[hooks]]
id = "admit"
phase = "pre_tool_use"
deadline_seconds = 10
[hooks.handler]
type = "command"
argv = ["/bin/sh", "-c", """cat >/dev/null && echo pre >> hook-count && printf '%s' '{"version":1,"result":{"decision":"allow"}}'"""]
[[hooks]]
id = "observe"
phase = "post_tool_use"
deadline_seconds = 10
[hooks.handler]
type = "command"
argv = ["/bin/sh", "-c", """cat >/dev/null && echo post >> hook-count && printf '%s' '{"version":1,"result":{"decision":"observe"}}'"""]
"#).unwrap();
    }
    let mut process = lab.spawn(child::SCRIPT_START, Some(gate));
    process.wait_reached(gate);
    process.sigkill();
    lab
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn script_dispatch_requires_admission_and_a_known_outcome() {
    for (gate, reopen, requests) in [
        ("before:script_admission", child::SCRIPT_REOPEN, 1),
        ("after:script_dispatch_intent", child::SCRIPT_RESUME, 2),
    ] {
        let scenario = if reopen == child::SCRIPT_REOPEN {
            "script_unadmitted"
        } else {
            "script_uncertain"
        };
        let Some(emulator) = ProviderEmulator::start(scenario).await else {
            return;
        };
        let lab = kill_script(&emulator, gate);
        let mut resumed = lab.spawn(reopen, None);
        resumed.wait_note("settled");
        resumed.sigkill();
        let durable = lab.durable();
        assert!(!lab.workspace().join("effect").exists(), "{gate}");
        assert_eq!(durable.store().code_mode_store().unwrap().position, None);
        assert_eq!(
            durable.count_events(|e| matches!(e, RuntimeEvent::AttemptStarted { .. })),
            1
        );
        assert_eq!(emulator.requests().await.len(), requests, "{gate}");
        if reopen == child::SCRIPT_RESUME {
            assert!(durable.canonical().iter().any(|b| matches!(b, MessageBlock::Tool(tool) if matches!(tool.result.status, crate::tools::types::ToolExecutionStatus::OutcomeUnknown { .. }))));
        }
        emulator.finish().await;
    }
}
