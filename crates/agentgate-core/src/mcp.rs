//! The few MCP shapes AgentGate inspects: `tools/call` and `tools/list`.

use serde_json::{Value, json};

pub const METHOD_TOOLS_CALL: &str = "tools/call";
pub const METHOD_TOOLS_LIST: &str = "tools/list";
pub const METHOD_INITIALIZE: &str = "initialize";
pub const NOTIFY_CANCELLED: &str = "notifications/cancelled";

/// The interesting parts of `tools/call` params.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
}

pub fn parse_tool_call(params: Option<&Value>) -> Option<ToolCall> {
    let params = params?;
    let name = params.get("name")?.as_str()?.to_owned();
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Some(ToolCall { name, arguments })
}

/// A tool definition from a `tools/list` result.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl ToolDef {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
        })
    }
}

pub fn parse_tools_list(result: &Value) -> Vec<ToolDef> {
    result
        .get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| {
                    Some(ToolDef {
                        name: t.get("name")?.as_str()?.to_owned(),
                        description: t
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        input_schema: t.get("inputSchema").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `id` of the request a `notifications/cancelled` refers to.
pub fn cancelled_request_id(params: Option<&Value>) -> Option<Value> {
    params?.get("requestId").cloned()
}

/// A tool result telling the model the call was blocked. A tool-level error
/// (`isError: true`) is used instead of a JSON-RPC error so agents show the
/// reason to the model instead of treating the server as broken.
pub fn blocked_result(text: &str) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": text }],
    })
}

/// Whether a `tools/call` result reports a tool error.
pub fn result_is_error(result: &Value) -> bool {
    result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_calls() {
        let call = parse_tool_call(Some(
            &json!({"name":"read_file","arguments":{"path":"/tmp/x"}}),
        ))
        .unwrap();
        assert_eq!(call.name, "read_file");
        assert_eq!(call.arguments, json!({"path":"/tmp/x"}));

        let no_args = parse_tool_call(Some(&json!({"name":"ping"}))).unwrap();
        assert_eq!(no_args.arguments, json!({}));

        assert!(parse_tool_call(Some(&json!({"arguments":{}}))).is_none());
        assert!(parse_tool_call(None).is_none());
    }

    #[test]
    fn parses_tools_lists() {
        let tools = parse_tools_list(&json!({"tools":[
            {"name":"a","description":"A","inputSchema":{"type":"object"}},
            {"name":"b"},
            {"description":"no name"}
        ]}));
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[1].description, "");
    }
}
