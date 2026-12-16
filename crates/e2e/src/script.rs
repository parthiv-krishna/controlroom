//! Building blocks for the fake agent's scenario: model replies whose tool calls use the agent
//! API the way `@controlroom/pi` does.

use serde_json::{Value, json};

/// A reply that says `text`.
pub fn say(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}]})
}

/// A reply that waits at gate `name` (released by the test) and then says `text`.
pub fn gate(name: &str, text: &str) -> Value {
    json!({"content": [{"type": "gate", "name": name}, {"type": "text", "text": text}]})
}

/// A reply with one tool call `name` (id `id`) whose execution is the agent API `calls`
/// (`(method, params)`, in order; see the fake agent's `agent` field).
pub fn tool(id: &str, name: &str, calls: &[(&str, Value)]) -> Value {
    let calls: Vec<Value> = calls
        .iter()
        .map(|(method, params)| json!({"method": method, "params": params}))
        .collect();
    json!({"content": [{"type": "tool_call", "id": id, "name": name,
        "args": calls.first().map_or(Value::Null, |c| c["params"].clone()), "agent": calls}]})
}

/// A scenario with these replies (anything after them answers `ok`).
pub fn scenario(replies: Vec<Value>) -> Value {
    json!({"replies": replies})
}
