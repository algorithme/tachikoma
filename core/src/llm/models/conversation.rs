//! Conversation turns and the request/response exchanged with a provider client.

use serde_json::Value;

use super::{ToolCall, ToolDefinition, ToolResult, UserContent};
use crate::llm::LLMError;

pub type ConversationHistory = Vec<LLMMessage>;

#[derive(Clone, PartialEq)]
pub enum LLMMessage {
    /// User content: text and images, in the caller's order.
    User(UserContent),
    Assistant(AssistantReplay),
    ToolResults(Vec<ToolResult>),
}

/// Opaque to the loop. Only the matching provider adapter interprets these items.
#[derive(Clone, PartialEq)]
pub enum AssistantReplay {
    OpenAI(Vec<Value>),
    Anthropic(Vec<Value>),
}

pub struct LLMRequest<'a> {
    pub system_prompt: &'a str,
    pub messages: &'a [LLMMessage],
    pub tools: &'a [ToolDefinition],
}

#[derive(Clone, PartialEq)]
pub struct LLMResponse {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub replay: AssistantReplay,
}

impl LLMResponse {
    /// Preserve the original text-only interface's rejection of unsolicited tools.
    pub fn into_text(self) -> Result<String, LLMError> {
        if !self.tool_calls.is_empty() {
            return Err(LLMError::InvalidResponse);
        }
        self.text
            .filter(|text| !text.is_empty())
            .ok_or(LLMError::InvalidResponse)
    }

    pub(crate) fn validate_call_ids(&self) -> Result<(), LLMError> {
        let mut ids = std::collections::HashSet::new();
        if self
            .tool_calls
            .iter()
            .any(|call| call.id.trim().is_empty() || !ids.insert(call.id.as_str()))
        {
            return Err(LLMError::InvalidResponse);
        }
        Ok(())
    }
}
