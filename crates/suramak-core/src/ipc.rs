//! M21 #8: Desktop shared-queue CLI ↔ GUI local IPC (zero new dependencies).
//!
//! When the desktop GUI is running it binds a loopback-only `127.0.0.1:0`
//! `TcpListener`, generates a per-launch random bearer token, and atomically
//! writes `{ port, pid, token, version }` to `<data_dir>/ipc.json` (`0o600` on
//! Unix). `suramak-cli transcribe` probes `ipc.json` via [`IpcClient::connect_live`];
//! if the GUI answers `Ping`, the CLI hands jobs into the GUI's single-slot
//! transcription queue with zero duplicate Whisper model RAM. When no GUI is
//! running (or `ipc.json` is stale), `connect_live` cleans up the stale file
//! and returns `None` so the CLI falls back transparently to standalone mode.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::transcript::Transcript;
use crate::SuramakError;

/// Current NDJSON wire protocol version.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Connection timeout for loopback probes and requests.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// Socket read/write timeout for one NDJSON request/response exchange.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum accepted NDJSON line size (16 MiB — covers large returned transcripts).
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of completed/failed/cancelled IPC statuses retained in memory.
const MAX_TERMINAL_STATUSES: usize = 32;

/// Accept poll interval so `IpcServer::shutdown()` finishes well under 250 ms.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// On-disk endpoint descriptor written to `<data_dir>/ipc.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcEndpoint {
    pub port: u16,
    pub pid: u32,
    pub token: String,
    pub version: u32,
}

/// Job submission payload sent from CLI to a running desktop GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcJobSubmit {
    pub inputs: Vec<PathBuf>,
    pub lang: Option<String>,
    pub model: Option<String>,
    pub initial_prompt: Option<String>,
    pub save_to_db: bool,
}

/// Lifecycle state of one IPC-submitted job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcJobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl IpcJobState {
    /// Whether no further state transitions will occur for this job.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// Snapshot of one IPC-submitted job's status and (when `Done`) its transcript.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcJobStatus {
    pub job_id: String,
    pub input: PathBuf,
    pub state: IpcJobState,
    pub pct: u8,
    pub transcript_id: Option<Uuid>,
    pub transcript: Option<Transcript>,
    pub engine: Option<String>,
    pub error: Option<String>,
}

/// Commands pushed by [`IpcServer`] for the GUI runtime to execute on its queue.
#[derive(Debug, Clone)]
pub enum IpcCommand {
    Submit {
        jobs: Vec<IpcJobStatus>,
        request: IpcJobSubmit,
    },
    Cancel {
        job_id: String,
    },
    /// M30.1: OS file-association / "Open With…" handoff from a secondary GUI launch.
    OpenFiles {
        paths: Vec<PathBuf>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum IpcRequest {
    Ping {
        token: String,
    },
    Submit {
        token: String,
        request: IpcJobSubmit,
    },
    Status {
        token: String,
        job_ids: Vec<String>,
    },
    Cancel {
        token: String,
        job_id: String,
    },
    OpenFiles {
        token: String,
        paths: Vec<PathBuf>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum IpcResponse {
    Pong { pid: u32, version: u32 },
    Queued { jobs: Vec<IpcJobStatus> },
    Status { jobs: Vec<IpcJobStatus> },
    Cancelled { job_id: String },
    Opened { count: usize },
    Error { message: String },
}

/// Constant-time byte comparison for bearer token verification.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_line_bounded(stream: &TcpStream) -> Result<String, SuramakError> {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > MAX_LINE_BYTES {
                return Err(SuramakError::Ipc("IPC message exceeds size limit".into()));
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            break;
        }
        let take = available.len().min(chunk.len());
        if buf.len() + take > MAX_LINE_BYTES {
            return Err(SuramakError::Ipc("IPC message exceeds size limit".into()));
        }
        chunk[..take].copy_from_slice(&available[..take]);
        buf.extend_from_slice(&chunk[..take]);
        reader.consume(take);
    }
    String::from_utf8(buf).map_err(|err| SuramakError::Ipc(format!("invalid UTF-8: {err}")))
}

fn write_json_line<T: Serialize>(stream: &mut TcpStream, msg: &T) -> Result<(), SuramakError> {
    let mut line = serde_json::to_string(msg)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    Ok(())
}

/// Writes `endpoint` atomically to `path` with `0o600` permissions on Unix.
fn write_endpoint_file(path: &Path, endpoint: &IpcEndpoint) -> Result<(), SuramakError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(endpoint)?;
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp_path = path.with_file_name(tmp_name);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.write_all(text.as_bytes())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&tmp_path, text.as_bytes())?;
    }

    if let Err(err) = crate::fs_util::rename_with_retry(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn read_endpoint_file(path: &Path) -> Option<IpcEndpoint> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Removes `path` only if its current contents still match `expected` (PID + token).
fn remove_endpoint_if_matching(path: &Path, expected: &IpcEndpoint) {
    if read_endpoint_file(path).is_some_and(|current| {
        current.pid == expected.pid && ct_eq(current.token.as_bytes(), expected.token.as_bytes())
    }) {
        let _ = std::fs::remove_file(path);
    }
}

/// Loopback IPC server hosted by the desktop GUI runtime.
pub struct IpcServer {
    ipc_path: PathBuf,
    endpoint: IpcEndpoint,
    commands: Receiver<IpcCommand>,
    statuses: Arc<Mutex<HashMap<String, IpcJobStatus>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl IpcServer {
    /// Binds `127.0.0.1:0`, writes `ipc_path` atomically, and spawns the accept thread.
    pub fn bind(ipc_path: PathBuf) -> Result<Self, SuramakError> {
        Self::bind_inner(ipc_path, None)
    }

    /// Like [`IpcServer::bind`], invoking `wake` whenever a `Submit` or `Cancel`
    /// command is queued so an idle GUI event loop wakes immediately.
    pub fn bind_with_wake(
        ipc_path: PathBuf,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, SuramakError> {
        Self::bind_inner(ipc_path, Some(wake))
    }

    fn bind_inner(
        ipc_path: PathBuf,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, SuramakError> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let _ = listener.set_nonblocking(true);
        let port = listener.local_addr()?.port();
        let endpoint = IpcEndpoint {
            port,
            pid: std::process::id(),
            token: Uuid::new_v4().simple().to_string(),
            version: IPC_PROTOCOL_VERSION,
        };
        write_endpoint_file(&ipc_path, &endpoint)?;

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let statuses: Arc<Mutex<HashMap<String, IpcJobStatus>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let thread_statuses = Arc::clone(&statuses);
        let thread_stop = Arc::clone(&stop);
        let thread_token = endpoint.token.clone();
        let thread_pid = endpoint.pid;

        let handle = thread::Builder::new()
            .name("suramak-ipc".to_string())
            .spawn(move || {
                serve_loop(
                    listener,
                    &thread_token,
                    thread_pid,
                    &cmd_tx,
                    &thread_statuses,
                    &thread_stop,
                    wake.as_deref(),
                );
            })?;

        Ok(Self {
            ipc_path,
            endpoint,
            commands: cmd_rx,
            statuses,
            stop,
            handle: Some(handle),
        })
    }

    /// Returns the live endpoint metadata (`port`, `pid`, `token`, `version`).
    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Non-blocking receive of the next incoming CLI command, if any.
    pub fn try_recv_command(&self) -> Option<IpcCommand> {
        self.commands.try_recv().ok()
    }

    /// Replaces the stored status snapshot for `status.job_id`.
    pub fn update_status(&self, status: IpcJobStatus) {
        if let Ok(mut guard) = self.statuses.lock() {
            let terminal = status.state.is_terminal();
            guard.insert(status.job_id.clone(), status);
            if terminal {
                prune_terminal_statuses(&mut guard);
            }
        }
    }

    /// Updates an existing job status in place (no-op if `job_id` is unknown).
    pub fn mutate_status(&self, job_id: &str, f: impl FnOnce(&mut IpcJobStatus)) {
        if let Ok(mut guard) = self.statuses.lock() {
            let mut became_terminal = false;
            if let Some(entry) = guard.get_mut(job_id) {
                f(entry);
                became_terminal = entry.state.is_terminal();
            }
            if became_terminal {
                prune_terminal_statuses(&mut guard);
            }
        }
    }

    /// Stops the accept thread and removes `ipc.json` if it still belongs to us.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake blocking `accept()` immediately.
        let addr = SocketAddr::from(([127, 0, 0, 1], self.endpoint.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        remove_endpoint_if_matching(&self.ipc_path, &self.endpoint);
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn prune_terminal_statuses(statuses: &mut HashMap<String, IpcJobStatus>) {
    let mut terminal_ids: Vec<String> = statuses
        .iter()
        .filter(|(_, status)| status.state.is_terminal())
        .map(|(id, _)| id.clone())
        .collect();
    if terminal_ids.len() <= MAX_TERMINAL_STATUSES {
        return;
    }
    terminal_ids.sort();
    let drop_count = terminal_ids.len() - MAX_TERMINAL_STATUSES;
    for id in terminal_ids.into_iter().take(drop_count) {
        statuses.remove(&id);
    }
}

fn serve_loop(
    listener: TcpListener,
    expected_token: &str,
    pid: u32,
    cmd_tx: &Sender<IpcCommand>,
    statuses: &Arc<Mutex<HashMap<String, IpcJobStatus>>>,
    stop: &Arc<AtomicBool>,
    wake: Option<&(dyn Fn() + Send + Sync)>,
) {
    let expected_token = Arc::<str>::from(expected_token);
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                // Handle each client on a short-lived worker thread so an idle
                // or slow peer can never stall `OpenFiles` or `IpcServer::shutdown()`.
                let token = Arc::clone(&expected_token);
                let tx = cmd_tx.clone();
                let st = Arc::clone(statuses);
                let wake_cb = wake.map(|_| ());
                if wake_cb.is_none() {
                    let _ = thread::Builder::new()
                        .name("suramak-ipc-conn".to_string())
                        .spawn(move || {
                            let response = handle_connection(&stream, &token, pid, &tx, &st, None);
                            let _ = write_json_line(&mut stream, &response);
                        });
                } else {
                    // When a wake callback is present, use a short bounded read
                    // timeout so shutdown still finishes within ~250 ms.
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
                    let response =
                        handle_connection(&stream, &expected_token, pid, cmd_tx, statuses, wake);
                    let _ = write_json_line(&mut stream, &response);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL);
            }
            Err(_) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
}

fn handle_connection(
    stream: &TcpStream,
    expected_token: &str,
    pid: u32,
    cmd_tx: &Sender<IpcCommand>,
    statuses: &Arc<Mutex<HashMap<String, IpcJobStatus>>>,
    wake: Option<&(dyn Fn() + Send + Sync)>,
) -> IpcResponse {
    let line = match read_line_bounded(stream) {
        Ok(line) if !line.trim().is_empty() => line,
        Ok(_) => {
            return IpcResponse::Error {
                message: "empty IPC request".to_string(),
            }
        }
        Err(err) => {
            return IpcResponse::Error {
                message: err.to_string(),
            }
        }
    };
    let req: IpcRequest = match serde_json::from_str(&line) {
        Ok(req) => req,
        Err(err) => {
            return IpcResponse::Error {
                message: format!("malformed IPC request: {err}"),
            }
        }
    };

    let req_token = match &req {
        IpcRequest::Ping { token }
        | IpcRequest::Submit { token, .. }
        | IpcRequest::Status { token, .. }
        | IpcRequest::Cancel { token, .. }
        | IpcRequest::OpenFiles { token, .. } => token.as_str(),
    };
    if !ct_eq(req_token.as_bytes(), expected_token.as_bytes()) {
        return IpcResponse::Error {
            message: "unauthorized IPC token".to_string(),
        };
    }

    match req {
        IpcRequest::Ping { .. } => IpcResponse::Pong {
            pid,
            version: IPC_PROTOCOL_VERSION,
        },
        IpcRequest::Submit { request, .. } => {
            if request.inputs.is_empty() {
                return IpcResponse::Error {
                    message: "no input files supplied".to_string(),
                };
            }
            let jobs: Vec<IpcJobStatus> = request
                .inputs
                .iter()
                .map(|input| IpcJobStatus {
                    job_id: Uuid::new_v4().to_string(),
                    input: input.clone(),
                    state: IpcJobState::Queued,
                    pct: 0,
                    transcript_id: None,
                    transcript: None,
                    engine: None,
                    error: None,
                })
                .collect();
            if let Ok(mut guard) = statuses.lock() {
                for job in &jobs {
                    guard.insert(job.job_id.clone(), job.clone());
                }
            }
            if cmd_tx
                .send(IpcCommand::Submit {
                    jobs: jobs.clone(),
                    request,
                })
                .is_err()
            {
                return IpcResponse::Error {
                    message: "desktop runtime is shutting down".to_string(),
                };
            }
            if let Some(wake) = wake {
                wake();
            }
            IpcResponse::Queued { jobs }
        }
        IpcRequest::Status { job_ids, .. } => {
            let Ok(guard) = statuses.lock() else {
                return IpcResponse::Error {
                    message: "status table unavailable".to_string(),
                };
            };
            let jobs = if job_ids.is_empty() {
                guard.values().cloned().collect()
            } else {
                job_ids
                    .iter()
                    .filter_map(|id| guard.get(id).cloned())
                    .collect()
            };
            IpcResponse::Status { jobs }
        }
        IpcRequest::Cancel { job_id, .. } => {
            if let Ok(mut guard) = statuses.lock() {
                if let Some(entry) = guard
                    .get_mut(&job_id)
                    .filter(|e| e.state == IpcJobState::Queued)
                {
                    entry.state = IpcJobState::Cancelled;
                }
            }
            let _ = cmd_tx.send(IpcCommand::Cancel {
                job_id: job_id.clone(),
            });
            if let Some(wake) = wake {
                wake();
            }
            IpcResponse::Cancelled { job_id }
        }
        IpcRequest::OpenFiles { paths, .. } => {
            if paths.is_empty() {
                return IpcResponse::Error {
                    message: "no file paths supplied".to_string(),
                };
            }
            let count = paths.len();
            if cmd_tx.send(IpcCommand::OpenFiles { paths }).is_err() {
                return IpcResponse::Error {
                    message: "desktop runtime is shutting down".to_string(),
                };
            }
            if let Some(wake) = wake {
                wake();
            }
            IpcResponse::Opened { count }
        }
    }
}

/// Loopback IPC client used by `suramak-cli` to hand jobs to a running GUI.
#[derive(Debug, Clone)]
pub struct IpcClient {
    endpoint: IpcEndpoint,
}

impl IpcClient {
    /// Probes `ipc_path` for a live Suramak GUI.
    ///
    /// Returns `Some(client)` only after a verified `Ping`/`Pong` handshake.
    /// If `ipc_path` exists but the port refuses connections (stale file after
    /// a crash), removes the stale descriptor and returns `None`.
    pub fn connect_live(ipc_path: &Path) -> Option<Self> {
        let endpoint = read_endpoint_file(ipc_path)?;
        if endpoint.version != IPC_PROTOCOL_VERSION || endpoint.port == 0 {
            return None;
        }
        let client = Self {
            endpoint: endpoint.clone(),
        };
        match client.roundtrip(&IpcRequest::Ping {
            token: endpoint.token.clone(),
        }) {
            Ok(IpcResponse::Pong { version, .. }) if version == IPC_PROTOCOL_VERSION => {
                Some(client)
            }
            Err(SuramakError::Io(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::AddrNotAvailable
                ) =>
            {
                remove_endpoint_if_matching(ipc_path, &endpoint);
                None
            }
            _ => None,
        }
    }

    /// Returns the connected GUI endpoint descriptor.
    pub fn endpoint(&self) -> &IpcEndpoint {
        &self.endpoint
    }

    /// Enqueues a batch of input files into the running GUI's shared queue.
    pub fn submit(&self, req: &IpcJobSubmit) -> Result<Vec<IpcJobStatus>, SuramakError> {
        let reply = self.roundtrip(&IpcRequest::Submit {
            token: self.endpoint.token.clone(),
            request: req.clone(),
        })?;
        match reply {
            IpcResponse::Queued { jobs } => Ok(jobs),
            IpcResponse::Error { message } => Err(SuramakError::Ipc(message)),
            other => Err(SuramakError::Ipc(format!(
                "unexpected IPC reply: {other:?}"
            ))),
        }
    }

    /// Polls current status snapshots for the requested job IDs.
    pub fn status(&self, job_ids: &[String]) -> Result<Vec<IpcJobStatus>, SuramakError> {
        let reply = self.roundtrip(&IpcRequest::Status {
            token: self.endpoint.token.clone(),
            job_ids: job_ids.to_vec(),
        })?;
        match reply {
            IpcResponse::Status { jobs } => Ok(jobs),
            IpcResponse::Error { message } => Err(SuramakError::Ipc(message)),
            other => Err(SuramakError::Ipc(format!(
                "unexpected IPC reply: {other:?}"
            ))),
        }
    }

    /// Requests cancellation of one IPC-submitted job.
    pub fn cancel(&self, job_id: &str) -> Result<(), SuramakError> {
        let reply = self.roundtrip(&IpcRequest::Cancel {
            token: self.endpoint.token.clone(),
            job_id: job_id.to_string(),
        })?;
        match reply {
            IpcResponse::Cancelled { .. } => Ok(()),
            IpcResponse::Error { message } => Err(SuramakError::Ipc(message)),
            other => Err(SuramakError::Ipc(format!(
                "unexpected IPC reply: {other:?}"
            ))),
        }
    }

    /// M30.1: hands OS file-association / "Open With…" paths to a running GUI
    /// instance, returning the number of accepted paths.
    pub fn open_files(&self, paths: &[PathBuf]) -> Result<usize, SuramakError> {
        let reply = self.roundtrip(&IpcRequest::OpenFiles {
            token: self.endpoint.token.clone(),
            paths: paths.to_vec(),
        })?;
        match reply {
            IpcResponse::Opened { count } => Ok(count),
            IpcResponse::Error { message } => Err(SuramakError::Ipc(message)),
            other => Err(SuramakError::Ipc(format!(
                "unexpected IPC reply: {other:?}"
            ))),
        }
    }

    fn roundtrip(&self, req: &IpcRequest) -> Result<IpcResponse, SuramakError> {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.endpoint.port));
        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        write_json_line(&mut stream, req)?;
        let line = read_line_bounded(&stream)?;
        serde_json::from_str(&line)
            .map_err(|err| SuramakError::Ipc(format!("malformed IPC response: {err}")))
    }
}

/// M30.1: extracts existing file paths from process `argv` (skipping `argv[0]`,
/// flags like `-psn_...` / `--...`, directories, and missing paths), resolving
/// each to a canonical path when possible so handoff works across working dirs.
pub fn collect_open_file_args<I, S>(args: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut out = Vec::new();
    for arg in args.into_iter().skip(1) {
        let os = arg.as_ref();
        if os.is_empty() {
            continue;
        }
        if let Some(text) = os.to_str() {
            if text.starts_with('-') {
                continue;
            }
        }
        let path = PathBuf::from(os);
        if !path.is_file() {
            continue;
        }
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        out.push(resolved);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Segment, Source};

    fn temp_ipc_path(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "suramak-ipc-{tag}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ipc = dir.join("ipc.json");
        (dir, ipc)
    }

    #[test]
    fn server_client_ping_submit_status_done_failed_cancelled_and_shutdown() {
        let (dir, ipc_path) = temp_ipc_path("roundtrip");
        let mut server = IpcServer::bind(ipc_path.clone()).expect("bind ipc");
        assert!(ipc_path.is_file(), "ipc.json must be written on bind");

        let client = IpcClient::connect_live(&ipc_path).expect("client connects");
        assert_eq!(client.endpoint().port, server.endpoint().port);

        let queued = client
            .submit(&IpcJobSubmit {
                inputs: vec![
                    PathBuf::from("a.wav"),
                    PathBuf::from("b.wav"),
                    PathBuf::from("c.wav"),
                ],
                lang: Some("en".to_string()),
                model: None,
                initial_prompt: None,
                save_to_db: false,
            })
            .expect("submit succeeds");
        assert_eq!(queued.len(), 3);
        assert!(queued.iter().all(|j| j.state == IpcJobState::Queued));

        // Server received the Submit command.
        let cmd = server.try_recv_command().expect("submit command queued");
        assert!(matches!(cmd, IpcCommand::Submit { ref jobs, .. } if jobs.len() == 3));

        // Transition job 0 -> Running -> Done with a Transcript.
        let transcript = Transcript::new(
            "a.wav".to_string(),
            Source::File {
                name: "a.wav".to_string(),
            },
            "tiny".to_string(),
            Some("en".to_string()),
            None,
            vec![Segment {
                idx: 0,
                start_ms: 0,
                end_ms: 1_000,
                text: "Hello IPC.".to_string(),
            }],
        );
        let id0 = queued[0].job_id.clone();
        let id1 = queued[1].job_id.clone();
        let id2 = queued[2].job_id.clone();

        server.mutate_status(&id0, |s| {
            s.state = IpcJobState::Running;
            s.pct = 50;
        });
        let mid = client.status(std::slice::from_ref(&id0)).unwrap();
        assert_eq!(mid[0].state, IpcJobState::Running);
        assert_eq!(mid[0].pct, 50);

        server.mutate_status(&id0, |s| {
            s.state = IpcJobState::Done;
            s.pct = 100;
            s.transcript_id = Some(transcript.id);
            s.transcript = Some(transcript.clone());
            s.engine = Some("cpu".to_string());
        });
        server.mutate_status(&id1, |s| {
            s.state = IpcJobState::Failed;
            s.error = Some("decode error".to_string());
        });
        client.cancel(&id2).expect("cancel queued job");

        let final_status = client.status(&[id0, id1, id2]).unwrap();
        assert_eq!(final_status[0].state, IpcJobState::Done);
        assert_eq!(
            final_status[0].transcript.as_ref().unwrap().segments[0].text,
            "Hello IPC."
        );
        assert_eq!(final_status[1].state, IpcJobState::Failed);
        assert_eq!(final_status[1].error.as_deref(), Some("decode error"));
        assert_eq!(final_status[2].state, IpcJobState::Cancelled);

        server.shutdown();
        assert!(!ipc_path.exists(), "shutdown removes ipc.json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_token_is_rejected() {
        let (dir, ipc_path) = temp_ipc_path("auth");
        let mut server = IpcServer::bind(ipc_path.clone()).expect("bind ipc");
        let bad_client = IpcClient {
            endpoint: IpcEndpoint {
                port: server.endpoint().port,
                pid: server.endpoint().pid,
                token: "wrong-token".to_string(),
                version: IPC_PROTOCOL_VERSION,
            },
        };
        let err = bad_client.status(&[]).unwrap_err().to_string();
        assert!(err.contains("unauthorized"), "{err}");
        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_ipc_file_is_cleaned_up_when_port_is_dead() {
        let (dir, ipc_path) = temp_ipc_path("stale");
        // Grab and immediately drop a port so connecting to it refuses.
        let dead_port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let stale = IpcEndpoint {
            port: dead_port,
            pid: 999_999,
            token: "stale-token".to_string(),
            version: IPC_PROTOCOL_VERSION,
        };
        write_endpoint_file(&ipc_path, &stale).unwrap();
        assert!(ipc_path.is_file());

        assert!(IpcClient::connect_live(&ipc_path).is_none());
        assert!(
            !ipc_path.exists(),
            "stale ipc.json must be removed after refused connection"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_clients_submit_cleanly_without_dropping_jobs() {
        let (dir, ipc_path) = temp_ipc_path("concurrent");
        let mut server = IpcServer::bind(ipc_path.clone()).expect("bind ipc");

        let mut handles = Vec::new();
        for i in 0..4 {
            let path = ipc_path.clone();
            handles.push(thread::spawn(move || {
                let client = IpcClient::connect_live(&path).expect("connect");
                let jobs = client
                    .submit(&IpcJobSubmit {
                        inputs: vec![PathBuf::from(format!("clip-{i}.wav"))],
                        lang: None,
                        model: None,
                        initial_prompt: None,
                        save_to_db: false,
                    })
                    .expect("submit");
                assert_eq!(jobs.len(), 1);
                jobs[0].job_id.clone()
            }));
        }

        let job_ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let mut received = 0usize;
        while let Some(cmd) = server.try_recv_command() {
            if let IpcCommand::Submit { jobs, .. } = cmd {
                received += jobs.len();
            }
        }
        assert_eq!(received, 4);

        let client = IpcClient::connect_live(&ipc_path).unwrap();
        let statuses = client.status(&job_ids).unwrap();
        assert_eq!(statuses.len(), 4);

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_files_handoff_delivers_paths_and_rejects_empty() {
        let (dir, ipc_path) = temp_ipc_path("open-files");
        let mut server = IpcServer::bind(ipc_path.clone()).expect("bind ipc");
        let client = IpcClient::connect_live(&ipc_path).expect("connect");

        let err = client.open_files(&[]).expect_err("empty paths must error");
        assert!(err.to_string().contains("no file paths"), "{err}");

        let sample = vec![PathBuf::from("meeting.m4a"), PathBuf::from("note.opus")];
        let count = client.open_files(&sample).expect("open_files");
        assert_eq!(count, 2);

        match server.try_recv_command() {
            Some(IpcCommand::OpenFiles { paths }) => assert_eq!(paths, sample),
            other => panic!("expected OpenFiles command, got {other:?}"),
        }

        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_open_file_args_filters_flags_dirs_and_missing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let audio = dir.path().join("voice.opus");
        std::fs::write(&audio, b"OggS").expect("write sample");
        let subdir = dir.path().join("folder");
        std::fs::create_dir_all(&subdir).expect("mkdir");
        let missing = dir.path().join("missing.wav");

        let args = vec![
            std::ffi::OsString::from("suramak"),
            std::ffi::OsString::from("-psn_0_123456"),
            std::ffi::OsString::from("--flag"),
            std::ffi::OsString::from(""),
            subdir.as_os_str().to_os_string(),
            missing.as_os_str().to_os_string(),
            audio.as_os_str().to_os_string(),
        ];
        let collected = collect_open_file_args(args);
        assert_eq!(collected.len(), 1);
        assert_eq!(
            collected[0].file_name().and_then(|s| s.to_str()),
            Some("voice.opus")
        );
    }

    #[test]
    fn shutdown_returns_quickly_with_idle_open_client_socket() {
        let (dir, ipc_path) = temp_ipc_path("idle-shutdown");
        let mut server = IpcServer::bind(ipc_path.clone()).expect("bind ipc");
        let endpoint = read_endpoint_file(&ipc_path).expect("endpoint");
        // Hold a connected TCP socket open without sending any bytes.
        let _idle_socket = std::net::TcpStream::connect(("127.0.0.1", endpoint.port))
            .expect("connect idle socket");

        let started = std::time::Instant::now();
        server.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(2000),
            "shutdown should not block on an idle socket, took {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_statuses_are_pruned_at_cap() {
        let mut map = HashMap::new();
        for i in 0..40 {
            let id = format!("job-{i:02}");
            map.insert(
                id.clone(),
                IpcJobStatus {
                    job_id: id,
                    input: PathBuf::from("a.wav"),
                    state: IpcJobState::Done,
                    pct: 100,
                    transcript_id: None,
                    transcript: None,
                    engine: None,
                    error: None,
                },
            );
        }
        prune_terminal_statuses(&mut map);
        assert!(
            map.len() <= MAX_TERMINAL_STATUSES,
            "expected <= {MAX_TERMINAL_STATUSES}, got {}",
            map.len()
        );
    }
}
