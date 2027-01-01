/// Adds required modalities and returns the number of input image references.
pub fn append_input_modalities<'a>(
    messages: impl IntoIterator<Item = &'a crate::input::ModelInputMessage>,
    required: &mut Vec<crate::capabilities::Modality>,
) -> usize {
    use crate::projected::ModelMessageView;
    use rustx_transcript::message::types::{AssistantContentBlock, UserContentBlock};
    use rustx_transcript::tools::types::ToolResultContent;

    let mut references = 0;
    let mut require = |modality: crate::capabilities::Modality| {
        if !required.contains(&modality) {
            required.push(modality);
        }
    };
    for message in messages {
        match message.view() {
            ModelMessageView::User(user) => {
                for content in user {
                    match content {
                        UserContentBlock::Text(_)
                        | UserContentBlock::RuntimeArchive(_)
                        | UserContentBlock::UploadedFile(_) => {
                            require(crate::capabilities::Modality::Text);
                        }
                        UserContentBlock::Image(_) => {
                            references += 1;
                            require(crate::capabilities::Modality::Image);
                        }
                        UserContentBlock::File(_) => {
                            require(crate::capabilities::Modality::File);
                        }
                    }
                }
            }
            ModelMessageView::Assistant(assistant) => {
                for content in assistant {
                    match content {
                        AssistantContentBlock::Image(_) => {
                            require(crate::capabilities::Modality::Image);
                        }
                        AssistantContentBlock::Text(_)
                        | AssistantContentBlock::Refusal(_)
                        | AssistantContentBlock::Reasoning(_)
                        | AssistantContentBlock::ToolCall(_) => {
                            require(crate::capabilities::Modality::Text);
                        }
                    }
                }
            }
            ModelMessageView::Tool(_, result) => {
                for content in &result.content {
                    match content {
                        ToolResultContent::Image(_) => {
                            references += 1;
                            require(crate::capabilities::Modality::Image);
                        }
                        ToolResultContent::File(_) => {
                            require(crate::capabilities::Modality::File);
                        }
                        ToolResultContent::Text(_) | ToolResultContent::Json { .. } => {
                            require(crate::capabilities::Modality::Text);
                        }
                    }
                }
            }
            ModelMessageView::RequestOnly(_) => require(crate::capabilities::Modality::Text),
        }
    }
    references
}
