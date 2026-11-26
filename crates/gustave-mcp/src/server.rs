//! JSON-RPC handling of the MCP server: tools generated from the registry, document
//! tools, resources, policy and confirmations (ADR-0009, ADR-0014, ADR-0043).

use crate::backend::{Backend, Call, DocInfo, JournalEntry};
use crate::policy::{ConfirmRequest, Confirmation, Decision, SharedPolicy};
use gustave_api::{ExecOptions, OpError, Registry, Risk};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Protocol versions this server understands (newest first).
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Converts an operation id to an MCP tool name (`core.object.create` → `core_object_create`).
pub fn tool_name(op_id: &str) -> String {
    op_id.replace('.', "_")
}

/// Operations never offered to a model: the history is a gesture of the user (ADR-0014).
pub fn is_hidden_op(op_id: &str) -> bool {
    op_id.starts_with("core.history.")
}

const INSTRUCTIONS: &str = "Gustave is a parametric CAD suite. Several documents can be \
open: documents_list shows them, documents_open / documents_create / documents_save / \
documents_close manage them, and every operation tool takes an optional `document` (id, \
file name or path; default: the active document). Start with core_document_summary. \
Values: strings starting with '=' are expressions (\"= width / 2\"), strings with a unit \
are quantities (\"12 mm\"). Use dry_run=true to preview a change. Paths must stay inside \
the working folders the user allowed. Operations beyond the user's permissions are \
confirmed or refused by the user; permissions_get reads them. Only the user can change \
them.";

/// Tools of the session itself (not operations of the registry).
struct SessionTool {
    name: &'static str,
    /// Identifier used by the policy lists (`mcp.documents.open`…).
    op: &'static str,
    risk: Risk,
    title: &'static str,
    description: &'static str,
    schema: fn() -> Value,
}

fn doc_prop() -> Value {
    json!({"type": "string", "description": "Target document: id, file name or path (default: the active document)"})
}

const SESSION_TOOLS: &[SessionTool] = &[
    SessionTool {
        name: "documents_list",
        op: "mcp.documents.list",
        risk: Risk::Read,
        title: "List open documents",
        description: "Lists the open documents (id, name, file, unsaved changes, active) and the allowed working folders.",
        schema: || json!({"type": "object", "properties": {}}),
    },
    SessionTool {
        name: "documents_active",
        op: "mcp.documents.active",
        risk: Risk::Read,
        title: "Active document",
        description: "The active document: the one shown in the application, target of the operations called without `document`.",
        schema: || json!({"type": "object", "properties": {}}),
    },
    SessionTool {
        name: "documents_open",
        op: "mcp.documents.open",
        risk: Risk::Read,
        title: "Open a document",
        description: "Opens a .gustave file or .gustaveproj folder inside the allowed working folders and makes it active (an open document is just made active).",
        schema: || {
            json!({"type": "object", "required": ["path"], "properties": {
                "path": {"type": "string", "description": "Document path (relative paths start from the first working folder)"}
            }})
        },
    },
    SessionTool {
        name: "documents_create",
        op: "mcp.documents.create",
        risk: Risk::Write,
        title: "Create a document",
        description: "Creates an empty document and makes it active; with `path` (a new .gustave file or .gustaveproj folder inside the working folders) it is saved at once.",
        schema: || {
            json!({"type": "object", "properties": {
                "path": {"type": "string", "description": "File to create (optional)"},
                "title": {"type": "string", "description": "Title of the document"}
            }})
        },
    },
    SessionTool {
        name: "documents_save",
        op: "mcp.documents.save",
        risk: Risk::Write,
        title: "Save a document",
        description: "Saves a document to its file, or to `path` (save as). Replacing another existing file is destructive.",
        schema: || {
            json!({"type": "object", "properties": {
                "document": doc_prop(),
                "path": {"type": "string", "description": "New file (save as, optional)"}
            }})
        },
    },
    SessionTool {
        name: "documents_close",
        op: "mcp.documents.close",
        risk: Risk::Write,
        title: "Close a document",
        description: "Closes a document. A document with unsaved changes is refused unless `discard` is true (destructive: the changes are lost).",
        schema: || {
            json!({"type": "object", "properties": {
                "document": doc_prop(),
                "discard": {"type": "boolean", "description": "Discard unsaved changes"}
            }})
        },
    },
    SessionTool {
        name: "permissions_get",
        op: "mcp.permissions.get",
        risk: Risk::Read,
        title: "Read the permissions",
        description: "Reads what the user allows language models to do without asking. Read only: only the user changes them, in the application.",
        schema: || json!({"type": "object", "properties": {}}),
    },
];

/// An MCP server over a [`Backend`] holding the documents.
pub struct McpServer<B: Backend> {
    registry: Registry,
    backend: B,
    policy: SharedPolicy,
    client: String,
}

impl<B: Backend> McpServer<B> {
    /// Creates a server.
    pub fn new(registry: Registry, backend: B, policy: SharedPolicy) -> Self {
        Self {
            registry,
            backend,
            policy,
            client: "mcp".into(),
        }
    }

    /// The backend (e.g. for tests).
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// The backend, mutable.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// The client name given at the handshake (`mcp` before it).
    pub fn client(&self) -> &str {
        &self.client
    }

    /// Origin of the calls of this client (undo steps, audit log).
    pub fn origin(&self) -> String {
        format!("ai:mcp/{}", self.client)
    }

    /// Serves newline-delimited JSON-RPC until EOF on `input`.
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

    fn initialize(&mut self, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = if PROTOCOL_VERSIONS.contains(&requested) {
            requested
        } else {
            PROTOCOL_VERSIONS[0]
        };
        if let Some(name) = params
            .pointer("/clientInfo/name")
            .and_then(Value::as_str)
            .map(sanitize_client)
            .filter(|n| !n.is_empty())
        {
            self.client = name;
        }
        let client = self.client.clone();
        self.backend.connected(&client);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}, "resources": {}, "prompts": {}},
            "serverInfo": {"name": "gustave", "title": "Gustave CAD", "version": env!("CARGO_PKG_VERSION")},
            "instructions": INSTRUCTIONS
        })
    }

    fn tools_list(&self) -> Value {
        let mut tools: Vec<Value> = SESSION_TOOLS
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "title": t.title,
                    "description": t.description,
                    "inputSchema": (t.schema)(),
                    "annotations": annotations(t.title, t.risk),
                })
            })
            .collect();
        tools.extend(
            self.registry
                .specs()
                .into_iter()
                .filter(|s| !is_hidden_op(&s.id))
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
                            p.entry("document").or_insert_with(doc_prop);
                        }
                    }
                    let mut description = spec.description.clone();
                    for ex in &spec.examples {
                        description
                            .push_str(&format!("\nExample — {}: {}", ex.description, ex.params));
                    }
                    json!({
                        "name": tool_name(&spec.id),
                        "title": spec.title,
                        "description": description,
                        "inputSchema": schema,
                        "annotations": annotations(&spec.title, spec.risk),
                    })
                }),
        );
        json!({"tools": tools})
    }

    /// The document named by `arg` (id, path or name), else the active one.
    fn resolve(&mut self, arg: Option<&str>) -> Result<DocInfo, String> {
        let docs = self.backend.documents();
        match arg.map(str::trim).filter(|s| !s.is_empty()) {
            None => docs
                .iter()
                .find(|d| d.active)
                .or_else(|| docs.first())
                .cloned()
                .ok_or_else(|| {
                    "no document is open: use documents_open or documents_create".to_string()
                }),
            Some(s) => {
                let canon = std::fs::canonicalize(s).ok();
                docs.iter()
                    .find(|d| d.id == s)
                    .or_else(|| {
                        docs.iter().find(|d| {
                            d.path
                                .as_deref()
                                .is_some_and(|p| p == Path::new(s) || canon.as_deref() == Some(p))
                        })
                    })
                    .or_else(|| docs.iter().find(|d| d.name == s))
                    .cloned()
                    .ok_or_else(|| format!("`{s}` is not an open document (see documents_list)"))
            }
        }
    }

    /// Applies the policy to a call; `Ok(confirmed)` when it may run (`confirmed`: beyond
    /// the registry policy of the user's settings, allowed by a list, a grant or the
    /// user's answer).
    fn authorize(
        &mut self,
        op: &str,
        steps: &[(String, Risk)],
        dry_run: bool,
        document: &str,
        params: &Value,
    ) -> Result<bool, String> {
        let beyond = |pol: &gustave_api::Policy| steps.iter().any(|(_, r)| !pol.allows(*r));
        match self.policy.decide(op, steps, dry_run) {
            Decision::Allow => Ok(beyond(&self.policy.policy().session_policy())),
            Decision::Deny { op: denied } => Err(format!(
                "`{denied}` is forbidden to language models by the user's settings."
            )),
            Decision::Ask { op: step, risk } => {
                let request = ConfirmRequest {
                    client: self.client.clone(),
                    op: op.to_string(),
                    step: step.clone(),
                    risk,
                    document: document.to_string(),
                    params: params.clone(),
                };
                let answer = self.backend.confirm(&request);
                if self.policy.apply_confirmation(&step, answer) {
                    return Ok(true);
                }
                Err(match answer {
                    Confirmation::Unavailable => format!(
                        "`{step}` is a {} operation, beyond what the user allows language \
                         models to do, and no interface can ask the user to confirm it. Ask \
                         the user to do it, or to allow it.",
                        risk_name(risk)
                    ),
                    _ => format!("The user refused `{step}`."),
                })
            }
        }
    }

    fn journal(&mut self, document: &str, op: &str, outcome: &str, detail: &str, confirmed: bool) {
        let mut e = JournalEntry::now(&self.client, document, op, outcome, detail);
        e.confirmed = confirmed;
        self.backend.record(e);
    }

    fn tools_call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let args = params
            .get("arguments")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if let Some(t) = SESSION_TOOLS.iter().find(|t| t.name == name) {
            return Ok(self.session_tool(t, args));
        }
        let op_id = self
            .registry
            .specs()
            .into_iter()
            .find(|s| !is_hidden_op(&s.id) && tool_name(&s.id) == name)
            .map(|s| s.id.clone())
            .ok_or((-32602, format!("unknown tool: {name}")))?;
        Ok(self.op_call(&op_id, args))
    }

    fn op_call(&mut self, op_id: &str, mut args: Value) -> Value {
        let own_document = self
            .registry
            .spec(op_id)
            .and_then(|s| s.params_schema.pointer("/properties/document"))
            .is_some();
        let obj = args.as_object_mut();
        let (dry_run, document) = match obj {
            Some(o) => (
                o.remove("dry_run")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                if own_document {
                    None
                } else {
                    o.remove("document")
                        .and_then(|v| v.as_str().map(String::from))
                },
            ),
            None => (false, None),
        };
        let doc = match self.resolve(document.as_deref()) {
            Ok(d) => d,
            Err(e) => {
                self.journal("", op_id, "error", &e, false);
                return tool_error(&e);
            }
        };
        let steps = match self.registry.required_risks(op_id, &args) {
            Ok(s) => s,
            Err(e) => {
                let mut v = tool_error(&e.to_string());
                v["structuredContent"] = json!({"error": e.fault()});
                return v;
            }
        };
        let confirmed = match self.authorize(op_id, &steps, dry_run, &doc.name, &args) {
            Ok(c) => c,
            Err(e) => {
                self.journal(&doc.name, op_id, "refused", &e, false);
                return tool_error(&e);
            }
        };
        let origin = self.origin();
        let call = Call {
            registry: &self.registry,
            op: op_id,
            params: args,
            opts: ExecOptions { dry_run, confirmed },
            origin: &origin,
            policy: self.policy.policy().session_policy(),
        };
        let outcome = self.backend.execute(&doc.id, call);
        match outcome {
            Ok(res) => {
                let label = if res.dry_run { "preview" } else { "ok" };
                self.journal(&doc.name, op_id, label, "", confirmed);
                let mut structured = serde_json::to_value(&res).unwrap_or(Value::Null);
                structured["document"] = json!({"id": doc.id, "name": doc.name});
                tool_ok(structured)
            }
            Err(e) => {
                self.journal(&doc.name, op_id, "error", &e.to_string(), confirmed);
                let text = match &e {
                    OpError::PermissionDenied { op, risk } => format!(
                        "`{op}` is a {} operation and is not allowed by the user's current policy.",
                        risk_name(*risk)
                    ),
                    e => e.to_string(),
                };
                let mut v = tool_error(&text);
                v["structuredContent"] = json!({"error": e.fault()});
                v
            }
        }
    }

    /// Confines a path argument to the working folders.
    fn confine(&mut self, raw: &str) -> Result<PathBuf, String> {
        self.backend
            .roots()
            .confine(raw)
            .map_err(|e| format!("refused: {e}"))
    }

    fn session_tool(&mut self, t: &SessionTool, args: Value) -> Value {
        let text = |k: &str| args.get(k).and_then(Value::as_str).map(String::from);
        let result: Result<(Value, String, bool), String> = (|| {
            match t.name {
                "documents_list" => {
                    let docs = self.backend.documents();
                    let roots = self.backend.roots();
                    Ok((
                        json!({"documents": docs, "roots": roots.roots()}),
                        String::new(),
                        false,
                    ))
                }
                "documents_active" => {
                    let d = self.resolve(None)?;
                    let name = d.name.clone();
                    Ok((json!({"document": d}), name, false))
                }
                "permissions_get" => Ok((self.permissions(), String::new(), false)),
                "documents_open" => {
                    let raw = text("path").ok_or("`path` is required")?;
                    let path = self.confine(&raw)?;
                    if !path.exists() {
                        return Err(format!("`{raw}` does not exist"));
                    }
                    if !is_document_path(&path) {
                        return Err(format!(
                            "`{raw}` is not a Gustave document (.gustave file or .gustaveproj folder)"
                        ));
                    }
                    let steps = [(t.op.to_string(), t.risk)];
                    let c = self.authorize(t.op, &steps, false, &raw, &args)?;
                    let d = self.backend.open(&path)?;
                    let name = d.name.clone();
                    Ok((json!({"document": d}), name, c))
                }
                "documents_create" => {
                    let path = match text("path") {
                        Some(raw) => {
                            let p = self.confine(&raw)?;
                            if p.exists() {
                                return Err(format!("`{raw}` already exists"));
                            }
                            if !is_document_path(&p) {
                                return Err(format!(
                                    "`{raw}`: a document is a .gustave file or a .gustaveproj folder"
                                ));
                            }
                            Some(p)
                        }
                        None => None,
                    };
                    let title = text("title").unwrap_or_else(|| {
                        path.as_deref()
                            .and_then(Path::file_stem)
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    });
                    let steps = [(t.op.to_string(), t.risk)];
                    let c = self.authorize(t.op, &steps, false, &title, &args)?;
                    let d = self.backend.create(path.as_deref(), &title)?;
                    let name = d.name.clone();
                    Ok((json!({"document": d}), name, c))
                }
                "documents_save" => {
                    let doc = self.resolve(text("document").as_deref())?;
                    let path = match text("path") {
                        Some(raw) => {
                            let p = self.confine(&raw)?;
                            if !is_document_path(&p) {
                                return Err(format!(
                                    "`{raw}`: a document is a .gustave file or a .gustaveproj folder"
                                ));
                            }
                            Some(p)
                        }
                        None => None,
                    };
                    // Remplacer un autre fichier existant : destructif.
                    let replaces = path.as_deref().is_some_and(|p| {
                        p.exists()
                            && doc
                                .path
                                .as_deref()
                                .and_then(|d| d.canonicalize().ok())
                                .as_deref()
                                != Some(p)
                    });
                    let risk = if replaces { Risk::Destructive } else { t.risk };
                    let steps = [(t.op.to_string(), risk)];
                    let c = self.authorize(t.op, &steps, false, &doc.name, &args)?;
                    let d = self.backend.save(&doc.id, path.as_deref())?;
                    let name = d.name.clone();
                    Ok((json!({"document": d}), name, c))
                }
                "documents_close" => {
                    let doc = self.resolve(text("document").as_deref())?;
                    let discard = args.get("discard").and_then(Value::as_bool) == Some(true);
                    if doc.modified && !discard {
                        return Err(format!(
                            "`{}` has unsaved changes: save it first (documents_save), or pass discard=true",
                            doc.name
                        ));
                    }
                    let risk = if doc.modified {
                        Risk::Destructive
                    } else {
                        t.risk
                    };
                    let steps = [(t.op.to_string(), risk)];
                    let c = self.authorize(t.op, &steps, false, &doc.name, &args)?;
                    self.backend.close(&doc.id)?;
                    Ok((json!({"closed": doc}), doc.name, c))
                }
                _ => Err(format!("unknown tool: {}", t.name)),
            }
        })();
        match result {
            Ok((v, document, confirmed)) => {
                self.journal(&document, t.op, "ok", "", confirmed);
                tool_ok(v)
            }
            Err(e) => {
                let outcome =
                    if e.starts_with("refused") || e.contains("forbidden") || e.contains("refused")
                    {
                        "refused"
                    } else {
                        "error"
                    };
                self.journal("", t.op, outcome, &e, false);
                tool_error(&e)
            }
        }
    }

    fn permissions(&mut self) -> Value {
        let p = self.policy.policy();
        let roots = self.backend.roots();
        json!({
            "read": true,
            "write": p.write,
            "destructive": p.write && p.destructive,
            "network": p.network,
            "external_process": p.external_process,
            "always_allowed": p.allow,
            "forbidden": p.deny,
            "allowed_for_this_session": self.policy.grants(),
            "working_folders": roots.roots(),
            "note": "Operations beyond these permissions are confirmed or refused by the user. Only the user can change the permissions, in the application; no tool can."
        })
    }

    fn resources_list(&mut self) -> Value {
        let docs = self.backend.documents();
        let mut list = vec![json!({
            "uri": "gustave://documents",
            "name": "Open documents",
            "description": "JSON list of the open documents",
            "mimeType": "application/json"
        })];
        for d in &docs {
            list.push(json!({
                "uri": format!("gustave://doc/{}/summary", d.id),
                "name": format!("{} — summary", d.name),
                "description": format!("Markdown overview of {}{}", d.name, if d.active { " (active)" } else { "" }),
                "mimeType": "text/markdown"
            }));
        }
        if !docs.is_empty() {
            list.push(json!({
                "uri": "gustave://document/summary",
                "name": "Active document summary",
                "description": "Markdown overview of the active document",
                "mimeType": "text/markdown"
            }));
        }
        json!({"resources": list})
    }

    fn resources_read(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if uri == "gustave://documents" {
            let docs = self.backend.documents();
            return Ok(json!({"contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&docs).unwrap_or_default()
            }]}));
        }
        let doc = if uri == "gustave://document/summary" {
            self.resolve(None).map_err(|e| (-32002, e))?
        } else if let Some(id) = uri
            .strip_prefix("gustave://doc/")
            .and_then(|r| r.strip_suffix("/summary"))
        {
            self.resolve(Some(id))
                .ok()
                .filter(|d| d.id == id)
                .ok_or((-32002, format!("`{id}` is not an open document")))?
        } else {
            return Err((-32002, format!("resource not found: {uri}")));
        };
        let text = self.backend.summary(&doc.id).map_err(|e| (-32603, e))?;
        Ok(json!({"contents": [{"uri": uri, "mimeType": "text/markdown", "text": text}]}))
    }
}

impl<B: Backend> McpServer<B> {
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
            let authorized = header("Authorization")
                .is_some_and(|h| crate::socket::same_token(&h, &format!("Bearer {token}")));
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
                let mut limited = std::io::Read::take(req.as_reader(), 16 * 1024 * 1024);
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

/// `true` for a `.gustave` file or a `.gustaveproj` folder (existing or not).
pub fn is_document_path(p: &Path) -> bool {
    p.is_dir() && p.join("project.toml").exists()
        || p.extension()
            .is_some_and(|e| e == "gustave" || e == "gustaveproj")
}

fn sanitize_client(name: &str) -> String {
    name.chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// English name of a risk level, as the protocol and the model read it.
pub fn risk_name(r: Risk) -> &'static str {
    match r {
        Risk::Read => "read",
        Risk::Write => "write",
        Risk::Destructive => "destructive",
        Risk::Network => "network",
        Risk::ExternalProcess => "external-process",
    }
}

fn annotations(title: &str, risk: Risk) -> Value {
    json!({
        "title": title,
        "readOnlyHint": risk == Risk::Read,
        "destructiveHint": risk == Risk::Destructive,
        "idempotentHint": risk == Risk::Read,
        "openWorldHint": risk == Risk::Network,
    })
}

fn tool_ok(structured: Value) -> Value {
    json!({
        "content": [{"type": "text", "text": serde_json::to_string_pretty(&structured).unwrap_or_default()}],
        "structuredContent": structured,
        "isError": false
    })
}

fn tool_error(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn error_response(id: Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}
