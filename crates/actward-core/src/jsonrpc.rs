//! Minimal JSON-RPC 2.0 envelope classification.
//!
//! The proxy forwards bytes it does not need to understand untouched, so this
//! module only answers "what kind of message is this line?" and never
//! re-serialises a message unless a caller explicitly asks it to.

use serde_json::Value;

/// A classified JSON-RPC message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: Value,
        method: String,
        params: Option<Value>,
    },
    Notification {
        method: String,
        params: Option<Value>,
    },
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<Value>,
    },
    /// A JSON-RPC batch (array). Elements are classified individually.
    Batch(Vec<Message>),
    /// Valid JSON that is not a recognisable JSON-RPC message.
    Other(Value),
}

/// Classify one line (without its trailing newline). Returns `None` when the
/// line is not valid JSON.
pub fn classify(line: &[u8]) -> Option<Message> {
    let trimmed = trim_ascii(line);
    if trimmed.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_slice(trimmed).ok()?;
    Some(classify_value(value))
}

pub fn classify_value(value: Value) -> Message {
    match value {
        Value::Array(items) => Message::Batch(items.into_iter().map(classify_value).collect()),
        Value::Object(mut map) => {
            let method = map.get("method").and_then(Value::as_str).map(str::to_owned);
            let has_id = map.contains_key("id");
            match (method, has_id) {
                (Some(method), true) => Message::Request {
                    id: map.remove("id").unwrap_or(Value::Null),
                    method,
                    params: map.remove("params"),
                },
                (Some(method), false) => Message::Notification {
                    method,
                    params: map.remove("params"),
                },
                (None, true) if map.contains_key("result") || map.contains_key("error") => {
                    Message::Response {
                        id: map.remove("id").unwrap_or(Value::Null),
                        result: map.remove("result"),
                        error: map.remove("error"),
                    }
                }
                _ => Message::Other(Value::Object(map)),
            }
        }
        other => Message::Other(other),
    }
}

/// A stable string key for a request id (ids may be numbers or strings, and
/// `1` and `"1"` are different ids).
pub fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

/// Build a JSON-RPC response line (with trailing newline) carrying `result`.
pub fn response_line(id: &Value, result: Value) -> Vec<u8> {
    let msg = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let mut out = serde_json::to_vec(&msg).expect("serialising a JSON value cannot fail");
    out.push(b'\n');
    out
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i + 1);
    &bytes[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_requests_notifications_and_responses() {
        let req =
            classify(br#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"x"}}"#);
        assert_eq!(
            req,
            Some(Message::Request {
                id: json!(7),
                method: "tools/call".into(),
                params: Some(json!({"name":"x"}))
            })
        );

        let note = classify(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        assert!(
            matches!(note, Some(Message::Notification { ref method, .. }) if method == "notifications/initialized")
        );

        let resp = classify(br#"{"jsonrpc":"2.0","id":"a","result":{}}"#);
        assert!(matches!(resp, Some(Message::Response { ref id, .. }) if id == &json!("a")));

        let err = classify(br#"{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"no"}}"#);
        assert!(matches!(
            err,
            Some(Message::Response { error: Some(_), .. })
        ));
    }

    #[test]
    fn tolerates_crlf_and_rejects_garbage() {
        assert!(classify(b"{\"jsonrpc\":\"2.0\",\"method\":\"x\"}\r").is_some());
        assert_eq!(classify(b"not json"), None);
        assert_eq!(classify(b"   "), None);
    }

    #[test]
    fn classifies_batches() {
        let batch =
            classify(br#"[{"jsonrpc":"2.0","id":1,"method":"a"},{"jsonrpc":"2.0","method":"b"}]"#);
        match batch {
            Some(Message::Batch(items)) => assert_eq!(items.len(), 2),
            other => panic!("expected batch, got {other:?}"),
        }
    }

    #[test]
    fn id_keys_distinguish_numbers_from_strings() {
        assert_ne!(id_key(&json!(1)), id_key(&json!("1")));
    }
}
