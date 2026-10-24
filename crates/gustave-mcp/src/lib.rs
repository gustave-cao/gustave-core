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

/// An MCP server bound to one session (one document). When the session carries a
/// [`gustave_api::ProjectScope`], every tool call is confined to that project by the
/// registry (paths, object ids) and resources of other documents are refused (ADR-0016).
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
            "resources/list" => Ok(self.resources_list()),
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
            // Code et paramètres stables à côté du texte (ADR-0021).
            Err(e) => {
                let mut v = tool_error(&e.to_string());
                v["structuredContent"] = json!({"error": e.fault()});
                v
            }
        })
    }

    /// Resources of the session's own project only (ADR-0016): `gustave://doc/{id}/summary`
    /// and its alias `gustave://document/summary`.
    fn resources_list(&self) -> Value {
        json!({"resources": [{
            "uri": format!("gustave://doc/{}/summary", self.session.doc.meta.id),
            "name": "Document summary",
            "description": "Markdown overview of the open document",
            "mimeType": "text/markdown"
        }, {
            "uri": "gustave://document/summary",
            "name": "Document summary (alias)",
            "description": "Markdown overview of the open document",
            "mimeType": "text/markdown"
        }]})
    }

    fn resources_read(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let own = format!("gustave://doc/{}/", self.session.doc.meta.id);
        if let Some(rest) = uri.strip_prefix("gustave://doc/") {
            if !uri.starts_with(&own) {
                // Ressource d'un autre projet : refus typé, inscrit au journal d'audit.
                let doc = rest.split('/').next().unwrap_or_default();
                let refusal = gustave_api::ScopeError {
                    violation: gustave_api::ScopeViolation::OtherDocument,
                    detail: format!("`{doc}` is not the document of this session"),
                };
                let e = refusal.into_op_error("mcp.resources.read");
                self.session.record_audit(gustave_api::AuditEntry::note(
                    "mcp.resources.read",
                    Risk::Read,
                    &self.session.origin,
                    json!({"uri": uri}),
                    e.to_string(),
                ));
                return Err((-32002, e.to_string()));
            }
        }
        if uri != "gustave://document/summary" && uri != format!("{own}summary") {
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

impl McpServer {
    /// Serves the MCP "streamable HTTP" transport on `addr` (must be a loopback address).
    ///
    /// Every request must carry `Authorization: Bearer <token>`. Requests with an `Origin`
    /// header other than `http://localhost`/`http://127.0.0.1` are rejected (DNS rebinding
    /// protection). `POST /mcp` takes one JSON-RPC message or batch and answers with JSON;
    /// `GET /mcp` (server-sent events) is not offered and returns 405.
    /// `max_requests` stops the server after that many requests (for tests); `None` = forever.
    pub fn serve_http(
        &mut self,
        addr: std::net::SocketAddr,
        token: &str,
        max_requests: Option<usize>,
        ready: impl FnOnce(std::net::SocketAddr),
    ) -> std::io::Result<()> {
        if !addr.ip().is_loopback() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the MCP HTTP transport only listens on loopback addresses",
            ));
        }
        let server = tiny_http::Server::http(addr).map_err(std::io::Error::other)?;
        let local = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| std::io::Error::other("not an IP listener"))?;
        ready(local);
        for (index, mut req) in server.incoming_requests().enumerate() {
            let header = |name: &str| {
                req.headers()
                    .iter()
                    .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
                    .map(|h| h.value.as_str().to_string())
            };
            let authorized = header("Authorization").as_deref() == Some(&format!("Bearer {token}"));
            let origin_ok = header("Origin").is_none_or(|o| {
                ["http://localhost", "http://127.0.0.1", "https://localhost"]
                    .iter()
                    .any(|allowed| o == *allowed || o.starts_with(&format!("{allowed}:")))
            });
            let json_header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
                    .map_err(|()| std::io::Error::other("header"))?;
            let response = if !origin_ok {
                tiny_http::Response::from_string("forbidden origin").with_status_code(403)
            } else if !authorized {
                tiny_http::Response::from_string("unauthorized").with_status_code(401)
            } else if req.url() != "/mcp" {
                tiny_http::Response::from_string("not found").with_status_code(404)
            } else if *req.method() != tiny_http::Method::Post {
                tiny_http::Response::from_string("method not allowed").with_status_code(405)
            } else {
                let mut body = String::new();
                let limited = std::io::Read::take(req.as_reader(), 16 * 1024 * 1024);
                let mut limited = limited;
                std::io::Read::read_to_string(&mut limited, &mut body)?;
                match self.handle_line(&body) {
                    Some(resp) => tiny_http::Response::from_string(resp).with_header(json_header),
                    None => tiny_http::Response::from_string("").with_status_code(202),
                }
            };
            let _ = req.respond(response);
            if max_requests.is_some_and(|m| index + 1 >= m) {
                break;
            }
        }
        Ok(())
    }
}

/// Generates a random bearer token (hex, 128 bits) from the OS clock and process data.
/// Not a cryptographic RNG; sufficient for a loopback-only, per-session token.
pub fn generate_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for _ in 0..2 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default(),
        );
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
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

    /// A failed tool call carries the stable code of the error next to its text
    /// (ADR-0021).
    #[test]
    fn tool_errors_carry_their_code() {
        let (mut s, _) = server(Policy::READ_ONLY);
        let r = call(
            &mut s,
            1,
            "tools/call",
            json!({"name": "core_object_get", "arguments": {"object": "Nope"}}),
        );
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(
            r["result"]["structuredContent"]["error"]["code"],
            gustave_document::codes::DOC_NAME_NOT_FOUND,
            "{r}"
        );
        assert_eq!(
            r["result"]["structuredContent"]["error"]["params"]["name"],
            "Nope"
        );
    }

    #[test]
    fn batch_tool_is_one_audited_transaction() {
        let (mut s, saves) = server(Policy::WRITE);
        let tools = call(&mut s, 1, "tools/list", json!({}));
        assert!(
            tools["result"]["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .any(|t| t["name"] == "core_batch")
        );
        let r = call(
            &mut s,
            2,
            "tools/call",
            json!({"name": "core_batch", "arguments": {"steps": [
                {"op": "core.parameter.set", "params": {"name": "a", "value": "1 mm"}},
                {"op": "core.parameter.set", "params": {"name": "b", "value": "a * 2"}}
            ]}}),
        );
        assert_eq!(r["result"]["isError"], false, "{r}");
        let created = &r["result"]["structuredContent"]["created"];
        assert_eq!(created.as_array().map(Vec::len), Some(2), "{created}");
        assert_eq!(*saves.borrow(), 1, "saved once");
        assert_eq!(s.session().doc.undo_labels().len(), 1);
        // A destructive step is refused under the write policy: nothing applied.
        let r = call(
            &mut s,
            3,
            "tools/call",
            json!({"name": "core_batch", "arguments": {"steps": [
                {"op": "core.parameter.set", "params": {"name": "c", "value": "1 mm"}},
                {"op": "core.object.delete", "params": {"object": "b"}}
            ]}}),
        );
        assert_eq!(r["result"]["isError"], true);
        assert!(s.session().doc.by_name("c").is_none());
        let audit = &s.session().audit;
        assert_eq!(audit.len(), 2);
        assert!(
            audit
                .iter()
                .all(|a| a.op == "core.batch" && a.origin == "mcp")
        );
    }

    #[test]
    fn http_transport_requires_token_and_loopback() {
        use std::io::{Read, Write};
        let (mut s, _) = server(Policy::WRITE);
        assert!(
            s.serve_http("0.0.0.0:0".parse().expect("addr"), "t", Some(1), |_| {})
                .is_err(),
            "non-loopback must be refused"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let (mut s, _) = server(Policy::WRITE);
            s.serve_http(
                "127.0.0.1:0".parse().expect("addr"),
                "secret",
                Some(3),
                |a| {
                    let _ = tx.send(a);
                },
            )
        });
        let addr = rx.recv().expect("ready");
        let post = |auth: &str, origin: Option<&str>, body: &str| -> String {
            let mut c = std::net::TcpStream::connect(addr).expect("connect");
            let origin = origin
                .map(|o| format!("Origin: {o}\r\n"))
                .unwrap_or_default();
            write!(
                c,
                "POST /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {auth}\r\n{origin}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("write");
            let mut out = String::new();
            c.read_to_string(&mut out).expect("read");
            out
        };
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        assert!(post("wrong", None, ping).starts_with("HTTP/1.1 401"));
        assert!(post("secret", Some("http://evil.example"), ping).starts_with("HTTP/1.1 403"));
        let ok = post("secret", Some("http://localhost:3000"), ping);
        assert!(
            ok.starts_with("HTTP/1.1 200") && ok.contains("\"result\":{}"),
            "{ok}"
        );
        handle.join().expect("thread").expect("served");
        assert_eq!(generate_token().len(), 32);
    }

    #[test]
    fn calls_naming_another_project_are_refused_and_audited() {
        use gustave_api::ProjectScope;
        use std::sync::Arc;
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.gustaveproj");
        let b = dir.path().join("b.gustaveproj");
        std::fs::create_dir_all(&a).expect("mkdir");
        std::fs::create_dir_all(&b).expect("mkdir");
        // Deux projets ouverts dans le même processus : chaque serveur est lié au sien.
        let mut other = Session::new(Document::new("b"), "mcp");
        default_registry()
            .execute(
                &mut other,
                "core.parameter.set",
                json!({"name": "secret", "value": "1 mm"}),
                ExecOptions::default(),
            )
            .expect("setup");
        let foreign = other.doc.by_name("secret").expect("secret").id.to_string();
        let mut session = Session::new(Document::new("a"), "mcp");
        session.scope = Some(Arc::new(
            ProjectScope::for_document(&a)
                .expect("scope")
                .with_other_project(&b),
        ));
        let mut s = McpServer::new(default_registry(), session, None);
        let list = call(&mut s, 1, "resources/list", json!({}));
        let own = format!("gustave://doc/{}/summary", s.session().doc.meta.id);
        assert_eq!(list["result"]["resources"][0]["uri"], own.as_str());
        let r = call(&mut s, 2, "resources/read", json!({"uri": own}));
        assert!(r["result"]["contents"][0]["text"].is_string(), "{r}");
        let r = call(
            &mut s,
            3,
            "resources/read",
            json!({"uri": format!("gustave://doc/{}/summary", other.doc.meta.id)}),
        );
        assert!(
            r["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("other-document")),
            "{r}"
        );
        let r = call(
            &mut s,
            4,
            "tools/call",
            json!({"name": "core_object_get", "arguments": {"object": foreign}}),
        );
        assert_eq!(r["result"]["isError"], true);
        let text = r["result"]["content"][0]["text"].as_str().expect("text");
        assert!(text.contains("foreign-object"), "{text}");
        let audit = &s.session().audit;
        assert_eq!(audit.len(), 2, "both refusals audited");
        assert!(audit[0].outcome.contains("other-document"));
        assert!(audit[1].op == "core.object.get" && audit[1].outcome.contains("foreign-object"));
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
