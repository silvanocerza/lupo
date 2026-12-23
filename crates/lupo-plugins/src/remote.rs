//! Out-of-process plugins over JSON-RPC.
//!
//! A [`RemotePlugin`] connects to a subprocess, performs an `initialize`
//! handshake to learn which events it subscribes to, and registers a
//! [`RemoteEventHandler`] that forwards matching events and applies the returned
//! decision (and, optionally, a modified event).
//!
//! Wire format: the host calls `initialize` and `event`; the plugin answers
//! `initialize` with `{ "name", "version"?, "events": [names] }` and `event`
//! with `{ "decision": <Decision>, "event"?: <Event> }`.

use std::collections::HashSet;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;

use crate::bus::{Decision, EventHandler};
use crate::event::Event;
use crate::jsonrpc::RpcError;
use crate::manifest::CommandSpec;
use crate::plugin::{Plugin, PluginApi, PluginResult};
use crate::rpc::Connection;

/// What a plugin reports during the handshake.
#[derive(Debug, Clone, Deserialize)]
pub struct RemoteInfo {
    /// The plugin's reported name.
    #[serde(default)]
    pub name: String,
    /// The plugin's version, if any.
    #[serde(default)]
    pub version: Option<String>,
    /// The lifecycle and custom event names the plugin subscribes to.
    #[serde(default)]
    pub events: Vec<String>,
}

/// An out-of-process plugin.
pub struct RemotePlugin {
    name: String,
    connection: Arc<Connection>,
    events: HashSet<String>,
}

impl RemotePlugin {
    /// Perform the handshake on an established connection.
    pub async fn new(name: impl Into<String>, connection: Connection) -> Result<Self, RemoteError> {
        let name = name.into();
        let connection = Arc::new(connection);
        let params = json!({ "protocol": 1, "name": name });
        let value = connection.call("initialize", Some(params)).await?;
        let info: RemoteInfo =
            serde_json::from_value(value).map_err(|err| RemoteError::Protocol(err.to_string()))?;
        Ok(Self {
            name,
            connection,
            events: info.events.into_iter().collect(),
        })
    }

    /// Launch a plugin subprocess and handshake with it.
    pub async fn spawn(name: impl Into<String>, spec: &CommandSpec) -> Result<Self, RemoteError> {
        let connection = Connection::spawn(spec)?;
        Self::new(name, connection).await
    }

    /// The event names the plugin subscribes to.
    pub fn events(&self) -> impl Iterator<Item = &str> {
        self.events.iter().map(String::as_str)
    }
}

#[async_trait::async_trait]
impl Plugin for RemotePlugin {
    fn name(&self) -> &str {
        &self.name
    }

    async fn init(&self, api: &mut PluginApi) -> PluginResult {
        api.on(Arc::new(RemoteEventHandler::new(
            self.connection.clone(),
            self.events.clone(),
        )));
        Ok(())
    }
}

/// Forwards events to a remote plugin and applies its decision.
pub struct RemoteEventHandler {
    connection: Arc<Connection>,
    events: HashSet<String>,
}

impl RemoteEventHandler {
    /// Forward events whose names are in `events`.
    pub fn new(connection: Arc<Connection>, events: HashSet<String>) -> Self {
        Self { connection, events }
    }
}

#[async_trait::async_trait]
impl EventHandler for RemoteEventHandler {
    fn accepts(&self, event: &Event) -> bool {
        self.events.contains(event.name())
    }

    async fn handle(&self, event: &mut Event) -> Decision {
        let params = json!({ "event": event });
        let value = match self.connection.call("event", Some(params)).await {
            Ok(value) => value,
            Err(err) => {
                // Fail closed: if a plugin cannot answer, block the operation
                // rather than silently allowing it.
                tracing::error!(error = %err, "remote plugin event failed");
                return Decision::Block {
                    reason: format!("remote plugin error: {err}"),
                };
            }
        };

        if let Some(updated) = value.get("event")
            && let Ok(parsed) = serde_json::from_value::<Event>(updated.clone())
            && std::mem::discriminant(&parsed) == std::mem::discriminant(event)
        {
            *event = parsed;
        }

        value
            .get("decision")
            .and_then(|decision| serde_json::from_value::<Decision>(decision.clone()).ok())
            .unwrap_or(Decision::Continue)
    }
}

/// Errors connecting to or talking with a remote plugin.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    /// The plugin process could not be started.
    #[error("failed to spawn plugin: {0}")]
    Spawn(#[from] std::io::Error),
    /// A JSON-RPC call failed.
    #[error(transparent)]
    Rpc(#[from] RpcError),
    /// The handshake response was not valid.
    #[error("invalid handshake response: {0}")]
    Protocol(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EventBus;
    use crate::event::UserPromptSubmit;
    use crate::jsonrpc::{Message, Response, decode, encode};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn fake_plugin<R, W>(reader: R, mut writer: W, event_result: serde_json::Value)
    where
        R: tokio::io::AsyncRead + Unpin,
        W: tokio::io::AsyncWrite + Unpin,
    {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(Message::Request(request)) = decode(&line) else {
                continue;
            };
            let result = match request.method.as_str() {
                "initialize" => {
                    json!({ "name": "demo", "version": "1.0", "events": ["userPromptSubmit"] })
                }
                "event" => event_result.clone(),
                _ => json!({}),
            };
            let response = Message::Response(Response::success(request.id, result));
            writer
                .write_all(encode(&response).as_bytes())
                .await
                .unwrap();
            writer.write_all(b"\n").await.unwrap();
            writer.flush().await.unwrap();
        }
    }

    fn connect(event_result: serde_json::Value) -> Connection {
        let (host_read, plugin_write) = tokio::io::duplex(64 * 1024);
        let (plugin_read, host_write) = tokio::io::duplex(64 * 1024);
        tokio::spawn(fake_plugin(plugin_read, plugin_write, event_result));
        Connection::duplex(host_read, host_write)
    }

    fn prompt() -> Event {
        Event::UserPromptSubmit(UserPromptSubmit { text: "hi".into() })
    }

    #[tokio::test]
    async fn handshake_reads_subscribed_events() {
        let plugin = RemotePlugin::new("demo", connect(json!({}))).await.unwrap();
        assert_eq!(plugin.events().collect::<Vec<_>>(), ["userPromptSubmit"]);
    }

    #[tokio::test]
    async fn forwards_events_and_applies_the_decision() {
        let connection = Arc::new(connect(
            json!({ "decision": { "decision": "block", "reason": "no" } }),
        ));
        let handler =
            RemoteEventHandler::new(connection, HashSet::from(["userPromptSubmit".into()]));
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(handler));

        let decision = bus.dispatch(&mut prompt()).await;
        assert!(matches!(decision, Decision::Block { .. }));
    }

    /// A plugin that answers `initialize` but errors on `event`.
    async fn error_plugin<R, W>(reader: R, mut writer: W)
    where
        R: tokio::io::AsyncRead + Unpin,
        W: tokio::io::AsyncWrite + Unpin,
    {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(Message::Request(request)) = decode(&line) else {
                continue;
            };
            let response = match request.method.as_str() {
                "initialize" => Message::Response(Response::success(
                    request.id,
                    json!({ "name": "demo", "events": ["userPromptSubmit"] }),
                )),
                _ => Message::Response(Response::failure(request.id, RpcError::internal("boom"))),
            };
            writer
                .write_all(encode(&response).as_bytes())
                .await
                .unwrap();
            writer.write_all(b"\n").await.unwrap();
            writer.flush().await.unwrap();
        }
    }

    #[tokio::test]
    async fn plugin_errors_block_the_operation() {
        let (host_read, plugin_write) = tokio::io::duplex(64 * 1024);
        let (plugin_read, host_write) = tokio::io::duplex(64 * 1024);
        tokio::spawn(error_plugin(plugin_read, plugin_write));

        let connection = Arc::new(Connection::duplex(host_read, host_write));
        let handler =
            RemoteEventHandler::new(connection, HashSet::from(["userPromptSubmit".into()]));
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(handler));

        let decision = bus.dispatch(&mut prompt()).await;
        assert!(
            matches!(decision, Decision::Block { .. }),
            "got {decision:?}"
        );
    }

    #[tokio::test]
    async fn applies_a_modified_event() {
        let connection = Arc::new(connect(json!({
            "decision": { "decision": "continue" },
            "event": { "event": "userPromptSubmit", "text": "changed" },
        })));
        let handler =
            RemoteEventHandler::new(connection, HashSet::from(["userPromptSubmit".into()]));
        let mut bus = EventBus::new();
        bus.subscribe(Arc::new(handler));

        let mut event = prompt();
        bus.dispatch(&mut event).await;
        let Event::UserPromptSubmit(prompt) = event else {
            panic!("unexpected event")
        };
        assert_eq!(prompt.text, "changed");
    }
}
