//! Tool errors, with the same codes and result shape as obsidian-mcp.

use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct ToolFailure {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    pub details: Option<Map<String, Value>>,
}

impl ToolFailure {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            details: None,
        }
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    pub fn detail(mut self, key: &str, value: Value) -> Self {
        self.details
            .get_or_insert_with(Map::new)
            .insert(key.to_string(), value);
        self
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
        });
        if let Some(d) = &self.details {
            v["details"] = Value::Object(d.clone());
        }
        v
    }

    /// Maps an I/O error the way obsidian-mcp's `asToolFailure` does.
    pub fn from_io(err: &std::io::Error, action: &str) -> Self {
        use std::io::ErrorKind::*;
        match err.kind() {
            NotFound => Self::new("NOTE_NOT_FOUND", "The requested note does not exist.")
                .detail("action", json!(action)),
            PermissionDenied => Self::new(
                "PERMISSION_DENIED",
                format!("Permission was denied while trying to {action}."),
            )
            .detail("action", json!(action)),
            AlreadyExists => Self::new("ALREADY_EXISTS", "The destination already exists.")
                .detail("action", json!(action)),
            _ => Self::new("FILESYSTEM_ERROR", format!("Unable to {action}."))
                .retryable()
                .detail("action", json!(action)),
        }
    }

    pub fn revision_conflict() -> Self {
        Self::new(
            "REVISION_CONFLICT",
            "The note changed after it was read. Read it again and retry.",
        )
        .retryable()
    }
}

/// Why a tool call failed.
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// The arguments did not match the tool's input schema. Reported as plain text,
    /// like the MCP SDK does for obsidian-mcp.
    Invalid(String),
    Tool(ToolFailure),
}

impl From<ToolFailure> for CallError {
    fn from(f: ToolFailure) -> Self {
        CallError::Tool(f)
    }
}

pub type ToolResult<T> = Result<T, CallError>;
