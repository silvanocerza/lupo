//! A JSON-RPC connection to an out-of-process plugin.
//!
//! [`Connection`] runs two background tasks: one writing queued messages to the
//! transport and one reading lines, routing responses to their pending callers
//! and forwarding requests/notifications from the plugin. It works over any
//! async reader/writer (a subprocess's stdio, or an in-memory duplex in tests).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::jsonrpc::{JSONRPC, Message, Notification, Request, RpcError, decode, encode};
use crate::manifest::CommandSpec;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

/// How long a call waits for a response before it is treated as failed.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A message sent by the plugin to the host.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// A request the plugin expects a response to.
    Request(Request),
    /// A notification needing no response.
    Notification(Notification),
}

/// A live JSON-RPC connection to a plugin.
pub struct Connection {
    out_tx: mpsc::UnboundedSender<Message>,
    incoming: Mutex<mpsc::UnboundedReceiver<Incoming>>,
    pending: Pending,
    next_id: AtomicU64,
    child: std::sync::Mutex<Option<Child>>,
}

impl Connection {
    /// Connect over an arbitrary reader/writer pair.
    pub fn duplex<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::build(reader, writer, None)
    }

    /// Launch a plugin subprocess and connect to its stdio.
    pub fn spawn(spec: &CommandSpec) -> std::io::Result<Self> {
        let mut command = Command::new(&spec.program);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        command
            .args(&spec.args)
            .envs(&spec.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = command.spawn()?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(log_stderr(stderr));
        }
        Ok(Self::build(stdout, stdin, Some(child)))
    }

    fn build<R, W>(reader: R, writer: W, child: Option<Child>) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));

        tokio::spawn(writer_loop(writer, out_rx));
        tokio::spawn(reader_loop(reader, in_tx, pending.clone()));

        Self {
            out_tx,
            incoming: Mutex::new(in_rx),
            pending,
            next_id: AtomicU64::new(1),
            child: std::sync::Mutex::new(child),
        }
    }

    /// Call a method and await its result, bounded by [`DEFAULT_CALL_TIMEOUT`].
    pub async fn call(&self, method: &str, params: Option<Value>) -> Result<Value, RpcError> {
        self.call_with_timeout(method, params, DEFAULT_CALL_TIMEOUT)
            .await
    }

    /// Send a request and return its id together with a receiver for its
    /// response. Use this for long-lived requests (`subscriptions/listen`),
    /// whose id is the subscription id.
    pub async fn start(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, RpcError>>), RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let request = Message::Request(Request {
            jsonrpc: JSONRPC.to_string(),
            id,
            method: method.to_string(),
            params,
        });
        if self.out_tx.send(request).is_err() {
            self.pending.lock().await.remove(&id);
            return Err(RpcError::transport("connection closed"));
        }
        Ok((id, rx))
    }

    /// Call a method and await its result within `timeout`.
    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let (id, rx) = self.start(method, params).await?;

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RpcError::transport("connection closed")),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(RpcError::transport(format!(
                    "call `{method}` timed out after {timeout:?}"
                )))
            }
        }
    }

    /// Send a notification.
    pub fn notify(&self, method: &str, params: Option<Value>) -> Result<(), RpcError> {
        let message = Message::Notification(Notification {
            jsonrpc: JSONRPC.to_string(),
            method: method.to_string(),
            params,
        });
        self.out_tx
            .send(message)
            .map_err(|_| RpcError::transport("connection closed"))
    }

    /// Receive the next message from the plugin.
    pub async fn next(&self) -> Option<Incoming> {
        self.incoming.lock().await.recv().await
    }

    /// The plugin process id, when the connection is a subprocess.
    pub fn process_id(&self) -> Option<u32> {
        self.child.lock().unwrap().as_ref().and_then(Child::id)
    }
}

async fn writer_loop<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut rx: mpsc::UnboundedReceiver<Message>,
) {
    while let Some(message) = rx.recv().await {
        let mut line = encode(&message);
        line.push('\n');
        if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
            break;
        }
    }
}

async fn reader_loop<R: AsyncRead + Unpin>(
    reader: R,
    tx: mpsc::UnboundedSender<Incoming>,
    pending: Pending,
) {
    let mut lines = BufReader::new(reader).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                match decode(&line) {
                    Ok(Message::Response(response)) => {
                        let sender = pending.lock().await.remove(&response.id);
                        if let Some(sender) = sender {
                            let _ = sender.send(response.into_result());
                        }
                    }
                    Ok(Message::Request(request)) => {
                        if tx.send(Incoming::Request(request)).is_err() {
                            break;
                        }
                    }
                    Ok(Message::Notification(notification)) => {
                        if tx.send(Incoming::Notification(notification)).is_err() {
                            break;
                        }
                    }
                    Err(err) => tracing::warn!(error = %err, "invalid JSON-RPC message"),
                }
            }
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(error = %err, "plugin stream error");
                break;
            }
        }
    }

    // The connection is gone; fail every in-flight call instead of letting them
    // wait for the timeout.
    let mut pending = pending.lock().await;
    for (_, sender) in pending.drain() {
        let _ = sender.send(Err(RpcError::transport("connection closed")));
    }
}

async fn log_stderr<R: AsyncRead + Unpin>(reader: R) {
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::warn!(target: "lupo_plugins::plugin", "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonrpc::Response;
    use serde_json::json;

    /// A plugin that answers `initialize` and `event`.
    async fn fake_plugin<R, W>(reader: R, mut writer: W)
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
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
                "event" => json!({ "decision": { "decision": "block", "reason": "no" } }),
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

    fn connected() -> Connection {
        let (host_read, plugin_write) = tokio::io::duplex(64 * 1024);
        let (plugin_read, host_write) = tokio::io::duplex(64 * 1024);
        tokio::spawn(fake_plugin(plugin_read, plugin_write));
        Connection::duplex(host_read, host_write)
    }

    #[tokio::test]
    async fn calls_and_awaits_results() {
        let connection = connected();
        let result = connection.call("initialize", None).await.unwrap();
        assert_eq!(result["name"], "demo");
    }

    #[tokio::test]
    async fn concurrent_calls_are_correlated() {
        let connection = connected();
        let (a, b) = tokio::join!(
            connection.call("initialize", None),
            connection.call("event", Some(json!({}))),
        );
        assert_eq!(a.unwrap()["name"], "demo");
        assert_eq!(b.unwrap()["decision"]["decision"], "block");
    }

    /// A plugin that reads requests but never answers.
    async fn silent_plugin<R, W>(reader: R, _writer: W)
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(_)) = lines.next_line().await {}
    }

    #[tokio::test]
    async fn call_times_out_when_the_plugin_is_silent() {
        let (host_read, plugin_write) = tokio::io::duplex(64 * 1024);
        let (plugin_read, host_write) = tokio::io::duplex(64 * 1024);
        tokio::spawn(silent_plugin(plugin_read, plugin_write));
        let connection = Connection::duplex(host_read, host_write);

        let err = connection
            .call_with_timeout("event", None, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(err.message.contains("timed out"), "got: {err}");
    }
}
