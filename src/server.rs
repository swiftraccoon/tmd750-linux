//! Local HTTP server and command channel for the radio.
//!
//! The radio's panel shell downloads `/x` and `/p` from this server. `/p`
//! long-polls `/cmd` for root commands and posts their output to `/out`. The
//! server also serves the generated configuration files, the embedded Dropbear
//! bundle, and the bundle manifest. It records the radio's IPv4 address from
//! the first `/x` or `/p` request so the installer can find the radio without
//! ARP.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cli_console::{aeprintln, aprintln};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::bundle;
use crate::config::HostKeyMode;
use crate::error::{Error, Result};
use crate::overlay;
use crate::shell::{self, CommandResult};
use crate::ssh::{deadline_after, format_duration};
use crate::stop::{LOOK, Stop};

/// Minimal valid XLX host file served at `/x`.
const X_RESPONSE: &str = "XLX001,127.0.0.1\n";
/// Response that ends the `/p` command loop.
const QUIT_COMMAND: &str = "__quit__\n";
/// Long-poll timeout for `/cmd`.
const CMD_POLL_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum accepted `/out` body size kept for parsing.
const MAX_OUT_BYTES: usize = 1024 * 1024;
/// Maximum number of request threads that may run at once.
const MAX_REQUEST_THREADS: usize = 256;
/// Time allowed for request threads to finish during shutdown.
const REQUEST_JOIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Name of the generated checksum file.
const SHA256SUMS: &str = "SHA256SUMS";
/// Maximum number of verbose HTTP request log lines kept in memory.
const MAX_REQUEST_LOG: usize = 256;

/// State shared between the accept loop, request threads, and the installer.
struct Shared {
    base_url: String,
    loop_limit: u32,
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    inner: Mutex<Inner>,
    condvar: Condvar,
    verbose: AtomicBool,
    request_log: Mutex<VecDeque<String>>,
}

/// Mutable channel state guarded by the shared mutex.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the channel state has independent active, dispatched, quit, and shutdown flags"
)]
struct Inner {
    radio_ip: Option<Ipv4Addr>,
    pending_command: Option<String>,
    result: Option<CommandResult>,
    command_active: bool,
    command_dispatched: bool,
    quit: bool,
    shutdown: bool,
}

impl Inner {
    /// Makes room for the next command.
    fn clear_command(&mut self) {
        self.pending_command = None;
        self.command_active = false;
        self.command_dispatched = false;
    }
}

/// Locks a mutex, recovering the guard if a previous holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Local HTTP server that serves the payload, config files, bundle, and command channel.
///
/// The server binds `0.0.0.0` on the requested port (`0` picks an ephemeral
/// port). Its base URL uses the laptop IPv4 address supplied to [`RadioServer::start`].
pub struct RadioServer {
    server: Mutex<Option<Arc<Server>>>,
    shared: Arc<Shared>,
    port: u16,
    stop: Stop,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
    request_threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl fmt::Debug for RadioServer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RadioServer")
            .field("port", &self.port)
            .field("base_url", &self.shared.base_url)
            .finish_non_exhaustive()
    }
}

impl RadioServer {
    /// Starts the HTTP server and its accept thread.
    ///
    /// `laptop_ip` is the address the radio uses to reach this computer.
    /// `http_port` is the bind port (`0` for an ephemeral port). `ssh_port` is
    /// embedded in the Dropbear unit. `public_key` is the authorized key line.
    /// `host_key` selects whether the checksum file includes the bundled host
    /// key. `loop_limit` bounds the `/p` command loop.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Server`] when the socket cannot be bound or the accept
    /// thread cannot be spawned, and [`Error::Overlay`] when the public key is
    /// empty.
    #[must_use = "the server stops when dropped"]
    pub fn start(
        laptop_ip: Ipv4Addr,
        http_port: u16,
        ssh_port: u16,
        public_key: &str,
        host_key: HostKeyMode,
        loop_limit: u32,
    ) -> Result<Self> {
        let server = Arc::new(Server::http((Ipv4Addr::UNSPECIFIED, http_port)).map_err(
            |error| {
                Error::Server(format!(
                    "failed to bind HTTP server on port {http_port}: {error}"
                ))
            },
        )?);
        let port = server
            .server_addr()
            .to_ip()
            .map(|addr| addr.port())
            .ok_or_else(|| Error::Server("HTTP server is not bound to an IP address".to_owned()))?;
        let base_url = format!("http://{laptop_ip}:{port}");
        let mut files = BTreeMap::new();
        drop(files.insert(
            "authorized_keys".to_owned(),
            overlay::authorized_keys(public_key)?.into_bytes(),
        ));
        drop(files.insert(
            "dropbear.service".to_owned(),
            overlay::dropbear_unit(ssh_port).into_bytes(),
        ));
        drop(files.insert(
            "10-dropbear.conf".to_owned(),
            overlay::wpa_dropin().as_bytes().to_vec(),
        ));
        drop(files.insert(
            "armhf.conf".to_owned(),
            overlay::armhf_conf().as_bytes().to_vec(),
        ));
        drop(files.insert(
            SHA256SUMS.to_owned(),
            bundle::checksums(matches!(host_key, HostKeyMode::Bundle)).into_bytes(),
        ));
        let shared = Arc::new(Shared {
            base_url,
            loop_limit,
            files: Mutex::new(files),
            inner: Mutex::new(Inner {
                radio_ip: None,
                pending_command: None,
                result: None,
                command_active: false,
                command_dispatched: false,
                quit: false,
                shutdown: false,
            }),
            condvar: Condvar::new(),
            verbose: AtomicBool::new(false),
            request_log: Mutex::new(VecDeque::new()),
        });
        let request_threads = Arc::new(Mutex::new(Vec::new()));
        let accept_server = Arc::clone(&server);
        let accept_shared = Arc::clone(&shared);
        let accept_threads = Arc::clone(&request_threads);
        let accept_thread = thread::Builder::new()
            .name("tmd750-http".to_owned())
            .spawn(move || accept_loop(&accept_server, &accept_shared, &accept_threads))
            .map_err(|error| {
                Error::Server(format!("failed to spawn HTTP accept thread: {error}"))
            })?;
        Ok(Self {
            server: Mutex::new(Some(server)),
            shared,
            port,
            stop: Stop::default(),
            accept_thread: Mutex::new(Some(accept_thread)),
            request_threads,
        })
    }

    /// Makes [`Self::wait_for_radio`] and [`Self::send_command`] end when `stop`
    /// is asked for.
    #[must_use = "the server stops when dropped"]
    pub fn with_stop(mut self, stop: Stop) -> Self {
        self.stop = stop;
        self
    }

    /// Returns the bound TCP port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Returns the base URL embedded in the payload and `/p` script.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.shared.base_url
    }

    /// Adds or replaces a generated file served at `/files/<name>`.
    ///
    /// The name `authorized_keys` is also served at `/authorized_keys`.
    pub fn set_file(&self, name: &str, bytes: Vec<u8>) {
        let mut files = lock(&self.shared.files);
        drop(files.insert(name.to_owned(), bytes));
    }

    /// Enables or disables HTTP request logging.
    ///
    /// When enabled, each request logs its method, path, peer address and
    /// response status to standard output and to [`RadioServer::request_log`].
    pub fn set_verbose(&self, verbose: bool) {
        self.shared.verbose.store(verbose, Ordering::Release);
    }

    /// Returns the HTTP request log lines recorded while verbose logging was on.
    #[must_use]
    pub fn request_log(&self) -> Vec<String> {
        lock(&self.shared.request_log).iter().cloned().collect()
    }

    /// Waits until the radio contacts the server and returns its IPv4 address.
    ///
    /// The address is recorded once from the first `/x` or `/p` request.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Server`] on timeout or when the server shuts down
    /// before the radio contacts it, and [`Error::Stopped`] when the [`Stop`] of
    /// [`Self::with_stop`] is asked for.
    #[must_use = "the radio address is the result"]
    pub fn wait_for_radio(&self, timeout: Duration) -> Result<Ipv4Addr> {
        let deadline = deadline_after(timeout);
        let mut inner = lock(&self.shared.inner);
        loop {
            if let Some(ip) = inner.radio_ip {
                return Ok(ip);
            }
            if inner.shutdown {
                return Err(Error::Server(
                    "HTTP server shut down while waiting for the radio".to_owned(),
                ));
            }
            self.stop.check()?;
            if is_over(deadline) {
                return Err(timeout_error("waiting for the radio", timeout));
            }
            inner = self.wait_for_news(inner, deadline);
        }
    }

    /// Waits until a request changes the channel state, but not past `deadline`
    /// and not much longer than a stop.
    fn wait_for_news<'a>(
        &self,
        inner: MutexGuard<'a, Inner>,
        deadline: Option<Instant>,
    ) -> MutexGuard<'a, Inner> {
        let left = deadline.map_or(LOOK, |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        let waited = self.shared.condvar.wait_timeout(inner, left.min(LOOK));
        let (inner, _timeout) = waited.unwrap_or_else(PoisonError::into_inner);
        inner
    }

    /// Sends one command to the radio and waits for its output.
    ///
    /// The command is handed to the next `/cmd` request and the result arrives
    /// when the radio posts to `/out`. Only one command may be in flight at a
    /// time. An empty command or the reserved `__quit__` command is rejected.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Server`] when the command loop already quit, when a
    /// command is already in flight, when the command is empty or reserved,
    /// when the server shuts down, or when the timeout expires before `/out`
    /// arrives. Returns [`Error::Stopped`] when the [`Stop`] of
    /// [`Self::with_stop`] is asked for; the radio finishes a command that it has.
    #[must_use = "the command result is the result"]
    pub fn send_command(&self, command: &str, timeout: Duration) -> Result<CommandResult> {
        if command.is_empty() {
            return Err(Error::Server("the command is empty".to_owned()));
        }
        if command.trim() == "__quit__" {
            return Err(Error::Server(
                "the command __quit__ is reserved for ending the command loop".to_owned(),
            ));
        }
        self.stop.check()?;
        let deadline = deadline_after(timeout);
        let mut inner = lock(&self.shared.inner);
        if inner.quit {
            return Err(Error::Server("command loop already quit".to_owned()));
        }
        if inner.command_active {
            return Err(Error::Server("a command is already in flight".to_owned()));
        }
        inner.pending_command = Some(command.to_owned());
        inner.result = None;
        inner.command_active = true;
        inner.command_dispatched = false;
        self.shared.condvar.notify_all();
        loop {
            if let Some(result) = inner.result.take() {
                inner.clear_command();
                return Ok(result);
            }
            let ended = if inner.quit {
                Err(Error::Server(
                    "command loop quit while waiting for output".to_owned(),
                ))
            } else if inner.shutdown {
                Err(Error::Server(
                    "HTTP server shut down while waiting for command output".to_owned(),
                ))
            } else if is_over(deadline) {
                Err(timeout_error("waiting for command output", timeout))
            } else {
                self.stop.check()
            };
            if let Err(error) = ended {
                inner.clear_command();
                return Err(error);
            }
            inner = self.wait_for_news(inner, deadline);
        }
    }

    /// Ends the `/p` command loop by making the next `/cmd` request return `__quit__`.
    pub fn quit(&self) {
        let mut inner = lock(&self.shared.inner);
        inner.quit = true;
        inner.clear_command();
        drop(inner);
        self.shared.condvar.notify_all();
    }

    /// Returns the recorded radio IPv4 address, if the radio has contacted the server.
    #[must_use]
    pub fn radio_ip(&self) -> Option<Ipv4Addr> {
        lock(&self.shared.inner).radio_ip
    }

    /// Stops the server and joins its threads.
    ///
    /// This method is idempotent. Pending `/cmd` requests return `__quit__`.
    /// Request threads that do not finish within a bounded timeout are detached
    /// so a stalled client cannot block shutdown.
    pub fn shutdown(&self) {
        let mut inner = lock(&self.shared.inner);
        inner.shutdown = true;
        drop(inner);
        self.shared.condvar.notify_all();
        let server = lock(&self.server).take();
        if let Some(server) = &server {
            server.unblock();
        }
        let accept = lock(&self.accept_thread).take();
        if let Some(handle) = accept {
            drop(handle.join());
        }
        let handles = {
            let mut threads = lock(&self.request_threads);
            std::mem::take(&mut *threads)
        };
        let deadline = Instant::now() + REQUEST_JOIN_TIMEOUT;
        for handle in handles {
            join_until(handle, deadline);
        }
        drop(server);
    }
}

impl Drop for RadioServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Join a request thread until `deadline`, then detach it.
fn join_until(handle: JoinHandle<()>, deadline: Instant) {
    while !handle.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if handle.is_finished() {
        drop(handle.join());
    }
}

/// Whether `deadline` has passed. `None` is one that never does.
fn is_over(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() >= deadline)
}

/// Builds the timeout error for a wait operation.
fn timeout_error(what: &str, timeout: Duration) -> Error {
    Error::Server(format!(
        "timed out after {} {what}",
        format_duration(timeout)
    ))
}

/// Accepts requests and spawns one thread per request.
fn accept_loop(
    server: &Server,
    shared: &Arc<Shared>,
    request_threads: &Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    loop {
        if let Ok(request) = server.recv() {
            let mut threads = lock(request_threads);
            threads.retain(|handle| !handle.is_finished());
            if threads.len() >= MAX_REQUEST_THREADS {
                drop(threads);
                drop(request.respond(Response::empty(503)));
                continue;
            }
            let request_shared = Arc::clone(shared);
            match thread::Builder::new()
                .name("tmd750-http-req".to_owned())
                .spawn(move || handle_request(request, &request_shared))
            {
                Ok(handle) => threads.push(handle),
                Err(error) => {
                    aeprintln!("Warning: could not spawn HTTP request thread: {error}");
                }
            }
        } else {
            let shutting_down = lock(&shared.inner).shutdown;
            if shutting_down {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Routes one HTTP request and logs it when verbose logging is enabled.
fn handle_request(request: Request, shared: &Shared) {
    let verbose = shared.verbose.load(Ordering::Acquire);
    let method = request.method().clone();
    let method_text = verbose.then(|| method.as_str().to_owned());
    let url = request.url().to_owned();
    let path = url.split_once('?').map_or(url.as_str(), |(path, _)| path);
    let peer = verbose.then(|| {
        request
            .remote_addr()
            .map_or_else(|| "unknown".to_owned(), |addr| addr.ip().to_string())
    });
    let status = match (method, path) {
        (Method::Get, "/x") => {
            record_peer(&request, shared);
            respond_text(request, X_RESPONSE)
        }
        (Method::Get, "/p") => {
            record_peer(&request, shared);
            let script = shell::command_script(&shared.base_url, shared.loop_limit);
            respond_text(request, script)
        }
        (Method::Get, "/cmd") => {
            let body = next_command(shared);
            respond_text(request, body)
        }
        (Method::Post, "/out") => handle_out(request, shared),
        (Method::Get, "/manifest.json") => respond_bytes(
            request,
            bundle::manifest().as_bytes().to_vec(),
            "application/json",
        ),
        (Method::Get, "/authorized_keys") => respond_file(request, shared, "authorized_keys"),
        (Method::Get, path) if path.starts_with("/files/") => {
            let name = path.strip_prefix("/files/").unwrap_or("");
            respond_file(request, shared, name)
        }
        (Method::Get, path) if path.starts_with("/bundle/") => {
            let name = path.strip_prefix("/bundle/").unwrap_or("");
            respond_bundle(request, shared, name)
        }
        _ => respond_status(request, 404),
    };
    if let (Some(method_text), Some(peer)) = (method_text, peer) {
        let line = format!("HTTP {method_text} {path} from {peer}: {status}");
        aprintln!("{line}");
        let mut log = lock(&shared.request_log);
        if log.len() >= MAX_REQUEST_LOG {
            drop(log.pop_front());
        }
        log.push_back(line);
    }
}

/// Records the peer IPv4 address once from the first `/x` or `/p` request.
fn record_peer(request: &Request, shared: &Shared) {
    let Some(addr) = request.remote_addr() else {
        return;
    };
    let SocketAddr::V4(v4) = *addr else {
        return;
    };
    let ip = *v4.ip();
    let mut inner = lock(&shared.inner);
    if inner.radio_ip.is_some() {
        return;
    }
    inner.radio_ip = Some(ip);
    drop(inner);
    shared.condvar.notify_all();
}

/// Returns the next command for `/cmd`, long-polling up to 20 seconds.
fn next_command(shared: &Shared) -> String {
    let deadline = Instant::now() + CMD_POLL_TIMEOUT;
    let mut inner = lock(&shared.inner);
    loop {
        if inner.quit {
            return QUIT_COMMAND.to_owned();
        }
        if let Some(command) = inner.pending_command.take() {
            inner.command_dispatched = true;
            return command;
        }
        if inner.shutdown {
            return QUIT_COMMAND.to_owned();
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return String::new();
        };
        if remaining.is_zero() {
            return String::new();
        }
        let (guard, _timeout) = shared
            .condvar
            .wait_timeout(inner, remaining)
            .unwrap_or_else(PoisonError::into_inner);
        inner = guard;
    }
}

/// Reads the last `max` bytes of a body, preserving the trailing exit marker.
fn read_tail(reader: &mut impl Read, max: usize) -> std::io::Result<Vec<u8>> {
    let mut tail = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let chunk = buffer.get(..read).unwrap_or(&[]);
        tail.extend_from_slice(chunk);
        if tail.len() > max {
            let excess = tail.len() - max;
            drop(tail.drain(..excess));
        }
    }
    Ok(tail)
}

/// Reads a `/out` body, parses the exit marker, and completes the pending command.
///
/// The last [`MAX_OUT_BYTES`] bytes are kept, so a large body still preserves
/// its trailing exit marker. Output larger than the limit is truncated from
/// the front.
fn handle_out(mut request: Request, shared: &Shared) -> u16 {
    let mut reader = request.as_reader();
    let Ok(body) = read_tail(&mut reader, MAX_OUT_BYTES) else {
        return respond_status(request, 400);
    };
    let raw = String::from_utf8_lossy(&body);
    let (output, exit_code) = shell::parse_exit_marker(&raw);
    let result = CommandResult {
        output,
        exit_code: exit_code.unwrap_or(-1),
    };
    let mut inner = lock(&shared.inner);
    if inner.command_active && inner.command_dispatched {
        inner.result = Some(result);
        inner.command_active = false;
        inner.command_dispatched = false;
    }
    drop(inner);
    shared.condvar.notify_all();
    respond_status(request, 200)
}

/// Serves a generated file from the shared files map.
fn respond_file(request: Request, shared: &Shared, name: &str) -> u16 {
    let bytes = lock(&shared.files).get(name).cloned();
    match bytes {
        Some(bytes) => respond_bytes(request, bytes, "text/plain; charset=UTF-8"),
        None => respond_status(request, 404),
    }
}

/// Serves an embedded bundle file, or the generated checksum file.
fn respond_bundle(request: Request, shared: &Shared, name: &str) -> u16 {
    if let Some(file) = bundle::file(name) {
        respond_bytes(request, file.bytes.to_vec(), "application/octet-stream")
    } else if name == SHA256SUMS {
        respond_file(request, shared, SHA256SUMS)
    } else {
        respond_status(request, 404)
    }
}

/// Sends a plain text response with status 200.
fn respond_text(request: Request, body: impl Into<String>) -> u16 {
    let response = Response::from_string(body);
    if request.respond(response).is_ok() {
        200
    } else {
        0
    }
}

/// Sends a byte response with status 200 and the given content type.
fn respond_bytes(request: Request, bytes: Vec<u8>, content_type: &str) -> u16 {
    let mut response = Response::from_data(bytes);
    if let Ok(header) = Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()) {
        response = response.with_header(header);
    }
    if request.respond(response).is_ok() {
        200
    } else {
        0
    }
}

/// Sends an empty response with the given status code.
fn respond_status(request: Request, status: u16) -> u16 {
    let response = Response::empty(status);
    if request.respond(response).is_ok() {
        status
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpStream;

    use super::*;
    use crate::stop::tests::assert_stops;

    const TEST_PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey test@example";

    fn start_test_server() -> RadioServer {
        RadioServer::start(
            Ipv4Addr::LOCALHOST,
            0,
            22,
            TEST_PUBLIC_KEY,
            HostKeyMode::Generate,
            300,
        )
        .unwrap()
    }

    fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(line_end) = body.windows(2).position(|pair| pair == b"\r\n") {
            let size_text = String::from_utf8_lossy(&body[..line_end]);
            let size = usize::from_str_radix(size_text.trim(), 16).unwrap_or(0);
            body = &body[line_end + 2..];
            if size == 0 {
                break;
            }
            out.extend_from_slice(&body[..size]);
            body = &body[size + 2..];
        }
        out
    }

    fn http_request_raw(port: u16, method: &str, path: &str, body: &str) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = Vec::new();
        let bytes_read = stream.read_to_end(&mut response).unwrap();
        assert!(bytes_read > 0, "response must not be empty");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let head = String::from_utf8_lossy(&response[..split]).into_owned();
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap();
        let raw_body = &response[split + 4..];
        let body = if head
            .to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
        {
            decode_chunked(raw_body)
        } else {
            raw_body.to_vec()
        };
        (status, body)
    }

    fn http_get(port: u16, path: &str) -> (u16, String) {
        let (status, body) = http_request_raw(port, "GET", path, "");
        (status, String::from_utf8(body).unwrap())
    }

    fn http_post(port: u16, path: &str, body: &str) -> u16 {
        http_request_raw(port, "POST", path, body).0
    }

    fn wait_for_request_log(server: &RadioServer, expected: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let log = server.request_log();
            if log.len() >= expected || Instant::now() >= deadline {
                return log;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn serves_expected_endpoints() {
        let server = start_test_server();
        let port = server.port();
        assert_eq!(
            server.base_url(),
            format!("http://127.0.0.1:{port}"),
            "base URL must use the laptop IP and bound port"
        );

        let (status, body) = http_get(port, "/x");
        assert_eq!(status, 200, "/x must return 200");
        assert_eq!(
            body, "XLX001,127.0.0.1\n",
            "/x must return the XLX host file"
        );

        let (status, body) = http_get(port, "/p");
        assert_eq!(status, 200, "/p must return 200");
        assert!(
            body.contains(&format!("base=http://127.0.0.1:{port}")),
            "/p must embed the base URL: {body}"
        );
        assert!(
            body.contains("while [ \"$n\" -lt 300 ]; do"),
            "/p must embed the loop limit: {body}"
        );

        let (status, body) = http_get(port, "/authorized_keys");
        assert_eq!(status, 200, "/authorized_keys must return 200");
        assert_eq!(
            body,
            overlay::authorized_keys(TEST_PUBLIC_KEY).unwrap(),
            "/authorized_keys must serve the generated key"
        );

        let (status, body) = http_get(port, "/files/dropbear.service");
        assert_eq!(status, 200, "/files/dropbear.service must return 200");
        assert_eq!(
            body,
            overlay::dropbear_unit(22),
            "dropbear.service must use the SSH port"
        );

        let (status, body) = http_get(port, "/files/10-dropbear.conf");
        assert_eq!(status, 200, "/files/10-dropbear.conf must return 200");
        assert_eq!(body, overlay::wpa_dropin(), "drop-in must match overlay");

        let (status, body) = http_get(port, "/files/armhf.conf");
        assert_eq!(status, 200, "/files/armhf.conf must return 200");
        assert_eq!(body, overlay::armhf_conf(), "armhf.conf must match overlay");

        let (status, body) = http_get(port, "/files/SHA256SUMS");
        assert_eq!(status, 200, "/files/SHA256SUMS must return 200");
        assert_eq!(
            body,
            bundle::checksums(false),
            "SHA256SUMS must exclude the host key for Generate mode"
        );

        let (status, body) = http_get(port, "/manifest.json");
        assert_eq!(status, 200, "/manifest.json must return 200");
        assert_eq!(body, bundle::manifest(), "manifest must match bundle");

        let (status, body) = http_get(port, "/bundle/SHA256SUMS");
        assert_eq!(status, 200, "/bundle/SHA256SUMS must return 200");
        assert_eq!(
            body,
            bundle::checksums(false),
            "SHA256SUMS must exclude the host key for Generate mode"
        );

        let (status, body) = http_get(port, "/missing");
        assert_eq!(status, 404, "unknown paths must return 404");
        assert_eq!(body, "", "404 responses must have an empty body");

        let status = http_post(port, "/out", "output\n\n__exit__=0\n");
        assert_eq!(status, 200, "/out must return 200");
    }

    #[test]
    fn verbose_logging_records_method_path_peer_and_status() {
        let server = start_test_server();
        let port = server.port();
        let (status, _) = http_get(port, "/x");
        assert_eq!(status, 200, "/x must return 200");
        assert!(
            server.request_log().is_empty(),
            "requests are not logged unless verbose is enabled"
        );

        server.set_verbose(true);
        let (status, _) = http_get(port, "/x");
        assert_eq!(status, 200, "/x must return 200");
        // A request is logged after its answer, so a next one could be logged first.
        let _first = wait_for_request_log(&server, 1);
        let (status, _) = http_get(port, "/missing");
        assert_eq!(status, 404, "unknown paths must return 404");
        let log = wait_for_request_log(&server, 2);
        assert_eq!(log.len(), 2, "each request is logged once: {log:?}");
        assert!(
            log[0].contains("GET /x") && log[0].contains("127.0.0.1") && log[0].contains("200"),
            "log line has method, path, peer and status: {log:?}"
        );
        assert!(
            log[1].contains("GET /missing") && log[1].contains("404"),
            "404 requests are logged with their status: {log:?}"
        );

        server.set_verbose(false);
        let (status, _) = http_get(port, "/x");
        assert_eq!(status, 200, "/x must return 200 after verbose is disabled");
        assert_eq!(
            server.request_log().len(),
            2,
            "requests are not logged after verbose is disabled"
        );
    }

    #[test]
    fn request_log_is_bounded() {
        let server = start_test_server();
        let port = server.port();
        server.set_verbose(true);
        let mut sent = 0_usize;
        while sent < MAX_REQUEST_LOG + 5 {
            let (status, _) = http_get(port, "/x");
            if status == 503 {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            assert_eq!(status, 200, "/x must return 200");
            sent += 1;
        }
        let log = wait_for_request_log(&server, MAX_REQUEST_LOG);
        assert_eq!(
            log.len(),
            MAX_REQUEST_LOG,
            "request log keeps at most {MAX_REQUEST_LOG} lines"
        );
    }

    #[test]
    fn serves_bundle_files_and_custom_files() {
        let server = start_test_server();
        let port = server.port();

        let file = bundle::file("dropbear").unwrap();
        let (status, body) = http_request_raw(port, "GET", "/bundle/dropbear", "");
        assert_eq!(status, 200, "/bundle/dropbear must return 200");
        assert_eq!(
            body.as_slice(),
            file.bytes,
            "/bundle/dropbear must serve the embedded bytes"
        );

        let (status, _) = http_get(port, "/bundle/does-not-exist");
        assert_eq!(status, 404, "unknown bundle paths must return 404");

        server.set_file("custom.txt", b"custom body".to_vec());
        let (status, body) = http_get(port, "/files/custom.txt");
        assert_eq!(status, 200, "/files/custom.txt must return 200");
        assert_eq!(body, "custom body", "set_file must serve the new body");

        server.set_file("authorized_keys", b"ssh-ed25519 AAAA new\n".to_vec());
        let (status, body) = http_get(port, "/authorized_keys");
        assert_eq!(status, 200, "/authorized_keys must return 200");
        assert_eq!(
            body, "ssh-ed25519 AAAA new\n",
            "set_file must replace authorized_keys"
        );

        let (status, _) = http_get(port, "/files/missing.txt");
        assert_eq!(status, 404, "missing generated files must return 404");
    }

    #[test]
    fn bundle_host_key_checksum_is_included_for_bundle_mode() {
        let server = RadioServer::start(
            Ipv4Addr::LOCALHOST,
            0,
            22,
            TEST_PUBLIC_KEY,
            HostKeyMode::Bundle,
            300,
        )
        .unwrap();
        let (status, body) = http_get(server.port(), "/bundle/SHA256SUMS");
        assert_eq!(status, 200, "bundle checksums must return 200");
        assert_eq!(
            body,
            bundle::checksums(true),
            "bundle mode includes the host key checksum"
        );
    }

    #[test]
    fn records_radio_ip_and_wakes_waiter() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        assert_eq!(server.radio_ip(), None, "no radio before any request");
        assert!(
            server.wait_for_radio(Duration::from_millis(30)).is_err(),
            "wait_for_radio must time out before the radio contacts the server"
        );

        let waiter = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.wait_for_radio(Duration::from_secs(5)))
        };
        let (status, _) = http_get(port, "/x");
        assert_eq!(status, 200, "/x must return 200");
        let ip = waiter.join().unwrap().unwrap();
        assert_eq!(ip, Ipv4Addr::LOCALHOST, "radio IP must be the peer address");
        assert_eq!(
            server.radio_ip(),
            Some(Ipv4Addr::LOCALHOST),
            "radio_ip must expose the recorded address"
        );
    }

    #[test]
    fn send_command_round_trips_through_cmd_and_out() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("id", Duration::from_secs(5)))
        };

        let (status, command) = http_get(port, "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "id", "/cmd must return the pending command");

        let status = http_post(port, "/out", "uid=0(root)\n\n__exit__=0\n");
        assert_eq!(status, 200, "/out must return 200");

        let result = sender.join().unwrap().unwrap();
        assert_eq!(result.output, "uid=0(root)\n", "output must be parsed");
        assert_eq!(result.exit_code, 0, "exit code must be parsed");
    }

    #[test]
    fn cmd_long_polls_until_a_command_arrives() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let client = thread::spawn(move || http_get(port, "/cmd"));
        thread::sleep(Duration::from_millis(150));
        assert!(
            !client.is_finished(),
            "/cmd must block while no command is pending"
        );

        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("echo hi", Duration::from_secs(5)))
        };
        let (status, command) = client.join().unwrap();
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "echo hi", "/cmd must wake with the new command");

        let status = http_post(port, "/out", "hi\n\n__exit__=0\n");
        assert_eq!(status, 200, "/out must return 200");
        let result = sender.join().unwrap().unwrap();
        assert_eq!(result.output, "hi\n", "output must be parsed");
        assert_eq!(result.exit_code, 0, "exit code must be parsed");
    }

    #[test]
    fn out_without_marker_reports_minus_one() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("false", Duration::from_secs(5)))
        };
        let (status, command) = http_get(port, "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "false", "/cmd must return the pending command");

        let status = http_post(port, "/out", "boom\n");
        assert_eq!(status, 200, "/out must return 200");
        let result = sender.join().unwrap().unwrap();
        assert_eq!(result.output, "boom\n", "raw output must be kept");
        assert_eq!(result.exit_code, -1, "missing marker must map to -1");
    }

    #[test]
    fn large_out_body_preserves_the_exit_marker() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("big", Duration::from_secs(5)))
        };
        let (status, command) = http_get(port, "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "big", "/cmd must return the pending command");

        let mut body = "x".repeat(MAX_OUT_BYTES + 100);
        body.push_str("\n__exit__=0\n");
        let status = http_post(port, "/out", &body);
        assert_eq!(status, 200, "/out must return 200");
        let result = sender.join().unwrap().unwrap();
        assert_eq!(
            result.exit_code, 0,
            "exit marker at the end of a large body is preserved"
        );
        assert!(
            result.output.len() <= MAX_OUT_BYTES,
            "output is bounded to the tail: {}",
            result.output.len()
        );
    }

    #[test]
    fn send_command_rejects_empty_reserved_and_concurrent_commands() {
        let server = Arc::new(start_test_server());
        let error = server
            .send_command("", Duration::from_millis(10))
            .unwrap_err();
        assert!(
            error.to_string().contains("empty"),
            "empty command is rejected: {error}"
        );
        let error = server
            .send_command("__quit__", Duration::from_millis(10))
            .unwrap_err();
        assert!(
            error.to_string().contains("reserved"),
            "reserved command is rejected: {error}"
        );

        let first = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("first", Duration::from_secs(5)))
        };
        let (status, command) = http_get(server.port(), "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "first", "/cmd must return the first command");
        let error = server
            .send_command("second", Duration::from_millis(10))
            .unwrap_err();
        assert!(
            error.to_string().contains("already in flight"),
            "concurrent command is rejected: {error}"
        );
        let status = http_post(server.port(), "/out", "ok\n__exit__=0\n");
        assert_eq!(status, 200, "/out must return 200");
        assert!(first.join().unwrap().is_ok(), "the first command completes");
    }

    #[test]
    fn send_command_timeout_ignores_a_late_out() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("slow", Duration::from_millis(50)))
        };
        let (status, command) = http_get(port, "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "slow", "/cmd must return the pending command");
        let error = sender.join().unwrap().unwrap_err();
        assert!(
            error.to_string().contains("timed out"),
            "command times out: {error}"
        );
        let status = http_post(port, "/out", "late\n__exit__=0\n");
        assert_eq!(status, 200, "a late /out is accepted");

        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("next", Duration::from_secs(5)))
        };
        let (status, command) = http_get(port, "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "next", "/cmd must return the next command");
        let status = http_post(port, "/out", "next output\n__exit__=0\n");
        assert_eq!(status, 200, "/out must return 200");
        let result = sender.join().unwrap().unwrap();
        assert_eq!(
            result.output, "next output",
            "the late output did not complete the next command"
        );
    }

    #[test]
    fn a_stop_ends_the_waits_for_the_radio() {
        const LONG: Duration = Duration::from_secs(60);

        assert_stops(|stop| start_test_server().with_stop(stop).wait_for_radio(LONG));
        assert_stops(|stop| {
            let server = start_test_server().with_stop(stop);
            server.send_command("sleep 60", LONG)
        });
        assert_stops(|stop| {
            let server = start_test_server().with_stop(stop.clone());
            let _stopped = stop.sleep(LONG).unwrap_err();
            let started = Instant::now();
            let result = server.send_command("id", LONG);
            assert!(started.elapsed() < LOOK, "no command begins after a stop");
            result
        });
    }

    #[test]
    fn quit_wakes_a_waiting_sender() {
        let server = Arc::new(start_test_server());
        let sender = {
            let server = Arc::clone(&server);
            thread::spawn(move || server.send_command("id", Duration::from_secs(5)))
        };
        let (status, command) = http_get(server.port(), "/cmd");
        assert_eq!(status, 200, "/cmd must return 200");
        assert_eq!(command, "id", "/cmd must return the pending command");
        server.quit();
        let error = sender.join().unwrap().unwrap_err();
        assert!(
            error.to_string().contains("quit"),
            "quit wakes the waiting sender: {error}"
        );
    }

    #[test]
    fn quit_ends_the_command_loop() {
        let server = start_test_server();
        let port = server.port();
        server.quit();

        let (status, body) = http_get(port, "/cmd");
        assert_eq!(status, 200, "/cmd must return 200 after quit");
        assert_eq!(body, "__quit__\n", "/cmd must return the quit marker");

        let error = server
            .send_command("id", Duration::from_millis(100))
            .unwrap_err();
        assert!(
            error.to_string().contains("quit"),
            "send_command after quit must fail: {error}"
        );
    }

    #[test]
    fn shutdown_unblocks_long_poll_and_stops_listening() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let (status, _) = http_get(port, "/x");
        assert_eq!(status, 200, "/x must record the radio address");
        let client = thread::spawn(move || http_get(port, "/cmd"));
        thread::sleep(Duration::from_millis(150));
        assert!(
            !client.is_finished(),
            "/cmd must be waiting before shutdown"
        );

        server.shutdown();
        let (status, body) = client.join().unwrap();
        assert_eq!(status, 200, "pending /cmd must still get a response");
        assert_eq!(body, "__quit__\n", "shutdown must return the quit marker");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut closed = false;
        while Instant::now() < deadline {
            if TcpStream::connect(("127.0.0.1", port)).is_err() {
                closed = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(closed, "shutdown must stop accepting connections");

        server.shutdown();
        assert_eq!(
            server.wait_for_radio(Duration::from_millis(10)).unwrap(),
            Ipv4Addr::LOCALHOST,
            "wait_for_radio must return the recorded address after shutdown"
        );

        let idle = start_test_server();
        idle.shutdown();
        assert!(
            idle.wait_for_radio(Duration::from_millis(10)).is_err(),
            "wait_for_radio must fail after shutdown when no radio was recorded"
        );
    }

    #[test]
    fn shutdown_does_not_hang_on_a_stalled_out_body() {
        let server = Arc::new(start_test_server());
        let port = server.port();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let request =
            format!("POST /out HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 100\r\n\r\n");
        stream.write_all(request.as_bytes()).unwrap();
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        server.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "shutdown should be bounded by the request join timeout"
        );
    }
}
