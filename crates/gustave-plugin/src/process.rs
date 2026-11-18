//! Supervisor of a plugin process (N2, ADR-0031).
//!
//! Conception (français) :
//! - **lancement paresseux** : le processus est lancé au premier appel (le chargement
//!   appelle `plugin.describe`, donc au chargement), puis gardé pour les appels suivants ;
//!   s'il est mort, l'appel suivant le relance (après un nouveau `plugin.describe`) ;
//! - **délais** : chaque appel a un délai total (rappels de lecture compris) ; au-delà, le
//!   processus est arrêté (`plugin.timeout`) ;
//! - **plantage** : fin de la sortie standard ou d'écriture pendant un appel →
//!   `plugin.crashed` avec le statut de sortie et les dernières lignes d'erreur ; rien
//!   n'est appliqué (l'opération mandataire n'a pas encore exécuté de lot) ;
//! - **désactivation** : après `max_failures` échecs consécutifs (lancement, plantage,
//!   délai), le plugin est désactivé pour la session (`plugin.unavailable`) ; un succès
//!   remet le compteur à zéro ;
//! - **environnement** : vidé, sauf une liste blanche (chemins, langue, dossiers
//!   temporaires) et `GUSTAVE_PLUGIN_ID`, `GUSTAVE_PLUGIN_DIR`, `GUSTAVE_RPC` ; les secrets
//!   de l'hôte (jetons MCP, clés d'API) ne sont donc pas hérités. Ce n'est pas un bac à
//!   sable (PL4) : le processus garde les droits de l'utilisateur.
//! - les appels sont sérialisés (un verrou par plugin) : un processus ne traite qu'une
//!   requête de l'hôte à la fois.

use crate::manifest::Manifest;
use crate::rpc::{self, Incoming, RpcError};
use gustave_document::{Fault, codes};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Lines of error output and log notifications kept per plugin.
const LOG_LINES: usize = 200;
/// Longest kept log line (characters).
const LOG_LINE_CHARS: usize = 1000;
/// Lines of error output quoted in a `plugin.crashed` fault.
const CRASH_TAIL: usize = 10;

/// Environment variables passed to plugin processes (everything else is removed).
const ENV_KEEP: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "VIRTUAL_ENV",
    "PYTHONPATH",
    "PYTHONHOME",
];

/// Handler of the requests a plugin sends during a call: `(method, params)` → result.
pub type Callback<'a> = dyn FnMut(&str, Value) -> Result<Value, RpcError> + 'a;

/// A line of the plugin's log.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LogLine {
    /// `stderr`, or the level of a `log` notification (`info`, `warning`, `error`…).
    pub level: String,
    /// Text.
    pub message: String,
}

enum ReaderMsg {
    Line(String),
    TooLong,
    Eof,
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<ReaderMsg>,
}

struct Inner {
    running: Option<Running>,
    failures: u32,
    next_id: u64,
}

/// One plugin process, started on demand and supervised.
pub struct PluginProcess {
    manifest: Manifest,
    dir: PathBuf,
    inner: Mutex<Inner>,
    log: Arc<Mutex<VecDeque<LogLine>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn push_log(log: &Mutex<VecDeque<LogLine>>, level: &str, message: &str) {
    let mut l = lock(log);
    if l.len() >= LOG_LINES {
        l.pop_front();
    }
    l.push_back(LogLine {
        level: level.to_string(),
        message: message.chars().take(LOG_LINE_CHARS).collect(),
    });
}

/// Finds a program in `PATH` (with the `PATHEXT` suffixes on Windows).
fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(str::to_string)
            .chain([String::new()])
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).find_map(|d| {
        exts.iter()
            .map(|e| d.join(format!("{program}{e}")))
            .find(|p| p.is_file())
    })
}

/// The Python interpreter used for `entry = ["python", …]`: `GUSTAVE_PYTHON`, then
/// `python3`, then `python` in `PATH`.
pub fn python_interpreter() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("GUSTAVE_PYTHON").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    which("python3").or_else(|| which("python"))
}

fn resolve_program(dir: &Path, first: &str) -> Option<PathBuf> {
    if first == "python" {
        return python_interpreter();
    }
    if first.contains('/') || first.contains('\\') {
        return Some(dir.join(first));
    }
    which(first).or_else(|| Some(PathBuf::from(first)))
}

impl PluginProcess {
    /// A supervisor for the plugin in `dir` (nothing is started yet).
    pub fn new(manifest: Manifest, dir: PathBuf) -> Self {
        Self {
            manifest,
            dir,
            inner: Mutex::new(Inner {
                running: None,
                failures: 0,
                next_id: 1,
            }),
            log: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// The manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The plugin folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Plugin id.
    pub fn id(&self) -> &str {
        &self.manifest.plugin.id
    }

    /// Recent log lines (error output and `log` notifications), oldest first.
    pub fn log(&self) -> Vec<LogLine> {
        lock(&self.log).iter().cloned().collect()
    }

    /// `true` while a process is running.
    pub fn is_running(&self) -> bool {
        lock(&self.inner).running.is_some()
    }

    /// Consecutive failures so far.
    pub fn failures(&self) -> u32 {
        lock(&self.inner).failures
    }

    fn fault(&self, code: &str, message: String) -> Fault {
        Fault::new(code, message).with("plugin", self.id())
    }

    fn spawn(&self) -> Result<Running, Fault> {
        let entry = &self.manifest.plugin.entry;
        let start_failed = |detail: String| {
            self.fault(
                codes::PLUGIN_START_FAILED,
                format!("plugin `{}` could not start: {detail}", self.id()),
            )
            .with("detail", detail.as_str())
        };
        let program = resolve_program(&self.dir, &entry[0]).ok_or_else(|| {
            start_failed("no Python interpreter found (set GUSTAVE_PYTHON)".into())
        })?;
        let mut cmd = Command::new(&program);
        cmd.args(&entry[1..])
            .current_dir(&self.dir)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for k in ENV_KEEP {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("GUSTAVE_PLUGIN_ID", self.id())
            .env("GUSTAVE_PLUGIN_DIR", &self.dir)
            .env("GUSTAVE_RPC", rpc::PROTOCOL)
            .env("PYTHONUNBUFFERED", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONDONTWRITEBYTECODE", "1");
        let mut child = cmd
            .spawn()
            .map_err(|e| start_failed(format!("{}: {e}", program.display())))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(start_failed("standard streams unavailable".into()));
        };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            loop {
                let mut buf = Vec::new();
                let limit = (rpc::MAX_MESSAGE_BYTES + 1) as u64;
                match (&mut r).take(limit).read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(ReaderMsg::Eof);
                        return;
                    }
                    Ok(_) if buf.len() > rpc::MAX_MESSAGE_BYTES => {
                        let _ = tx.send(ReaderMsg::TooLong);
                        return;
                    }
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                        if !line.is_empty() && tx.send(ReaderMsg::Line(line)).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        let log = Arc::clone(&self.log);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                match line {
                    Ok(l) => push_log(&log, "stderr", &l),
                    Err(_) => return,
                }
            }
        });
        Ok(Running { child, stdin, rx })
    }

    /// Stops the process (if any): `plugin.shutdown`, then kill after a short delay.
    pub fn stop(&self) {
        let mut inner = lock(&self.inner);
        if let Some(r) = inner.running.take() {
            shutdown(r);
        }
    }

    /// Calls `method` and waits for the answer, answering the plugin's requests with
    /// `callback` meanwhile. Starts the process (with its `plugin.describe` handshake)
    /// when needed. Errors are [`Fault`]s with a `plugin.*` code, or the error answered
    /// by the plugin as `Err(Ok(RpcError))`.
    pub fn call(
        &self,
        method: &str,
        params: Value,
        callback: &mut Callback<'_>,
    ) -> Result<Value, CallError> {
        let mut inner = lock(&self.inner);
        let max = self.manifest.runtime.max_failures;
        if max > 0 && inner.failures >= max {
            return Err(CallError::Fault(
                self.fault(
                    codes::PLUGIN_UNAVAILABLE,
                    format!(
                        "plugin `{}` disabled for this session after {} failures",
                        self.id(),
                        inner.failures
                    ),
                )
                .with("failures", inner.failures),
            ));
        }
        if inner.running.is_none() {
            match self.spawn() {
                Ok(r) => inner.running = Some(r),
                Err(f) => {
                    inner.failures += 1;
                    return Err(CallError::Fault(f));
                }
            }
            if method != rpc::DESCRIBE {
                // Relance : la poignée de main précède toujours le premier appel.
                let hello = self.describe_params();
                let timeout = self.manifest.runtime.start_timeout_ms;
                self.exchange(&mut inner, rpc::DESCRIBE, hello, timeout, &mut |m, _| {
                    Err(not_now(m))
                })
                .and_then(|v| check_protocol(self, &v).map_err(CallError::Fault))?;
            }
        }
        let timeout = if method == rpc::DESCRIBE {
            self.manifest.runtime.start_timeout_ms
        } else {
            self.manifest.runtime.timeout_ms
        };
        let out = self.exchange(&mut inner, method, params, timeout, callback);
        if out.is_ok() {
            inner.failures = 0;
        }
        out
    }

    /// Params of `plugin.describe`.
    pub fn describe_params(&self) -> Value {
        json!({
            "protocol": rpc::PROTOCOL,
            "host": {"name": "gustave", "version": env!("CARGO_PKG_VERSION")},
            "plugin": {"id": self.id(), "version": self.manifest.plugin.version},
        })
    }

    fn exchange(
        &self,
        inner: &mut Inner,
        method: &str,
        params: Value,
        timeout_ms: u64,
        callback: &mut Callback<'_>,
    ) -> Result<Value, CallError> {
        let id = inner.next_id;
        inner.next_id += 1;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let line = rpc::request(id, method, params);
        if self.write_line(inner, &line).is_err() {
            return Err(CallError::Fault(self.crashed(inner)));
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let msg = match inner.running.as_ref() {
                Some(r) => r.rx.recv_timeout(left),
                None => return Err(CallError::Fault(self.crashed(inner))),
            };
            let line = match msg {
                Ok(ReaderMsg::Line(l)) => l,
                Ok(ReaderMsg::Eof) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(CallError::Fault(self.crashed(inner)));
                }
                Ok(ReaderMsg::TooLong) => {
                    return Err(CallError::Fault(self.protocol_error(
                        inner,
                        format!("message larger than {} bytes", rpc::MAX_MESSAGE_BYTES),
                    )));
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(r) = inner.running.take() {
                        kill(r);
                    }
                    inner.failures += 1;
                    return Err(CallError::Fault(
                        self.fault(
                            codes::PLUGIN_TIMEOUT,
                            format!(
                                "plugin `{}` did not answer `{method}` within {timeout_ms} ms: \
                                 stopped",
                                self.id()
                            ),
                        )
                        .with("method", method)
                        .with("timeout_ms", timeout_ms),
                    ));
                }
            };
            match rpc::parse(&line) {
                Err(e) => return Err(CallError::Fault(self.protocol_error(inner, e))),
                Ok(Incoming::Response { id: rid, outcome }) => {
                    if rid != json!(id) {
                        return Err(CallError::Fault(
                            self.protocol_error(inner, format!("answer to unknown request {rid}")),
                        ));
                    }
                    return outcome.map_err(CallError::Plugin);
                }
                Ok(Incoming::Notification { method: m, params }) => {
                    if m == rpc::LOG {
                        let level = params
                            .get("level")
                            .and_then(Value::as_str)
                            .unwrap_or("info");
                        let text = params
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        push_log(&self.log, level, text);
                    }
                }
                Ok(Incoming::Request {
                    id: rid,
                    method: m,
                    params,
                }) => {
                    let answer = callback(&m, params);
                    let line = rpc::response(&rid, answer);
                    if self.write_line(inner, &line).is_err() {
                        return Err(CallError::Fault(self.crashed(inner)));
                    }
                }
            }
        }
    }

    fn write_line(&self, inner: &mut Inner, line: &str) -> std::io::Result<()> {
        let r = inner
            .running
            .as_mut()
            .ok_or_else(|| std::io::Error::other("not running"))?;
        r.stdin.write_all(line.as_bytes())?;
        r.stdin.write_all(b"\n")?;
        r.stdin.flush()
    }

    fn crashed(&self, inner: &mut Inner) -> Fault {
        let status = match inner.running.take() {
            Some(mut r) => {
                // Laisse au processus le temps de finir (statut, dernières lignes).
                let until = Instant::now() + Duration::from_millis(500);
                let mut st = None;
                while Instant::now() < until {
                    if let Ok(Some(s)) = r.child.try_wait() {
                        st = Some(s);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                match st {
                    Some(s) => s.to_string(),
                    None => {
                        kill(r);
                        "stopped".to_string()
                    }
                }
            }
            None => "not running".to_string(),
        };
        inner.failures += 1;
        // Le fil de la sortie d'erreur peut avoir encore quelques lignes en route.
        std::thread::sleep(Duration::from_millis(20));
        let tail: Vec<String> = {
            let l = lock(&self.log);
            l.iter()
                .filter(|x| x.level == "stderr")
                .rev()
                .take(CRASH_TAIL)
                .map(|x| x.message.clone())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        };
        self.fault(
            codes::PLUGIN_CRASHED,
            format!(
                "plugin `{}` stopped during the call ({status}){}",
                self.id(),
                tail.last().map(|l| format!(": {l}")).unwrap_or_default()
            ),
        )
        .with("status", status.as_str())
        .with("stderr", tail.join("\n").as_str())
    }

    fn protocol_error(&self, inner: &mut Inner, detail: String) -> Fault {
        if let Some(r) = inner.running.take() {
            kill(r);
        }
        inner.failures += 1;
        self.fault(
            codes::PLUGIN_PROTOCOL,
            format!(
                "plugin `{}` broke the gustave-rpc protocol: {detail}",
                self.id()
            ),
        )
        .with("detail", detail.as_str())
    }
}

/// Error of [`PluginProcess::call`].
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// The host side failed (start, crash, delay, protocol…): a `plugin.*` code.
    Fault(Fault),
    /// The plugin answered with an error.
    Plugin(RpcError),
}

fn not_now(method: &str) -> RpcError {
    RpcError {
        code: rpc::error_codes::METHOD_NOT_FOUND,
        message: format!("`{method}` is not available now"),
        data: None,
    }
}

/// Checks the protocol answered by `plugin.describe`.
pub(crate) fn check_protocol(p: &PluginProcess, v: &Value) -> Result<(), Fault> {
    match v.get("protocol").and_then(Value::as_str) {
        Some(rpc::PROTOCOL) => Ok(()),
        other => Err(Fault::new(
            codes::PLUGIN_PROTOCOL,
            format!(
                "plugin `{}` speaks `{}`, the host `{}`",
                p.id(),
                other.unwrap_or("?"),
                rpc::PROTOCOL
            ),
        )
        .with("plugin", p.id())
        .with("detail", "protocol version")),
    }
}

fn kill(mut r: Running) {
    let _ = r.child.kill();
    let _ = r.child.wait();
}

fn shutdown(mut r: Running) {
    let _ = writeln!(r.stdin, "{}", rpc::notification(rpc::SHUTDOWN, json!({})));
    let _ = r.stdin.flush();
    drop(r.stdin);
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        if let Ok(Some(_)) = r.child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = r.child.kill();
    let _ = r.child.wait();
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        let inner = self
            .inner
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(r) = inner.running.take() {
            shutdown(r);
        }
    }
}
