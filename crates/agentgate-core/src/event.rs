use serde::{Deserialize, Serialize};
use std::fmt;

/// Where a tool call came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// A `tools/call` flowing through `agentgate run` to an MCP server.
    Mcp,
    /// A built-in agent tool (Bash, Edit, ...) seen through a hook.
    Builtin,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Mcp => "mcp",
            Source::Builtin => "builtin",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A policy decision. Ordered from least to most restrictive, so `max()`
/// gives the most restrictive of several decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        }
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Event kinds written to the audit log. Kept as string constants so the
/// store and the UI agree without sharing a Rust enum.
pub mod kind {
    pub const TOOL_CALL: &str = "tool_call";
    pub const TOOL_RESULT: &str = "tool_result";
    pub const TOOLS_LIST: &str = "tools_list";
    pub const TOOLS_PINNED: &str = "tools_pinned";
    pub const TOOLS_CHANGED: &str = "tools_changed";
    pub const APPROVAL: &str = "approval";
    pub const SERVER_START: &str = "server_start";
    pub const SERVER_EXIT: &str = "server_exit";
    pub const MALFORMED: &str = "malformed";
    pub const OVERSIZE: &str = "oversize";
    pub const ERROR: &str = "error";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_order_by_restrictiveness() {
        assert!(Decision::Deny > Decision::Ask);
        assert!(Decision::Ask > Decision::Allow);
        assert_eq!(
            [Decision::Allow, Decision::Deny, Decision::Ask]
                .into_iter()
                .max(),
            Some(Decision::Deny)
        );
    }
}
