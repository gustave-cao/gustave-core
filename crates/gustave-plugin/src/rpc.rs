//! Messages of the `gustave-rpc` protocol, version 0 (`gustave-spec/plugin/gustave-rpc-v0.md`).
//!
//! JSON-RPC 2.0, one message per line (UTF-8, `\n`) on the standard input and output of
//! the plugin process; its error output is a free text log kept by the host. Both sides
//! send requests: the host calls `plugin.describe` and `plugin.op.run`, the plugin calls
//! back the read methods of the host while it runs an operation.

use serde_json::{Value, json};

/// Protocol name and major version, exchanged by `plugin.describe`.
pub const PROTOCOL: &str = "gustave-rpc/0";

/// Largest message accepted from a plugin (bytes, one line).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Host → plugin: handshake and catalogue (first call after every start).
pub const DESCRIBE: &str = "plugin.describe";
/// Host → plugin: run an operation, answer `{steps, result, label}`.
pub const OP_RUN: &str = "plugin.op.run";
/// Host → plugin (notification): stop now.
pub const SHUTDOWN: &str = "plugin.shutdown";
/// Plugin → host (notification): log line `{level, message}`.
pub const LOG: &str = "log";

/// Plugin → host read methods, and the core operation each one runs.
pub const READ_METHODS: &[(&str, &str)] = &[
    ("document.summary", "core.document.summary"),
    ("object.get", "core.object.get"),
    ("object.list", "core.object.list"),
    ("parameter.list", "core.parameter.list"),
];
/// Plugin → host: any read operation of the registry, `{op, params}`.
pub const OP_READ: &str = "op.read";

/// JSON-RPC error codes used by the host.
pub mod error_codes {
    /// Method not found.
    pub const METHOD_NOT_FOUND: i64 = -32601;
    /// Invalid params.
    pub const INVALID_PARAMS: i64 = -32602;
    /// The operation called back failed: `data` carries `{code, params}` (ADR-0021).
    pub const OPERATION_FAILED: i64 = -32000;
}

/// An error answer of a JSON-RPC request.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    /// JSON-RPC code.
    pub code: i64,
    /// Message.
    pub message: String,
    /// Optional data (`{code, params}` for Gustave errors).
    pub data: Option<Value>,
}

impl RpcError {
    /// Error answer from a structured fault.
    pub fn from_fault(f: &gustave_document::Fault) -> Self {
        RpcError {
            code: error_codes::OPERATION_FAILED,
            message: f.message.clone(),
            data: Some(json!({"code": f.code, "params": f.params})),
        }
    }
}

/// A message received from the plugin.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Answer to a host request.
    Response {
        /// Id of the request.
        id: Value,
        /// Result or error.
        outcome: Result<Value, RpcError>,
    },
    /// Request of the plugin (callback), to answer.
    Request {
        /// Id to answer with.
        id: Value,
        /// Method.
        method: String,
        /// Params (`null` when absent).
        params: Value,
    },
    /// Notification (no answer).
    Notification {
        /// Method.
        method: String,
        /// Params.
        params: Value,
    },
}

/// Parses one line sent by the plugin.
pub fn parse(line: &str) -> Result<Incoming, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("not JSON: {e}"))?;
    let Some(o) = v.as_object() else {
        return Err("message is not a JSON object".into());
    };
    if o.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err("missing `\"jsonrpc\": \"2.0\"`".into());
    }
    let params = o.get("params").cloned().unwrap_or(Value::Null);
    match (o.get("method"), o.get("id")) {
        (Some(Value::String(m)), Some(id)) => Ok(Incoming::Request {
            id: id.clone(),
            method: m.clone(),
            params,
        }),
        (Some(Value::String(m)), None) => Ok(Incoming::Notification {
            method: m.clone(),
            params,
        }),
        (Some(_), _) => Err("`method` is not a string".into()),
        (None, Some(id)) => {
            let outcome = match (o.get("result"), o.get("error")) {
                (Some(r), None) => Ok(r.clone()),
                (None, Some(e)) => Err(RpcError {
                    code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    data: e.get("data").cloned(),
                }),
                _ => return Err("a response needs exactly one of `result` and `error`".into()),
            };
            Ok(Incoming::Response {
                id: id.clone(),
                outcome,
            })
        }
        (None, None) => Err("neither a request nor a response".into()),
    }
}

/// A request line.
pub fn request(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

/// A notification line.
pub fn notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

/// A response line.
pub fn response(id: &Value, outcome: Result<Value, RpcError>) -> String {
    match outcome {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err(e) => {
            let mut err = json!({"code": e.code, "message": e.message});
            if let Some(d) = e.data {
                err["data"] = d;
            }
            json!({"jsonrpc": "2.0", "id": id, "error": err})
        }
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_four_kinds_and_refuses_the_rest() {
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","id":1,"result":{"a":1}}"#),
            Ok(Incoming::Response { outcome: Ok(_), .. })
        ));
        let e = parse(
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"x","data":{"code":"c"}}}"#,
        );
        assert!(matches!(
            e,
            Ok(Incoming::Response {
                outcome: Err(RpcError { code: -1, .. }),
                ..
            })
        ));
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","id":"a","method":"object.get","params":{}}"#),
            Ok(Incoming::Request { .. })
        ));
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","method":"log"}"#),
            Ok(Incoming::Notification { .. })
        ));
        for bad in [
            "",
            "[]",
            "{}",
            r#"{"jsonrpc":"1.0","id":1,"result":1}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lines_round_trip() {
        let r = response(
            &json!(3),
            Err(RpcError {
                code: -32000,
                message: "m".into(),
                data: Some(json!({"code": "c"})),
            }),
        );
        assert!(matches!(
            parse(&r),
            Ok(Incoming::Response {
                outcome: Err(_),
                ..
            })
        ));
        assert!(!request(1, OP_RUN, json!({})).contains('\n'));
    }
}
