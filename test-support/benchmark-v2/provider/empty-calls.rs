use rustx::model::assembly::ModelEventAssembler;
use rustx::model::event::ModelEvent;
use rustx::model::finish::ModelFinishReason;
use rustx::runtime::types::RuntimeError;

fn observe(reason: ModelFinishReason) -> String {
    let mut stream = ModelEventAssembler::new();
    stream.push(&ModelEvent::Started).unwrap();
    stream
        .push(&ModelEvent::Completed {
            finish_reason: reason.clone(),
            usage: None,
        })
        .unwrap();
    match stream.finish() {
        Ok(turn) => format!("accepted({})", turn.tool_calls.len()),
        Err(RuntimeError::ContractViolation { message }) => format!("rejected({message})"),
        Err(error) => panic!("unexpected error {error:?}"),
    }
}

fn main() {
    println!(
        "OBS ToolCalls={} Stop={}",
        observe(ModelFinishReason::ToolCalls),
        observe(ModelFinishReason::Stop)
    );
}
