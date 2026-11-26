//! Local socket of a running application and the stdio bridge of `mcp connect`
//! (ADR-0043).
//!
//! Conception (français) :
//! - l'application écoute sur une adresse de bouclage (`127.0.0.1`, port choisi par le
//!   système) ; chaque connexion commence par une ligne portant le **jeton** de
//!   l'instance, puis échange des messages JSON-RPC, un par ligne, comme sur stdio ;
//! - le jeton et l'adresse sont écrits dans un **fichier d'instance**
//!   (`$XDG_RUNTIME_DIR/gustave/mcp/<app>-<pid>.json`), dans un dossier `0700`, fichier
//!   `0600` : seul l'utilisateur peut le lire, donc se connecter ;
//! - `poncelet-cli mcp connect` lit ce fichier, se connecte et relaie stdin/stdout ;
//!   sans instance joignable, il bascule sur le mode sans interface ;
//! - TCP plutôt qu'un socket Unix : même code sous Windows, et le jeton suffit à
//!   réserver l'accès à l'utilisateur.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// What a running application publishes so that bridges can reach it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceInfo {
    /// Application (`poncelet`).
    pub app: String,
    /// Process id.
    pub pid: u32,
    /// Loopback address of the socket.
    pub addr: SocketAddr,
    /// Token of the connection handshake.
    pub token: String,
    /// Start time (seconds since the Unix epoch).
    pub started: u64,
}

/// Folder of the instance files: `$XDG_RUNTIME_DIR/gustave/mcp`, else the user's state
/// folder (`~/.local/state/gustave/mcp`, `%LOCALAPPDATA%\gustave\mcp`,
/// `~/Library/Caches/org.gustave.gustave/mcp`). `GUSTAVE_MCP_DIR` overrides it (tests).
pub fn instances_dir() -> Option<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if let Some(d) = var("GUSTAVE_MCP_DIR") {
        return Some(d);
    }
    if cfg!(windows) {
        return var("LOCALAPPDATA").map(|d| d.join("gustave").join("mcp"));
    }
    if cfg!(target_os = "macos") {
        return var("HOME").map(|h| h.join("Library/Caches/org.gustave.gustave/mcp"));
    }
    var("XDG_RUNTIME_DIR")
        .map(|d| d.join("gustave").join("mcp"))
        .or_else(|| var("HOME").map(|h| h.join(".local/state/gustave/mcp")))
}

/// Removes the instance file when dropped (the application closes).
#[derive(Debug)]
pub struct InstanceGuard(PathBuf);

impl InstanceGuard {
    /// Path of the instance file.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Writes the instance file in `dir` (created `0700`), readable by the user only.
pub fn publish(dir: &Path, info: &InstanceInfo) -> std::io::Result<InstanceGuard> {
    std::fs::create_dir_all(dir)?;
    restrict(dir, 0o700)?;
    let path = dir.join(format!("{}-{}.json", info.app, info.pid));
    let tmp = dir.join(format!(".{}-{}.tmp", info.app, info.pid));
    {
        let mut f = std::fs::File::create(&tmp)?;
        restrict(&tmp, 0o600)?;
        f.write_all(serde_json::to_string_pretty(info)?.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(InstanceGuard(path))
}

/// Instance files of `app` in `dir`, most recent first (unreadable files skipped).
pub fn discover(dir: &Path, app: &str) -> Vec<InstanceInfo> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<InstanceInfo> = read
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with(&format!("{app}-")) && n.ends_with(".json")
        })
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str::<InstanceInfo>(&t).ok())
        .filter(|i| i.app == app && i.addr.ip().is_loopback())
        .collect();
    out.sort_by_key(|i| std::cmp::Reverse(i.started));
    out
}

/// Constant-time comparison of two tokens.
pub fn same_token(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Generates a random token (hex, 128 bits): the system's random source when available
/// (`/dev/urandom`), else hashes of the clock and process data.
pub fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    let from_os = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    if !from_os {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        for chunk in bytes.chunks_mut(8) {
            let mut h = RandomState::new().build_hasher();
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default(),
            );
            h.write_u32(std::process::id());
            chunk.copy_from_slice(&h.finish().to_le_bytes()[..chunk.len()]);
        }
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Handles one authenticated connection (runs on its own thread).
pub type ConnectionHandler = Arc<dyn Fn(TcpStream) + Send + Sync>;

/// Listens on a loopback address; every connection presenting `token` on its first line
/// is answered `ok` and handed to `handler` on a new thread. Returns the bound address.
pub fn listen(
    addr: SocketAddr,
    token: String,
    handler: ConnectionHandler,
) -> std::io::Result<SocketAddr> {
    if !addr.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the MCP socket only listens on loopback addresses",
        ));
    }
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    std::thread::Builder::new()
        .name("gustave-mcp-listen".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let token = token.clone();
                let handler = handler.clone();
                let _ = std::thread::Builder::new()
                    .name("gustave-mcp-conn".into())
                    .spawn(move || {
                        if let Ok(s) = handshake(stream, &token) {
                            handler(s);
                        }
                    });
            }
        })?;
    Ok(local)
}

/// Server side of the handshake: first line = token.
fn handshake(mut stream: TcpStream, token: &str) -> std::io::Result<TcpStream> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new((&stream).take(256)).read_line(&mut line)?;
    if !same_token(line.trim_end(), token) {
        let _ = stream.write_all(b"unauthorized\n");
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "bad token",
        ));
    }
    stream.set_read_timeout(None)?;
    stream.write_all(b"ok\n")?;
    Ok(stream)
}

/// Client side: connects to an instance and presents its token.
pub fn connect(info: &InstanceInfo, timeout: Duration) -> std::io::Result<TcpStream> {
    if !info.addr.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "not a loopback address",
        ));
    }
    let mut s = TcpStream::connect_timeout(&info.addr, timeout)?;
    s.set_read_timeout(Some(timeout))?;
    s.write_all(format!("{}\n", info.token).as_bytes())?;
    let mut line = String::new();
    BufReader::new((&s).take(64)).read_line(&mut line)?;
    if line.trim_end() != "ok" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the instance refused the token",
        ));
    }
    s.set_read_timeout(None)?;
    Ok(s)
}

/// Connects to the most recent reachable instance of `app` in `dir`.
pub fn connect_running(dir: &Path, app: &str) -> Option<(InstanceInfo, TcpStream)> {
    discover(dir, app)
        .into_iter()
        .find_map(|i| connect(&i, Duration::from_secs(2)).ok().map(|s| (i, s)))
}

/// Relays newline-delimited JSON-RPC between `input`/`output` (stdio of the bridge) and
/// `stream` until the instance closes the connection or `input` ends (then the pending
/// answers are still relayed).
pub fn bridge(
    stream: TcpStream,
    input: impl Read + Send + 'static,
    mut output: impl Write,
) -> std::io::Result<()> {
    let mut up = stream.try_clone()?;
    let pump = std::thread::Builder::new()
        .name("gustave-mcp-bridge".into())
        .spawn(move || -> std::io::Result<()> {
            for line in BufReader::new(input).lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                up.write_all(line.as_bytes())?;
                up.write_all(b"\n")?;
                up.flush()?;
            }
            // Fin de l'entrée : on ferme le sens montant, les réponses en cours arrivent.
            up.shutdown(std::net::Shutdown::Write)
        })?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
        output.write_all(line.as_bytes())?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    drop(pump);
    Ok(())
}

/// Serves one authenticated connection with a server (newline-delimited JSON-RPC).
pub fn serve_stream<B: crate::Backend>(
    server: &mut crate::McpServer<B>,
    stream: TcpStream,
) -> std::io::Result<()> {
    let reader = BufReader::new(stream.try_clone()?);
    server.serve(reader, stream)
}
