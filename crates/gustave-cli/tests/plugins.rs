//! Plugins from the command line (ADR-0031, PL0): `gustave plugin install|list|remove`,
//! plugin operations in `ops list`, `run` (dry run, refusals) and the MCP server.
//! Uses the test plugin of `gustave-plugin` and, inside the meta repository, the two
//! examples of the Python SDK. Skipped when no Python interpreter is found.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Env {
    _dir: tempfile::TempDir,
    plugins: PathBuf,
    doc: PathBuf,
}

fn python() -> bool {
    let found = gustave_plugin::python_interpreter().is_some();
    if !found {
        eprintln!("no Python interpreter: skipped");
    }
    found
}

fn setup() -> Env {
    let dir = tempfile::tempdir().expect("tmp");
    let plugins = dir.path().join("plugins");
    let doc = dir.path().join("t.gustave");
    let env = Env {
        plugins,
        doc,
        _dir: dir,
    };
    env.ok(&["new", p(&env.doc)]);
    env
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn test_plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../gustave-plugin/tests/fixtures/basic")
}

/// The examples of the SDK, when the meta repository is there.
fn sdk_example(name: &str) -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../gustave-plugin-sdk/examples")
        .join(name);
    if p.join("plugin.toml").is_file() {
        Some(p)
    } else {
        eprintln!("SDK example {} not found: skipped", p.display());
        None
    }
}

impl Env {
    fn gustave(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gustave"))
            .args(args)
            .env("GUSTAVE_PLUGIN_PATH", &self.plugins)
            .env_remove("GUSTAVE_NO_PLUGINS")
            .output()
            .expect("run gustave")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.gustave(args);
        assert!(
            out.status.success(),
            "gustave {args:?} failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn run(&self, op: &str, params: Value, extra: &[&str]) -> Value {
        let params = params.to_string();
        let mut args = vec!["--json", "run", op, "-d", p(&self.doc), "-p", &params];
        args.extend_from_slice(extra);
        serde_json::from_str(&self.ok(&args)).expect("json")
    }

    fn install(&self, dir: &Path) {
        self.ok(&["plugin", "install", p(dir)]);
    }

    fn summary(&self) -> Value {
        serde_json::from_str(&self.ok(&["summary", "-d", p(&self.doc)])).expect("json")
    }
}

#[test]
fn install_list_run_and_remove() {
    if !python() {
        return;
    }
    let e = setup();
    e.install(&test_plugin());
    let list = e.ok(&["plugin", "list"]);
    assert!(list.contains("fix.basic 0.1.0  ok"), "{list}");
    assert!(list.contains("ext.fix.basic.make"), "{list}");
    let ops = e.ok(&["ops", "list"]);
    assert!(ops.contains("ext.fix.basic.make"), "{ops}");
    let d = e.ok(&["ops", "describe", "ext.fix.basic.make"]);
    assert!(d.contains("plugin `fix.basic`"), "{d}");

    // Aperçu : rien n'est enregistré.
    let preview = e.run("ext.fix.basic.make", json!({"name": "w"}), &["--dry-run"]);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(e.summary()["object_count"], 0);

    // Exécution : le lot rendu par le plugin (deux objets, une étape d'annulation, voir
    // les tests de gustave-plugin ; l'historique n'est pas conservé entre deux appels).
    let res = e.run("ext.fix.basic.make", json!({"name": "w"}), &[]);
    assert_eq!(res["result"]["made"], json!(["w", "w_half"]));
    assert_eq!(res["created"].as_array().map(Vec::len), Some(2), "{res}");
    assert_eq!(e.summary()["object_count"], 2);

    // Une étape au-dessus du risque déclaré demande --yes.
    let refused = e.gustave(&[
        "run",
        "ext.fix.basic.delete",
        "-d",
        p(&e.doc),
        "-p",
        r#"{"name":"w_half"}"#,
    ]);
    assert!(!refused.status.success());
    e.run(
        "ext.fix.basic.delete",
        json!({"name": "w_half"}),
        &["--yes"],
    );
    assert_eq!(e.summary()["object_count"], 1);

    // Erreur du plugin : code de son espace de noms, rien d'enregistré.
    let failed = e.gustave(&["run", "ext.fix.basic.fail", "-d", p(&e.doc)]);
    assert!(!failed.status.success());

    // Sans plugins.
    let bare = e.ok(&["--no-plugins", "ops", "list"]);
    assert!(!bare.contains("ext.fix.basic"), "{bare}");

    e.ok(&["plugin", "remove", "fix.basic"]);
    assert!(!e.ok(&["ops", "list"]).contains("ext.fix.basic"));
}

#[test]
fn a_broken_plugin_does_not_break_the_command_line() {
    if !python() {
        return;
    }
    let e = setup();
    e.install(&test_plugin());
    e.install(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../gustave-plugin/tests/fixtures/broken"),
    );
    let out = e.gustave(&["ops", "list"]);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("fix.broken not loaded [plugin.crashed]"),
        "{stderr}"
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("ext.fix.basic.echo"));
    // `plugin list` signale l'échec par son code de sortie.
    assert!(!e.gustave(&["plugin", "list"]).status.success());
    // Un plugin en panne pendant un appel : erreur codée, le document est intact.
    let crash = e.gustave(&["--json", "run", "ext.fix.basic.crash", "-d", p(&e.doc)]);
    assert!(!crash.status.success());
    assert!(String::from_utf8_lossy(&crash.stderr).contains("about to crash"));
}

#[test]
fn plugin_operations_are_mcp_tools() {
    use std::io::Write;
    if !python() {
        return;
    }
    let e = setup();
    e.install(&test_plugin());
    let mut child = Command::new(env!("CARGO_BIN_EXE_gustave"))
        .args(["mcp", "serve", "-d", p(&e.doc)])
        .env("GUSTAVE_PLUGIN_PATH", &e.plugins)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ext_fix_basic_make","arguments":{"name":"mcp_w"}}}"#,
    ]
    .join("\n");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let lines: Vec<Value> = std::str::from_utf8(&out.stdout)
        .expect("utf8")
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let tools = lines[1]["result"]["tools"].as_array().expect("tools");
    assert!(
        tools.iter().any(|t| t["name"] == "ext_fix_basic_make"),
        "{tools:?}"
    );
    assert_eq!(lines[2]["result"]["isError"], false, "{}", lines[2]);
    assert_eq!(
        e.summary()["object_count"],
        2,
        "persisted by the MCP server"
    );
}

#[test]
fn plugins_hidden_from_ai_are_not_mcp_tools() {
    use std::io::Write;
    if !python() {
        return;
    }
    let e = setup();
    e.install(&test_plugin());
    let manifest = e.plugins.join("fix.basic/plugin.toml");
    let text = std::fs::read_to_string(&manifest).expect("read");
    std::fs::write(
        &manifest,
        text.replace("document = \"write\"", "document = \"write\"\nai = false"),
    )
    .expect("write");
    let mut child = Command::new(env!("CARGO_BIN_EXE_gustave"))
        .args(["mcp", "serve", "-d", p(&e.doc)])
        .env("GUSTAVE_PLUGIN_PATH", &e.plugins)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("core_object_create"), "{text}");
    assert!(!text.contains("ext_fix_basic"), "{text}");
    // Mais toujours dans la CLI.
    assert!(e.ok(&["ops", "list"]).contains("ext.fix.basic.make"));
}

#[test]
fn sdk_examples_frame_and_bill_of_materials() {
    if !python() {
        return;
    }
    let (Some(frame), Some(bom)) = (sdk_example("frame-generator"), sdk_example("bom-csv")) else {
        return;
    };
    let e = setup();
    e.install(&frame);
    e.install(&bom);
    let res = e.run(
        "ext.example.frame.generate",
        json!({"name": "Bati", "width": "800 mm", "height": "600 mm", "profile": "40 mm"}),
        &[],
    );
    assert_eq!(res["result"]["inner"], json!([720.0, 520.0]));
    assert_eq!(e.summary()["object_count"], 4);
    let status = e.run("sketch.status", json!({"sketch": "Bati"}), &[]);
    assert_eq!(status["result"]["status"], "fully constrained", "{status}");
    // Le cadre suit ses paramètres, sans le plugin.
    e.run(
        "core.parameter.set",
        json!({"name": "Bati_width", "value": "1000 mm"}),
        &[],
    );
    e.ok(&["check", "-d", p(&e.doc)]);
    // Erreurs codées du plugin.
    e.run("ext.example.frame.generate", json!({}), &[]);
    let taken = e.gustave(&["run", "ext.example.frame.generate", "-d", p(&e.doc)]);
    assert!(String::from_utf8_lossy(&taken.stderr).contains("names already used"));

    let bom = e.run("ext.example.bom.export_csv", json!({}), &[]);
    assert_eq!(
        bom["result"]["csv"],
        "kind;quantity;names\nsketch.sketch;2;Bati Frame\n"
    );
    let flat = e.run(
        "ext.example.bom.export_csv",
        json!({"group": false, "separator": ","}),
        &[],
    );
    assert_eq!(
        flat["result"]["csv"],
        "name,kind\nBati,sketch.sketch\nFrame,sketch.sketch\n"
    );
    assert!(flat["changes"].as_array().is_some_and(Vec::is_empty));
}
