//! The JSON-RPC side of MCP: the handshake, `tools/list` and `tools/call`. What the tools do
//! is in `tools.rs`.

use serde_json::{Value, json};

use crate::tools::{self, Session};

/// The protocol versions this server speaks, newest first. A client asking for one of them
/// gets it; any other gets the newest, and decides itself whether it can go on.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

const INSTRUCTIONS: &str = "Open Engine Lib: an Engine DJ library (the database Denon/Engine DJ \
players and Engine DJ Desktop use). Start with open_library (list_recent_libraries says which \
libraries the Open Engine Lib app opened lately). Every edit goes to a working copy of the \
library's databases, never to the library itself: get_unsaved_changes shows what differs, and \
save_changes writes it to the library, which only do when the user asks for it. Track and \
playlist ids are only valid while the library stays open, and playlist ids after a created, \
deleted or moved playlist change: take them from the latest answer or list_playlists.";

pub struct Server {
    session: Session,
}

impl Server {
    pub fn new(session: Session) -> Self {
        Self { session }
    }

    /// Answers one message from the client: the reply to send, or none for a notification
    /// (or a response the client sent us, which we never ask for).
    pub async fn handle(&mut self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => return Some(error_reply(Value::Null, PARSE_ERROR, &error.to_string())),
        };
        let Some(object) = message.as_object() else {
            return Some(error_reply(
                Value::Null,
                INVALID_REQUEST,
                "expected one JSON-RPC message (batches are not supported)",
            ));
        };
        let id = object.get("id").cloned();
        let Some(method) = object.get("method").and_then(Value::as_str) else {
            return id.map(|id| error_reply(id, INVALID_REQUEST, "no method"));
        };
        // A notification (`notifications/initialized`, `notifications/cancelled`, ...) needs
        // nothing from us.
        let id = id?;
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        Some(match self.call(method, params).await {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => error_reply(id, code, &message),
        })
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = asked
                    .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {
                        "name": "open-engine-lib",
                        "title": "Open Engine Lib",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": INSTRUCTIONS,
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools::definitions()})),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or((INVALID_PARAMS, "no tool name".to_owned()))?;
                if !tools::exists(name) {
                    return Err((INVALID_PARAMS, format!("unknown tool: {name}")));
                }
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                // A tool that fails says why in its result, for the model to read.
                Ok(match self.session.call(name, &arguments).await {
                    Ok(result) => json!({
                        "content": [{"type": "text", "text": result.to_string()}],
                        "isError": false,
                    }),
                    Err(error) => json!({
                        "content": [{"type": "text", "text": error}],
                        "isError": true,
                    }),
                })
            }
            _ => Err((METHOD_NOT_FOUND, format!("unknown method: {method}"))),
        }
    }
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(server: &mut Server, message: Value) -> Option<Value> {
        server.handle(&message.to_string()).await
    }

    #[tokio::test]
    async fn shakes_hands_lists_the_tools_and_ignores_notifications() {
        let mut server = Server::new(Session::default());
        let reply = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                              "clientInfo": {"name": "test", "version": "0"}}}),
        )
        .await
        .unwrap();
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert!(reply["result"]["capabilities"]["tools"].is_object());

        let unknown_version = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize",
                   "params": {"protocolVersion": "1999-01-01"}}),
        )
        .await
        .unwrap();
        assert_eq!(
            unknown_version["result"]["protocolVersion"],
            PROTOCOL_VERSIONS[0]
        );

        assert_eq!(
            ask(
                &mut server,
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
            )
            .await,
            None
        );

        let tools = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": "t", "method": "tools/list"}),
        )
        .await
        .unwrap();
        let tools = tools["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|tool| tool["name"] == "search_tracks"));
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
            assert!(tool["description"].as_str().is_some_and(|d| !d.is_empty()));
        }

        let pong = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}),
        )
        .await
        .unwrap();
        assert_eq!(pong["result"], json!({}));
    }

    #[tokio::test]
    async fn says_what_is_wrong() {
        let mut server = Server::new(Session::default());
        let garbled = server.handle("{not json").await.unwrap();
        assert_eq!(garbled["error"]["code"], PARSE_ERROR);
        let batch = ask(
            &mut server,
            json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}]),
        )
        .await
        .unwrap();
        assert_eq!(batch["error"]["code"], INVALID_REQUEST);
        let unknown = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 1, "method": "nope"}),
        )
        .await
        .unwrap();
        assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);
        let no_tool = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "nope", "arguments": {}}}),
        )
        .await
        .unwrap();
        assert_eq!(no_tool["error"]["code"], INVALID_PARAMS);
        // A tool that can't do what it is asked says so in its result.
        let no_library = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "list_playlists", "arguments": {}}}),
        )
        .await
        .unwrap();
        assert_eq!(no_library["result"]["isError"], true);
    }
}
