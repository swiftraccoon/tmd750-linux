//! Tests for the `tmd750-linux` command line.

use clap as _;
use cli_console as _;
use kenwood_tmd750 as _;
use rand_core as _;
use serde as _;
use serde_json as _;
use sha2 as _;
use ssh_key as _;
use thiserror as _;
use time as _;
use tiny_http as _;
use tmd750_emu as _;
use tmd750_fw as _;
use tmd750_linux as _;
use tmd750_panel as _;
use tokio as _;
use toml as _;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

#[expect(clippy::unwrap_used, reason = "the test binary is built by cargo")]
fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tmd750-linux"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Remove every `TMD750_LINUX_*` variable from a child command.
fn clear_tmd_env(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("TMD750_LINUX_") {
            let _ = command.env_remove(key);
        }
    }
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        stdout(output),
        stderr(output)
    );
}

#[test]
fn help_lists_the_subcommands() {
    let output = run(&["--help"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("Usage"), "usage line: {text}");
    for command in ["install", "status", "uninstall", "restore-url", "config"] {
        assert!(text.contains(command), "help lists {command}: {text}");
    }
    assert!(text.contains("--config"), "help lists --config: {text}");
    assert!(text.contains("--verbose"), "help lists --verbose: {text}");
}

#[test]
fn version_prints_the_package_version() {
    let output = run(&["--version"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("tmd750-linux"),
        "version names the binary: {text}"
    );
    assert!(
        text.contains(env!("CARGO_PKG_VERSION")),
        "version is the package version: {text}"
    );
}

#[test]
fn print_default_contains_the_config_keys_and_defaults() {
    let output = run(&["config", "--print-default"]);
    assert_success(&output);
    let text = stdout(&output);
    for key in [
        "port",
        "laptop_ip",
        "radio_ip",
        "identity",
        "probe_url",
        "http_port",
        "ssh_port",
        "state_dir",
        "timeout_seconds",
        "verify_reboot",
        "restore_url",
        "host_key",
        "callsign",
        "gateway_callsign",
        "repeater_server",
        "wlan_ssid",
        "wlan_password",
        "wlan_security",
        "verbose",
    ] {
        assert!(text.contains(key), "the default config names {key}: {text}");
    }
    for default in [
        "22",
        "120",
        "generate",
        "true",
        "false",
        "0",
        "wpa2-wpa3",
        "dstargateway.org",
    ] {
        assert!(
            text.contains(default),
            "the default config shows {default}: {text}"
        );
    }
    assert!(
        text.contains("tmd750-linux_ed25519"),
        "the default identity is shown: {text}"
    );
}

#[test]
fn print_default_does_not_read_the_config_file() {
    let temporary = tempfile::tempdir().unwrap();
    let missing = temporary.path().join("missing.toml");
    let output = run(&[
        "--config",
        missing.to_str().unwrap(),
        "config",
        "--print-default",
    ]);
    assert_success(&output);
    assert!(
        stdout(&output).contains("ssh_port"),
        "the default config is printed"
    );
}

#[test]
fn init_writes_the_config_file_and_refuses_to_overwrite() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("nested/config.toml");
    let path_text = path.to_str().unwrap();

    let first = run(&["--config", path_text, "config", "--init"]);
    assert_success(&first);
    assert!(
        stdout(&first).contains("Wrote configuration:"),
        "init reports the written file: {}",
        stdout(&first)
    );
    assert!(path.is_file(), "the config file exists");
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("ssh_port"), "the file has config keys");
    assert!(
        written.contains("tmd750-linux_ed25519"),
        "the file has the default identity"
    );

    fs::write(&path, "ssh_port = 2222\n").unwrap();
    let second = run(&["--config", path_text, "config", "--init"]);
    assert_success(&second);
    assert!(
        stdout(&second).contains("Configuration already exists:"),
        "init reports the existing file: {}",
        stdout(&second)
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "ssh_port = 2222\n",
        "init does not overwrite the file"
    );
}

#[test]
fn config_prints_the_effective_toml_and_paths() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    let state = temporary.path().join("state");
    let identity = temporary.path().join("id_ed25519");
    let contents = format!(
        "laptop_ip = \"192.168.1.50\"\n\
ssh_port = 2222\n\
timeout_seconds = 30\n\
host_key = \"bundle\"\n\
callsign = \"W1AW   A\"\n\
gateway_callsign = \"W1AW   B\"\n\
repeater_server = \"dstargateway.org\"\n\
wlan_ssid = \"my-network\"\n\
wlan_password = \"secret\"\n\
wlan_security = \"wpa3\"\n\
state_dir = {:?}\n\
identity = {:?}\n",
        state.to_str().unwrap(),
        identity.to_str().unwrap()
    );
    fs::write(&path, contents).unwrap();

    let output = run(&["--config", path.to_str().unwrap(), "config"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("laptop_ip = \"192.168.1.50\""),
        "laptop IP: {text}"
    );
    assert!(text.contains("ssh_port = 2222"), "ssh port: {text}");
    assert!(text.contains("timeout_seconds = 30"), "timeout: {text}");
    assert!(
        text.contains("host_key = \"bundle\""),
        "host key mode: {text}"
    );
    assert!(text.contains("callsign = \"W1AW   A\""), "callsign: {text}");
    assert!(
        text.contains("gateway_callsign = \"W1AW   B\""),
        "gateway callsign: {text}"
    );
    assert!(
        text.contains("repeater_server = \"dstargateway.org\""),
        "repeater server: {text}"
    );
    assert!(
        text.contains("wlan_ssid = \"my-network\""),
        "WLAN SSID: {text}"
    );
    assert!(
        text.contains("wlan_password = \"secret\""),
        "WLAN password: {text}"
    );
    assert!(
        text.contains("wlan_security = \"wpa3\""),
        "WLAN security: {text}"
    );
    assert!(
        text.contains("verify_reboot = true"),
        "reboot default: {text}"
    );
    assert!(
        text.contains("restore_url = true"),
        "restore default: {text}"
    );
    assert!(text.contains("http_port = 0"), "http port default: {text}");
    assert!(
        text.contains(&format!("Config path: {}", path.display())),
        "config path line: {text}"
    );
    assert!(
        text.contains(&format!("State directory: {}", state.display())),
        "state directory line: {text}"
    );
    assert!(
        text.contains(&format!("Identity: {}", identity.display())),
        "identity line: {text}"
    );
}

#[test]
fn config_applies_the_verbose_override() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    fs::write(&path, "verbose = false\n").unwrap();
    let output = run(&["--config", path.to_str().unwrap(), "-v", "config"]);
    assert_success(&output);
    assert!(
        stdout(&output).contains("verbose = true"),
        "the -v override is applied: {}",
        stdout(&output)
    );
}

#[test]
fn config_with_a_missing_explicit_file_fails() {
    let temporary = tempfile::tempdir().unwrap();
    let missing = temporary.path().join("missing.toml");
    let output = run(&["--config", missing.to_str().unwrap(), "config"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a missing explicit config fails"
    );
    assert!(
        stderr(&output).contains("Error"),
        "the error is printed: {}",
        stderr(&output)
    );
}

#[test]
fn install_help_lists_the_options() {
    let output = run(&["install", "--help"]);
    assert_success(&output);
    let text = stdout(&output);
    for option in [
        "--port",
        "--laptop-ip",
        "--radio-ip",
        "--identity",
        "--probe-url",
        "--keep-url",
        "--no-reboot",
        "--timeout",
        "--state-dir",
        "--http-port",
        "--ssh-port",
        "--host-key",
        "--callsign",
        "--gateway-callsign",
        "--repeater-server",
        "--wlan-ssid",
        "--wlan-password",
        "--wlan-security",
        "--check",
        "--verbose",
    ] {
        assert!(text.contains(option), "install help lists {option}: {text}");
    }
}

#[test]
fn other_subcommand_help_lists_their_options() {
    for (command, options) in [
        (
            "status",
            &[
                "--port",
                "--radio-ip",
                "--identity",
                "--ssh-port",
                "--state-dir",
            ][..],
        ),
        (
            "uninstall",
            &[
                "--port",
                "--radio-ip",
                "--identity",
                "--ssh-port",
                "--state-dir",
            ][..],
        ),
        ("restore-url", &["--port", "--state-dir"][..]),
        ("config", &["--init", "--print-default"][..]),
    ] {
        let output = run(&[command, "--help"]);
        assert_success(&output);
        let text = stdout(&output);
        for &option in options {
            assert!(
                text.contains(option),
                "{command} help lists {option}: {text}"
            );
        }
    }
}

#[test]
fn unknown_command_exits_with_a_usage_error() {
    let output = run(&["frobnicate"]);
    assert_eq!(output.status.code(), Some(2), "clap usage error exits 2");
    let text = stderr(&output);
    assert!(
        text.contains("frobnicate") || text.contains("unrecognized"),
        "the error names the command: {text}"
    );
}

#[test]
fn missing_required_value_exits_with_a_usage_error() {
    let output = run(&["install", "--timeout"]);
    assert_eq!(output.status.code(), Some(2), "clap usage error exits 2");
    assert!(
        stderr(&output).contains("--timeout"),
        "the error names the option: {}",
        stderr(&output)
    );
}

#[test]
fn config_init_uses_the_default_path_when_none_is_given() {
    // The default path depends on the platform. Give the process a private
    // home so the test never touches the user's configuration.
    let temporary = tempfile::tempdir().unwrap();
    let home = temporary.path();
    let output = Command::new(env!("CARGO_BIN_EXE_tmd750-linux"))
        .args(["config", "--init"])
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("APPDATA", home.join("appdata"))
        .env("LOCALAPPDATA", home.join("localappdata"))
        .output()
        .unwrap();
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("Wrote configuration:"),
        "init reports the default path: {text}"
    );
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("Wrote configuration:"))
        .map(str::trim)
        .unwrap();
    assert!(
        Path::new(path).is_file(),
        "the default config file exists at {path}"
    );
    assert!(
        Path::new(path).starts_with(home),
        "the default config is under the private home: {path}"
    );
}

#[test]
fn config_output_round_trips_as_a_config_file() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    let state = temporary.path().join("state");
    let identity = temporary.path().join("id_ed25519");
    fs::write(
        &path,
        format!(
            "laptop_ip = \"192.168.1.50\"\nssh_port = 2222\n\
callsign = \"W1AW   A\"\ngateway_callsign = \"W1AW   B\"\n\
repeater_server = \"dstargateway.org\"\nwlan_ssid = \"my-network\"\n\
wlan_password = \"secret\"\nwlan_security = \"wpa2-wpa3\"\n\
state_dir = {:?}\nidentity = {:?}\n",
            state.to_str().unwrap(),
            identity.to_str().unwrap()
        ),
    )
    .unwrap();
    let output = run(&["--config", path.to_str().unwrap(), "config"]);
    assert_success(&output);
    let text = stdout(&output);
    let toml_text = text
        .split("\n\nConfig path:")
        .next()
        .expect("config output has a TOML section");
    let parsed: tmd750_linux::Config = toml::from_str(toml_text).unwrap();
    assert_eq!(parsed.ssh_port, 2222, "round-tripped ssh_port");
    assert_eq!(
        parsed.laptop_ip,
        Some("192.168.1.50".parse().unwrap()),
        "round-tripped laptop_ip"
    );
    assert_eq!(
        parsed.callsign.as_deref(),
        Some("W1AW   A"),
        "round-tripped callsign"
    );
    assert_eq!(
        parsed.gateway_callsign.as_deref(),
        Some("W1AW   B"),
        "round-tripped gateway_callsign"
    );
    assert_eq!(
        parsed.repeater_server.as_deref(),
        Some("dstargateway.org"),
        "round-tripped repeater_server"
    );
    assert_eq!(
        parsed.wlan_ssid.as_deref(),
        Some("my-network"),
        "round-tripped wlan_ssid"
    );
    assert_eq!(
        parsed.wlan_password.as_deref(),
        Some("secret"),
        "round-tripped wlan_password"
    );
    assert_eq!(
        parsed.wlan_security,
        Some(tmd750_linux::config::WlanSecurity::Wpa2Wpa3),
        "round-tripped wlan_security"
    );
}

#[test]
fn config_applies_the_new_environment_overrides() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("config.toml");
    fs::write(&path, "").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_tmd750-linux"))
        .args(["--config", path.to_str().unwrap(), "config"])
        .env("TMD750_LINUX_CALLSIGN", "W1AW   A")
        .env("TMD750_LINUX_GATEWAY_CALLSIGN", "W1AW   B")
        .env("TMD750_LINUX_REPEATER_SERVER", "dstargateway.org")
        .env("TMD750_LINUX_WLAN_SSID", "my-network")
        .env("TMD750_LINUX_WLAN_PASSWORD", " secret ")
        .env("TMD750_LINUX_WLAN_SECURITY", "WPA3")
        .output()
        .unwrap();
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("callsign = \"W1AW   A\""), "callsign: {text}");
    assert!(
        text.contains("gateway_callsign = \"W1AW   B\""),
        "gateway callsign: {text}"
    );
    assert!(
        text.contains("repeater_server = \"dstargateway.org\""),
        "repeater server: {text}"
    );
    assert!(
        text.contains("wlan_ssid = \"my-network\""),
        "WLAN SSID: {text}"
    );
    assert!(
        text.contains("wlan_password = \" secret \""),
        "WLAN password preserves whitespace: {text}"
    );
    assert!(
        text.contains("wlan_security = \"wpa3\""),
        "WLAN security is case-insensitive: {text}"
    );
}

#[test]
fn config_init_rejects_a_directory_and_conflicting_flags() {
    let temporary = tempfile::tempdir().unwrap();
    let directory = temporary.path().join("config-dir");
    fs::create_dir(&directory).unwrap();
    let output = run(&["--config", directory.to_str().unwrap(), "config", "--init"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a directory config path fails"
    );
    assert!(
        stderr(&output).contains("not a file"),
        "the error says the path is not a file: {}",
        stderr(&output)
    );

    let output = run(&["config", "--init", "--print-default"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "conflicting config flags are a usage error"
    );
}

/// The state of an install whose URL is back and whose files are removed.
const RESTORED_STATE: &str = r#"{
    "version": 2,
    "installed_at": "20261225T170304Z",
    "radio": {
        "model": "TM-D750", "firmware": "1.03", "radio_type": "K,2,1", "ip": null, "mac": null
    },
    "key_path": "/tmp/key",
    "ssh_port": 22,
    "public_key": "ssh-ed25519 AAAA",
    "url": {
        "profile": "PM Off", "number": 1, "original": "https://example.com/", "payload": null
    },
    "backup_files": [],
    "installed_files": [],
    "p19_backup_dir": null,
    "original_passwd": null,
    "added_files": [],
    "host_key_fingerprint": null
}"#;

#[test]
fn restore_url_and_uninstall_need_no_radio_when_the_url_is_back() {
    let temporary = tempfile::tempdir().unwrap();
    let path = |name: &str| temporary.path().join(name).display().to_string();
    fs::write(path("config.toml"), "").unwrap();
    fs::write(path("state.json"), RESTORED_STATE).unwrap();
    for command in ["restore-url", "uninstall"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tmd750-linux"));
        let _ = child
            .args(["--config", &path("config.toml"), command])
            .args(["--state-dir", &path("")])
            // Were it to look for a radio, it would fail at this port.
            .args(["--port", &path("no-port")]);
        clear_tmd_env(&mut child);
        let output = child.output().unwrap();
        assert_success(&output);
        let text = stdout(&output);
        assert!(
            text.contains("back in the radio already"),
            "{command} says why: {text}"
        );
    }
}

#[test]
fn restore_url_ignores_unrelated_invalid_environment_values() {
    let temporary = tempfile::tempdir().unwrap();
    let state = temporary.path().join("state");
    let config = temporary.path().join("config.toml");
    fs::write(&config, "").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tmd750-linux"));
    let _ = child.args([
        "--config",
        config.to_str().unwrap(),
        "restore-url",
        "--state-dir",
        state.to_str().unwrap(),
    ]);
    clear_tmd_env(&mut child);
    let _ = child
        .env("TMD750_LINUX_SSH_PORT", "not-a-port")
        .env("TMD750_LINUX_TIMEOUT_SECONDS", "not-a-number");
    let output = child.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "restore-url fails on the missing state file"
    );
    let text = stderr(&output);
    assert!(
        text.contains("state file not found"),
        "the state error is reported: {text}"
    );
    assert!(
        !text.contains("TMD750_LINUX_SSH_PORT"),
        "the unrelated SSH port variable is ignored: {text}"
    );
}
