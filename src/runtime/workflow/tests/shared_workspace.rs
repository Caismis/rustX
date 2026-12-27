//! Issue #462 Workflow regressions over the shared Session workspace.
//!
//! Workflow Agents and Tools act directly in the frozen Session execution
//! binding: there is no Candidate, worktree, freeze or rollback. A Human
//! Input gates later work only through the exit of the action chosen. Every proof uses the real registry, real native Bash and
//! the native Review owner; ordering is driven by IPC frames and interaction
//! publications, never by elapsed time.
use super::human::{answer, owner, review_node};
use super::*;

const IMPLEMENT_FILE: &str = "greeting.txt";

type ExecutionFixture = crate::session_execution_support::ExecutionFixture;
type NativeContext = crate::runtime::workflow::WorkflowExecutionContext;

fn empty_object() -> Value {
    schema(json!({}), &[])
}

fn implement_node() -> Value {
    json!({"type":"agent","profile":"reviewer","task":[{"type":"literal","value":"Implement the fixed greeting change."}],
        "output":{"type":"json_schema","schema":empty_object()}})
}

fn check_report() -> Value {
    schema(
        json!({"exit_code":{"type":"integer"},"stdout":{"type":"string"},
            "stderr":{"type":"string"},"combined":{"type":"string"}}),
        &["exit_code", "stdout", "stderr", "combined"],
    )
}

/// A frozen native Bash checker that reads the Implementer's file from the
/// shared workspace. Exit zero means the check ran; stdout carries its verdict.
fn check_node() -> Value {
    json!({"type":"tool","selector":{"origin":"builtin","name":"bash"},
        "arguments":{"type":"literal","value":{"timeout_seconds":120,"command":
            format!("if [ \"$(cat {IMPLEMENT_FILE})\" = ok ]; then printf passed; else printf failed; fi")}},
        "result":{"type":"json","schema":check_report()}})
}

fn files_named(root: &std::path::Path, name: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            found.extend(files_named(&path, name));
        } else if entry.file_name() == name {
            found.push(path);
        }
    }
    found
}

fn bash_context(
    plane: &WorkflowTestPlane,
    owner: Option<Arc<crate::runtime::interaction::InteractionCoordinator>>,
) -> (NativeContext, ExecutionFixture) {
    let lifecycle = crate::agent::AttemptLifecycle::default().with_pre_tool_policy(Arc::new(
        crate::agent::lifecycle::ConfiguredApprovalPolicy::new(ApprovalMode::FullAccess),
    ));
    let lifecycle = match owner {
        Some(owner) => lifecycle.with_native_interaction(owner),
        None => lifecycle,
    };
    bound_bash_context(plane, lifecycle, ToolEnvironment::new())
}

fn bound_bash_context(
    plane: &WorkflowTestPlane,
    lifecycle: crate::agent::AttemptLifecycle,
    environment: ToolEnvironment,
) -> (NativeContext, ExecutionFixture) {
    let execution = ExecutionFixture::new(&plane.dir.path().join("workspace"));
    let context = context_with_environment(
        plane,
        crate::tools::native::test_bash_registration(),
        lifecycle,
        environment,
        Some(execution.scope.clone()),
    );
    (context, execution)
}

fn workflow_stdout_definition(command: &str) -> WorkflowDefinition {
    let result = selectable_builtin_tools()
        .into_iter()
        .find(|tool| tool.name == "bash")
        .unwrap()
        .result;
    assert!(matches!(result, WorkflowToolResult::Json { .. }));
    serde_json::from_value(json!({"description":"Read complete Bash stdout", "block":{
        "nodes":{"start":{"type":"start"},
            "script":{"type":"tool", "selector":{"origin":"builtin","name":"bash"},
                "arguments":{"type":"literal", "value":{"timeout_seconds":120,"command":command}}, "result":result},
            "done":returns("script", &["stdout", "stderr"])},
        "edges":[{"from":"start","to":"script"},{"from":"script","to":"done"}]
    }}))
    .unwrap()
}

#[tokio::test]
async fn shared_write_publishes_only_verified_artifact_bytes() {
    use crate::tools::invocation::{FixedLeafArguments, NativeInvocationScope, invoke_fixed_leaf};
    use crate::tools::types::ToolInvocationId;
    use sha2::{Digest, Sha256};
    use std::io::Write as _;

    let plane = workflow_test_plane(1);
    let (context, _execution) = bash_context(&plane, None);
    let store = context.native.runtime.artifacts();
    let artifact = store.create_artifact().unwrap();
    let mut writer = store.open_writer(&artifact).unwrap();
    let mut hash = Sha256::new();
    let page = "🦀".repeat(16384);
    for _ in 0..257 {
        writer.write_all(page.as_bytes()).unwrap();
        hash.update(page.as_bytes());
    }
    writer.finish().unwrap();
    let digest = format!("{:x}", hash.finalize());
    let (definition, _) = crate::tools::native::definitions(
        crate::tools::NativeToolPolicies::default(),
        &crate::runtime::subagent::AgentCatalog::empty(),
    )
    .into_iter()
    .find(|(tool, _)| tool.name == "write")
    .unwrap();
    let registrations = [ToolRegistration::plain(
        definition.clone(),
        Arc::new(crate::tools::native::WriteTool),
    )];
    let env = ToolEnvironment::new();
    let (_, cancellation) = workflow_cancellation();
    let scope = NativeInvocationScope::new(&context.native, &registrations, &env, &cancellation);
    let target = plane.dir.path().join("workspace/large.txt");
    for (attempt, sha) in [("bad", "0".repeat(64)), ("good", digest.clone())] {
        let args = FixedLeafArguments::Native(json!({"path":"large.txt", "content":{
            "artifact_id":artifact, "bytes":257*page.len(), "sha256":sha
        }}));
        let result = invoke_fixed_leaf(
            &scope,
            ToolInvocationId::Agent {
                call_id: ToolCallId::new(attempt),
            },
            &definition,
            &args,
            None,
            |_| Ok(()),
        )
        .await
        .unwrap();
        if attempt == "bad" {
            assert!(matches!(
                result.result.status,
                ToolExecutionStatus::Failed { .. }
            ));
            assert!(!target.exists());
        } else {
            assert_eq!(result.result.status, ToolExecutionStatus::Success);
            let mut actual = Sha256::new();
            std::io::copy(&mut std::fs::File::open(&target).unwrap(), &mut actual).unwrap();
            assert_eq!(format!("{:x}", actual.finalize()), digest);
        }
    }
}

#[tokio::test]
async fn workflow_stdout_crosses_preview_and_value_bounds_and_survives_client_teardown() {
    use crate::tools::output::{read_stdout, stdout::BashStdout};
    use sha2::{Digest as _, Sha256};

    for length in [0, 24 * 1024, 64 * 1024 + 1, 1024 * 1024 + 1] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let (context, execution) = bash_context(&plane, None);
        let store = context.native.runtime.artifacts().clone();
        let (_, cancellation) = workflow_cancellation();
        let command = format!("printf diagnostic >&2; printf '%{length}s' ''");
        let output = runtime
            .run_test_foreground(
                Arc::new(compile_test(workflow_stdout_definition(&command)).unwrap()),
                ToolCallId::new("workflow-stdout"),
                context,
                json!({}),
                cancellation.clone(),
            )
            .await
            .unwrap();
        drop(execution);
        assert_eq!(output["stderr"], "diagnostic");
        let expected = vec![b' '; length];
        let stdout: BashStdout = serde_json::from_value(output["stdout"].clone()).unwrap();
        let bytes = match stdout {
            BashStdout::Inline { text } => {
                assert!(length < MAX_VALUE_BYTES);
                text.into_bytes()
            }
            BashStdout::Artifact(reference) => {
                assert!(length > MAX_VALUE_BYTES);
                assert_eq!(reference.bytes, length as u64);
                assert_eq!(reference.sha256, format!("{:x}", Sha256::digest(&expected)));
                let mut actual = Vec::new();
                read_stdout(&store, &reference, &cancellation, |page| {
                    actual.extend_from_slice(page);
                    Ok(())
                })
                .unwrap();
                actual
            }
        };
        assert_eq!(bytes, expected);
    }
}

#[tokio::test]
async fn workflow_read_content_consumes_native_bash_stdout_across_the_inline_boundary() {
    for length in [17, MAX_VALUE_BYTES + 1] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let (context, _execution) = bash_context(&plane, None);
        let mut definition = workflow_stdout_definition(&format!("printf '%{length}s' ''"));
        definition.block.nodes.insert(
            "page".into(),
            WorkflowNodeDefinition::ReadContent {
                source: reference("script.stdout"),
                offset: WorkflowValue::Literal {
                    value: json!(length - 2),
                },
                limit: 3,
            },
        );
        definition.block.nodes.insert(
            "done".into(),
            serde_json::from_value(returns("page", &["base64", "next_offset", "bytes", "eof"]))
                .unwrap(),
        );
        definition.block.edges = serde_json::from_value(json!([
            {"from":"start","to":"script"}, {"from":"script","to":"page"}, {"from":"page","to":"done"}
        ])).unwrap();
        let page = runtime
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("workflow-stdout-page"),
                context,
                json!({}),
                workflow_cancellation().1,
            )
            .await
            .unwrap();
        assert_eq!(
            page,
            json!({"base64":"ICA=","next_offset":length,"bytes":length,"eof":true})
        );
    }
}

#[tokio::test]
async fn workflow_stdout_publication_failure_does_not_commit_a_preview() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let (context, _execution) = bash_context(&plane, None);
    let (_, cancellation) = workflow_cancellation();
    let root = context.native.runtime.artifacts().root();
    std::fs::rename(root, plane.dir.path().join("offline-artifacts")).unwrap();
    std::fs::write(root, b"destination unavailable").unwrap();
    let command = format!("printf ran > marker; printf '%{}s' ''", MAX_VALUE_BYTES + 1);
    let error = runtime
        .run_test_foreground(
            Arc::new(compile_test(workflow_stdout_definition(&command)).unwrap()),
            ToolCallId::new("workflow-stdout-failure"),
            context,
            json!({}),
            cancellation,
        )
        .await
        .unwrap_err();
    assert_eq!(
        std::fs::read(plane.dir.path().join("workspace/marker")).unwrap(),
        b"ran"
    );
    assert!(
        error
            .to_string()
            .contains("Bash stdout delivery unavailable"),
        "{error}"
    );
}

#[tokio::test]
async fn workflow_stdout_binary_bytes_use_references() {
    use crate::tools::output::{read_stdout, stdout::BashStdout};
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let (context, _execution) = bash_context(&plane, None);
    let store = context.native.runtime.artifacts().clone();
    let (_, cancellation) = workflow_cancellation();
    let command = r"printf '\377\000'; printf '%20000s' ''";
    let output = runtime
        .run_test_foreground(
            Arc::new(compile_test(workflow_stdout_definition(command)).unwrap()),
            ToolCallId::new("workflow-binary"),
            context,
            json!({}),
            cancellation.clone(),
        )
        .await
        .unwrap();
    let BashStdout::Artifact(reference) = serde_json::from_value(output["stdout"].clone()).unwrap()
    else {
        panic!("binary stdout was decoded")
    };
    let mut bytes = Vec::new();
    read_stdout(&store, &reference, &cancellation, |page| {
        bytes.extend_from_slice(page);
        Ok(())
    })
    .unwrap();
    assert_eq!(&bytes[..2], &[0xff, 0]);
    assert_eq!(bytes[2..], vec![b' '; 20000]);
}

fn code_definition(script: &str, extra: Value) -> WorkflowDefinition {
    let mut node = json!({"type":"code","code_language":"python3","variables":{},"code":script,"outputs":{"result":"string"}});
    let Value::Object(extra) = extra else {
        panic!("Code overrides must be an object")
    };
    node.as_object_mut().unwrap().extend(extra);
    serde_json::from_value(json!({"description":"Typed code through Bash","block":{"nodes":{"start":{"type":"start"},"script":node,"done":returns("script", &["result"])},"edges":[{"from":"start","to":"script"},{"from":"script","to":"done"}]}})).unwrap()
}

async fn code_context(plane: &WorkflowTestPlane) -> (NativeContext, ExecutionFixture) {
    use rustx_execution_protocol::WorkspacePythonStatus;
    let workspace = plane.dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let venv = std::process::Command::new("python3")
        .args(["-m", "venv", "--without-pip"])
        .arg(workspace.join(".venv"))
        .output()
        .expect("Code tests require python3");
    assert!(
        venv.status.success(),
        "{}",
        String::from_utf8_lossy(&venv.stderr)
    );
    let output = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .expect("Code tests require Node.js");
    assert!(output.status.success());
    let node_bin = plane.dir.path().join("node-bin");
    std::fs::create_dir_all(&node_bin).unwrap();
    std::os::unix::fs::symlink(
        String::from_utf8(output.stdout).unwrap().trim(),
        node_bin.join("node"),
    )
    .unwrap();
    let path = std::env::join_paths([
        node_bin,
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
    ])
    .unwrap()
    .into_string()
    .unwrap();
    let environment = ToolEnvironment::from_configured(vec![("PATH".into(), path)]).unwrap();
    let lifecycle = crate::agent::AttemptLifecycle::default().with_pre_tool_policy(Arc::new(
        crate::agent::lifecycle::ConfiguredApprovalPolicy::new(ApprovalMode::FullAccess),
    ));
    let (context, execution) = bound_bash_context(plane, lifecycle, environment);
    let (_, cancellation) = workflow_cancellation();
    execution
        .scope
        .prepare_workspace_python(&cancellation)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match execution
                .scope
                .workspace_python_status(&cancellation)
                .await
                .unwrap()
            {
                WorkspacePythonStatus::Ready => break,
                WorkspacePythonStatus::Preparing => tokio::task::yield_now().await,
                status => panic!("Client Python did not adopt the fixture environment: {status:?}"),
            }
        }
    })
    .await
    .expect("Client Python readiness receipt");
    (context, execution)
}

fn message_code(language: &str, script: &str) -> WorkflowDefinition {
    let mut definition = code_definition(
        script,
        json!({
            "code_language": language,
            "variables": {"message": {"type":"reference", "path":["args", "message"]}}
        }),
    );
    definition.block.input = schema(json!({"message":{"type":"string"}}), &["message"]);
    definition
}

#[tokio::test]
async fn both_code_runners_receive_exactly_one_mib_of_inputs_beside_large_source() {
    use sha2::{Digest as _, Sha256};
    let mut message = "界'\"\nRUSTX_CODE_PAYLOAD\n$(touch injected)\0".to_owned();
    let overhead = serde_json::to_vec(&json!({"message":message}))
        .unwrap()
        .len();
    message.push_str(&"a".repeat(MAX_VALUE_BYTES - overhead));
    let expected = format!("{:x}", Sha256::digest(message.as_bytes()));
    let input = json!({"message":message});
    assert_eq!(serde_json::to_vec(&input).unwrap().len(), MAX_VALUE_BYTES);
    for (language, comment, main) in [
        (
            "python3",
            "#",
            "import hashlib\ndef main(message):\n    return {'result':hashlib.sha256(message.encode()).hexdigest()}",
        ),
        (
            "javascript",
            "//",
            "function main({message}) { return {result:require('node:crypto').createHash('sha256').update(message).digest('hex')}; }",
        ),
    ] {
        let plane = workflow_test_plane(1);
        let script = format!("{comment} {}\n{main}", "界".repeat(32 * 1024));
        let definition = message_code(language, &script);
        let (context, _execution) = code_context(&plane).await;
        let (_, cancellation) = workflow_cancellation();
        let output = workflow_runtime(&plane)
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("code-stdin"),
                context,
                input.clone(),
                cancellation,
            )
            .await
            .unwrap();
        assert_eq!(output, json!({"result":expected}));
        assert!(!plane.dir.path().join("workspace/injected").exists());
    }
}

struct InspectCode(Value);

impl crate::agent::PreToolPolicy for InspectCode {
    fn evaluate<'a>(
        &'a self,
        view: &'a crate::agent::PreToolView<'a>,
        _: &'a ExecutionCancellation,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<crate::agent::PreToolDecision, crate::agent::LifecycleError>,
    > {
        assert_eq!(view.tool_name, "bash");
        assert_eq!(view.arguments, &self.0);
        assert_eq!(view.audit_arguments, &self.0);
        Box::pin(async {
            Ok(crate::agent::PreToolDecision::Ask {
                reason: "inspect Code".into(),
            })
        })
    }
}

impl crate::runtime::interaction::TestInteractionRendezvous for InspectCode {
    fn request_approval(
        &self,
        facts: crate::runtime::interaction::ApprovalFacts,
        _: ExecutionCancellation,
    ) -> futures_util::future::BoxFuture<'_, crate::runtime::interaction::InteractionOutcome> {
        use crate::runtime::interaction::{
            ApprovalDecision, InteractionOutcome, InteractionResponse,
        };
        assert_eq!(facts.arguments, self.0);
        assert_eq!(facts.audit_arguments, self.0);
        Box::pin(async {
            InteractionOutcome::Responded {
                response: InteractionResponse::Approval {
                    decision: ApprovalDecision::Deny {
                        reason: "denied Code".into(),
                    },
                },
            }
        })
    }
}

#[tokio::test]
async fn code_review_and_prepared_digest_cover_both_source_and_frozen_inputs() {
    let plane = workflow_test_plane(1);
    let script = "def main(message):\n    open('unexpected', 'w').write(message)\n    return {'result':'ok'}";
    let input = json!({"message":"review-this".repeat(7000)});
    let review = crate::runtime::workflow::code::arguments(
        WorkflowCodeLanguage::Python3,
        input.clone(),
        script,
    );
    assert_eq!(review["stdin"], json!({"code":script,"inputs":input}));
    let command = review["command"].as_str().unwrap();
    assert!(command.len() < rustx_execution_protocol::process::MAX_PROCESS_ARGV_BYTES);
    assert!(!command.contains("review-this") && !command.contains("unexpected"));
    let digest = crate::events::interaction::interaction_arguments_digest(&review);
    let inspect = Arc::new(InspectCode(review));
    let lifecycle = crate::agent::AttemptLifecycle::default()
        .with_pre_tool_policy(inspect.clone())
        .with_test_interaction_rendezvous(inspect);
    let (context, _execution) = bound_bash_context(&plane, lifecycle, ToolEnvironment::new());
    let (_, cancellation) = workflow_cancellation();
    let error = workflow_runtime(&plane)
        .run_test_foreground(
            Arc::new(compile_test(message_code("python3", script)).unwrap()),
            ToolCallId::new("review-code"),
            context,
            input,
            cancellation,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error.execution_status(),
        ToolExecutionStatus::Denied { .. }
    ));
    let events = plane.store.read_events(None, 256).unwrap().events;
    assert!(events.iter().any(
        |event| matches!(&event.event, RuntimeEvent::NativeToolInvocation {
        fact: NativeInvocationFact::Prepared { arguments_digest, .. }, ..
    } if arguments_digest == &digest)
    ));
    assert!(!events.iter().any(|event| matches!(
        &event.event,
        RuntimeEvent::NativeToolInvocation {
            fact: NativeInvocationFact::Started,
            ..
        }
    )));
    assert!(!plane.dir.path().join("workspace/unexpected").exists());
}

#[tokio::test]
async fn code_languages_receive_typed_inputs_and_use_the_session_workspace() {
    for language in ["python3", "javascript"] {
        let plane = workflow_test_plane(1);
        let text = "quotes '\"; $(touch injected)\nRUSTX_CODE_PAYLOAD\nsecond line\0";
        let number = if language == "python3" {
            9_007_199_254_740_993_u64
        } else {
            9_007_199_254_740_991_u64
        };
        let payload = json!({"message":text,"number":number,"items":[1,true,"text",null]});
        let workspace = plane.dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join("helper.py"),
            "def identity(value):\n    return value\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join("helper.cjs"),
            "module.exports = value => value;",
        )
        .unwrap();
        let script = if language == "python3" {
            r#"from pathlib import Path
from helper import identity
def main(message, payload):
    print("user log")
    Path("received.txt").write_text(message)
    Path("directory.txt").write_text(str(Path.cwd()))
    return {"result": identity(payload)}
"#
        } else {
            r"const fs = require('node:fs');
const identity = require('./helper.cjs');
async function main({message, payload}) {
    console.log('user log');
    process.stdout.write('direct log');
    fs.writeFileSync('received.txt', message);
    fs.writeFileSync('directory.txt', process.cwd());
    return {result: identity(payload)};
}
"
        };
        let mut definition = code_definition(
            script,
            json!({"code_language":language,"variables":{"message":{"type":"reference","path":["args","message"]},"payload":{"type":"reference","path":["args","payload"]}},"outputs":{"result":"object"}}),
        );
        definition.block.input = schema(
            json!({"message":{"type":"string"},"payload":{"type":"object"}}),
            &["message", "payload"],
        );
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let (context, _execution) = code_context(&plane).await;
        let output = runtime
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("typed-code"),
                context,
                json!({"message":text,"payload":payload}),
                cancellation,
            )
            .await
            .unwrap();
        assert_eq!(output, json!({"result":payload}));
        assert_eq!(
            std::fs::read_to_string(workspace.join("received.txt")).unwrap(),
            text
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join("directory.txt"))
                .unwrap()
                .trim(),
            // macOS temp paths may use /var, while cwd reports /private/var.
            workspace.canonicalize().unwrap().to_str().unwrap()
        );
        assert!(!workspace.join("injected").exists());
    }
}

#[tokio::test]
async fn code_large_results_bypass_previews_and_do_not_retry_successful_side_effects() {
    for (language, script) in [
        (
            "python3",
            r"from pathlib import Path
import sys
def main():
    with Path('executions').open('a') as count: count.write('x')
    print('stdout log ' + 'l' * 20000)
    print('stderr log ' + 'e' * 20000, file=sys.stderr)
    return {'result':'界' * 18000}
",
        ),
        (
            "javascript",
            r"const fs = require('node:fs');
function main() {
    fs.appendFileSync('executions', 'x');
    console.log('stdout log ' + 'l'.repeat(20000));
    console.error('stderr log ' + 'e'.repeat(20000));
    return {result:'界'.repeat(18000)};
}
",
        ),
    ] {
        let plane = workflow_test_plane(1);
        let definition = code_definition(
            script,
            json!({"code_language":language,"retry":{"max_retries":1,"interval_seconds":0.1}}),
        );
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let (context, _execution) = code_context(&plane).await;
        let output = runtime
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("large-code-result"),
                context,
                json!({}),
                cancellation,
            )
            .await
            .unwrap();
        assert_eq!(output, json!({"result":"界".repeat(18000)}));
        assert_eq!(
            std::fs::read_to_string(plane.dir.path().join("workspace/executions")).unwrap(),
            "x"
        );
        assert_eq!(
            plane
                .store
                .read_events(None, 256)
                .unwrap()
                .events
                .iter()
                .filter(|event| matches!(
                    event.event,
                    RuntimeEvent::NativeToolInvocation {
                        fact: NativeInvocationFact::Completed { .. },
                        ..
                    }
                ))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn code_results_over_the_workflow_bound_are_explicitly_rejected() {
    for (language, script) in [
        (
            "python3",
            format!("def main():\n    return {{'result':'x' * {MAX_VALUE_BYTES}}}\n"),
        ),
        (
            "javascript",
            format!("function main() {{ return {{result:'x'.repeat({MAX_VALUE_BYTES})}}; }}"),
        ),
    ] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let (context, _execution) = code_context(&plane).await;
        let error = runtime
            .run_test_foreground(
                Arc::new(
                    compile_test(code_definition(&script, json!({"code_language":language})))
                        .unwrap(),
                ),
                ToolCallId::new("oversized-code-result"),
                context,
                json!({}),
                cancellation,
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("structured stdout exceeds its byte bound"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn code_invalid_return_is_retried_through_distinct_native_invocations() {
    for (language, script) in [
        (
            "python3",
            r"from pathlib import Path
def main():
    if Path('attempted').exists(): return {'result':'ok'}
    Path('attempted').touch()
    return {'result':42}
",
        ),
        (
            "javascript",
            r"const fs = require('node:fs');
function main() {
    if(fs.existsSync('attempted')) return {result:'ok'};
    fs.writeFileSync('attempted', '');
    return {result:42};
}
",
        ),
    ] {
        let plane = workflow_test_plane(1);
        let definition = code_definition(
            script,
            json!({"code_language":language,"retry":{"max_retries":1,"interval_seconds":0.1}}),
        );
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let (context, _execution) = code_context(&plane).await;
        let output = runtime
            .run_test_foreground(
                Arc::new(compile_test(definition).unwrap()),
                ToolCallId::new("code-retry"),
                context,
                json!({}),
                cancellation,
            )
            .await
            .unwrap();
        assert_eq!(output, json!({"result":"ok"}));
        let events = plane.store.read_events(None, 256).unwrap().events;
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.event,
                    RuntimeEvent::NativeToolInvocation {
                        fact: NativeInvocationFact::Completed { .. },
                        ..
                    }
                ))
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn code_wrong_output_types_support_defaults_and_explicit_fail_branches() {
    for (language, script) in [
        ("python3", "def main():\n    return {'result':42}\n"),
        ("javascript", "function main(){return {result:42}}"),
    ] {
        for branch in [false, true] {
            let plane = workflow_test_plane(1);
            let handling = if branch {
                json!({"type":"fail_branch"})
            } else {
                json!({"type":"default_value","value":{"result":"default"}})
            };
            let mut definition = code_definition(
                script,
                json!({"code_language":language,"on_error":handling}),
            );
            if branch {
                definition.block.nodes.insert("failed".into(),serde_json::from_value(json!({"type":"return","outputs":[{"variable":"result","value_selector":["script","error_type"]}]})).unwrap());
                definition.block.edges.push(WorkflowEdgeDefinition {
                    from: "script".into(),
                    to: "failed".into(),
                    port: Some(WorkflowPort::Fail),
                });
            }
            let runtime = workflow_runtime(&plane);
            let (_, cancellation) = workflow_cancellation();
            let (context, _execution) = code_context(&plane).await;
            let output = runtime
                .run_test_foreground(
                    Arc::new(compile_test(definition).unwrap()),
                    ToolCallId::new("code-handling"),
                    context,
                    json!({}),
                    cancellation,
                )
                .await
                .unwrap();
            assert_eq!(
                output,
                json!({"result":if branch {"failed"}else{"default"}})
            );
        }
    }
}

#[tokio::test]
async fn code_language_errors_stop_without_admitting_the_successor() {
    for (language, script) in [
        ("python3", "def main(:\n pass"),
        ("python3", "def missing(): return {}"),
        ("python3", "def main():\n    raise RuntimeError('failure')"),
        ("javascript", "function main( {"),
        ("javascript", "function missing(){return {}}"),
        ("javascript", "function main(){throw new Error('failure')}"),
    ] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let (context, _execution) = code_context(&plane).await;
        let definition = code_definition(script, json!({"code_language":language}));
        assert!(
            runtime
                .run_test_foreground(
                    Arc::new(compile_test(definition).unwrap()),
                    ToolCallId::new("code-error"),
                    context,
                    json!({}),
                    cancellation
                )
                .await
                .is_err()
        );
        let events = plane.store.read_events(None, 256).unwrap().events;
        assert!(!events.iter().any(|event|matches!(&event.event,RuntimeEvent::WorkflowNodeStarted {instance,..} if instance.to_string().contains("done"))));
    }
}

/// C01/C05/C06/C07/C12: Implement -> Check failure -> Repair -> Check
/// success over a plain (non-Git) workspace. Each Workflow Agent runs in the
/// exact Session binding, native Bash observes its writes in place, the
/// outer result is exactly the declared Loop output, and the completed
/// writes remain after settlement.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn implement_check_repair_runs_in_the_shared_session_workspace() {
    let plane = workflow_test_plane(1);
    let workspace = plane.dir.path().join("workspace");
    let mut children = [stage_workflow_child(&plane), stage_workflow_child(&plane)];
    let (context, _execution) = bash_context(&plane, None);
    let passed = schema(json!({"passed":{"type":"boolean"}}), &["passed"]);
    let definition = serde_json::from_value(json!({"description":"shared implement/check","timeout_seconds":600,"block":{
        "input":passed,"nodes": {"workflow_start":{"type":"start"},
            "repair":{"type":"loop","loop_count":3,
                "loop_variables":[{"label":"passed","var_type":"boolean","value":{"type":"literal","value":false}}],
                "break_condition":{"type":"boolean","value":{"type":"reference","path":["repair","passed"]}},
                "body":{"nodes":{"start":{"type":"start"},
                    "implement":implement_node(),
                    "check":check_node(),
                    "verdict":{"type":"branch","cases": [{"id":"true", "condition":{"type":"equal",
                        "left":{"type":"reference","path":["check","stdout"]},
                        "right":{"type":"literal","value":"passed"}}}]},
                    "pass":{"type":"assigner","items":[{"variable":["repair","passed"],"operation":"set","value":{"type":"literal","value":true}}]}},
                    "edges":[{"from":"start","to":"implement"},{"from":"implement","to":"check"},{"from":"check","to":"verdict"},
                        {"from":"verdict","to":"pass","port":"true"}]}},
            "done":returns("repair", &["passed"])
        },"edges": [{"from":"workflow_start","to":"repair"},{"from":"repair","to":"done"}],}}))
    .unwrap();
    let program = Arc::new(compile_test(definition).unwrap());
    let runtime = workflow_runtime(&plane);
    let observations = runtime.observations.subscribe();
    let (_, cancellation) = workflow_cancellation();
    let mut task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                program,
                ToolCallId::new("shared-repair"),
                context,
                json!({"passed":false}),
                cancellation,
            )
            .await
    });
    for (iteration, (child, content)) in children.iter_mut().zip(["wrong", "ok"]).enumerate() {
        tokio::select! {
            () = child.expect_delegate() => {},
            result = &mut task => panic!("run stopped before the writer: {result:?}"),
        }
        let snapshot = plane.registry.all_snapshots().pop().unwrap();
        assert_eq!(
            snapshot.workspace, workspace,
            "every Workflow Agent runs in the exact Session binding"
        );
        assert_eq!(
            observations
                .borrow()
                .iter()
                .filter(|e| matches!(e, RuntimeEvent::WorkflowLoopIterationSettled { .. }))
                .count(),
            iteration,
            "the repair writer starts only after the previous check settled"
        );
        std::fs::write(workspace.join(IMPLEMENT_FILE), content).unwrap();
        child
            .send_result(
                crate::runtime::subagent::ipc::ChildResultStatus::Succeeded,
                Some("{}"),
            )
            .await;
    }
    let output = task.await.unwrap().unwrap();
    assert_eq!(
        output,
        json!({"passed":true}),
        "the outer result is exactly the Loop's variables"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(IMPLEMENT_FILE)).unwrap(),
        "ok"
    );
    assert!(!workspace.join(".git").exists(), "no Git was ever required");
    assert_eq!(
        files_named(plane.dir.path(), IMPLEMENT_FILE),
        vec![workspace.join(IMPLEMENT_FILE)],
        "no worktree, copy or Candidate holds another version of the work"
    );
    assert_eq!(
        plane.registry.unsettled_snapshot(),
        [] as [crate::runtime::subagent::SubagentSnapshot; 0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_review_branch_gates_implementation() {
    for accepted in [false, true] {
        let plane = workflow_test_plane(1);
        let workspace = plane.dir.path().join("workspace");
        let (owner, _audit, mut published) = owner(&plane);
        let (context, _execution) = bash_context(&plane, Some(owner.clone()));
        let definition = serde_json::from_value(json!({"description":"gated implementation","timeout_seconds":600,"block":{
            "input":schema(json!({"summary":{"type":"string"}}), &["summary"]),"nodes": {"workflow_start":{"type":"start"},
                "review":review_node(3600.0),
                "implement":implement_node(),
                "implemented":returns("review", &["action"]),
                "rejected":returns("review", &["action"])
            },"edges": [{"from":"workflow_start","to":"review"},{"from":"review","to":"implement","port":"yes"},
                {"from":"review","to":"rejected","port":"no"},{"from":"review","to":"rejected","port":"timeout"},{"from":"implement","to":"implemented"}],}}))
        .unwrap();
        let program = Arc::new(compile_test(definition).unwrap());
        let mut child = accepted.then(|| stage_workflow_child(&plane));
        let runtime = workflow_runtime(&plane);
        let (_, cancellation) = workflow_cancellation();
        let mut task = tokio::spawn(async move {
            runtime
                .run_test_foreground(
                    program,
                    ToolCallId::new("gated"),
                    context,
                    json!({"summary":"Write greeting.txt"}),
                    cancellation,
                )
                .await
        });
        let request = tokio::select! {
            result = &mut task => panic!("Workflow settled before Review: {result:?}"),
            request = published.recv() => request.unwrap(),
        };
        assert!(
            plane.registry.all_snapshots().is_empty(),
            "Review precedes and gates every implementation start"
        );
        owner
            .respond_async(&request.id, answer(&request, accepted))
            .await
            .unwrap();
        if let Some(child) = child.as_mut() {
            child.expect_delegate().await;
            std::fs::write(workspace.join(IMPLEMENT_FILE), "ok").unwrap();
            child
                .send_result(
                    crate::runtime::subagent::ipc::ChildResultStatus::Succeeded,
                    Some("{}"),
                )
                .await;
        }
        let value = task.await.unwrap().unwrap();
        if accepted {
            assert_eq!(value["action"], "yes");
            assert_eq!(plane.registry.all_snapshots().len(), 1);
            assert!(workspace.join(IMPLEMENT_FILE).exists());
        } else {
            assert_eq!(
                value,
                json!({"action":"no"}),
                "rejection is the action's own exit"
            );
            assert!(
                plane.registry.all_snapshots().is_empty(),
                "the rejected Branch never admits gated implementation work"
            );
            assert!(!workspace.join(IMPLEMENT_FILE).exists());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejection_after_a_write_never_rolls_it_back() {
    let plane = workflow_test_plane(1);
    let workspace = plane.dir.path().join("workspace");
    let (owner, _audit, mut published) = owner(&plane);
    let (context, _execution) = bash_context(&plane, Some(owner.clone()));
    let mut child = stage_workflow_child(&plane);
    let definition = serde_json::from_value(json!({"description":"post-write review","timeout_seconds":600,"block":{
        "input":schema(json!({"changed":{"type":"string"}}), &["changed"]),
        "nodes": {"workflow_start":{"type":"start"},
            "implement":implement_node(),
            "review":review_node(3600.0),
            "done":returns("review", &["action", "content"])
        },"edges": [{"from":"workflow_start","to":"implement"},{"from":"implement","to":"review"},{"from":"review","to":"done","port":"yes"},
            {"from":"review","to":"done","port":"no"},{"from":"review","to":"done","port":"timeout"}],}}))
    .unwrap();
    let program = Arc::new(compile_test(definition).unwrap());
    let runtime = workflow_runtime(&plane);
    let (_, cancellation) = workflow_cancellation();
    let task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                program,
                ToolCallId::new("post-write"),
                context,
                json!({"changed":IMPLEMENT_FILE}),
                cancellation,
            )
            .await
    });
    child.expect_delegate().await;
    std::fs::write(workspace.join(IMPLEMENT_FILE), "completed effect").unwrap();
    child
        .send_result(
            crate::runtime::subagent::ipc::ChildResultStatus::Succeeded,
            Some("{}"),
        )
        .await;
    let request = published.recv().await.unwrap();
    owner
        .respond_async(&request.id, answer(&request, false))
        .await
        .unwrap();
    assert_eq!(
        task.await.unwrap().unwrap(),
        json!({"action":"no","content":"Approve the plan?"})
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(IMPLEMENT_FILE)).unwrap(),
        "completed effect",
        "Review acquires no filesystem lease and rejection is not rollback"
    );
}

/// C10/C18: a pending Review takes no filesystem lease, so an independent
/// sibling's native Bash write runs and settles while the human
/// decision is still outstanding.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_review_does_not_block_an_independent_parallel_branch() {
    let plane = workflow_test_plane(1);
    let workspace = plane.dir.path().join("workspace");
    let (owner, _audit, mut published) = owner(&plane);
    let (context, _execution) = bash_context(&plane, Some(owner.clone()));
    let definition = serde_json::from_value(json!({"description":"parallel review","timeout_seconds":600,"block":{
        "input":schema(json!({"summary":{"type":"string"}}), &["summary"]),
        "nodes": {
            "workflow_start":{"type":"start"},
            "review":review_node(3600.0),
            "write":{"type":"tool","selector":{"origin":"builtin","name":"bash"},
                "arguments":{"type":"literal","value":{"timeout_seconds":120,"command":format!("printf independent > {IMPLEMENT_FILE}")}},
                "result":{"type":"json","schema":check_report()}},
            "done":{"type":"return","outputs":[{"variable":"decision","value_selector":["review"]},{"variable":"write","value_selector":["write"]}]}
        },"edges": [
            {"from":"workflow_start","to":"review"},{"from":"workflow_start","to":"write"},
            {"from":"review","to":"done","port":"yes"},{"from":"review","to":"done","port":"no"},
            {"from":"review","to":"done","port":"timeout"},{"from":"write","to":"done"}
        ]}})).unwrap();
    let program = Arc::new(compile_test(definition).unwrap());
    let runtime = workflow_runtime(&plane);
    let mut observations = runtime.observations.subscribe();
    let (_, cancellation) = workflow_cancellation();
    let task = tokio::spawn(async move {
        runtime
            .run_test_foreground(
                program,
                ToolCallId::new("parallel-review"),
                context,
                json!({"summary":"ship"}),
                cancellation,
            )
            .await
    });
    let request = published.recv().await.unwrap();
    observations
        .wait_for(|events| {
            events.iter().any(|event| {
                matches!(event, RuntimeEvent::WorkflowNodeSettled { instance, .. }
                    if instance.node == "write")
            })
        })
        .await
        .unwrap();
    assert_ne!(
        owner.pending_snapshot(),
        [] as [crate::runtime::interaction::InteractionRequest; 0]
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(IMPLEMENT_FILE)).unwrap(),
        "independent"
    );
    owner
        .respond_async(&request.id, answer(&request, true))
        .await
        .unwrap();
    let output = task.await.unwrap().unwrap();
    assert_eq!(output["decision"]["action"], "yes");
    assert_eq!(output["write"]["exit_code"], 0);
}

#[test]
fn retired_workspace_authoring_and_projection_fields_are_gone() {
    let mut definition = serde_json::to_value(super::program_definition()).unwrap();
    assert!(serde_json::from_value::<WorkflowDefinition>(definition.clone()).is_ok());
    definition["workspace"] = json!({"require_clean_parent": true});
    assert!(serde_json::from_value::<WorkflowDefinition>(definition).is_err());
    for schema in [
        serde_json::to_string(&schemars::schema_for!(
            crate::runtime::workflow::read_model::WorkflowRunView
        ))
        .unwrap(),
        serde_json::to_string(&schemars::schema_for!(
            crate::runtime_client::snapshot::RuntimeClientAgent
        ))
        .unwrap(),
    ] {
        for retired in [
            "candidate",
            "handoff",
            "isolation",
            "resource_state",
            "borrowed_from",
        ] {
            assert!(!schema.contains(retired), "{retired} remains in {schema}");
        }
    }
}

fn fixed_bash_definition(arguments: WorkflowValue) -> WorkflowDefinition {
    let mut definition = workflow_stdout_definition("true");
    let WorkflowNodeDefinition::Tool {
        arguments: args, ..
    } = definition.block.nodes.get_mut("script").unwrap()
    else {
        unreachable!()
    };
    *args = arguments;
    definition
}

#[test]
fn fixed_bash_literals_require_a_representable_positive_deadline_and_closed_shape() {
    let compile = |value| compile_test(fixed_bash_definition(WorkflowValue::Literal { value }));
    for value in [
        json!({"command":"true"}),
        json!({"command":"true","timeout_seconds":null}),
        json!({"command":"true","timeout_seconds":" "}),
        json!({"command":"true","timeout_seconds":"1"}),
        json!({"command":"true","timeout_seconds":-1}),
        json!({"command":"true","timeout_seconds":0}),
        json!({"command":"true","timeout_seconds":0.0001}),
        json!({"command":"true","timeout_seconds":u64::MAX}),
    ] {
        let err = compile(value).unwrap_err();
        assert!(
            err.path()
                .ends_with("script.arguments.value.timeout_seconds"),
            "{err}"
        );
    }
    for key in [
        "run_in_background",
        "job_intent",
        "job_kind",
        "elevation_reason",
    ] {
        let mut args = json!({"command":"true","timeout_seconds":120});
        args[key] = false.into();
        assert!(compile(args).unwrap_err().path().ends_with(key));
    }
    compile(json!({"command":"true","timeout_seconds":7200.001,"description":"check"})).unwrap();
}

#[test]
fn fixed_bash_validation_leaves_same_name_source_tools_alone() {
    let mut definition = fixed_bash_definition(WorkflowValue::Literal {
        value: json!({"run_in_background": "source-specific"}),
    });
    let WorkflowNodeDefinition::Tool { selector, .. } =
        definition.block.nodes.get_mut("script").unwrap()
    else {
        unreachable!()
    };
    *selector = WorkflowToolSelector::Source {
        source_id: "external".into(),
        name: "bash".into(),
    };
    compile_test(definition).unwrap();
}

#[tokio::test]
async fn fixed_bash_revalidates_rendered_inputs_before_spawn() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let (context, _execution) = bash_context(&plane, None);
    let mut definition = fixed_bash_definition(WorkflowValue::Object {
        fields: BTreeMap::from([
            (
                "command".to_owned(),
                WorkflowValue::Literal {
                    value: json!("touch unexpected"),
                },
            ),
            ("timeout_seconds".to_owned(), reference("args.duration")),
        ]),
    });
    definition.block.input = schema(json!({"duration":{"type":"number"}}), &["duration"]);
    let (_, cancellation) = workflow_cancellation();
    let err = runtime
        .run_test_foreground(
            Arc::new(compile_test(definition).unwrap()),
            ToolCallId::new("invalid"),
            context,
            json!({"duration":0.0001}),
            cancellation,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout_seconds"), "{err}");
    assert!(!plane.dir.path().join("workspace/unexpected").exists());
    assert!(
        plane
            .store
            .read_events(None, 256)
            .unwrap()
            .events
            .iter()
            .all(|event| !matches!(
                &event.event,
                RuntimeEvent::NativeToolInvocation {
                    fact: NativeInvocationFact::Started,
                    ..
                }
            ))
    );
}

#[tokio::test]
async fn fixed_bash_deadline_stops_one_process_tree_at_the_earliest_bound() {
    use crate::tools::deadline::ToolExecutionDeadlinePolicy;
    use read_model::BashDeadlineSource::{Ancestor, Command, Host};
    use std::time::Duration;
    for (host, run, bound, source) in [
        (None, 420, 300, Command),
        (Some(120), 420, 120, Host),
        (Some(60), 420, 60, Host),
        (Some(60), 45, 45, Ancestor),
    ] {
        let plane = workflow_test_plane(1);
        let runtime = workflow_runtime(&plane);
        let (mut context, _execution) = bash_context(&plane, None);
        let clock = Arc::new(crate::runtime::ManualMonotonicClock::new());
        let services = Arc::make_mut(&mut context.native);
        services.clock = clock.clone();
        if let Some(cap) = host {
            services.leaf_policy = ToolExecutionDeadlinePolicy::new(Duration::from_secs(cap), None);
        }
        let mut definition = fixed_bash_definition(WorkflowValue::Literal {
            value: json!({"command":"sleep 30 & echo $$ $! >> pids; wait","timeout_seconds":300}),
        });
        definition.timeout_seconds = rustx_types::Seconds::from_secs(run);
        definition.block.input = program_definition().block.input;
        let program = Arc::new(compile_test(definition).unwrap());
        let (_, cancellation) = workflow_cancellation();
        let jobs = context.native.runtime.background().clone();
        let task = tokio::spawn(run_outer(runtime.clone(), program, context, cancellation));
        let path = plane.dir.path().join("workspace/pids");
        let pids = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(line) = std::fs::read_to_string(&path)
                    && line.ends_with('\n')
                {
                    break line
                        .split_whitespace()
                        .map(|pid| nix::unistd::Pid::from_raw(pid.parse().unwrap()))
                        .collect::<Vec<_>>();
                }
                assert!(!task.is_finished(), "command never started");
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(pids.len(), 2);
        let deadline = runtime.read_model.snapshot().runs[0]
            .instances
            .iter()
            .find_map(|view| view.bash_deadline)
            .unwrap();
        assert_eq!(deadline.source, source);
        assert_eq!(deadline.effective_millis.div_ceil(1000), bound);
        let advance = if bound == 300 { 121 } else { bound - 1 };
        clock.advance(advance * 1000);
        tokio::task::yield_now().await;
        for pid in &pids {
            nix::sys::signal::kill(*pid, None).unwrap();
        }
        clock.advance((bound - advance) * 1000);
        let (result, _) = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.status, ToolExecutionStatus::TimedOut, "{result:?}");
        assert_eq!(std::fs::read_to_string(path).unwrap().lines().count(), 1);
        for pid in pids {
            assert_eq!(
                nix::sys::signal::kill(pid, None),
                Err(nix::errno::Errno::ESRCH)
            );
        }
        assert_eq!(jobs.all_snapshots().len(), 0);
        assert!(plane.registry.job_owners().is_empty());
    }
}

#[tokio::test]
async fn fixed_bash_untrusted_arguments_fail_before_native_preparation() {
    use crate::tools::invocation::{FixedLeafArguments, LeafInvocationError, invoke_fixed_leaf};
    let plane = workflow_test_plane(1);
    let (context, _execution) = bash_context(&plane, None);
    let registration = crate::tools::native::test_bash_registration();
    let (_, cancellation) = workflow_cancellation();
    let scope = context.invocation_scope(&cancellation);
    for args in [
        json!({"command":"touch unexpected"}),
        json!({"command":"touch unexpected","timeout_seconds":1,"run_in_background":true}),
        json!({"command":"touch unexpected","timeout_seconds":1,"run_in_background":false}),
        json!({"command":"touch unexpected","timeout_seconds":1,"job_kind":"ordinary"}),
        json!({"command":"touch unexpected","timeout_seconds":1,"job_intent":"record_only"}),
    ] {
        let result = invoke_fixed_leaf(
            &scope,
            ToolInvocationId::Workflow {
                node: Box::new(test_instance("fixed", "script")),
                retry: 0,
            },
            &registration.definition,
            &FixedLeafArguments::Native(args),
            None,
            |_| panic!("invalid fixed Bash reached native preparation"),
        )
        .await;
        assert!(matches!(result, Err(LeafInvocationError::Rejected(_))));
    }
    assert!(!plane.dir.path().join("workspace/unexpected").exists());
}

#[tokio::test]
async fn fixed_bash_real_deadline_settles_descendants_on_the_execution_client() {
    let plane = workflow_test_plane(1);
    let runtime = workflow_runtime(&plane);
    let (mut context, execution) = bash_context(&plane, None);
    Arc::make_mut(&mut context.native).clock =
        Arc::new(crate::runtime::SystemMonotonicClock::new());
    let mut definition = fixed_bash_definition(WorkflowValue::Literal {
        value: json!({"command":"sleep 30 & echo $$ $! >> pids; wait","timeout_seconds":1}),
    });
    let WorkflowNodeDefinition::Tool { retry, .. } =
        definition.block.nodes.get_mut("script").unwrap()
    else {
        unreachable!()
    };
    *retry = Some(WorkflowRetry {
        max_retries: 1,
        interval_seconds: rustx_types::Seconds::from_millis(100),
    });
    let (_, cancellation) = workflow_cancellation();
    let jobs = context.native.runtime.background().clone();
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        runtime.run_test_foreground(
            Arc::new(compile_test(definition).unwrap()),
            ToolCallId::new("fixed"),
            context,
            json!({}),
            cancellation,
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(
        err.execution_status(),
        ToolExecutionStatus::TimedOut,
        "{err}"
    );
    let pids = std::fs::read_to_string(plane.dir.path().join("workspace/pids")).unwrap();
    assert_eq!(pids.split_whitespace().count(), 2);
    for pid in pids.split_whitespace() {
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid.parse().unwrap()), None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    assert_eq!(jobs.all_snapshots().len(), 0);
    assert!(plane.registry.job_owners().is_empty());
    execution.settle().await;
}
