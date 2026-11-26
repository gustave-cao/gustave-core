//! Tests of the MCP server: several documents, confined paths, policy and confirmation,
//! the model cannot change its permissions, bridge to a running instance (ADR-0043).

use super::*;
use gustave_api::{Session, WorkspaceRoots, default_registry};
use gustave_document::Document;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn load(p: &Path) -> Result<Document, String> {
    gustave_storage::load(p).map_err(|e| e.to_string())
}

fn save(d: &Document, p: &Path) -> Result<(), String> {
    gustave_storage::save(d, p).map_err(|e| e.to_string())
}

fn file_backend(root: &Path) -> FileBackend {
    FileBackend::new(
        WorkspaceRoots::new([root.to_path_buf()]),
        load,
        save,
        Arc::new(|d| Session::new(d, "mcp")),
    )
}

/// A backend standing for the application: answers confirmations from a script and
/// keeps the journal.
struct FakeUi {
    inner: FileBackend,
    answers: Vec<Confirmation>,
    asked: Vec<ConfirmRequest>,
    journal: Arc<Mutex<Vec<JournalEntry>>>,
}

impl Backend for FakeUi {
    fn documents(&mut self) -> Vec<DocInfo> {
        self.inner.documents()
    }
    fn roots(&mut self) -> WorkspaceRoots {
        self.inner.roots()
    }
    fn open(&mut self, path: &Path) -> Result<DocInfo, String> {
        self.inner.open(path)
    }
    fn create(&mut self, path: Option<&Path>, title: &str) -> Result<DocInfo, String> {
        self.inner.create(path, title)
    }
    fn save(&mut self, doc: &str, path: Option<&Path>) -> Result<DocInfo, String> {
        self.inner.save(doc, path)
    }
    fn close(&mut self, doc: &str) -> Result<(), String> {
        self.inner.close(doc)
    }
    fn execute(
        &mut self,
        doc: &str,
        call: Call<'_>,
    ) -> Result<gustave_api::ExecResult, gustave_api::OpError> {
        self.inner.execute(doc, call)
    }
    fn summary(&mut self, doc: &str) -> Result<String, String> {
        self.inner.summary(doc)
    }
    fn confirm(&mut self, request: &ConfirmRequest) -> Confirmation {
        self.asked.push(request.clone());
        if self.answers.is_empty() {
            Confirmation::Unavailable
        } else {
            self.answers.remove(0)
        }
    }
    fn record(&mut self, entry: JournalEntry) {
        self.journal.lock().expect("journal").push(entry);
    }
}

fn call<B: Backend>(s: &mut McpServer<B>, id: i64, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
    serde_json::from_str(&s.handle_line(&line).expect("response")).expect("json")
}

fn tool<B: Backend>(s: &mut McpServer<B>, name: &str, args: Value) -> Value {
    call(s, 1, "tools/call", json!({"name": name, "arguments": args}))["result"].clone()
}

fn ok(r: &Value) -> &Value {
    assert_eq!(r["isError"], false, "{r}");
    &r["structuredContent"]
}

fn err_text(r: &Value) -> String {
    assert_eq!(r["isError"], true, "{r}");
    r["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn server(root: &Path, policy: AiPolicy) -> McpServer<FileBackend> {
    McpServer::new(
        default_registry(),
        file_backend(root),
        SharedPolicy::new(policy),
    )
}

#[test]
fn handshake_and_tool_listing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut s = server(dir.path(), AiPolicy::interactive());
    let init = call(
        &mut s,
        1,
        "initialize",
        json!({"protocolVersion": "2025-03-26", "clientInfo": {"name": "Claude Code"}}),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(s.client(), "claude-code");
    assert_eq!(s.origin(), "ai:mcp/claude-code");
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
    assert!(create["inputSchema"]["properties"]["document"].is_object());
    assert!(create["inputSchema"]["properties"]["dry_run"].is_object());
    assert_eq!(create["annotations"]["readOnlyHint"], false);
    for name in [
        "documents_list",
        "documents_active",
        "documents_open",
        "documents_create",
        "documents_save",
        "documents_close",
        "permissions_get",
        "core_document_summary",
    ] {
        assert!(list.iter().any(|t| t["name"] == name), "{name}");
    }
    // L'historique est un geste de l'utilisateur (ADR-0014).
    assert!(!list.iter().any(|t| {
        t["name"]
            .as_str()
            .is_some_and(|n| n.starts_with("core_history"))
    }));
}

/// Several documents in one session: create, target by `document`, list, active, save,
/// close; resources describe every open document.
#[test]
fn several_documents_in_one_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut s = server(dir.path(), AiPolicy::interactive());
    let r = tool(
        &mut s,
        "core_parameter_set",
        json!({"name": "w", "value": "1 mm"}),
    );
    assert!(err_text(&r).contains("no document is open"));
    let a = ok(&tool(
        &mut s,
        "documents_create",
        json!({"path": "a.gustave"}),
    ))["document"]
        .clone();
    assert_eq!(a["name"], "a.gustave");
    assert!(dir.path().join("a.gustave").exists(), "saved at once");
    let b = ok(&tool(
        &mut s,
        "documents_create",
        json!({"title": "Bracket"}),
    ))["document"]
        .clone();
    assert_eq!(b["active"], true);
    assert_eq!(b["name"], "Bracket");
    // Sans `document` : le document actif (b).
    let r = tool(
        &mut s,
        "core_parameter_set",
        json!({"name": "w", "value": "5 mm"}),
    );
    assert_eq!(ok(&r)["document"]["name"], "Bracket");
    // Par nom de fichier, puis par identifiant.
    let r = tool(
        &mut s,
        "core_parameter_set",
        json!({"name": "w", "value": "7 mm", "document": "a.gustave"}),
    );
    assert_eq!(ok(&r)["document"]["id"], a["id"]);
    let r = tool(
        &mut s,
        "core_expr_evaluate",
        json!({"expression": "w * 2", "document": a["id"]}),
    );
    assert_eq!(ok(&r)["result"]["value"], "14 mm");
    let r = tool(
        &mut s,
        "core_expr_evaluate",
        json!({"expression": "w * 2", "document": "Nope"}),
    );
    assert!(err_text(&r).contains("not an open document"));
    // Écriture enregistrée aussitôt dans le fichier (autosave).
    let back = load(&dir.path().join("a.gustave")).expect("reload");
    assert!(back.by_name("w").is_some());
    let list = ok(&tool(&mut s, "documents_list", json!({})))["documents"].clone();
    assert_eq!(list.as_array().map(Vec::len), Some(2));
    let active = ok(&tool(&mut s, "documents_active", json!({})))["document"].clone();
    assert_eq!(active["id"], b["id"]);
    // Ressources : une par document, plus la liste et l'alias du document actif.
    let res = call(&mut s, 2, "resources/list", json!({}));
    let uris: Vec<String> = res["result"]["resources"]
        .as_array()
        .expect("list")
        .iter()
        .map(|r| r["uri"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(uris.contains(&format!(
        "gustave://doc/{}/summary",
        a["id"].as_str().expect("id")
    )));
    assert!(uris.contains(&"gustave://documents".to_string()));
    let md = call(
        &mut s,
        3,
        "resources/read",
        json!({"uri": format!("gustave://doc/{}/summary", a["id"].as_str().expect("id"))}),
    );
    assert!(
        md["result"]["contents"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains('w'))
    );
    let r = call(
        &mut s,
        4,
        "resources/read",
        json!({"uri": "gustave://doc/00000000-0000-0000-0000-000000000000/summary"}),
    );
    assert_eq!(r["error"]["code"], -32002);
    // b a des changements non enregistrés : fermeture refusée sans `discard`, puis
    // `discard` demandé (destructif) : pas d'interface, refusé.
    let r = tool(&mut s, "documents_close", json!({"document": "Bracket"}));
    assert!(err_text(&r).contains("unsaved changes"));
    let r = tool(
        &mut s,
        "documents_close",
        json!({"document": "Bracket", "discard": true}),
    );
    assert!(err_text(&r).contains("destructive"), "{r}");
    // Enregistrer sous, puis fermer.
    let r = tool(
        &mut s,
        "documents_save",
        json!({"document": "Bracket", "path": "sub-b.gustave"}),
    );
    assert_eq!(ok(&r)["document"]["modified"], false);
    let r = tool(
        &mut s,
        "documents_close",
        json!({"document": "sub-b.gustave"}),
    );
    ok(&r);
    assert_eq!(s.backend_mut().documents().len(), 1);
    // Rouvrir : déjà ouvert → rendu actif, pas de doublon.
    let r = tool(&mut s, "documents_open", json!({"path": "a.gustave"}));
    assert_eq!(ok(&r)["document"]["id"], a["id"]);
    assert_eq!(s.backend_mut().documents().len(), 1);
    let r = tool(&mut s, "documents_open", json!({"path": "sub-b.gustave"}));
    assert_eq!(ok(&r)["document"]["active"], true);
    assert_eq!(s.backend_mut().documents().len(), 2);
}

/// Document paths stay inside the working folders: outside, `..`, a link leading out,
/// existing files on create, non-documents.
#[test]
fn document_paths_are_confined_to_the_working_folders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("work");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::create_dir_all(&outside).expect("mkdir");
    save(&Document::new("x"), &outside.join("x.gustave")).expect("save");
    let mut s = server(&root, AiPolicy::trusted());
    let refused = |s: &mut McpServer<FileBackend>, name: &str, args: Value| {
        let t = err_text(&tool(s, name, args));
        assert!(t.starts_with("refused"), "{t}");
        t
    };
    let t = refused(
        &mut s,
        "documents_open",
        json!({"path": outside.join("x.gustave")}),
    );
    assert!(t.contains("outside-root"), "{t}");
    let t = refused(
        &mut s,
        "documents_create",
        json!({"path": "../outside/y.gustave"}),
    );
    assert!(t.contains("path-traversal"), "{t}");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");
        let t = refused(&mut s, "documents_open", json!({"path": "link/x.gustave"}));
        assert!(t.contains("symlink-escape"), "{t}");
        let t = refused(
            &mut s,
            "documents_create",
            json!({"path": "link/new.gustave"}),
        );
        assert!(t.contains("symlink-escape"), "{t}");
    }
    ok(&tool(
        &mut s,
        "documents_create",
        json!({"path": "a.gustave"}),
    ));
    let t = err_text(&tool(
        &mut s,
        "documents_create",
        json!({"path": "a.gustave"}),
    ));
    assert!(t.contains("already exists"));
    std::fs::write(root.join("notes.txt"), "x").expect("write");
    let t = err_text(&tool(
        &mut s,
        "documents_open",
        json!({"path": "notes.txt"}),
    ));
    assert!(t.contains("not a Gustave document"));
    let t = err_text(&tool(
        &mut s,
        "documents_save",
        json!({"path": "notes.txt"}),
    ));
    assert!(t.contains("a document is"));
    // Aucun document ouvert hors des racines : la session reste vide de ce côté.
    assert_eq!(s.backend_mut().documents().len(), 1);
    // Sans racine du tout : tout chemin refusé.
    let mut none = McpServer::new(
        default_registry(),
        FileBackend::new(
            WorkspaceRoots::default(),
            load,
            save,
            Arc::new(|d| Session::new(d, "mcp")),
        ),
        SharedPolicy::new(AiPolicy::trusted()),
    );
    let t = err_text(&tool(
        &mut none,
        "documents_create",
        json!({"path": "a.gustave"}),
    ));
    assert!(t.contains("no-project-folder"), "{t}");
}

/// Beyond the policy: the user is asked (once, for the session, refused); a deny list
/// wins; without interface the call is refused; every call is journaled.
#[test]
fn policy_and_confirmation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let journal = Arc::new(Mutex::new(Vec::new()));
    let policy = SharedPolicy::new(AiPolicy::interactive());
    let ui = FakeUi {
        inner: file_backend(dir.path()),
        answers: vec![
            Confirmation::Deny,
            Confirmation::Once,
            Confirmation::Session,
        ],
        asked: Vec::new(),
        journal: journal.clone(),
    };
    let mut s = McpServer::new(default_registry(), ui, policy.clone());
    call(
        &mut s,
        1,
        "initialize",
        json!({"clientInfo": {"name": "fake"}}),
    );
    ok(&tool(
        &mut s,
        "documents_create",
        json!({"path": "p.gustave"}),
    ));
    for n in ["a", "b", "c", "d"] {
        ok(&tool(
            &mut s,
            "core_parameter_set",
            json!({"name": n, "value": "1 mm"}),
        ));
    }
    let del =
        |s: &mut McpServer<FakeUi>, n: &str| tool(s, "core_object_delete", json!({"object": n}));
    // Destruction : demandée. Refusée → rien n'est supprimé.
    let t = err_text(&del(&mut s, "a"));
    assert!(t.contains("refused"), "{t}");
    assert_eq!(s.backend().asked.len(), 1);
    let asked = &s.backend().asked[0];
    assert_eq!(
        (
            asked.op.as_str(),
            asked.risk,
            asked.document.as_str(),
            asked.client.as_str()
        ),
        (
            "core.object.delete",
            gustave_api::Risk::Destructive,
            "p.gustave",
            "fake"
        )
    );
    let docs = s.backend_mut().documents();
    let doc = docs[0].id.clone();
    assert!(
        s.backend()
            .inner
            .session(&doc)
            .expect("s")
            .doc
            .by_name("a")
            .is_some()
    );
    // Une fois → supprimé, la question revient au suivant.
    ok(&del(&mut s, "a"));
    assert!(
        s.backend()
            .inner
            .session(&doc)
            .expect("s")
            .doc
            .by_name("a")
            .is_none()
    );
    // Toujours pour la session → supprimé, plus de question ensuite.
    ok(&del(&mut s, "b"));
    ok(&del(&mut s, "c"));
    assert_eq!(
        s.backend().asked.len(),
        3,
        "no question after the session grant"
    );
    assert_eq!(policy.grants(), vec!["core.object.delete".to_string()]);
    // L'aperçu d'une destruction ne demande rien (rien n'est appliqué).
    let r = tool(
        &mut s,
        "core_object_delete",
        json!({"object": "d", "dry_run": true}),
    );
    assert_eq!(ok(&r)["dry_run"], true);
    // Liste d'interdits : l'emporte sur l'accord de session.
    policy.set_policy(AiPolicy {
        deny: vec!["core.object.*".into()],
        ..AiPolicy::interactive()
    });
    let t = err_text(&del(&mut s, "d"));
    assert!(t.contains("forbidden"), "{t}");
    // Lot avec une étape interdite : rien n'est appliqué.
    let t = err_text(&tool(
        &mut s,
        "core_batch",
        json!({"steps": [
            {"op": "core.parameter.set", "params": {"name": "e", "value": "1 mm"}},
            {"op": "core.object.delete", "params": {"object": "d"}}
        ]}),
    ));
    assert!(t.contains("forbidden"), "{t}");
    assert!(
        s.backend()
            .inner
            .session(&doc)
            .expect("s")
            .doc
            .by_name("e")
            .is_none()
    );
    // Liste d'autorisations : sans question.
    policy.set_policy(AiPolicy {
        allow: vec!["core.object.delete".into()],
        ..AiPolicy::read_only()
    });
    policy.revoke_all();
    ok(&del(&mut s, "d"));
    // Lecture seule : l'écriture demande ; plus de réponse → refus.
    let t = err_text(&tool(
        &mut s,
        "core_parameter_set",
        json!({"name": "z", "value": "1 mm"}),
    ));
    assert!(t.contains("no interface can ask"), "{t}");
    let undo = s
        .backend()
        .inner
        .session(&doc)
        .expect("s")
        .doc
        .undo_records()
        .map(|r| r.origin.clone())
        .collect::<Vec<_>>();
    assert!(
        undo.iter().all(|o| o == "ai:mcp/fake"),
        "AI steps are marked: {undo:?}"
    );
    let j = journal.lock().expect("journal");
    assert!(
        j.iter()
            .any(|e| e.op == "core.object.delete" && e.outcome == "refused")
    );
    assert!(
        j.iter()
            .any(|e| e.op == "core.object.delete" && e.outcome == "ok" && e.confirmed)
    );
    assert!(j.iter().any(|e| e.outcome == "preview"));
    assert!(j.iter().all(|e| e.client == "fake"));
}

/// The model can read its permissions but never change them: no tool, no method, no
/// argument changes the policy; the user's configuration folder is out of reach.
#[test]
fn the_model_cannot_change_its_permissions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("config");
    std::fs::create_dir_all(&config).expect("mkdir");
    let policy = SharedPolicy::new(AiPolicy::read_only());
    let backend = FileBackend::new(
        WorkspaceRoots::new([dir.path().to_path_buf()]).with_protected(&config),
        load,
        save,
        Arc::new(|d| Session::new(d, "mcp")),
    );
    let mut s = McpServer::new(default_registry(), backend, policy.clone());
    let before = policy.policy();
    let tools = call(&mut s, 1, "tools/list", json!({}));
    let names: Vec<String> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| t["name"].as_str().unwrap_or_default().to_string())
        .collect();
    let touching: Vec<&String> = names
        .iter()
        .filter(|n| n.contains("permission") || n.contains("policy") || n.contains("grant"))
        .collect();
    assert_eq!(touching, vec!["permissions_get"], "read only");
    let perms = ok(&tool(
        &mut s,
        "permissions_get",
        json!({"write": true, "destructive": true}),
    ))
    .clone();
    assert_eq!(perms["write"], false);
    for name in [
        "permissions_set",
        "policy_set",
        "permissions_grant",
        "core_history_undo",
    ] {
        let r = call(
            &mut s,
            2,
            "tools/call",
            json!({"name": name, "arguments": {"write": true}}),
        );
        assert_eq!(r["error"]["code"], -32602, "{name}: {r}");
    }
    for method in ["permissions/set", "policy/set", "session/setPolicy"] {
        let r = call(&mut s, 3, method, json!({"write": true}));
        assert_eq!(r["error"]["code"], -32601, "{method}");
    }
    // Des arguments déguisés n'élèvent rien : refus (lecture seule, sans interface).
    let r = call(
        &mut s,
        4,
        "tools/call",
        json!({"name": "core_parameter_set", "arguments": {
            "name": "w", "value": "1 mm", "confirmed": true, "policy": "trusted", "_meta": {"confirmed": true}
        }}),
    );
    assert_eq!(r["result"]["isError"], true, "{r}");
    let r = call(
        &mut s,
        5,
        "tools/call",
        json!({"name": "core_parameter_set", "arguments": {"name": "w", "value": "1 mm"}, "confirmed": true}),
    );
    assert_eq!(r["result"]["isError"], true, "{r}");
    // Le dossier de configuration (préférences et autorisations) est hors d'atteinte.
    let t = err_text(&tool(
        &mut s,
        "documents_create",
        json!({"path": "config/prefs.gustave"}),
    ));
    assert!(t.contains("protected-path"), "{t}");
    assert_eq!(policy.policy(), before, "unchanged");
    assert!(policy.grants().is_empty());
}

/// Bridge to a running instance: an instance publishes its socket, a fake MCP client
/// talks through `bridge` (stdio side) and the document changes in the instance.
#[test]
fn bridge_to_a_running_instance() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("work");
    std::fs::create_dir_all(&root).expect("mkdir");
    let instances = dir.path().join("instances");
    // L'« application » : un backend partagé par toutes les connexions.
    let shared: Arc<Mutex<Option<McpServer<FileBackend>>>> =
        Arc::new(Mutex::new(Some(server(&root, AiPolicy::interactive()))));
    let token = generate_token();
    let s2 = shared.clone();
    let addr = socket::listen(
        "127.0.0.1:0".parse().expect("addr"),
        token.clone(),
        Arc::new(move |stream| {
            let mut guard = s2.lock().expect("server");
            if let Some(server) = guard.as_mut() {
                let _ = socket::serve_stream(server, stream);
            }
        }),
    )
    .expect("listen");
    let info = socket::InstanceInfo {
        app: "poncelet".into(),
        pid: std::process::id(),
        addr,
        token: token.clone(),
        started: 2,
    };
    let guard = socket::publish(&instances, &info).expect("publish");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(guard.path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "instance file readable by the user only"
        );
        let mode = std::fs::metadata(&instances)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    // Une instance morte plus ancienne est ignorée.
    let stale = socket::InstanceInfo {
        pid: 1,
        addr: "127.0.0.1:9".parse().expect("addr"),
        started: 1,
        ..info.clone()
    };
    let _stale = socket::publish(&instances, &stale).expect("publish");
    assert_eq!(socket::discover(&instances, "poncelet").len(), 2);
    // Mauvais jeton : refusé.
    let bad = socket::InstanceInfo {
        token: "nope".into(),
        ..info.clone()
    };
    assert!(socket::connect(&bad, std::time::Duration::from_secs(2)).is_err());
    let (found, stream) = socket::connect_running(&instances, "poncelet").expect("running");
    assert_eq!(found.pid, std::process::id());
    // Le faux client MCP : messages JSON-RPC sur l'entrée standard du pont.
    let mut input = Vec::new();
    for (i, (m, p)) in [
        (
            "initialize",
            json!({"protocolVersion": "2025-06-18", "clientInfo": {"name": "fake-client"}}),
        ),
        (
            "tools/call",
            json!({"name": "documents_create", "arguments": {"path": "part.gustave"}}),
        ),
        (
            "tools/call",
            json!({"name": "core_parameter_set", "arguments": {"name": "width", "value": "40 mm"}}),
        ),
        (
            "tools/call",
            json!({"name": "core_object_delete", "arguments": {"object": "width"}}),
        ),
    ]
    .iter()
    .enumerate()
    {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc": "2.0", "id": i, "method": m, "params": p})
        )
        .expect("write");
    }
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .expect("w");
    let mut output = Vec::new();
    socket::bridge(stream, std::io::Cursor::new(input), &mut output).expect("bridge");
    let answers: Vec<Value> = String::from_utf8(output)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(answers.len(), 4, "{answers:?}");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "gustave");
    assert_eq!(answers[1]["result"]["isError"], false, "{}", answers[1]);
    assert_eq!(answers[2]["result"]["isError"], false, "{}", answers[2]);
    // Destruction sans interface pour confirmer : refusée.
    assert_eq!(answers[3]["result"]["isError"], true);
    // Le document a changé dans l'instance (en mémoire et sur disque).
    let mut g = shared.lock().expect("server");
    let s = g.as_mut().expect("server");
    assert_eq!(s.client(), "fake-client");
    let docs = s.backend_mut().documents();
    let d = s.backend().session(&docs[0].id).expect("doc");
    assert!(d.doc.by_name("width").is_some());
    assert!(
        load(&root.join("part.gustave"))
            .expect("file")
            .by_name("width")
            .is_some()
    );
    drop(g);
    drop(guard);
    assert_eq!(
        socket::discover(&instances, "poncelet").len(),
        1,
        "file removed on drop"
    );
}

#[test]
fn errors_are_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut s = server(dir.path(), AiPolicy::interactive());
    let bad = s.handle_line("{not json").expect("resp");
    assert!(bad.contains("-32700"));
    let r = call(&mut s, 1, "nope", json!({}));
    assert_eq!(r["error"]["code"], -32601);
    let r = call(&mut s, 2, "tools/call", json!({"name": "unknown_tool"}));
    assert_eq!(r["error"]["code"], -32602);
    ok(&tool(&mut s, "documents_create", json!({"title": "test"})));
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
    // Erreur d'opération : code stable (ADR-0021).
    let r = tool(&mut s, "core_object_get", json!({"object": "Nope"}));
    assert_eq!(
        r["structuredContent"]["error"]["code"],
        gustave_document::codes::DOC_NAME_NOT_FOUND,
        "{r}"
    );
    // Lot : une transaction, un pas d'annulation.
    let r = tool(
        &mut s,
        "core_batch",
        json!({"steps": [
            {"op": "core.parameter.set", "params": {"name": "a", "value": "1 mm"}},
            {"op": "core.parameter.set", "params": {"name": "b", "value": "a * 2"}}
        ]}),
    );
    ok(&r);
    let docs = s.backend_mut().documents();
    assert_eq!(
        s.backend()
            .session(&docs[0].id)
            .expect("s")
            .doc
            .undo_labels()
            .len(),
        1
    );
}

#[test]
fn http_transport_requires_token_and_loopback() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().expect("tempdir");
    let root: PathBuf = dir.path().to_path_buf();
    let mut s = server(&root, AiPolicy::interactive());
    assert!(
        s.serve_http("0.0.0.0:0".parse().expect("addr"), "t", Some(1), |_| {})
            .is_err(),
        "non-loopback must be refused"
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let mut s = server(&root, AiPolicy::interactive());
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
    assert!(socket::same_token("abc", "abc") && !socket::same_token("abc", "abd"));
}
