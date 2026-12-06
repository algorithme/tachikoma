//! Provider-independent decisions, with original assistant content kept for replay.

use std::fmt;

mod content;
mod conversation;
mod image;
mod tools;

pub use content::{ContentPart, UserContent};
pub use conversation::{AssistantReplay, ConversationHistory, LLMMessage, LLMRequest, LLMResponse};
pub use image::{ImageError, ImageInput, ImageMediaType};
pub use tools::{ToolArguments, ToolCall, ToolDefinition, ToolError, ToolResult, ToolSchemaMode};

// Debug formatting stays redacted even when content tracing is explicitly enabled.
macro_rules! redacted_debug {
    ($($ty:ty),+ $(,)?) => {$ (
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($ty), "([REDACTED])"))
            }
        }
    )+};
}

redacted_debug!(
    LLMMessage,
    UserContent,
    ContentPart,
    ImageInput,
    AssistantReplay,
    LLMRequest<'_>,
    LLMResponse,
    ToolDefinition,
    ToolCall,
    ToolArguments,
    ToolResult
);
