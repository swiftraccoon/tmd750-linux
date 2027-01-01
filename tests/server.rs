//! Tests for the local HTTP server and the command-channel shell helpers.

use clap as _;
use cli_console as _;
use kenwood_tmd750 as _;
use kenwood_transport as _;
use rand_core as _;
use serde as _;
use sha2 as _;
use ssh_key as _;
use tempfile as _;
use thiserror as _;
use time as _;
use tiny_http as _;
use tmd750_emu as _;
use tmd750_fw as _;
use tmd750_panel as _;
use tokio as _;
use toml as _;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tmd750_linux::config::HostKeyMode;
use tmd750_linux::server::RadioServer;
use tmd750_linux::shell::{CommandResult, command_script, parse_exit_marker, run, run_checked};

const PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey tmd750-linux\n";
const DROPBEAR_SHA256: &str = "57a1fb24fa27088e1b0c0f130be492dc097a6fca971af47da008262b1d18ca3e";

#[expect(
    clippy::unwrap_used,
    reason = "the local test server binds an ephemeral port"
)]
fn server() -> RadioServer {
    RadioServer::start(
        Ipv4Addr::LOCALHOST,
        0,
        22,
        PUBLIC_KEY,
        HostKeyMode::Generate,
        300,
    )
    .unwrap()
}

#[expect(
    clippy::indexing_slicing,
    reason = "the test request framing is checked by the caller"
)]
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

/// Send one HTTP/1.1 request to the server on `port` and return the status and body.
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the test request talks to the local server it just started"
)]
fn request(port: u16, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = Vec::new();
    let _read = stream.read_to_end(&mut response).unwrap();
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let header = String::from_utf8_lossy(&response[..split]).to_ascii_lowercase();
    let status = header
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let raw_body = &response[split + 4..];
    let body = if header.contains("transfer-encoding: chunked") {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };
    (status, body)
}

fn get(port: u16, path: &str) -> (u16, Vec<u8>) {
    request(port, "GET", path, b"")
}

#[test]
fn start_binds_an_ephemeral_port_and_builds_the_base_url() {
    let server = server();
    let port = server.port();
    assert_ne!(port, 0, "an ephemeral port is chosen");
    assert_eq!(
        server.base_url(),
        format!("http://127.0.0.1:{port}"),
        "the base URL names the laptop IP and the bound port"
    );
    assert_eq!(
        server.radio_ip(),
        None,
        "no radio has contacted the server yet"
    );
    server.shutdown();
}

#[test]
fn x_serves_a_minimal_xlx_host_file() {
    let server = server();
    let (status, body) = get(server.port(), "/x");
    assert_eq!(status, 200, "GET /x succeeds");
    let text = String::from_utf8(body).unwrap();
    assert!(
        text.starts_with("XLX001,"),
        "the body is an XLX host file: {text:?}"
    );
    server.shutdown();
}

#[test]
fn p_serves_the_command_loop_with_the_base_url() {
    let server = server();
    let (status, body) = get(server.port(), "/p");
    assert_eq!(status, 200, "GET /p succeeds");
    let text = String::from_utf8(body).unwrap();
    assert!(
        text.contains(server.base_url()),
        "the script embeds the base URL: {text:?}"
    );
    assert!(text.contains("/cmd"), "the script fetches /cmd");
    assert!(text.contains("/out"), "the script posts /out");
    assert!(text.contains("__quit__"), "the script stops on __quit__");
    assert!(
        text.contains("__exit__="),
        "the script appends the exit marker"
    );
    assert!(
        text.contains("--post-file"),
        "the script uploads with --post-file"
    );
    assert!(
        text.contains("--post-data"),
        "the script falls back to --post-data"
    );
    server.shutdown();
}

#[test]
fn wait_for_radio_records_the_peer_address() {
    let server = Arc::new(server());
    let port = server.port();
    let client = {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            let (status, _body) = get(port, "/x");
            assert_eq!(status, 200, "the probe request succeeds");
            server
        })
    };
    let ip = server.wait_for_radio(Duration::from_secs(10)).unwrap();
    assert_eq!(ip, Ipv4Addr::LOCALHOST, "the peer IP is the radio IP");
    assert_eq!(
        server.radio_ip(),
        Some(Ipv4Addr::LOCALHOST),
        "the server remembers the radio IP"
    );
    let _server = client.join().unwrap();
    server.shutdown();
}

#[test]
fn send_command_gets_a_command_and_posts_the_output() {
    let server = Arc::new(server());
    let port = server.port();
    let radio = {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let (status, body) = get(port, "/cmd");
            assert_eq!(status, 200, "GET /cmd succeeds");
            let command = String::from_utf8(body).unwrap();
            assert_eq!(command.trim(), "echo hello", "the queued command");
            let (status, _body) = request(port, "POST", "/out", b"hello\n__exit__=0\n");
            assert_eq!(status, 200, "POST /out succeeds");
            server
        })
    };
    let result = server
        .send_command("echo hello", Duration::from_secs(10))
        .unwrap();
    assert_eq!(
        result,
        CommandResult {
            output: "hello".to_owned(),
            exit_code: 0,
        },
        "the output and exit code are returned"
    );
    let _server = radio.join().unwrap();
    server.shutdown();
}

#[test]
fn send_command_reports_a_nonzero_exit_code() {
    let server = Arc::new(server());
    let port = server.port();
    let radio = {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let (status, body) = get(port, "/cmd");
            assert_eq!(status, 200, "GET /cmd succeeds");
            assert_eq!(String::from_utf8(body).unwrap().trim(), "false");
            let (status, _body) = request(port, "POST", "/out", b"failed\n__exit__=1\n");
            assert_eq!(status, 200, "POST /out succeeds");
            server
        })
    };
    let result = server
        .send_command("false", Duration::from_secs(10))
        .unwrap();
    assert_eq!(result.exit_code, 1, "the exit code is 1");
    assert!(
        result.output.contains("failed"),
        "the output is kept: {:?}",
        result.output
    );
    let _server = radio.join().unwrap();
    server.shutdown();
}

#[test]
fn run_and_run_checked_use_the_command_channel() {
    let server = Arc::new(server());
    let port = server.port();
    let radio = {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            for (command, output) in [
                ("id", "uid=0(root)\n__exit__=0\n"),
                ("uname", "Linux\n__exit__=0\n"),
            ] {
                let (status, body) = get(port, "/cmd");
                assert_eq!(status, 200, "GET /cmd succeeds");
                assert_eq!(String::from_utf8(body).unwrap().trim(), command);
                let (status, _body) = request(port, "POST", "/out", output.as_bytes());
                assert_eq!(status, 200, "POST /out succeeds");
            }
            server
        })
    };
    let result = run(&server, "id", Duration::from_secs(10)).unwrap();
    assert_eq!(result.exit_code, 0, "id succeeds");
    assert!(result.output.contains("uid=0(root)"), "id output");
    let output = run_checked(&server, "uname", Duration::from_secs(10)).unwrap();
    assert!(output.contains("Linux"), "uname output: {output:?}");
    let _server = radio.join().unwrap();
    server.shutdown();
}

#[test]
fn run_checked_fails_on_a_nonzero_exit_code() {
    let server = Arc::new(server());
    let port = server.port();
    let radio = {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let (status, body) = get(port, "/cmd");
            assert_eq!(status, 200, "GET /cmd succeeds");
            assert_eq!(String::from_utf8(body).unwrap().trim(), "false");
            let (status, _body) = request(port, "POST", "/out", b"failed\n__exit__=2\n");
            assert_eq!(status, 200, "POST /out succeeds");
            server
        })
    };
    let error = run_checked(&server, "false", Duration::from_secs(10)).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("false"),
        "the error names the command: {text}"
    );
    assert!(text.contains("failed"), "the error has the output: {text}");
    let _server = radio.join().unwrap();
    server.shutdown();
}

#[test]
fn quit_ends_the_command_loop() {
    let server = server();
    let (status, _body) = request(server.port(), "POST", "/out", b"ok\n__exit__=0\n");
    assert_eq!(status, 200, "an unsolicited /out is accepted");
    server.quit();
    let (status, body) = get(server.port(), "/cmd");
    assert_eq!(status, 200, "GET /cmd after quit succeeds");
    assert_eq!(
        String::from_utf8(body).unwrap().trim(),
        "__quit__",
        "the loop is told to stop"
    );
    server.shutdown();
}

#[test]
fn bundle_files_and_checksums_are_served() {
    let server = server();
    let port = server.port();

    let (status, body) = get(port, "/bundle/dropbear");
    assert_eq!(status, 200, "GET /bundle/dropbear succeeds");
    let expected = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/bundle/dropbear")).unwrap();
    assert_eq!(body, expected, "the embedded dropbear binary");

    let (status, body) = get(port, "/bundle/lib/libcrypt.so.1");
    assert_eq!(status, 200, "GET /bundle/lib/libcrypt.so.1 succeeds");
    let expected = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/bundle/lib/libcrypt.so.1"
    ))
    .unwrap();
    assert_eq!(body, expected, "the embedded libcrypt");

    let (status, body) = get(port, "/bundle/SHA256SUMS");
    assert_eq!(status, 200, "GET /bundle/SHA256SUMS succeeds");
    let text = String::from_utf8(body).unwrap();
    assert!(
        text.contains(DROPBEAR_SHA256),
        "the checksums name dropbear: {text:?}"
    );
    assert!(
        text.contains("lib/libcrypt.so.1"),
        "the checksums list the libraries"
    );

    let (status, _body) = get(port, "/bundle/no-such-file");
    assert_eq!(status, 404, "an unknown bundle path is 404");
    server.shutdown();
}

#[test]
fn authorized_keys_and_generated_files_are_served() {
    let server = server();
    let port = server.port();

    let (status, body) = get(port, "/authorized_keys");
    assert_eq!(status, 200, "GET /authorized_keys succeeds");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        PUBLIC_KEY,
        "the public key is served"
    );

    let (status, body) = get(port, "/files/dropbear.service");
    assert_eq!(status, 200, "GET /files/dropbear.service succeeds");
    let unit = String::from_utf8(body).unwrap();
    assert!(
        unit.contains("ExecStart=/etc/dropbear/dropbear -F -R -p 22"),
        "the unit starts dropbear on port 22: {unit:?}"
    );
    assert!(
        unit.contains("Environment=LD_LIBRARY_PATH=/etc/dropbear/lib"),
        "the unit sets the library path"
    );

    let (status, body) = get(port, "/files/10-dropbear.conf");
    assert_eq!(status, 200, "GET /files/10-dropbear.conf succeeds");
    let dropin = String::from_utf8(body).unwrap();
    assert!(
        dropin.contains("ExecStopPost=/bin/systemctl start dropbear.service"),
        "the drop-in starts dropbear after WLAN stops: {dropin:?}"
    );

    let (status, body) = get(port, "/files/armhf.conf");
    assert_eq!(status, 200, "GET /files/armhf.conf succeeds");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "/etc/dropbear/lib\n",
        "armhf.conf content"
    );

    let (status, _body) = get(port, "/files/no-such-file");
    assert_eq!(status, 404, "an unknown generated file is 404");
    server.shutdown();
}

#[test]
fn set_file_replaces_a_generated_file() {
    let server = server();
    let port = server.port();
    server.set_file(
        "passwd",
        b"root:x:0:0:root:/etc/dropbear/home:/bin/sh\n".to_vec(),
    );
    let (status, body) = get(port, "/files/passwd");
    assert_eq!(status, 200, "GET /files/passwd succeeds");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "root:x:0:0:root:/etc/dropbear/home:/bin/sh\n",
        "the set file is served"
    );
    server.shutdown();
}

#[test]
fn manifest_json_lists_the_bundle() {
    let server = server();
    let (status, body) = get(server.port(), "/manifest.json");
    assert_eq!(status, 200, "GET /manifest.json succeeds");
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let text = value.to_string();
    assert!(
        text.contains("dropbear"),
        "the manifest names dropbear: {text}"
    );
    assert!(
        text.contains(DROPBEAR_SHA256),
        "the manifest has the dropbear hash"
    );
    server.shutdown();
}

#[test]
fn shutdown_ends_pending_requests_and_closes_the_listener() {
    let server = server();
    let port = server.port();
    let pending = thread::spawn(move || get(port, "/cmd"));
    thread::sleep(Duration::from_millis(100));
    server.shutdown();
    server.shutdown();
    let (status, body) = pending.join().unwrap();
    assert_eq!(status, 200, "the pending /cmd request is answered");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "__quit__\n",
        "the pending /cmd request gets the quit marker"
    );
    drop(server);
    let address = format!("127.0.0.1:{port}").parse().unwrap();
    let mut closed = false;
    for _ in 0..50 {
        if TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err() {
            closed = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(closed, "the listener is closed after shutdown");
}

#[test]
fn verbose_logging_records_http_requests() {
    let server = server();
    server.set_verbose(true);
    let (status, _body) = get(server.port(), "/x");
    assert_eq!(status, 200, "GET /x succeeds");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut log = server.request_log();
    while log.is_empty() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
        log = server.request_log();
    }
    assert_eq!(log.len(), 1, "one request is logged: {log:?}");
    assert!(
        log[0].contains("GET /x") && log[0].contains("127.0.0.1") && log[0].contains("200"),
        "the log names method, path, peer and status: {log:?}"
    );
    server.shutdown();
}

#[test]
fn command_script_embeds_the_base_url_and_loop_limit() {
    let script = command_script("http://192.168.1.10:8000", 300);
    assert!(
        script.starts_with("#!/bin/sh\n"),
        "the script has a shell header"
    );
    assert!(
        script.contains("base=http://192.168.1.10:8000"),
        "the base URL is embedded"
    );
    assert!(script.contains("-lt 300"), "the loop limit is embedded");
    assert!(script.contains("__quit__"), "the script stops on __quit__");
    assert!(
        script.contains("--post-file"),
        "the script uploads with --post-file"
    );
}

#[test]
fn parse_exit_marker_reads_the_output_and_status() {
    let (output, code) = parse_exit_marker("hello\n__exit__=0\n");
    assert_eq!(code, Some(0), "exit code 0");
    assert!(output.contains("hello"), "the output is kept: {output:?}");
    assert!(
        !output.contains("__exit__"),
        "the marker is removed from the output: {output:?}"
    );

    let (output, code) = parse_exit_marker("bad\n__exit__=7\n");
    assert_eq!(code, Some(7), "exit code 7");
    assert!(output.contains("bad"), "the output is kept: {output:?}");

    let (output, code) = parse_exit_marker("no marker here\n");
    assert_eq!(code, None, "no marker means no exit code");
    assert!(
        output.contains("no marker here"),
        "the output is kept without a marker: {output:?}"
    );
}
