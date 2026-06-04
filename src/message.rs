use serde::{Deserialize, Serialize};

/// Role of a message in the linear history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    /// A user-style message that carries a command's observation.
    Tool,
    /// Final task-done marker (does not get sent to the model).
    Exit,
}

impl Role {
    /// Maps to the role string the LLM expects on the wire.
    pub fn wire_role(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User | Role::Tool => "user",
            Role::Assistant => "assistant",
            Role::Exit => "user",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Role::System => "System",
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Tool => "Tool",
            Role::Exit => "Exit",
        }
    }
}

/// A single message in the agent's history.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,

    /// Bash command parsed from this assistant message (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,

    /// Return code if this message is a tool observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returncode: Option<i32>,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self { role: Role::System, content: content.into(), command: None, returncode: None }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: Role::User, content: content.into(), command: None, returncode: None }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: Role::Assistant, content: content.into(), command: None, returncode: None }
    }
    pub fn tool(content: impl Into<String>, returncode: i32) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            command: None,
            returncode: Some(returncode),
        }
    }
    pub fn exit(content: impl Into<String>) -> Self {
        Self { role: Role::Exit, content: content.into(), command: None, returncode: None }
    }
}
