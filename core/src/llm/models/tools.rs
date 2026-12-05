//! Tool definitions, calls requested by a model, and their results.

use std::fmt;

use serde_json::Value;

/// Provider-side tool argument constraints; local validation remains authoritative.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ToolSchemaMode {
    /// Use strict mode for known models and an unchanged, conservatively supported schema.
    #[default]
    Auto,
    /// Preserve best-effort provider generation and validate arguments locally.
    Off,
    /// Request strict mode explicitly, returning provider errors instead of downgrading.
    Required,
}

#[derive(Clone, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: ToolArguments,
}

#[derive(Clone, PartialEq)]
pub enum ToolArguments {
    Json(Value),
    InvalidJson,
}

#[derive(Clone, PartialEq)]
pub struct ToolResult {
    pub call_id: String,
    pub outcome: Result<Value, ToolError>,
}

/// Only safe, bounded diagnostics cross the tool/model boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolError {
    InvalidArguments,
    UnknownTool,
    RejectedBatch,
    ExecutionFailed,
    Interrupted,
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidArguments => "Tool arguments must be a JSON object matching the tool's input schema.",
            Self::UnknownTool => "This tool is not available to this agent. Choose an advertised tool.",
            Self::RejectedBatch => "A final tool must be the only call in a response. No calls in this batch were executed.",
            Self::ExecutionFailed => "Tool execution failed.",
            Self::Interrupted => "Tool execution was interrupted; its outcome is unknown. Do not assume its effects were undone.",
        })
    }
}

impl std::error::Error for ToolError {}
