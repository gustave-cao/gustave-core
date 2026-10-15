//! Model Context Protocol (MCP) server for the Gustave CAD suite.
//!
//! Tools are **generated from the operation registry** (ADR-0009): each operation
//! `core.object.create` becomes the tool `core_object_create`, with the operation's JSON
//! Schema as `inputSchema`, its description, and annotations derived from its risk level.
//! Every tool also accepts an optional `dry_run` boolean.
//!
//! Transport: newline-delimited JSON-RPC 2.0 over stdio (see [`McpServer::serve`]).

use gustave_api::{ExecOptions, OpError, Registry, Risk, Session, summary_markdown};
use gustave_document::Document;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

/// Protocol versions this server understands (newest first).
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Callback invoked after each successful write operation (e.g. to save the file).
pub type PersistFn = Box<dyn FnMut(&Document) -> Result<(), String>>;

/// An MCP server bound to one session (one document).
pub struct McpServer {
    registry: Registry,
    session: Session,
    persist: Option<PersistFn>,
}

/// Converts an operation id to an MCP tool name (`core.object.create` → `core_object_create`).
pub fn tool_name(op_id: &str) -> String {
    op_id.replace('.', "_")
}

const INSTRUCTIONS: &str = "Gustave is a parametric CAD suite. Start with \
core_document_summary to understand the document. Values: strings starting with '=' are \
expressions (\"= width / 2\"), strings with a unit are quantities (\"12 mm\"). Use \
dry_run=true to preview a change. Write operations are saved automatically; destructive \
operations may be refused by the user's policy.";

impl McpServer {
    /// Creates a server.
    pub fn new(registry: Registry, session: Session, persist: Option<PersistFn>) -> Self {
        Self {
            registry,
            session,
            persist,
        }
    }

    /// The session (e.g. for tests).
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Serves requests until EOF on `input`.
    pub fn serve(&mut self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(resp) = self.handle_line(&line) {
                writeln!(output, "{resp}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// Handles one JSON-RPC message; returns the response text (`None` for notifications).
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_response(
                    Value::Null,
                    -32700,
                    &format!("parse error: {e}"),
                ));
            }
        };
        if let Value::Array(batch) = &msg {
            let out: Vec<Value> = batch
                .iter()
                .filter_map(|m| self.handle(m))
                .filter_map(|s| serde_json::from_str(&s).ok())
                .collect();
            return (!out.is_empty()).then(|| Value::Array(out).to_string());
        }
        self.handle(&msg)
    }

    fn handle(&mut self, msg: &Value) -> Option<String> {
        let id = msg.get("id").cloned();
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let id = id?; // Notifications (no id) get no response.
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.tools_list()),
            "tools/call" => self.tools_call(&params),
            "resources/list" => Ok(json!({"resources": [{
                "uri": "gustave://document/summary",
                "name": "Document summary",
                "description": "Markdown overview of the open document",
                "mimeType": "text/markdown"
            }]})),
            "resources/read" => self.resources_read(&params),
            "prompts/list" => Ok(json!({"prompts": []})),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}).to_string(),
            Err((code, m)) => error_response(id, code, &m),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = if PROTOCOL_VERSIONS.contains(&requested) {
            requested
        } else {
            PROTOCOL_VERSIONS[0]
        };
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}, "resources": {}, "prompts": {}},
            "serverInfo": {"name": "gustave", "title": "Gustave CAD", "version": env!("CARGO_PKG_VERSION")},
            "instructions": INSTRUCTIONS
        })
    }

    fn tools_list(&self) -> Value {
        let tools: Vec<Value> = self
            .registry
            .specs()
            .into_iter()
            .map(|spec| {
                let mut schema = spec.params_schema.clone();
                if let Some(obj) = schema.as_object_mut() {
                    obj.remove("$schema");
                    obj.insert("type".into(), json!("object"));
                    let props = obj.entry("properties").or_insert_with(|| json!({}));
                    if let Some(p) = props.as_object_mut() {
                        p.insert(
                            "dry_run".into(),
                            json!({"type": "boolean", "description": "Preview without applying"}),
                        );
                    }
                }
                let mut description = spec.description.clone();
                for ex in &spec.examples {
                    description.push_str(&format!("\nExample — {}: {}", ex.description, ex.params));
                }
                json!({
                    "name": tool_name(&spec.id),
                    "title": spec.title,
                    "description": description,
                    "inputSchema": schema,
                    "annotations": {
                        "title": spec.title,
                        "readOnlyHint": spec.risk == Risk::Read,
                        "destructiveHint": spec.risk == Risk::Destructive,
                        "idempotentHint": spec.risk == Risk::Read,
                        "openWorldHint": spec.risk == Risk::Network,
                    }
                })
            })
            .collect();
        json!({"tools": tools})
    }

    fn tools_call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let op_id = self
            .registry
            .specs()
            .into_iter()
            .find(|s| tool_name(&s.id) == name)
            .map(|s| s.id.clone())
            .ok_or((-32602, format!("unknown tool: {name}")))?;
        let mut args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let dry_run = args
            .as_object_mut()
            .and_then(|o| o.remove("dry_run"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let risk = self
            .registry
            .spec(&op_id)
            .map(|s| s.risk)
            .unwrap_or(Risk::Read);
        let outcome = self.registry.execute(
            &mut self.session,
            &op_id,
            args,
            ExecOptions {
                dry_run,
                confirmed: false,
            },
        );
        Ok(match outcome {
            Ok(res) => {
                if !res.dry_run && risk != Risk::Read && !res.changes.is_empty() {
                    if let Some(p) = self.persist.as_mut() {
                        if let Err(e) = p(&self.session.doc) {
                            return Ok(tool_error(&format!(
                                "operation applied but saving failed: {e}"
                            )));
                        }
                    }
                }
                let structured = serde_json::to_value(&res).unwrap_or(Value::Null);
                json!({
                    "content": [{"type": "text", "text": serde_json::to_string_pretty(&structured).unwrap_or_default()}],
                    "structuredContent": structured,
                    "isError": false
                })
            }
            Err(OpError::PermissionDenied { op, risk }) => tool_error(&format!(
                "`{op}` is a {risk:?} operation and is not allowed by the user's current policy. \
                 Ask the user to perform it or to restart the server with a more permissive profile."
            )),
            Err(e) => tool_error(&e.to_string()),
        })
    }

    fn resources_read(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if uri != "gustave://document/summary" {
            return Err((-32002, format!("resource not found: {uri}")));
        }
        self.session.doc.recompute(&self.session.features);
        Ok(json!({"contents": [{
            "uri": uri,
            "mimeType": "text/markdown",
            "text": summary_markdown(&self.session.doc)
        }]}))
    }
}

fn tool_error(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn error_response(id: Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gustave_api::{Policy, default_registry};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn server(policy: Policy) -> (McpServer, Rc<RefCell<usize>>) {
        let saves = Rc::new(RefCell::new(0));
        let s2 = saves.clone();
        let session = Session::new(Document::new("test"), "mcp").with_policy(policy);
        let persist: PersistFn = Box::new(move |_| {
            *s2.borrow_mut() += 1;
            Ok(())
        });
        (
            McpServer::new(default_registry(), session, Some(persist)),
            saves,
        )
    }

    fn call(s: &mut McpServer, id: i64, method: &str, params: Value) -> Value {
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        serde_json::from_str(&s.handle_line(&line).expect("response")).expect("json")
    }

    #[test]
    fn handshake_and_tool_listing() {
        let (mut s, _) = server(Policy::WRITE);
        let init = call(
            &mut s,
            1,
            "initialize",
            json!({"protocolVersion": "2025-03-26"}),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(
            s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        let tools = call(&mut s, 2, "tools/list", json!({}));
        let list = tools["result"]["tools"].as_array().expect("tools");
        let create = list
            .iter()
            .find(|t| t["name"] == "core_object_create")
            .expect("create tool");
        assert_eq!(create["inputSchema"]["type"], "object");
        assert_eq!(create["annotations"]["readOnlyHint"], false);
        assert!(list.iter().any(|t| t["name"] == "core_document_summary"));
    }

    #[test]
    fn write_tools_modify_and_persist() {
        let (mut s, saves) = server(Policy::WRITE);
        let r = call(
            &mut s,
            1,
            "tools/call",
            json!({"name": "core_parameter_set", "arguments": {"name": "width", "value": "80 mm"}}),
        );
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(*saves.borrow(), 1);
        let r = call(
            &mut s,
            2,
            "tools/call",
            json!({"name": "core_expr_evaluate", "arguments": {"expression": "width / 2"}}),
        );
        assert_eq!(r["result"]["structuredContent"]["result"]["value"], "40 mm");
        assert_eq!(*saves.borrow(), 1, "read operations do not save");
    }

    #[test]
    fn dry_run_does_not_apply() {
        let (mut s, saves) = server(Policy::WRITE);
        let r = call(
            &mut s,
            1,
            "tools/call",
            json!({"name": "core_parameter_set", "arguments": {"name": "w", "value": "1 mm", "dry_run": true}}),
        );
        assert_eq!(r["result"]["structuredContent"]["dry_run"], true);
        assert!(
            !r["result"]["structuredContent"]["changes"]
                .as_array()
                .expect("changes")
                .is_empty()
        );
        assert!(s.session().doc.is_empty());
        assert_eq!(*saves.borrow(), 0);
    }

    #[test]
    fn policy_is_enforced() {
        let (mut s, _) = server(Policy::READ_ONLY);
        let r = call(
            &mut s,
            1,
            "tools/call",
            json!({"name": "core_parameter_set", "arguments": {"name": "w", "value": "1 mm"}}),
        );
        assert_eq!(r["result"]["isError"], true);
        assert!(s.session().doc.is_empty());
        assert_eq!(s.session().audit.len(), 1);
    }

    #[test]
    fn errors_are_reported() {
        let (mut s, _) = server(Policy::WRITE);
        let bad = s.handle_line("{not json").expect("resp");
        assert!(bad.contains("-32700"));
        let r = call(&mut s, 1, "nope", json!({}));
        assert_eq!(r["error"]["code"], -32601);
        let r = call(&mut s, 2, "tools/call", json!({"name": "unknown_tool"}));
        assert_eq!(r["error"]["code"], -32602);
        let r = call(
            &mut s,
            3,
            "resources/read",
            json!({"uri": "gustave://document/summary"}),
        );
        assert!(
            r["result"]["contents"][0]["text"]
                .as_str()
                .expect("md")
                .starts_with("# test")
        );
    }
}
