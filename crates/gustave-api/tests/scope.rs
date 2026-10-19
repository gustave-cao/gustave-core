//! The registry confines scoped sessions to their project (ADR-0016): paths and object ids
//! are checked before the policy, for executions and previews, and refusals are audited.

use gustave_api::{
    ExecOptions, OpError, Policy, ProjectScope, Registry, Risk, ScopeViolation, Session, TypedOp,
    default_registry,
};
use gustave_document::Document;
use serde_json::json;
use std::sync::Arc;

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ExportParams {
    path: String,
}

/// A file-writing operation as an application would declare it (respects `dry_run`).
fn registry() -> Registry {
    let mut r = default_registry();
    r.register(TypedOp::new(
        "test.export",
        "Export",
        "Writes a file",
        Risk::Write,
        vec![],
        |s: &mut Session, p: ExportParams| {
            let path = s.confine_path("test.export", &p.path)?;
            if !s.dry_run {
                std::fs::write(&path, "data").map_err(|e| OpError::Failed(e.to_string()))?;
            }
            Ok(path.to_string_lossy().to_string())
        },
    ));
    r
}

fn scoped(root: &std::path::Path) -> Session {
    let mut s = Session::new(Document::new("a"), "ai:test/model").with_policy(Policy::TRUSTED);
    s.scope = Some(Arc::new(ProjectScope::for_document(root).expect("scope")));
    s
}

#[test]
fn export_outside_root_is_refused_inside_is_rewritten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("p.gustaveproj");
    std::fs::create_dir_all(&root).expect("mkdir");
    let r = registry();
    let mut s = scoped(&root);
    for (path, violation) in [
        ("../escape.txt", ScopeViolation::PathTraversal),
        ("/tmp/gustave-escape.txt", ScopeViolation::OutsideRoot),
        (".gustave/restore-points/x", ScopeViolation::ProtectedPath),
    ] {
        let e = r
            .execute(
                &mut s,
                "test.export",
                json!({ "path": path }),
                ExecOptions::default(),
            )
            .expect_err("refused");
        assert!(
            matches!(&e, OpError::OutOfScope { violation: v, .. } if *v == violation),
            "{path}: {e}"
        );
        let e = r
            .preview(&mut s, "test.export", json!({ "path": path }))
            .expect_err("preview refused too");
        assert!(matches!(e, OpError::OutOfScope { .. }));
    }
    assert!(!dir.path().join("escape.txt").exists());
    assert_eq!(s.audit.len(), 6, "every refusal is audited");
    assert!(
        s.audit
            .iter()
            .all(|a| a.outcome.contains("out of the project scope"))
    );
    // Un chemin relatif valide est résolu par rapport à la racine du projet.
    let res = r
        .execute(
            &mut s,
            "test.export",
            json!({"path": "out.txt"}),
            ExecOptions::default(),
        )
        .expect("inside");
    assert_eq!(
        res.result.as_str().map(std::path::PathBuf::from),
        Some(std::fs::canonicalize(&root).expect("canon").join("out.txt"))
    );
    assert!(root.join("out.txt").exists());
}

#[test]
fn batch_steps_are_confined() {
    let dir = tempfile::tempdir().expect("tempdir");
    let r = registry();
    let mut s = scoped(dir.path().join("p.gustave").as_path());
    let e = r
        .batch(
            &mut s,
            None,
            &[
                ("core.parameter.set", json!({"name": "w", "value": "1 mm"})),
                ("test.export", json!({"path": "../x"})),
            ],
            ExecOptions::default(),
        )
        .expect_err("refused");
    assert!(matches!(e, OpError::OutOfScope { .. }), "{e}");
    assert!(s.doc.by_name("w").is_none(), "nothing applied");
    // Sans portée (CLI de l'utilisateur), rien ne change.
    let mut free = Session::new(Document::new("b"), "cli");
    let other = r
        .execute(
            &mut free,
            "core.parameter.set",
            json!({"name": "w", "value": "1 mm"}),
            ExecOptions::default(),
        )
        .expect("ok");
    assert_eq!(other.created.len(), 1);
    let foreign = free.doc.by_name("w").expect("w").id.to_string();
    let e = r
        .execute(
            &mut s,
            "core.object.get",
            json!({ "object": foreign }),
            ExecOptions::default(),
        )
        .expect_err("foreign id");
    assert!(matches!(
        e,
        OpError::OutOfScope {
            violation: ScopeViolation::ForeignObject,
            ..
        }
    ));
}
