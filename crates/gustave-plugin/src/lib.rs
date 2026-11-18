//! Plugin host of the Gustave CAD suite, milestone PL0 (ADR-0031, doc 20 §8).
//!
//! A plugin is a **provider of the operation registry**: what it adds is registered as
//! ordinary operations under `ext.<publisher>.<name>.*`, so the command palette (with the
//! dialog generated from the schema), the CLI, the MCP server and the assistant all see
//! it, with the same policy, scope and audit. PL0 supports one tier: a **managed process**
//! (N2) speaking [`rpc`] (`gustave-rpc` v0, JSON-RPC 2.0 over stdio), described by a
//! [`Manifest`] (`plugin.toml` v0) and supervised by [`PluginProcess`]. Each of its
//! operations is a [`ProxyOperation`]: the plugin reads the document through callbacks
//! and **returns** a batch of operations, which the host runs as one `core.batch` (one
//! undo step, all or nothing, previewable).
//!
//! Plugins live in folders (one sub-folder per plugin, with its `plugin.toml`) listed by
//! [`plugin_dirs`]; [`load_into`] starts them, asks for their catalogue
//! (`plugin.describe`) and registers their operations, refusing id collisions. A plugin
//! that fails to load is reported and skipped: the application never depends on it.

pub mod manifest;
pub mod process;
mod proxy;
pub mod rpc;

pub use manifest::{DocumentAccess, MANIFEST_FILE, Manifest};
pub use process::{CallError, LogLine, PluginProcess, python_interpreter};
pub use proxy::ProxyOperation;

use gustave_api::Registry;
use gustave_document::{Fault, codes};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Environment variable listing the plugin folders (system path list); replaces the
/// default folder when set.
pub const PLUGIN_PATH_ENV: &str = "GUSTAVE_PLUGIN_PATH";
/// Environment variable that disables plugin loading when set to `1`.
pub const NO_PLUGINS_ENV: &str = "GUSTAVE_NO_PLUGINS";

/// The user's plugin folder: `$XDG_DATA_HOME/gustave/plugins` (or
/// `~/.local/share/gustave/plugins`) on Linux, `~/Library/Application Support/Gustave/plugins`
/// on macOS, `%APPDATA%\Gustave\plugins` on Windows.
pub fn default_plugin_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("APPDATA").map(|d| d.join("Gustave").join("plugins"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/Gustave/plugins"))
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .map(|d| d.join("gustave").join("plugins"))
    }
}

/// Plugin folders, in priority order: [`PLUGIN_PATH_ENV`] when set, else
/// [`default_plugin_dir`]. The first one is where [`install`] copies plugins.
pub fn plugin_dirs() -> Vec<PathBuf> {
    match std::env::var_os(PLUGIN_PATH_ENV) {
        Some(p) if !p.is_empty() => std::env::split_paths(&p).collect(),
        _ => default_plugin_dir().into_iter().collect(),
    }
}

/// `true` unless [`NO_PLUGINS_ENV`] is `1`.
pub fn plugins_enabled() -> bool {
    std::env::var(NO_PLUGINS_ENV).map_or(true, |v| v != "1")
}

/// A plugin folder found by [`discover`].
#[derive(Debug, Clone)]
pub struct Found {
    /// Folder.
    pub dir: PathBuf,
    /// Its manifest, or why it is invalid.
    pub manifest: Result<Manifest, Fault>,
}

/// Lists the plugin folders (sub-folders with a `plugin.toml`) of `dirs`, sorted by
/// name in each folder. Missing folders are skipped.
pub fn discover(dirs: &[PathBuf]) -> Vec<Found> {
    let mut out = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        let mut subs: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.join(MANIFEST_FILE).is_file())
            .collect();
        subs.sort();
        for dir in subs {
            out.push(Found {
                manifest: Manifest::read_dir(&dir),
                dir,
            });
        }
    }
    out
}

/// Options of [`load_into`].
#[derive(Debug, Clone)]
pub struct LoadOptions {
    /// Application name (`gustave` loads every plugin; others only those whose
    /// `plugin.apps` is empty or names them).
    pub app: String,
    /// Operations offered to language models (MCP server, assistant): plugins with
    /// `permissions.ai = false` are skipped.
    pub for_ai: bool,
    /// Plugin folders ([`plugin_dirs`]).
    pub dirs: Vec<PathBuf>,
}

impl LoadOptions {
    /// Default options for an application: [`plugin_dirs`], not for AI.
    pub fn for_app(app: &str) -> Self {
        Self {
            app: app.to_string(),
            for_ai: false,
            dirs: plugin_dirs(),
        }
    }
}

/// A plugin registered by [`load_into`].
#[derive(Debug, Clone, Serialize)]
pub struct Loaded {
    /// Plugin id.
    pub id: String,
    /// Version.
    pub version: String,
    /// Folder.
    pub dir: PathBuf,
    /// Registered operations.
    pub operations: Vec<String>,
}

/// A plugin not loaded, and why.
#[derive(Debug, Clone, Serialize)]
pub struct Skipped {
    /// Folder.
    pub dir: PathBuf,
    /// Plugin id when the manifest could be read.
    pub id: Option<String>,
    /// Why (a `plugin.*` code), or `None` when it was only filtered out (other
    /// application, `ai = false`).
    pub fault: Option<Fault>,
}

/// What [`load_into`] did.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LoadReport {
    /// Registered plugins.
    pub loaded: Vec<Loaded>,
    /// Plugins not registered.
    pub skipped: Vec<Skipped>,
}

impl LoadReport {
    /// Failures only (not the plugins filtered out on purpose).
    pub fn failures(&self) -> impl Iterator<Item = (&Skipped, &Fault)> {
        self.skipped
            .iter()
            .filter_map(|s| s.fault.as_ref().map(|f| (s, f)))
    }
}

/// Starts one plugin, asks for its catalogue and builds its operations (nothing is
/// registered).
pub fn start(manifest: Manifest, dir: PathBuf) -> Result<Vec<ProxyOperation>, Fault> {
    let plugin = Arc::new(PluginProcess::new(manifest, dir));
    let answer = plugin
        .call(rpc::DESCRIBE, plugin.describe_params(), &mut |m, _| {
            Err(rpc::RpcError {
                code: rpc::error_codes::METHOD_NOT_FOUND,
                message: format!("`{m}` is only available during an operation"),
                data: None,
            })
        })
        .map_err(|e| match e {
            CallError::Fault(f) => f,
            CallError::Plugin(e) => Fault::new(
                codes::PLUGIN_PROTOCOL,
                format!(
                    "plugin `{}` refused `plugin.describe`: {}",
                    plugin.id(),
                    e.message
                ),
            )
            .with("plugin", plugin.id())
            .with("detail", e.message.as_str()),
        })?;
    proxy::from_describe(&plugin, &answer)
}

/// Loads the plugins of `opts.dirs` into `registry`: each valid plugin is started, its
/// operations registered; a plugin whose manifest is invalid, which does not start, or
/// one of whose operations is already registered (`plugin.id_conflict`, also for two
/// plugins with the same id) is skipped as a whole and reported.
pub fn load_into(registry: &mut Registry, opts: &LoadOptions) -> LoadReport {
    let mut report = LoadReport::default();
    for found in discover(&opts.dirs) {
        let manifest = match found.manifest {
            Ok(m) => m,
            Err(f) => {
                report.skipped.push(Skipped {
                    dir: found.dir,
                    id: None,
                    fault: Some(f),
                });
                continue;
            }
        };
        let id = manifest.plugin.id.clone();
        let skip = |fault| Skipped {
            dir: found.dir.clone(),
            id: Some(id.clone()),
            fault,
        };
        if !manifest.for_app(&opts.app) || (opts.for_ai && !manifest.permissions.ai) {
            report.skipped.push(skip(None));
            continue;
        }
        if report.loaded.iter().any(|l| l.id == id) {
            report.skipped.push(skip(Some(
                Fault::new(
                    codes::PLUGIN_ID_CONFLICT,
                    format!("plugin `{id}` is installed twice: this copy is ignored"),
                )
                .with("plugin", id.as_str()),
            )));
            continue;
        }
        if let Some(op) = manifest
            .provides
            .operations
            .iter()
            .find(|op| registry.spec(op).is_some())
        {
            report.skipped.push(skip(Some(
                Fault::new(
                    codes::PLUGIN_ID_CONFLICT,
                    format!("operation `{op}` of plugin `{id}` is already registered"),
                )
                .with("plugin", id.as_str())
                .with("op", op.as_str()),
            )));
            continue;
        }
        let version = manifest.plugin.version.clone();
        match start(manifest, found.dir.clone()) {
            Ok(ops) => {
                let names: Vec<String> = ops
                    .iter()
                    .map(|o| gustave_api::Operation::spec(o).id.clone())
                    .collect();
                for op in ops {
                    // Collisions écartées ci-dessus : l'échec n'arrive pas, on le
                    // signale quand même plutôt que de remplacer.
                    if let Err(e) = registry.try_register(op) {
                        report
                            .skipped
                            .push(skip(Some(e.fault().with("plugin", id.as_str()))));
                    }
                }
                report.loaded.push(Loaded {
                    id: id.clone(),
                    version,
                    dir: found.dir,
                    operations: names,
                });
            }
            Err(f) => report.skipped.push(skip(Some(f))),
        }
    }
    report
}

/// [`load_into`] with [`LoadOptions::for_app`], unless [`NO_PLUGINS_ENV`] is set.
pub fn load_installed(registry: &mut Registry, app: &str) -> LoadReport {
    if !plugins_enabled() {
        return LoadReport::default();
    }
    load_into(registry, &LoadOptions::for_app(app))
}

/// Folders and files never copied by [`install`].
const SKIP_ON_INSTALL: &[&str] = &[".git", "__pycache__", ".venv", "target", ".pytest_cache"];

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        if SKIP_ON_INSTALL.iter().any(|s| name == *s) {
            continue;
        }
        let ty = e.file_type()?;
        let target = to.join(&name);
        if ty.is_dir() {
            copy_tree(&e.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(e.path(), &target)?;
        } else if ty.is_symlink() {
            // Le lien est suivi : un plugin installé ne dépend pas du dossier source.
            let real = std::fs::canonicalize(e.path())?;
            if real.is_dir() {
                copy_tree(&real, &target)?;
            } else {
                std::fs::copy(real, &target)?;
            }
        }
    }
    Ok(())
}

/// Installs the plugin of folder `src` into `dest_root/<id>` (a copy). Refuses an
/// invalid manifest and an installed plugin with the same id unless `replace`.
pub fn install(src: &Path, dest_root: &Path, replace: bool) -> Result<(Manifest, PathBuf), Fault> {
    let m = Manifest::read_dir(src)?;
    let dest = dest_root.join(&m.plugin.id);
    let io = |e: std::io::Error| {
        Fault::new(
            codes::GENERIC,
            format!("installing plugin `{}`: {e}", m.plugin.id),
        )
    };
    if dest.exists() {
        if !replace {
            return Err(Fault::new(
                codes::PLUGIN_ID_CONFLICT,
                format!(
                    "plugin `{}` is already installed in {}",
                    m.plugin.id,
                    dest.display()
                ),
            )
            .with("plugin", m.plugin.id.as_str()));
        }
        std::fs::remove_dir_all(&dest).map_err(io)?;
    }
    copy_tree(src, &dest).map_err(io)?;
    Ok((m, dest))
}

/// Removes the installed plugin `id` from the first of `dirs` that has it; returns its
/// folder.
pub fn remove(id: &str, dirs: &[PathBuf]) -> Result<PathBuf, Fault> {
    for f in discover(dirs) {
        if f.manifest.as_ref().is_ok_and(|m| m.plugin.id == id) {
            std::fs::remove_dir_all(&f.dir)
                .map_err(|e| Fault::new(codes::GENERIC, format!("removing `{id}`: {e}")))?;
            return Ok(f.dir);
        }
    }
    Err(Fault::new(codes::GENERIC, format!("plugin `{id}` is not installed")).with("plugin", id))
}
