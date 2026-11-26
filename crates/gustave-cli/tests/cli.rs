//! End-to-end tests of the `gustave` binary.

use std::path::Path;
use std::process::{Command, Output};

fn gustave(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gustave"))
        .args(args)
        .output()
        .expect("run gustave")
}

fn ok(args: &[&str]) -> String {
    let out = gustave(args);
    assert!(
        out.status.success(),
        "gustave {args:?} failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

#[test]
fn ops_catalog_is_available() {
    let list = ok(&["ops", "list"]);
    assert!(list.contains("core.object.create"));
    let json: serde_json::Value =
        serde_json::from_str(&ok(&["--json", "ops", "list"])).expect("json");
    assert!(json.as_array().expect("array").len() >= 10);
    let d = ok(&["ops", "describe", "core.parameter.set"]);
    assert!(d.contains("example"));
}

#[test]
fn parametric_workflow_on_both_formats() {
    let dir = tempfile::tempdir().expect("tmp");
    for name in ["part.gustave", "part.gustaveproj"] {
        let doc = dir.path().join(name);
        ok(&["new", p(&doc)]);
        ok(&[
            "run",
            "core.parameter.set",
            "-d",
            p(&doc),
            "-p",
            r#"{"name":"width","value":"80 mm","unit":"mm"}"#,
        ]);
        ok(&[
            "run",
            "core.parameter.set",
            "-d",
            p(&doc),
            "-p",
            r#"{"name":"half","value":"width / 2"}"#,
        ]);
        assert_eq!(ok(&["eval", "half + 1 mm", "-d", p(&doc)]).trim(), "41 mm");
        ok(&["check", "-d", p(&doc)]);
        let md = ok(&["summary", "-d", p(&doc), "--markdown"]);
        assert!(md.contains("| half | `width / 2` | 40 mm |"), "{md}");
    }
}

#[test]
fn dry_run_does_not_save_and_destructive_needs_confirmation() {
    let dir = tempfile::tempdir().expect("tmp");
    let doc = dir.path().join("a.gustave");
    ok(&["new", p(&doc)]);
    let out = ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"w","value":"1 mm"}"#,
        "--dry-run",
    ]);
    assert!(
        out.contains("(dry run) + w (core.parameter) added"),
        "{out}"
    );
    assert!(!ok(&["summary", "-d", p(&doc)]).contains("\"w\""));

    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"w","value":"1 mm"}"#,
    ]);
    let denied = gustave(&[
        "run",
        "core.object.delete",
        "-d",
        p(&doc),
        "-p",
        r#"{"object":"w"}"#,
    ]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("--yes"));
    ok(&[
        "run",
        "core.object.delete",
        "-d",
        p(&doc),
        "-p",
        r#"{"object":"w"}"#,
        "--yes",
    ]);
}

#[test]
fn check_fails_on_errors() {
    let dir = tempfile::tempdir().expect("tmp");
    let doc = dir.path().join("a.gustave");
    ok(&["new", p(&doc)]);
    let out = gustave(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"bad","value":"1 mm + 1 deg"}"#,
    ]);
    assert_eq!(out.status.code(), Some(1));
    let out = gustave(&["check", "-d", p(&doc)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("bad"));
}

#[test]
fn pack_unpack_diff_merge() {
    let dir = tempfile::tempdir().expect("tmp");
    let base = dir.path().join("base.gustave");
    ok(&["new", p(&base)]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&base),
        "-p",
        r#"{"name":"a","value":"1 mm"}"#,
    ]);
    let proj = dir.path().join("base.gustaveproj");
    ok(&["unpack", p(&base), p(&proj)]);
    let repacked = dir.path().join("repacked.gustave");
    ok(&["pack", p(&proj), p(&repacked)]);
    assert!(ok(&["diff", p(&base), p(&repacked)]).trim().is_empty());

    let ours = dir.path().join("ours.gustave");
    let theirs = dir.path().join("theirs.gustave");
    std::fs::copy(&base, &ours).expect("copy");
    std::fs::copy(&base, &theirs).expect("copy");
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&ours),
        "-p",
        r#"{"name":"a","value":"5 mm"}"#,
    ]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&theirs),
        "-p",
        r#"{"name":"b","value":"2 mm"}"#,
    ]);
    assert!(ok(&["diff", p(&base), p(&ours)]).contains("a.value"));
    let merged = dir.path().join("merged.gustave");
    ok(&["merge", p(&base), p(&ours), p(&theirs), "-o", p(&merged)]);
    assert_eq!(ok(&["eval", "a + b", "-d", p(&merged)]).trim(), "7 mm");

    // Conflict → exit code 1.
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&theirs),
        "-p",
        r#"{"name":"a","value":"9 mm"}"#,
    ]);
    let out = gustave(&["merge", p(&base), p(&ours), p(&theirs), "-o", p(&merged)]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn mcp_server_over_stdio() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tmp");
    let doc = dir.path().join("m.gustave");
    let mut child = Command::new(env!("CARGO_BIN_EXE_gustave"))
        .args(["mcp", "serve", "-d", p(&doc)])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"core_parameter_set","arguments":{"name":"d","value":"12 mm"}}}"#,
    ]
    .join("\n");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let lines: Vec<&str> = std::str::from_utf8(&out.stdout)
        .expect("utf8")
        .lines()
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[1].contains("\"isError\":false"));
    // The write was persisted to the document.
    assert_eq!(ok(&["eval", "d * 2", "-d", p(&doc)]).trim(), "24 mm");
}

#[test]
fn git_merge_driver_on_project_folder() {
    let have_git = Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !have_git {
        eprintln!("git not available, skipping");
        return;
    }
    let dir = tempfile::tempdir().expect("tmp");
    let repo = dir.path();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.com"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&[
        "config",
        "merge.gustave.driver",
        &format!("{} merge %O %A %B -o %A", env!("CARGO_BIN_EXE_gustave")),
    ]);
    let doc = repo.join("part.gustaveproj");
    ok(&["new", p(&doc)]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"width","value":"80 mm"}"#,
    ]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"height","value":"20 mm"}"#,
    ]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);

    git(&["checkout", "-qb", "feature"]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"width","value":"100 mm"}"#,
    ]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"depth","value":"5 mm"}"#,
    ]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "feature"]);

    git(&["checkout", "-q", "main"]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"height","value":"30 mm"}"#,
    ]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"margin","value":"2 mm"}"#,
    ]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "main"]);

    git(&["merge", "-q", "--no-edit", "feature"]);
    assert_eq!(
        ok(&["eval", "width + height + depth + margin", "-d", p(&doc)]).trim(),
        "137 mm"
    );
    ok(&["check", "-d", p(&doc)]);
}

#[test]
fn parametric_sketch_from_the_command_line() {
    let dir = tempfile::tempdir().expect("tmp");
    let doc = dir.path().join("plate.gustaveproj");
    ok(&["new", p(&doc)]);
    ok(&[
        "run",
        "core.parameter.set",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"width","value":"80 mm"}"#,
    ]);
    ok(&[
        "run",
        "sketch.create",
        "-d",
        p(&doc),
        "-p",
        r#"{"name":"Profile"}"#,
    ]);
    ok(&[
        "run",
        "sketch.rectangle",
        "-d",
        p(&doc),
        "-p",
        r#"{"sketch":"Profile","width":"width","height":"width / 2"}"#,
    ]);
    let st = ok(&[
        "--json",
        "run",
        "sketch.status",
        "-d",
        p(&doc),
        "-p",
        r#"{"sketch":"Profile"}"#,
    ]);
    assert!(st.contains("fully constrained"), "{st}");
    ok(&["check", "-d", p(&doc)]);
    // The sketch object is a readable TOML file in the project folder.
    let objects: Vec<_> = std::fs::read_dir(doc.join("objects"))
        .expect("dir")
        .collect();
    assert_eq!(objects.len(), 2);
}

fn run_json(doc: &Path, op: &str, params: &str, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["--json", "run", op, "-d", p(doc), "-p", params];
    args.extend_from_slice(extra);
    serde_json::from_str(&ok(&args)).expect("json result")
}

#[test]
fn sketch_draw_and_drag_from_the_command_line() {
    let dir = tempfile::tempdir().expect("tmp");
    let doc = dir.path().join("s.gustave");
    ok(&["new", p(&doc)]);
    assert!(ok(&["ops", "list"]).contains("sketch.draw"));
    assert!(ok(&["ops", "describe", "sketch.drag_point"]).contains("example"));
    run_json(&doc, "sketch.create", r#"{"name":"S"}"#, &[]);

    // Dry run: nothing saved, but the created items are reported.
    let line = r#"{"sketch":"S","shape":{"line":{"start":[0,0],"end":[20,1]}},"horizontal":true}"#;
    let dry = run_json(&doc, "sketch.draw", line, &["--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert!(
        dry["created"].as_array().is_some_and(|c| c.len() == 4),
        "{dry}"
    );
    let st = run_json(&doc, "sketch.status", r#"{"sketch":"S"}"#, &[]);
    assert_eq!(st["result"]["entities"].as_array().map(Vec::len), Some(0));

    let res = run_json(&doc, "sketch.draw", line, &[]);
    let created = res["created"].as_array().expect("created");
    let kinds: Vec<&str> = created.iter().filter_map(|c| c["kind"].as_str()).collect();
    assert_eq!(
        kinds,
        [
            "sketch.point",
            "sketch.point",
            "sketch.line",
            "sketch.constraint"
        ]
    );
    let end = res["result"]["handles"]["end"].as_u64().expect("end");
    let drag = format!(r#"{{"sketch":"S","point":{end},"to":[30,7]}}"#);
    let d = run_json(&doc, "sketch.drag_point", &drag, &[]);
    assert!(d["result"]["at"][0].as_f64().expect("x") > 25.0, "{d}");
    let st = run_json(&doc, "sketch.status", r#"{"sketch":"S"}"#, &[]);
    let entities = st["result"]["entities"].as_array().expect("entities");
    assert_eq!(entities.len(), 3);
    let y = |id: u64| {
        entities
            .iter()
            .find(|e| e["id"] == id)
            .and_then(|e| e["entity"]["at"][1].as_f64())
            .expect("point")
    };
    let start = res["result"]["handles"]["start"].as_u64().expect("start");
    // Still horizontal after the drag: both ends at the same height.
    assert!((y(start) - y(end)).abs() < 1e-6);
}

#[test]
fn batch_from_the_command_line() {
    let dir = tempfile::tempdir().expect("tmp");
    let doc = dir.path().join("b.gustaveproj");
    ok(&["new", p(&doc)]);
    let batch = r#"{"label":"Profile","steps":[
        {"op":"core.parameter.set","params":{"name":"width","value":"40 mm"}},
        {"op":"sketch.create","params":{"name":"P"}},
        {"op":"sketch.add_line","params":{"sketch":"P","start":[0,0],"end":[10,0]}},
        {"op":"sketch.add_constraint","params":{"sketch":"P",
            "constraint":{"Distance":{"a":{"$from":"2/points/0"},"b":{"$from":"2/points/1"},"value":0}},
            "value":"width"}}
    ]}"#;
    let dry = run_json(&doc, "core.batch", batch, &["--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert!(gustave(&["eval", "width", "-d", p(&doc)]).status.code() != Some(0));
    let res = run_json(&doc, "core.batch", batch, &[]);
    assert_eq!(res["result"]["steps"].as_array().map(Vec::len), Some(4));
    let kinds: Vec<&str> = res["created"]
        .as_array()
        .expect("created")
        .iter()
        .filter_map(|c| c["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"core.parameter") && kinds.contains(&"sketch.sketch"));
    assert!(kinds.contains(&"sketch.line") && kinds.contains(&"sketch.constraint"));
    let dim = res["result"]["steps"][3]["constraint"]
        .as_u64()
        .expect("dim");
    assert_eq!(
        ok(&["eval", &format!("P.dim_{dim}"), "-d", p(&doc)]).trim(),
        "40 mm"
    );

    // All or nothing: a failing step leaves the document untouched.
    let bad = r#"{"steps":[
        {"op":"core.parameter.set","params":{"name":"height","value":"1 mm"}},
        {"op":"sketch.add_line","params":{"sketch":"Nope","start":[0,0],"end":[1,0]}}
    ]}"#;
    let out = gustave(&["run", "core.batch", "-d", p(&doc), "-p", bad]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("step 1"));
    assert!(gustave(&["eval", "height", "-d", p(&doc)]).status.code() != Some(0));

    // A destructive step needs --yes, like the operation alone.
    let del = r#"{"steps":[{"op":"core.object.delete","params":{"object":"P"}}]}"#;
    let out = gustave(&["run", "core.batch", "-d", p(&doc), "-p", del]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--yes"));
    let res = run_json(&doc, "core.batch", del, &["--yes"]);
    assert_eq!(
        res["result"]["steps"][0]["deleted"],
        serde_json::json!(["P"])
    );
}

#[test]
fn rollback_bar_insertion_and_move_on_both_formats() {
    let dir = tempfile::tempdir().expect("tmp");
    for name in ["tree.gustave", "tree.gustaveproj"] {
        let doc = dir.path().join(name);
        let run = |op: &str, params: &str| ok(&["--json", "run", op, "-d", p(&doc), "-p", params]);
        ok(&["new", p(&doc)]);
        run("core.parameter.set", r#"{"name":"width","value":"10 mm"}"#);
        for (n, e) in [
            ("Base", "= width"),
            ("Round", "= Base.w + 1 mm"),
            ("Last", "= Round.w + 1 mm"),
        ] {
            run(
                "core.object.create",
                &format!(r#"{{"kind":"test.thing","name":"{n}","props":{{"w":"{e}"}}}}"#),
            );
        }
        run("core.rollback.set", r#"{"position":"Round"}"#);
        // The bar is saved: a new process inserts above it.
        run(
            "core.object.create",
            r#"{"kind":"test.thing","name":"Hole","props":{"w":"= Base.w * 2"}}"#,
        );
        let list: serde_json::Value =
            serde_json::from_str(&run("core.object.list", "{}")).expect("json");
        let order: Vec<&str> = list["result"]
            .as_array()
            .expect("array")
            .iter()
            .filter_map(|o| o["name"].as_str())
            .collect();
        assert_eq!(order, ["width", "Base", "Hole", "Round", "Last"], "{name}");
        let md = ok(&["summary", "-d", p(&doc), "--markdown"]);
        assert!(md.contains("Rollback bar before **Round**"), "{md}");
        assert!(md.contains("Last (test.thing) — rolled_back"), "{md}");
        // Reorder, with a typed refusal when a dependency would break.
        run("core.object.move", r#"{"object":"Hole","after":"Last"}"#);
        let out = gustave(&[
            "run",
            "core.object.move",
            "-d",
            p(&doc),
            "-p",
            r#"{"object":"Last","before":"Round"}"#,
        ]);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("`Last` depends on `Round`"), "{err}");
        run("core.rollback.set", r#"{"position":"end"}"#);
        assert_eq!(ok(&["eval", "Hole.w", "-d", p(&doc)]).trim(), "20 mm");
        assert_eq!(ok(&["eval", "Last.w", "-d", p(&doc)]).trim(), "12 mm");
    }
}

/// `mcp connect` without a running instance: `--no-fallback` fails, otherwise the files
/// are served headless, several documents in the working folder (ADR-0043).
#[test]
fn mcp_connect_falls_back_to_headless_files() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tmp");
    let instances = dir.path().join("instances");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).expect("mkdir");
    let out = Command::new(env!("CARGO_BIN_EXE_gustave"))
        .args(["mcp", "connect", "--no-fallback"])
        .env("GUSTAVE_MCP_DIR", &instances)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run");
    assert!(!out.status.success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_gustave"))
        .args(["mcp", "connect", "--root", p(&work)])
        .env("GUSTAVE_MCP_DIR", &instances)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn");
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"documents_create","arguments":{"path":"a.gustave"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"documents_create","arguments":{"path":"b.gustave"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"core_parameter_set","arguments":{"name":"d","value":"3 mm","document":"a.gustave"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"documents_open","arguments":{"path":"/etc/passwd"}}}"#,
    ]
    .join("\n");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    assert!(lines[1].contains("\"isError\":false") && lines[3].contains("\"isError\":false"));
    assert!(lines[4].contains("outside-root"), "{}", lines[4]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("headless"));
    let a = work.join("a.gustave");
    assert_eq!(ok(&["eval", "d * 2", "-d", p(&a)]).trim(), "6 mm");
    assert!(work.join("b.gustave").exists());
}
