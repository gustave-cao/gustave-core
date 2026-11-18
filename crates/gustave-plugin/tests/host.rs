//! Plugin host end to end: supervisor, proxy operations and batches, with the test
//! plugins of `tests/fixtures` (raw gustave-rpc in Python, no SDK). Skipped when no
//! Python interpreter is found.

use gustave_api::{ExecOptions, OpError, Policy, Registry, Session, default_registry};
use gustave_document::{Document, codes};
use gustave_plugin::{LoadOptions, LoadReport, install, load_into, python_interpreter};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A plugin folder with the given fixtures installed, and a registry loaded from it.
fn setup(fixtures: &[&str]) -> Option<(tempfile::TempDir, Registry, LoadReport)> {
    if python_interpreter().is_none() {
        eprintln!("no Python interpreter: skipped");
        return None;
    }
    let root = tempfile::tempdir().expect("tmp");
    for f in fixtures {
        install(&fixture(f), root.path(), false).expect("install");
    }
    let mut r = default_registry();
    let report = load_into(
        &mut r,
        &LoadOptions {
            app: "gustave".into(),
            for_ai: false,
            dirs: vec![root.path().to_path_buf()],
        },
    );
    Some((root, r, report))
}

fn session() -> Session {
    Session::new(Document::new("t"), "cli")
}

fn run(r: &Registry, s: &mut Session, op: &str, params: Value) -> Result<Value, OpError> {
    r.execute(s, op, params, ExecOptions::default())
        .map(|x| x.result)
}

#[test]
fn operations_are_registered_with_their_schema() {
    let Some((_d, r, report)) = setup(&["basic"]) else {
        return;
    };
    assert_eq!(report.loaded.len(), 1, "{report:?}");
    let spec = r.spec("ext.fix.basic.make").expect("registered");
    assert_eq!(spec.risk, gustave_api::Risk::Write);
    assert_eq!(spec.params_schema["properties"]["name"]["type"], "string");
    assert!(spec.description.contains("plugin `fix.basic`"));
    assert_eq!(spec.examples.len(), 1);
}

#[test]
fn read_callbacks_and_log() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    run(
        &r,
        &mut s,
        "core.parameter.set",
        json!({"name": "a", "value": "1 mm"}),
    )
    .expect("set");
    let out = run(&r, &mut s, "ext.fix.basic.echo", json!({"name": "x"})).expect("echo");
    assert_eq!(out["object_count"], 1);
    assert_eq!(out["names"], json!(["a"]));
    assert_eq!(out["origin"], "cli");
    assert_eq!(out["dry_run"], false);
    assert_eq!(out["params"], json!({"name": "x"}));
}

#[test]
fn returned_steps_run_as_one_undo_step_with_the_plugin_origin() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    let depth = s.doc.undo_depth();
    let res = r
        .execute(
            &mut s,
            "ext.fix.basic.make",
            json!({"name": "w"}),
            ExecOptions::default(),
        )
        .expect("make");
    assert_eq!(res.result, json!({"made": ["w", "w_half"]}));
    assert_eq!(s.doc.len(), 2);
    assert_eq!(s.doc.undo_depth(), depth + 1, "one undo step");
    assert_eq!(res.created.len(), 2, "{:?}", res.created);
    // Audit : une entrée, au nom de l'appelant ; transaction : origine du plugin.
    let last = s.audit.last().expect("audit");
    assert_eq!(last.op, "ext.fix.basic.make");
    assert_eq!(last.origin, "cli");
    let tx = s.doc.undo_records().last().expect("history");
    assert_eq!(tx.origin, "plugin:fix.basic@0.1.0");
    assert_eq!(tx.label, "Make w");
    run(&r, &mut s, "core.history.undo", json!({})).expect("undo");
    assert_eq!(s.doc.len(), 0);
}

#[test]
fn dry_run_applies_nothing() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    let res = r
        .execute(
            &mut s,
            "ext.fix.basic.make",
            json!({"name": "w"}),
            ExecOptions {
                dry_run: true,
                confirmed: false,
            },
        )
        .expect("preview");
    assert!(res.dry_run);
    assert_eq!(res.changes.len(), 2, "{:?}", res.changes);
    assert_eq!(s.doc.len(), 0);
    let echo = r
        .execute(
            &mut s,
            "ext.fix.basic.echo",
            json!({}),
            ExecOptions {
                dry_run: true,
                confirmed: false,
            },
        )
        .expect("echo");
    assert_eq!(echo.result["dry_run"], true);
}

#[test]
fn a_failing_step_rolls_back_the_whole_batch() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    let e = run(&r, &mut s, "ext.fix.basic.failing_step", json!({})).expect_err("fails");
    assert_eq!(e.fault().params["step"], 1, "{e}");
    assert_eq!(s.doc.len(), 0, "nothing applied");
}

#[test]
fn steps_above_the_declared_risk_need_confirmation() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    run(&r, &mut s, "ext.fix.basic.make", json!({"name": "w"})).expect("make");
    let e = run(
        &r,
        &mut s,
        "ext.fix.basic.delete",
        json!({"name": "w_half"}),
    )
    .expect_err("refused");
    assert!(e.is(codes::OP_PERMISSION_DENIED), "{e}");
    assert_eq!(s.doc.len(), 2);
    // La politique de confiance l'autorise.
    let mut s2 = Session::new(s.doc.clone(), "cli").with_policy(Policy::TRUSTED);
    run(
        &r,
        &mut s2,
        "ext.fix.basic.delete",
        json!({"name": "w_half"}),
    )
    .expect("trusted");
    assert_eq!(s2.doc.len(), 1);
}

#[test]
fn read_callbacks_cannot_write() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    let out = run(&r, &mut s, "ext.fix.basic.sneaky_write", json!({})).expect("answered");
    assert_eq!(
        out["error"]["data"]["code"],
        codes::OP_PERMISSION_DENIED,
        "{out}"
    );
    assert_eq!(s.doc.len(), 0);
}

#[test]
fn plugin_errors_keep_their_own_code() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    let e = run(&r, &mut s, "ext.fix.basic.fail", json!({})).expect_err("fails");
    assert!(e.is("ext.fix.basic.no_luck"), "{e}");
    assert_eq!(e.fault().params["tries"], 3);
    let e = run(&r, &mut s, "ext.fix.basic.bad", json!({})).expect_err("bad");
    assert!(e.is(codes::PLUGIN_INVALID_RESULT), "{e}");
}

#[test]
fn crash_timeout_and_noise_are_faults_and_the_plugin_restarts() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    let e = run(&r, &mut s, "ext.fix.basic.crash", json!({})).expect_err("crash");
    assert!(e.is(codes::PLUGIN_CRASHED), "{e}");
    assert!(
        e.fault().params["stderr"]
            .as_str()
            .unwrap_or("")
            .contains("about to crash"),
        "{e:?}"
    );
    // Relancé de lui-même à l'appel suivant.
    run(&r, &mut s, "ext.fix.basic.echo", json!({})).expect("restarted");
    let e = run(&r, &mut s, "ext.fix.basic.hang", json!({})).expect_err("timeout");
    assert!(e.is(codes::PLUGIN_TIMEOUT), "{e}");
    let e = run(&r, &mut s, "ext.fix.basic.noise", json!({})).expect_err("noise");
    assert!(e.is(codes::PLUGIN_PROTOCOL), "{e}");
    run(&r, &mut s, "ext.fix.basic.echo", json!({})).expect("restarted again");
}

#[test]
fn repeated_failures_disable_the_plugin() {
    let Some((_d, r, _)) = setup(&["basic"]) else {
        return;
    };
    let mut s = session();
    for _ in 0..5 {
        let e = run(&r, &mut s, "ext.fix.basic.crash", json!({})).expect_err("crash");
        assert!(e.is(codes::PLUGIN_CRASHED), "{e}");
    }
    let e = run(&r, &mut s, "ext.fix.basic.echo", json!({})).expect_err("disabled");
    assert!(e.is(codes::PLUGIN_UNAVAILABLE), "{e}");
}

#[test]
fn a_plugin_that_does_not_start_is_skipped() {
    let Some((_d, r, report)) = setup(&["basic", "broken"]) else {
        return;
    };
    assert!(r.spec("ext.fix.basic.echo").is_some());
    assert!(r.spec("ext.fix.broken.anything").is_none());
    let (skipped, fault) = report.failures().next().expect("one failure");
    assert_eq!(skipped.id.as_deref(), Some("fix.broken"));
    assert!(fault.code == codes::PLUGIN_CRASHED, "{fault:?}");
    assert!(fault.message.contains("boom at start"), "{fault:?}");
}

#[test]
fn the_same_plugin_twice_is_a_conflict() {
    let Some((d, _r, _)) = setup(&["basic"]) else {
        return;
    };
    let other = tempfile::tempdir().expect("tmp");
    install(&fixture("basic"), other.path(), false).expect("install");
    let e = install(&fixture("basic"), d.path(), false).expect_err("already there");
    assert_eq!(e.code, codes::PLUGIN_ID_CONFLICT);
    let mut r = default_registry();
    let report = load_into(
        &mut r,
        &LoadOptions {
            app: "gustave".into(),
            for_ai: false,
            dirs: vec![d.path().to_path_buf(), other.path().to_path_buf()],
        },
    );
    assert_eq!(report.loaded.len(), 1);
    let (_, f) = report.failures().next().expect("conflict");
    assert_eq!(f.code, codes::PLUGIN_ID_CONFLICT);
}

#[test]
fn ai_and_app_filters() {
    let Some((d, _r, _)) = setup(&[]) else {
        return;
    };
    let dir = d.path().join("fix.basic");
    install(&fixture("basic"), d.path(), false).expect("install");
    let manifest = std::fs::read_to_string(dir.join("plugin.toml")).expect("read");
    std::fs::write(
        dir.join("plugin.toml"),
        manifest
            .replace("document = \"write\"", "document = \"write\"\nai = false")
            .replace("license = ", "apps = [\"monge\"]\nlicense = "),
    )
    .expect("write");
    let load = |app: &str, for_ai: bool| {
        let mut r = default_registry();
        let rep = load_into(
            &mut r,
            &LoadOptions {
                app: app.into(),
                for_ai,
                dirs: vec![d.path().to_path_buf()],
            },
        );
        rep.loaded.len()
    };
    assert_eq!(load("monge", false), 1);
    assert_eq!(load("poncelet", false), 0);
    assert_eq!(load("gustave", true), 0);
}
