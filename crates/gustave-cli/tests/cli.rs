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
