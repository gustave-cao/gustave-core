//! The `plugin.toml` manifest, version 0 (`gustave-spec/plugin/manifest-v0.md`).
//!
//! Conception (français) : le manifeste v0 ne garde du manifeste cible du doc 20 §3.5 que
//! ce que PL0 sait honorer : identité, niveau `process`, commande de lancement, liste des
//! opérations fournies, accès au document (`read` | `write`), visibilité pour l'IA et
//! délais du superviseur. Les autres sections (`features`, `commands`, `panels`,
//! `events`, `files`, `network`…) sont **refusées** tant qu'elles ne sont pas prises en
//! charge : un plugin qui croit obtenir une permission ou un point d'extension ne doit pas
//! être chargé en silence sans.

use gustave_document::{Fault, codes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// File name of the manifest in a plugin folder.
pub const MANIFEST_FILE: &str = "plugin.toml";

/// API string a v0 manifest must declare.
pub const API_V0: &str = "gustave-rpc@0";

/// Largest accepted manifest (bytes).
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// A parsed and validated `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Identity and launch command.
    pub plugin: PluginSection,
    /// What the plugin adds to the registry.
    #[serde(default)]
    pub provides: Provides,
    /// What the plugin may do.
    #[serde(default)]
    pub permissions: Permissions,
    /// Supervisor settings.
    #[serde(default)]
    pub runtime: Runtime,
}

/// `[plugin]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginSection {
    /// `<publisher>.<name>`, e.g. `acme.bom`.
    pub id: String,
    /// SemVer version of the plugin, e.g. `0.1.0`.
    pub version: String,
    /// Protocol version targeted: `gustave-rpc@0`.
    pub api: String,
    /// Execution tier: only `process` (N2) in v0.
    pub tier: String,
    /// Command line, run in the plugin folder. A first element `python` means the Python
    /// interpreter found by the host (`GUSTAVE_PYTHON`, then `python3`, then `python`); a
    /// first element containing a `/` is relative to the plugin folder.
    pub entry: Vec<String>,
    /// Applications that load the plugin (`poncelet`…); empty: all of them.
    #[serde(default)]
    pub apps: Vec<String>,
    /// Display name per language (`fr`, `en`) or one string.
    pub name: Localized,
    /// Optional description per language.
    #[serde(default)]
    pub description: Option<Localized>,
    /// SPDX licence expression (proprietary allowed: `LicenseRef-…`).
    pub license: String,
}

/// A text in several languages, or one text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Localized {
    /// Same text in every language.
    One(String),
    /// Text per language code.
    Many(BTreeMap<String, String>),
}

impl Localized {
    /// Text in `lang`, else English, else any.
    pub fn get(&self, lang: &str) -> &str {
        match self {
            Localized::One(s) => s,
            Localized::Many(m) => m
                .get(lang)
                .or_else(|| m.get("en"))
                .or_else(|| m.values().next())
                .map_or("", String::as_str),
        }
    }
}

/// `[provides]` section.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provides {
    /// Operation ids, all under `ext.<id>.`; must match what `plugin.describe` returns.
    #[serde(default)]
    pub operations: Vec<String>,
}

/// Access of the plugin to the document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentAccess {
    /// Reads only: operations are `read` and return no steps.
    #[default]
    Read,
    /// May return steps that change the document.
    Write,
}

/// `[permissions]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// `read` (default) or `write`.
    #[serde(default)]
    pub document: DocumentAccess,
    /// Operations offered to language models (MCP, assistant). Default `true`.
    #[serde(default = "yes")]
    pub ai: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            document: DocumentAccess::Read,
            ai: true,
        }
    }
}

fn yes() -> bool {
    true
}

/// `[runtime]` section: supervisor delays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    /// Delay for one operation call, host callbacks included (ms). Default 30 000.
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    /// Delay for start-up and `plugin.describe` (ms). Default 10 000.
    #[serde(default = "default_start_timeout")]
    pub start_timeout_ms: u64,
    /// Consecutive failures (crash, delay, start) after which the plugin is disabled for
    /// the session. Default 3.
    #[serde(default = "default_max_failures")]
    pub max_failures: u32,
}

fn default_timeout() -> u64 {
    30_000
}
fn default_start_timeout() -> u64 {
    10_000
}
fn default_max_failures() -> u32 {
    3
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            timeout_ms: default_timeout(),
            start_timeout_ms: default_start_timeout(),
            max_failures: default_max_failures(),
        }
    }
}

/// Upper bound of the delays (10 min).
const MAX_DELAY_MS: u64 = 600_000;

fn invalid(plugin: &str, detail: impl Into<String>) -> Fault {
    let detail = detail.into();
    Fault::new(
        codes::PLUGIN_INVALID_MANIFEST,
        format!("invalid plugin manifest ({plugin}): {detail}"),
    )
    .with("plugin", plugin)
    .with("detail", detail.as_str())
}

/// `true` for a lowercase identifier segment: `[a-z][a-z0-9_]*`.
fn is_segment(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
}

/// `true` for a plugin id `<publisher>.<name>`.
pub fn is_plugin_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() == 2 && parts.iter().all(|p| is_segment(p)) && id.len() <= 64
}

/// `true` for an operation id of plugin `plugin`: `ext.<plugin>.<segment>[.<segment>…]`.
pub fn is_plugin_op(plugin: &str, op: &str) -> bool {
    op.len() <= 128
        && op
            .strip_prefix("ext.")
            .and_then(|r| r.strip_prefix(plugin))
            .and_then(|r| r.strip_prefix('.'))
            .is_some_and(|rest| rest.split('.').all(is_segment))
}

fn is_version(v: &str) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let nums: Vec<&str> = core.split('.').collect();
    nums.len() == 3
        && nums
            .iter()
            .all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        && v.len() <= 64
}

impl Manifest {
    /// Parses and validates a manifest text; `source` names it in errors.
    pub fn parse(text: &str, source: &str) -> Result<Manifest, Fault> {
        let m: Manifest = toml::from_str(text).map_err(|e| invalid(source, e.message()))?;
        m.validate()?;
        Ok(m)
    }

    /// Reads `plugin.toml` in a plugin folder.
    pub fn read_dir(dir: &Path) -> Result<Manifest, Fault> {
        let path = dir.join(MANIFEST_FILE);
        let source = dir.display().to_string();
        let meta = std::fs::metadata(&path)
            .map_err(|e| invalid(&source, format!("{}: {e}", path.display())))?;
        if meta.len() > MAX_MANIFEST_BYTES {
            return Err(invalid(&source, "manifest larger than 256 KiB"));
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| invalid(&source, format!("{}: {e}", path.display())))?;
        Manifest::parse(&text, &source)
    }

    /// Checks the rules of manifest v0.
    pub fn validate(&self) -> Result<(), Fault> {
        let p = &self.plugin;
        let id = p.id.as_str();
        if !is_plugin_id(id) {
            return Err(invalid(
                id,
                "`plugin.id` must be `<publisher>.<name>` (lowercase letters, digits, `_`)",
            ));
        }
        if !is_version(&p.version) {
            return Err(invalid(id, "`plugin.version` must be a SemVer version"));
        }
        if p.api != API_V0 {
            return Err(invalid(
                id,
                format!("unsupported `plugin.api` `{}` (expected `{API_V0}`)", p.api),
            ));
        }
        if p.tier != "process" {
            return Err(invalid(
                id,
                format!(
                    "unsupported `plugin.tier` `{}` (only `process` in this version)",
                    p.tier
                ),
            ));
        }
        if p.entry.is_empty() || p.entry.iter().any(|a| a.is_empty() || a.contains('\0')) {
            return Err(invalid(
                id,
                "`plugin.entry` must be a non-empty command line",
            ));
        }
        if p.name.get("en").trim().is_empty() {
            return Err(invalid(id, "`plugin.name` is empty"));
        }
        if p.license.trim().is_empty() {
            return Err(invalid(id, "`plugin.license` is empty (SPDX expression)"));
        }
        if self.provides.operations.is_empty() {
            return Err(invalid(id, "`provides.operations` is empty"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for op in &self.provides.operations {
            if !is_plugin_op(id, op) {
                return Err(invalid(
                    id,
                    format!("operation `{op}` is not under `ext.{id}.`"),
                ));
            }
            if !seen.insert(op) {
                return Err(invalid(id, format!("operation `{op}` listed twice")));
            }
        }
        let r = &self.runtime;
        for (k, v) in [
            ("timeout_ms", r.timeout_ms),
            ("start_timeout_ms", r.start_timeout_ms),
        ] {
            if v == 0 || v > MAX_DELAY_MS {
                return Err(invalid(
                    id,
                    format!("`runtime.{k}` must be between 1 and {MAX_DELAY_MS}"),
                ));
            }
        }
        Ok(())
    }

    /// `plugin:<id>@<version>`: origin of the transactions made by the plugin.
    pub fn origin(&self) -> String {
        format!("plugin:{}@{}", self.plugin.id, self.plugin.version)
    }

    /// `true` when the plugin is loaded by application `app` (`gustave` loads all).
    pub fn for_app(&self, app: &str) -> bool {
        app == "gustave" || self.plugin.apps.is_empty() || self.plugin.apps.iter().any(|a| a == app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
[plugin]
id = "acme.bom"
version = "0.1.0"
api = "gustave-rpc@0"
tier = "process"
entry = ["python", "main.py"]
name = { fr = "Nomenclature", en = "Bill of materials" }
license = "Apache-2.0"

[provides]
operations = ["ext.acme.bom.export_csv"]
"#;

    #[test]
    fn a_minimal_manifest_parses_with_defaults() {
        let m = Manifest::parse(OK, "t").expect("valid");
        assert_eq!(m.permissions.document, DocumentAccess::Read);
        assert!(m.permissions.ai);
        assert_eq!(m.runtime.timeout_ms, 30_000);
        assert_eq!(m.plugin.name.get("fr"), "Nomenclature");
        assert_eq!(m.plugin.name.get("de"), "Bill of materials");
        assert_eq!(m.origin(), "plugin:acme.bom@0.1.0");
        assert!(m.for_app("poncelet"));
    }

    #[test]
    fn invalid_manifests_are_refused_with_a_code() {
        let cases = [
            OK.replace("acme.bom\"", "Acme\""),
            OK.replace("0.1.0", "1"),
            OK.replace("gustave-rpc@0", "gustave:plugin@1.2"),
            OK.replace("\"process\"", "\"wasm\""),
            OK.replace("ext.acme.bom.export_csv", "core.object.create"),
            OK.replace("ext.acme.bom.export_csv", "ext.other.bom.x"),
            OK.replace("[provides]", "[provides]\nfeatures = [\"x\"]"),
            OK.replace("[provides]", "[permissions]\nnetwork = []\n[provides]"),
            OK.replace("license = \"Apache-2.0\"", "license = \"\""),
            OK.replace("[\"python\", \"main.py\"]", "[]"),
        ];
        for c in cases {
            let e = Manifest::parse(&c, "t").expect_err(&c);
            assert_eq!(e.code, codes::PLUGIN_INVALID_MANIFEST, "{c}");
        }
    }

    #[test]
    fn ids() {
        assert!(is_plugin_id("acme.bom"));
        assert!(!is_plugin_id("acme"));
        assert!(!is_plugin_id("acme.bom.x"));
        assert!(is_plugin_op("acme.bom", "ext.acme.bom.export.csv"));
        assert!(!is_plugin_op("acme.bom", "ext.acme.bom"));
        assert!(!is_plugin_op("acme.bom", "ext.acme.bomb.x"));
        assert!(!is_plugin_op("acme.bom", "ext.acme.bom.X"));
    }
}
