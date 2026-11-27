//! Command-line front-end shared by every Gustave application (ADR-0009).
//!
//! The `gustave` binary uses the core [`Toolkit`]; applications such as `monge` build
//! their own binary by passing a toolkit extended with their operations and features.

// Sortie standard : une sortie fermée (« … | head ») termine le programme sans message
// au lieu de paniquer (doc 23, E-38). Ces macros remplacent `println!` et `print!` dans
// ce fichier ; la décision porte sur le genre de l'erreur, pas sur son texte.
macro_rules! println {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        if let Err(e) = writeln!(out, $($t)*) {
            $crate::closed_output(e);
        }
    }};
}

macro_rules! print {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        if let Err(e) = write!(out, $($t)*) {
            $crate::closed_output(e);
        }
    }};
}

/// A write to the standard output failed: a closed pipe ends the program quietly (the
/// reader has what it wanted), any other error is reported.
fn closed_output(e: std::io::Error) {
    if e.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    eprintln!("error: {e}");
}

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use gustave_api::{ExecOptions, OpError, Policy};
use gustave_document::Document;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gustave",
    version,
    about = "Gustave CAD suite — command-line interface"
)]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    /// Do not load the installed plugins (also `GUSTAVE_NO_PLUGINS=1`).
    #[arg(long, global = true)]
    no_plugins: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Profile {
    /// Read-only operations.
    ReadOnly,
    /// Reads and undoable writes (default).
    Write,
    /// Everything, including destructive operations.
    Trusted,
}

impl Profile {
    fn id(self) -> &'static str {
        match self {
            Profile::ReadOnly => "read-only",
            Profile::Write => "write",
            Profile::Trusted => "trusted",
        }
    }

    /// Permissions of a language model for this profile (ADR-0043).
    fn ai_policy(self) -> gustave_mcp::AiPolicy {
        gustave_mcp::AiPolicy::from_profile(match self {
            Profile::ReadOnly => gustave_mcp::Profile::ReadOnly,
            Profile::Write => gustave_mcp::Profile::Interactive,
            Profile::Trusted => gustave_mcp::Profile::Trusted,
        })
    }
}

#[derive(Subcommand)]
enum Command {
    /// List or describe operations.
    Ops {
        #[command(subcommand)]
        cmd: OpsCmd,
    },
    /// Create a new document (`.gustave` file or `.gustaveproj` folder).
    New {
        /// Path of the new document.
        path: PathBuf,
        /// Title.
        #[arg(long)]
        title: Option<String>,
    },
    /// Run an operation on a document.
    Run {
        /// Operation id, e.g. `core.parameter.set`.
        op: String,
        /// Document path.
        #[arg(short, long)]
        doc: PathBuf,
        /// Parameters as JSON.
        #[arg(short, long, default_value = "{}")]
        params: String,
        /// Preview without saving.
        #[arg(long)]
        dry_run: bool,
        /// Confirm a destructive operation.
        #[arg(long)]
        yes: bool,
    },
    /// Summarize a document.
    Summary {
        /// Document path.
        #[arg(short, long)]
        doc: PathBuf,
        /// Markdown output.
        #[arg(long)]
        markdown: bool,
    },
    /// Recompute and check a document (exit code 1 on errors; usable in CI).
    Check {
        /// Document path.
        #[arg(short, long)]
        doc: PathBuf,
    },
    /// Evaluate an expression in a document.
    Eval {
        /// Expression.
        expression: String,
        /// Document path (optional).
        #[arg(short, long)]
        doc: Option<PathBuf>,
        /// Result unit.
        #[arg(short, long)]
        unit: Option<String>,
    },
    /// Convert a `.gustave` file to a `.gustaveproj` folder.
    Unpack {
        /// Source `.gustave` file.
        file: PathBuf,
        /// Target folder.
        dir: PathBuf,
    },
    /// Convert a `.gustaveproj` folder to a `.gustave` file.
    Pack {
        /// Source folder.
        dir: PathBuf,
        /// Target file.
        file: PathBuf,
    },
    /// Semantic diff between two documents.
    Diff {
        /// Old document.
        old: PathBuf,
        /// New document.
        new: PathBuf,
    },
    /// Three-way semantic merge (exit code 1 on conflicts).
    Merge {
        /// Common ancestor.
        base: PathBuf,
        /// Our version.
        ours: PathBuf,
        /// Their version.
        theirs: PathBuf,
        /// Output document (default: overwrite `ours`, as a Git merge driver does).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Model Context Protocol server.
    Mcp {
        #[command(subcommand)]
        cmd: McpCmd,
    },
    /// Manage plugins (folders listed by `GUSTAVE_PLUGIN_PATH`, or the user's plugin
    /// folder).
    Plugin {
        #[command(subcommand)]
        cmd: PluginCmd,
    },
}

#[derive(Subcommand)]
enum PluginCmd {
    /// List the installed plugins: state and operations (each plugin is started).
    List,
    /// Install a plugin folder (copied into the first plugin folder).
    Install {
        /// Folder with a `plugin.toml`.
        dir: PathBuf,
        /// Replace an installed plugin with the same id.
        #[arg(long)]
        replace: bool,
    },
    /// Remove an installed plugin.
    Remove {
        /// Plugin id, e.g. `acme.bom`.
        id: String,
    },
    /// Show the plugin folders, in priority order.
    Dirs,
}

#[derive(Subcommand)]
enum OpsCmd {
    /// List all operations.
    List,
    /// Describe an operation (schemas and examples).
    Describe {
        /// Operation id.
        id: String,
    },
}

#[derive(Subcommand)]
enum McpCmd {
    /// Serve MCP over stdio on documents read from and written to files (several at a
    /// time; writes are saved at once).
    Serve {
        #[command(flatten)]
        opts: McpOpts,
        /// Serve the streamable HTTP transport on this loopback address instead of stdio
        /// (e.g. `127.0.0.1:7420`). A bearer token is printed on stderr.
        #[arg(long)]
        http: Option<std::net::SocketAddr>,
        /// Bearer token for `--http` (generated when omitted).
        #[arg(long, env = "GUSTAVE_MCP_TOKEN")]
        token: Option<String>,
    },
    /// Bridge stdio to the running application (its documents, its permissions and
    /// confirmations); without a running instance, serve the files headless as `serve`
    /// does. For an MCP client: `claude mcp add <app> -- <app>-cli mcp connect`.
    Connect {
        #[command(flatten)]
        opts: McpOpts,
        /// Fail instead of serving headless when no instance is running.
        #[arg(long)]
        no_fallback: bool,
    },
}

/// Options of the headless MCP server (`serve`, and `connect` without an instance).
#[derive(clap::Args)]
struct McpOpts {
    /// Document opened at start (created if missing); its folder is a working folder.
    #[arg(short, long)]
    doc: Option<PathBuf>,
    /// Working folder where documents may be opened and created (repeatable; default:
    /// the current folder).
    #[arg(long = "root", value_name = "DIR")]
    roots: Vec<PathBuf>,
    /// Permission profile of the model (headless mode; a running application uses its
    /// own settings).
    #[arg(long, value_enum, default_value = "write")]
    profile: Profile,
    /// Keep writes in memory until `documents_save` (default: saved at once).
    #[arg(long)]
    no_autosave: bool,
}

fn load_for_mcp(p: &Path) -> std::result::Result<Document, String> {
    load_document(p).map_err(|e| format!("{e:#}"))
}

fn save_for_mcp(d: &Document, p: &Path) -> std::result::Result<(), String> {
    save_document(d, p).map_err(|e| format!("{e:#}"))
}

/// The headless MCP server of `mcp serve` / `mcp connect` (ADR-0043): working folders
/// from `--root`, the folder of `--doc`, else the current folder; the user's
/// configuration folder is protected.
fn headless_server(
    tk: Toolkit,
    opts: &McpOpts,
) -> Result<gustave_mcp::McpServer<gustave_mcp::FileBackend>> {
    let mut roots = opts.roots.clone();
    if let Some(d) = &opts.doc {
        let parent = d
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        roots.push(parent);
    }
    if roots.is_empty() {
        roots.push(std::env::current_dir()?);
    }
    let mut workspace = gustave_api::WorkspaceRoots::new(roots);
    for p in protected_folders() {
        workspace = workspace.with_protected(&p);
    }
    let features = tk.features;
    let make: gustave_mcp::backend::SessionFn = std::sync::Arc::new(move |d| {
        let mut s = gustave_api::Session::new(d, "mcp");
        s.features = features();
        s
    });
    let mut backend = gustave_mcp::FileBackend::new(workspace, load_for_mcp, save_for_mcp, make)
        .with_autosave(!opts.no_autosave);
    if let Some(doc) = &opts.doc {
        use gustave_mcp::Backend;
        if doc.exists() {
            let canon = doc.canonicalize()?;
            backend
                .open(&canon)
                .map_err(|e| anyhow::anyhow!("{}: {e}", doc.display()))?;
        } else {
            backend
                .create(Some(doc), "untitled")
                .map_err(|e| anyhow::anyhow!("{}: {e}", doc.display()))?;
        }
    }
    let policy = gustave_mcp::SharedPolicy::new(opts.profile.ai_policy());
    Ok(gustave_mcp::McpServer::new(tk.registry, backend, policy))
}

/// Folders a language model never reaches: the user's configuration (preferences and
/// permissions) and the instance files of the running applications.
pub fn protected_folders() -> Vec<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let mut out = Vec::new();
    if cfg!(windows) {
        out.extend(var("APPDATA").map(|d| d.join("gustave")));
    } else if cfg!(target_os = "macos") {
        out.extend(var("HOME").map(|h| h.join("Library/Application Support/org.gustave.gustave")));
    } else {
        out.extend(
            var("XDG_CONFIG_HOME")
                .filter(|p| p.is_absolute())
                .or_else(|| var("HOME").map(|h| h.join(".config")))
                .map(|d| d.join("gustave")),
        );
    }
    out.extend(gustave_mcp::socket::instances_dir());
    out
}

/// A document is a folder (or `*.gustaveproj`) or a SQLite `.gustave` file.
fn is_project(path: &Path) -> bool {
    path.is_dir() || path.extension().is_some_and(|e| e == "gustaveproj")
}

/// Git hands merge drivers temporary files without extension: detect TOML files (objects or
/// `project.toml` of a `.gustaveproj`) by content rather than by name.
fn is_toml_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    if bytes.starts_with(b"SQLite format 3\0") {
        return false;
    }
    std::str::from_utf8(&bytes).is_ok_and(|t| {
        t.lines().any(|l| {
            let l = l.trim();
            l.starts_with("id = ") || l == "[document]"
        })
    })
}

/// Loads a document from a `.gustave` file or a `.gustaveproj` folder.
pub fn load_document(path: &Path) -> Result<Document> {
    if is_project(path) {
        Ok(gustave_vcs::read_project(path)
            .with_context(|| format!("reading {}", path.display()))?)
    } else {
        Ok(gustave_storage::load(path).with_context(|| format!("reading {}", path.display()))?)
    }
}

/// Saves a document to a `.gustave` file or a `.gustaveproj` folder (by extension).
pub fn save_document(doc: &Document, path: &Path) -> Result<()> {
    if is_project(path) {
        gustave_vcs::write_project(doc, path)?;
    } else {
        gustave_storage::save(doc, path)?;
    }
    Ok(())
}

fn print_json(v: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Operations and features available to a command-line front-end.
pub struct Toolkit {
    /// Binary name shown in help (e.g. `gustave`, `monge`).
    pub name: &'static str,
    /// Operation tk.registry.
    pub registry: gustave_api::Registry,
    /// Factory of the feature registry used to recompute documents.
    pub features: fn() -> gustave_document::FeatureRegistry,
}

impl Default for Toolkit {
    /// The core toolkit (core + built-in feature operations).
    fn default() -> Self {
        Self {
            name: "gustave",
            registry: gustave_features::full_registry(),
            features: gustave_features::full_features,
        }
    }
}

impl Toolkit {
    fn session(&self, doc: Document, origin: &str) -> gustave_api::Session {
        let mut s = gustave_api::Session::new(doc, origin);
        s.features = (self.features)();
        s
    }
}

/// Parses the command line and runs it with the given toolkit (`--version` prints the
/// version of `gustave-cli`; applications use [`main_with_version`]).
pub fn main_with(tk: Toolkit) -> ExitCode {
    main_with_version(tk, env!("CARGO_PKG_VERSION"))
}

/// Like [`main_with`], with the version printed by `--version` (an application passes
/// its own `env!("CARGO_PKG_VERSION")`, e.g. `0.1.0-alpha.1`).
pub fn main_with_version(tk: Toolkit, version: &'static str) -> ExitCode {
    use clap::{CommandFactory, FromArgMatches};
    let matches = Cli::command()
        .name(tk.name)
        .bin_name(tk.name)
        .version(version)
        .get_matches();
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(c) => c,
        Err(e) => e.exit(),
    };
    match run(cli, tk) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Loads the installed plugins into the toolkit's registry (ADR-0031): their operations
/// become ordinary operations of `ops`, `run` and the MCP server. A plugin that fails is
/// reported on the error output and skipped.
fn load_plugins(tk: &mut Toolkit, for_ai: bool) {
    let opts = gustave_plugin::LoadOptions {
        for_ai,
        ..gustave_plugin::LoadOptions::for_app(tk.name)
    };
    let report = gustave_plugin::load_into(&mut tk.registry, &opts);
    for (s, f) in report.failures() {
        eprintln!(
            "warning: plugin {} not loaded [{}]: {}",
            s.id.clone().unwrap_or_else(|| s.dir.display().to_string()),
            f.code,
            f.message
        );
    }
}

fn run_plugin_cmd(cmd: PluginCmd, json: bool, tk: &Toolkit) -> Result<ExitCode> {
    let dirs = gustave_plugin::plugin_dirs();
    match cmd {
        PluginCmd::Dirs => {
            if json {
                print_json(&dirs)?;
            } else {
                for d in &dirs {
                    println!("{}", d.display());
                }
            }
        }
        PluginCmd::Install { dir, replace } => {
            let root = dirs
                .first()
                .context("no plugin folder: set GUSTAVE_PLUGIN_PATH")?;
            let (m, dest) = gustave_plugin::install(&dir, root, replace)
                .map_err(|f| anyhow::anyhow!("[{}] {}", f.code, f.message))?;
            if json {
                print_json(&serde_json::json!({
                    "id": m.plugin.id, "version": m.plugin.version, "dir": dest,
                }))?;
            } else {
                println!(
                    "installed {} {} in {}",
                    m.plugin.id,
                    m.plugin.version,
                    dest.display()
                );
            }
        }
        PluginCmd::Remove { id } => {
            let dir = gustave_plugin::remove(&id, &dirs)
                .map_err(|f| anyhow::anyhow!("[{}] {}", f.code, f.message))?;
            if !json {
                println!("removed {id} from {}", dir.display());
            }
        }
        PluginCmd::List => {
            // Chaque plugin est lancé dans un registre de base (celui de l'application) :
            // l'état affiché est celui qu'aurait `ops list`.
            let mut registry = tk.registry.clone();
            let report = gustave_plugin::load_into(
                &mut registry,
                &gustave_plugin::LoadOptions::for_app(tk.name),
            );
            if json {
                print_json(&report)?;
            } else {
                for l in &report.loaded {
                    println!("{} {}  ok  {}", l.id, l.version, l.dir.display());
                    for op in &l.operations {
                        println!("    {op}");
                    }
                }
                for s in &report.skipped {
                    let id = s.id.clone().unwrap_or_else(|| "?".into());
                    match &s.fault {
                        Some(f) => println!(
                            "{id}  error [{}]  {}\n    {}",
                            f.code,
                            s.dir.display(),
                            f.message
                        ),
                        None => println!("{id}  not for {}  {}", tk.name, s.dir.display()),
                    }
                }
            }
            if report.failures().next().is_some() {
                return Ok(ExitCode::from(1));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run(cli: Cli, mut tk: Toolkit) -> Result<ExitCode> {
    let wants_plugins = !cli.no_plugins && gustave_plugin::plugins_enabled();
    match &cli.command {
        Command::Ops { .. } | Command::Run { .. } if wants_plugins => load_plugins(&mut tk, false),
        // Les plugins `ai = false` ne sont pas proposés aux modèles (doc 20 §4.9).
        Command::Mcp { .. } if wants_plugins => load_plugins(&mut tk, true),
        _ => {}
    }
    match cli.command {
        Command::Plugin { cmd } => return run_plugin_cmd(cmd, cli.json, &tk),
        Command::Ops { cmd: OpsCmd::List } => {
            if cli.json {
                print_json(&tk.registry.specs())?;
            } else {
                for s in tk.registry.specs() {
                    println!(
                        "{:<28} {:<12} {}",
                        s.id,
                        format!("{:?}", s.risk).to_lowercase(),
                        s.title
                    );
                }
            }
        }
        Command::Ops {
            cmd: OpsCmd::Describe { id },
        } => {
            let spec = tk
                .registry
                .spec(&id)
                .with_context(|| format!("unknown operation `{id}`"))?;
            if cli.json {
                print_json(spec)?;
            } else {
                println!(
                    "{} — {}\n\n{}\n\nrisk: {:?}\n",
                    spec.id, spec.title, spec.description, spec.risk
                );
                println!(
                    "parameters:\n{}",
                    serde_json::to_string_pretty(&spec.params_schema)?
                );
                for ex in &spec.examples {
                    println!(
                        "\nexample: {}\n  gustave run {} -d DOC -p '{}'",
                        ex.description, spec.id, ex.params
                    );
                }
            }
        }
        Command::New { path, title } => {
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            let title = title.unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
            save_document(&Document::new(title), &path)?;
            if !cli.json {
                println!("created {}", path.display());
            }
        }
        Command::Run {
            op,
            doc,
            params,
            dry_run,
            yes,
        } => {
            let params: serde_json::Value =
                serde_json::from_str(&params).context("--params must be valid JSON")?;
            let mut session = tk.session(load_document(&doc)?, "cli");
            let risk = tk.registry.spec(&op).map(|s| s.risk);
            match tk.registry.execute(
                &mut session,
                &op,
                params,
                ExecOptions {
                    dry_run,
                    confirmed: yes,
                },
            ) {
                Ok(res) => {
                    if !dry_run
                        && risk.is_some_and(|r| r != gustave_api::Risk::Read)
                        && !res.changes.is_empty()
                    {
                        save_document(&session.doc, &doc)?;
                    }
                    if cli.json {
                        print_json(&res)?;
                    } else {
                        println!("{}", serde_json::to_string_pretty(&res.result)?);
                        for c in &res.changes {
                            println!("{}{c}", if dry_run { "(dry run) " } else { "" });
                        }
                        for (n, m) in &res.errors {
                            eprintln!("error in {n}: {m}");
                        }
                    }
                    if !res.errors.is_empty() {
                        return Ok(ExitCode::from(1));
                    }
                }
                Err(OpError::PermissionDenied { op, risk }) => {
                    bail!("`{op}` is a {risk:?} operation: re-run with --yes to confirm")
                }
                Err(e) => return Err(e.into()),
            }
        }
        Command::Summary { doc, markdown } => {
            let mut d = load_document(&doc)?;
            d.recompute(&(tk.features)());
            if markdown {
                print!("{}", gustave_api::summary_markdown(&d));
            } else {
                print_json(&gustave_api::document_summary(&d))?;
            }
        }
        Command::Check { doc } => {
            let mut session = tk
                .session(load_document(&doc)?, "cli")
                .with_policy(Policy::READ_ONLY);
            let res = tk.registry.execute(
                &mut session,
                "core.check",
                serde_json::json!({}),
                ExecOptions::default(),
            )?;
            let ok = res.result["ok"].as_bool().unwrap_or(false);
            if cli.json {
                print_json(&res.result)?;
            } else if ok {
                println!("ok: {} objects, no errors", session.doc.len());
            } else {
                for e in res.result["errors"].as_array().into_iter().flatten() {
                    eprintln!(
                        "error in {}: {}",
                        e[0].as_str().unwrap_or("?"),
                        e[1].as_str().unwrap_or("?")
                    );
                }
            }
            return Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        Command::Eval {
            expression,
            doc,
            unit,
        } => {
            let d = match doc {
                Some(p) => load_document(&p)?,
                None => Document::new("scratch"),
            };
            let mut session = tk.session(d, "cli").with_policy(Policy::READ_ONLY);
            let res = tk.registry.execute(
                &mut session,
                "core.expr.evaluate",
                serde_json::json!({"expression": expression, "unit": unit}),
                ExecOptions::default(),
            )?;
            if cli.json {
                print_json(&res.result)?;
            } else {
                println!("{}", res.result["value"].as_str().unwrap_or_default());
            }
        }
        Command::Unpack { file, dir } => {
            let d = gustave_storage::load(&file)?;
            gustave_vcs::write_project(&d, &dir)?;
        }
        Command::Pack { dir, file } => {
            let d = gustave_vcs::read_project(&dir)?;
            gustave_storage::save(&d, &file)?;
        }
        Command::Diff { old, new } => {
            let entries = gustave_vcs::diff(&load_document(&old)?, &load_document(&new)?);
            if cli.json {
                print_json(&entries)?;
            } else {
                for e in &entries {
                    println!("{e}");
                }
            }
        }
        Command::Merge {
            base,
            ours,
            theirs,
            output,
        } if is_toml_file(&ours) => {
            // Git merge driver on a file of a .gustaveproj folder.
            let read =
                |p: &Path| std::fs::read_to_string(p).with_context(|| p.display().to_string());
            let (b, o, t) = (read(&base)?, read(&ours)?, read(&theirs)?);
            let (text, conflicts) = if o.contains("[document]") {
                gustave_vcs::merge_project_toml(&b, &o, &t)?
            } else {
                gustave_vcs::merge_object_toml(&b, &o, &t)?
            };
            std::fs::write(output.unwrap_or(ours), text)?;
            for c in &conflicts {
                eprintln!("conflict: {c}");
            }
            if !conflicts.is_empty() {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Merge {
            base,
            ours,
            theirs,
            output,
        } => {
            let outcome = gustave_vcs::merge3(
                &load_document(&base)?,
                &load_document(&ours)?,
                &load_document(&theirs)?,
            );
            let out = output.unwrap_or_else(|| ours.clone());
            save_document(&outcome.document, &out)?;
            if cli.json {
                print_json(&outcome.conflicts)?;
            } else {
                for c in &outcome.conflicts {
                    eprintln!("conflict: {c}");
                }
            }
            if !outcome.conflicts.is_empty() {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Mcp { cmd } => match cmd {
            McpCmd::Serve { opts, http, token } => {
                let mut server = headless_server(tk, &opts)?;
                match http {
                    Some(addr) => {
                        let token = token.unwrap_or_else(gustave_mcp::generate_token);
                        server.serve_http(addr, &token, None, |a| {
                            eprintln!("MCP endpoint: http://{a}/mcp");
                            eprintln!("Authorization: Bearer {token}");
                        })?;
                    }
                    None => {
                        let stdin = std::io::stdin();
                        server.serve(stdin.lock(), std::io::stdout())?;
                    }
                }
            }
            McpCmd::Connect { opts, no_fallback } => {
                let running = gustave_mcp::socket::instances_dir()
                    .and_then(|d| gustave_mcp::socket::connect_running(&d, tk.name));
                match running {
                    Some((info, stream)) => {
                        eprintln!(
                            "{}: connected to the running instance (pid {}); its permissions apply",
                            tk.name, info.pid
                        );
                        if opts.doc.is_some() {
                            eprintln!("{}: --doc ignored: use documents_open", tk.name);
                        }
                        gustave_mcp::socket::bridge(stream, std::io::stdin(), std::io::stdout())?;
                    }
                    None if no_fallback => bail!("no running {} instance", tk.name),
                    None => {
                        eprintln!(
                            "{}: no running instance, serving the files headless (profile {})",
                            tk.name,
                            opts.profile.id()
                        );
                        let mut server = headless_server(tk, &opts)?;
                        let stdin = std::io::stdin();
                        server.serve(stdin.lock(), std::io::stdout())?;
                    }
                }
            }
        },
    }
    Ok(ExitCode::SUCCESS)
}
