//! JSON-RPC 2.0 message types for the out-of-process plugin protocol.
//!
//! Messages are exchanged as newline-delimited JSON: one message per line on the
//! plugin's stdin/stdout.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The JSON-RPC version string.
pub const JSONRPC: &str = "2.0";

/// A request expecting a response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

/// A response to a [`Request`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    /// A successful response.
    pub fn success(id: u64, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC.to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    /// An error response.
    pub fn failure(id: u64, error: RpcError) -> Self {
        Self {
            jsonrpc: JSONRPC.to_string(),
            id,
            result: None,
            error: Some(error),
        }
    }

    /// Convert into the result, mapping an error response to `Err`.
    pub fn into_result(self) -> Result<Value, RpcError> {
        match (self.result, self.error) {
            (_, Some(error)) => Err(error),
            (Some(result), None) => Ok(result),
            (None, None) => Ok(Value::Null),
        }
    }
}

/// A request that expects no response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

/// Any JSON-RPC message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Message {
    Request(Request),
    Response(Response),
    Notification(Notification),
}

/// A JSON-RPC error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("rpc error {code}: {message}")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// The peer sent malformed JSON.
    pub fn parse(message: impl Into<String>) -> Self {
        Self::new(-32700, message)
    }

    /// The requested method does not exist.
    pub fn method_not_found(method: &str) -> Self {
        Self::new(-32601, format!("method not found: {method}"))
    }

    /// The method parameters were invalid.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }

    /// An internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(-32603, message)
    }

    /// The connection failed.
    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(-32000, message)
    }
}

/// Serialize a message to a single line (without the trailing newline).
pub fn encode(message: &Message) -> String {
    serde_json::to_string(message).expect("JSON-RPC messages always serialize")
}

/// Parse a single line into a message.
pub fn decode(line: &str) -> Result<Message, RpcError> {
    serde_json::from_str(line).map_err(|err| RpcError::parse(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_each_message_kind() {
        let request = decode(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#).unwrap();
        assert!(matches!(request, Message::Request(_)));

        let response = decode(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).unwrap();
        assert!(matches!(response, Message::Response(_)));

        let notification = decode(r#"{"jsonrpc":"2.0","method":"event"}"#).unwrap();
        assert!(matches!(notification, Message::Notification(_)));
    }

    #[test]
    fn round_trips_a_request() {
        let message = Message::Request(Request {
            jsonrpc: JSONRPC.to_string(),
            id: 7,
            method: "event".to_string(),
            params: Some(json!({ "name": "x" })),
        });
        assert_eq!(decode(&encode(&message)).unwrap(), message);
    }

    #[test]
    fn response_into_result_maps_errors() {
        let ok = Response::success(1, json!({ "a": 1 }));
        assert_eq!(ok.into_result().unwrap(), json!({ "a": 1 }));

        let err = Response::failure(1, RpcError::internal("boom"));
        assert!(err.into_result().is_err());
    }

    #[test]
    fn malformed_json_is_a_parse_error() {
        assert_eq!(decode("{ not json }").unwrap_err().code, -32700);
    }
}
