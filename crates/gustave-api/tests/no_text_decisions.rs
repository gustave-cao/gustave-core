//! Garde-fou de l'ADR-0021 : aucune décision ne se prend sur le texte anglais d'une
//! erreur. Ce test parcourt le code non-test des crates du dépôt et échoue s'il y trouve
//! une comparaison de texte d'erreur (`message.contains(`, `.to_string().contains(`…).
//! Une lecture de texte justifiée (compatibilité des anciens fichiers) porte le marqueur
//! `// compat:` sur sa ligne ou en commentaire juste au-dessus. Le même test existe dans
//! gustave-core, gustave-ui et poncelet.

use std::path::{Path, PathBuf};

/// Directory holding the crates of the repository, relative to this crate.
const CRATES_DIR: &str = "..";

/// Patterns forbidden outside tests: deciding on an error text.
const FORBIDDEN: &[&str] = &[
    "message.contains(",
    "message.starts_with(",
    ".to_string().contains(",
    ".to_string().starts_with(",
    "msg.contains(",
    "msg.starts_with(",
    "err.contains(",
    "err.starts_with(",
    "error.contains(",
    "reason.contains(",
    "starts_with(\"needs repair",
    "contains(\"needs repair",
    "contains(\"over-constrained",
    "contains(\"no effect",
    "starts_with(\"over",
    "starts_with(\"under",
    "starts_with(\"fully",
    "is_repair_message(",
];

/// Lines of `text` (1-based number, line) that decide on an error text. Scanning stops at
/// the first `#[cfg(test)]` (test module at the end of the file); comments and lines
/// marked `// compat:` (on the line or in the comment just above) are allowed.
fn offending(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut compat = false;
    for (i, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("#[cfg(test)]") {
            break;
        }
        if t.starts_with("//") {
            compat = t.contains("compat:");
            continue;
        }
        if std::mem::take(&mut compat) || line.contains("// compat:") {
            continue;
        }
        if FORBIDDEN.iter().any(|p| line.contains(p)) {
            found.push((i + 1, line.trim().to_string()));
        }
    }
    found
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if !matches!(name, "tests" | "target" | "benches" | "examples") {
                sources(&p, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(p);
        }
    }
}

#[test]
fn no_decision_is_taken_on_an_error_text() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join(CRATES_DIR);
    let mut files = Vec::new();
    sources(&crates, &mut files);
    assert!(
        files.len() > 10,
        "sources not found under {}",
        crates.display()
    );
    let mut report = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).expect("read source");
        for (n, line) in offending(&text) {
            report.push(format!("{}:{n}: {line}", f.display()));
        }
    }
    assert!(
        report.is_empty(),
        "decisions taken on an error text (use the stable code, ADR-0021):\n{}",
        report.join("\n")
    );
}

#[test]
fn the_guard_sees_a_text_decision() {
    let bad = "fn f(e: &str) -> bool {\n    e.to_string().contains(\"over\")\n}\n";
    assert_eq!(offending(bad).len(), 1);
    let allowed = "    if msg.contains(\"x\") { // compat: old files\n";
    assert!(offending(allowed).is_empty());
    let above =
        "    // compat: old files\n    if msg.contains(\"x\") {}\n    msg.contains(\"y\");\n";
    assert_eq!(offending(above).len(), 1);
    let test_module =
        "#[cfg(test)]\nmod tests {\n    fn t(msg: &str) { msg.contains(\"x\"); }\n}\n";
    assert!(offending(test_module).is_empty());
}
