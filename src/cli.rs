//! Command-line arguments and the dispatch of the subcommands.
//!
//! [`Cli`] is the clap parser of `tmd750-linux`. [`run`] loads the
//! configuration, applies the command-line overrides and runs the selected
//! command: `install`, `status`, `uninstall`, `restore-url` or `config`.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write as _};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand, ValueEnum};
use cli_console::{Exit, aeprintln, aprintln};

use crate::config::{
    Config, ConfigOverrides, HostKeyMode, ResolvedConfig, WlanSecurity, default_config_path,
};
use crate::error::{Error, Result};
use crate::install::{self, InstallReport};
use crate::state;
use crate::stop::Stop;

/// The command line of `tmd750-linux`.
#[derive(Debug, Parser)]
#[command(
    name = "tmd750-linux",
    version,
    about = "Persistent SSH access to the Linux system in the Kenwood TM-D750 operation panel",
    long_about = "Persistent SSH access to the Linux system in the Kenwood TM-D750 operation panel.\n\n\
The install command finds the radio on USB, installs Dropbear and an SSH key on the \
persistent p19 overlay, restores the reflector hosts URL, and verifies SSH \
access before and after a reboot. The exit code is 0 for success, 1 for a \
failure and 2 for a wrong command line. An install that works also exits with 1 \
while the original URL is not back or the reboot is not verified. After Ctrl-C it \
is 130, after SIGTERM 143 and after SIGHUP 129."
)]
pub struct Cli {
    /// Path to the configuration file.
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Print HTTP requests and commands.
    #[arg(short = 'v', long, global = true)]
    verbose: bool,
    /// The command to run.
    #[command(subcommand)]
    command: Action,
}

/// The subcommand selected on the command line.
#[derive(Debug, Subcommand)]
enum Action {
    /// Install Dropbear and the SSH key on the radio, then verify SSH.
    Install(InstallArgs),
    /// Show the radio identity, URL state, key and SSH status.
    Status(StatusArgs),
    /// Remove Dropbear and its files from the radio and restore the URL.
    Uninstall(UninstallArgs),
    /// Restore the original reflector hosts URL in the radio.
    RestoreUrl(RestoreUrlArgs),
    /// Print the effective configuration, or write or print the default file.
    Config(ConfigArgs),
}

/// Arguments of `install`.
#[derive(Debug, Args)]
struct InstallArgs {
    /// USB serial port of the radio; the main unit is preferred by default.
    #[arg(long, value_name = "PATH")]
    port: Option<String>,
    /// IPv4 address of this computer that the radio can reach.
    #[arg(long, value_name = "IP")]
    laptop_ip: Option<Ipv4Addr>,
    /// IPv4 address of the radio for SSH; used for install verification, status, and uninstall.
    #[arg(long, value_name = "IP")]
    radio_ip: Option<Ipv4Addr>,
    /// SSH private key to use and install; generated if missing.
    #[arg(long, value_name = "PATH")]
    identity: Option<PathBuf>,
    /// First URL in the injected payload.
    #[arg(long, value_name = "URL")]
    probe_url: Option<String>,
    /// Local HTTP port of the laptop server; 0 selects an ephemeral port.
    #[arg(long, value_name = "PORT")]
    http_port: Option<u16>,
    /// SSH port of the Dropbear server on the radio.
    #[arg(long, value_name = "PORT")]
    ssh_port: Option<u16>,
    /// Directory for the state file, backups and known hosts.
    #[arg(long, value_name = "PATH")]
    state_dir: Option<PathBuf>,
    /// Seconds to wait for the radio, HTTP request, and SSH checks.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// Skip the final reboot verification.
    #[arg(long)]
    no_reboot: bool,
    /// Leave the injected URL in the radio instead of restoring it.
    #[arg(long)]
    keep_url: bool,
    /// How the radio's SSH host key is provided.
    #[arg(long, value_enum, ignore_case = true, value_name = "MODE")]
    host_key: Option<HostKeyArg>,
    /// Radio callsign written to the radio.
    #[arg(long, value_name = "CALLSIGN")]
    callsign: Option<String>,
    /// Gateway callsign written to the radio.
    #[arg(long, value_name = "CALLSIGN")]
    gateway_callsign: Option<String>,
    /// Repeater server hostname written to the radio.
    #[arg(long, value_name = "HOST")]
    repeater_server: Option<String>,
    /// WLAN SSID written to the radio's access point list.
    #[arg(long, value_name = "SSID")]
    wlan_ssid: Option<String>,
    /// WLAN password written to the radio's access point list.
    #[arg(long, value_name = "PASSWORD")]
    wlan_password: Option<String>,
    /// WLAN security mode written to the radio's access point list.
    #[arg(long, value_enum, ignore_case = true, value_name = "MODE")]
    wlan_security: Option<WlanSecurityArg>,
    /// Print the planned settings changes and blockers, and make none of them.
    #[arg(long)]
    check: bool,
}

/// Arguments of `status`.
#[derive(Debug, Args)]
struct StatusArgs {
    /// USB serial port of the radio; the main unit is preferred by default.
    #[arg(long, value_name = "PATH")]
    port: Option<String>,
    /// IPv4 address of the radio for SSH.
    #[arg(long, value_name = "IP")]
    radio_ip: Option<Ipv4Addr>,
    /// SSH private key to use for the SSH check.
    #[arg(long, value_name = "PATH")]
    identity: Option<PathBuf>,
    /// SSH port of the Dropbear server on the radio.
    #[arg(long, value_name = "PORT")]
    ssh_port: Option<u16>,
    /// Directory for the state file, backups and known hosts.
    #[arg(long, value_name = "PATH")]
    state_dir: Option<PathBuf>,
}

/// Arguments of `uninstall`.
#[derive(Debug, Args)]
struct UninstallArgs {
    /// USB serial port of the radio; the main unit is preferred by default.
    #[arg(long, value_name = "PATH")]
    port: Option<String>,
    /// IPv4 address of the radio for SSH.
    #[arg(long, value_name = "IP")]
    radio_ip: Option<Ipv4Addr>,
    /// SSH private key to use for the SSH cleanup.
    #[arg(long, value_name = "PATH")]
    identity: Option<PathBuf>,
    /// SSH port of the Dropbear server on the radio.
    #[arg(long, value_name = "PORT")]
    ssh_port: Option<u16>,
    /// Directory for the state file, backups and known hosts.
    #[arg(long, value_name = "PATH")]
    state_dir: Option<PathBuf>,
}

/// Arguments of `restore-url`.
#[derive(Debug, Args)]
struct RestoreUrlArgs {
    /// USB serial port of the radio; the main unit is preferred by default.
    #[arg(long, value_name = "PATH")]
    port: Option<String>,
    /// Directory for the state file and backups.
    #[arg(long, value_name = "PATH")]
    state_dir: Option<PathBuf>,
}

/// Arguments of `config`.
#[derive(Debug, Args)]
struct ConfigArgs {
    /// Write the example configuration to the config path if it is missing.
    #[arg(long, conflicts_with = "print_default")]
    init: bool,
    /// Print the example configuration and exit.
    #[arg(long)]
    print_default: bool,
}

/// The `--host-key` values on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum HostKeyArg {
    /// Let Dropbear generate a unique host key on first start.
    Generate,
    /// Keep the host key from the embedded bundle.
    Bundle,
}

impl From<HostKeyArg> for HostKeyMode {
    fn from(value: HostKeyArg) -> Self {
        match value {
            HostKeyArg::Generate => Self::Generate,
            HostKeyArg::Bundle => Self::Bundle,
        }
    }
}

/// The `--wlan-security` values on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum WlanSecurityArg {
    /// WPA2 with a pre-shared key.
    Wpa2,
    /// WPA2/WPA3 mixed mode with a pre-shared key.
    Wpa2Wpa3,
    /// WPA3 with a pre-shared key.
    Wpa3,
    /// Open network without a password.
    Open,
}

impl From<WlanSecurityArg> for WlanSecurity {
    fn from(value: WlanSecurityArg) -> Self {
        match value {
            WlanSecurityArg::Wpa2 => Self::Wpa2,
            WlanSecurityArg::Wpa2Wpa3 => Self::Wpa2Wpa3,
            WlanSecurityArg::Wpa3 => Self::Wpa3,
            WlanSecurityArg::Open => Self::Open,
        }
    }
}

impl InstallArgs {
    /// The configuration overrides of these arguments.
    fn overrides(&self, verbose: bool) -> ConfigOverrides {
        ConfigOverrides {
            port: self.port.clone(),
            laptop_ip: self.laptop_ip,
            radio_ip: self.radio_ip,
            identity: self.identity.clone(),
            probe_url: self.probe_url.clone(),
            http_port: self.http_port,
            ssh_port: self.ssh_port,
            state_dir: self.state_dir.clone(),
            timeout_seconds: self.timeout,
            verify_reboot: self.no_reboot.then_some(false),
            restore_url: self.keep_url.then_some(false),
            host_key: self.host_key.map(HostKeyMode::from),
            callsign: self.callsign.clone(),
            gateway_callsign: self.gateway_callsign.clone(),
            repeater_server: self.repeater_server.clone(),
            wlan_ssid: self.wlan_ssid.clone(),
            wlan_password: self.wlan_password.clone(),
            wlan_security: self.wlan_security.map(WlanSecurity::from),
            verbose: verbose.then_some(true),
        }
    }
}

impl StatusArgs {
    /// The configuration overrides of these arguments.
    fn overrides(&self, verbose: bool) -> ConfigOverrides {
        ConfigOverrides {
            port: self.port.clone(),
            radio_ip: self.radio_ip,
            identity: self.identity.clone(),
            ssh_port: self.ssh_port,
            state_dir: self.state_dir.clone(),
            ..no_overrides(verbose)
        }
    }
}

impl UninstallArgs {
    /// The configuration overrides of these arguments.
    fn overrides(&self, verbose: bool) -> ConfigOverrides {
        ConfigOverrides {
            port: self.port.clone(),
            radio_ip: self.radio_ip,
            identity: self.identity.clone(),
            ssh_port: self.ssh_port,
            state_dir: self.state_dir.clone(),
            ..no_overrides(verbose)
        }
    }
}

impl RestoreUrlArgs {
    /// The configuration overrides of these arguments.
    fn overrides(&self, verbose: bool) -> ConfigOverrides {
        ConfigOverrides {
            port: self.port.clone(),
            state_dir: self.state_dir.clone(),
            ..no_overrides(verbose)
        }
    }
}

/// Overrides that only carry the global verbose flag.
fn no_overrides(verbose: bool) -> ConfigOverrides {
    ConfigOverrides {
        verbose: verbose.then_some(true),
        ..ConfigOverrides::default()
    }
}

/// Which environment variables a command reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnvScope {
    /// Every setting.
    All,
    /// The settings used by `status` and `uninstall`.
    Status,
    /// The settings used by `restore-url`.
    RestoreUrl,
}

impl EnvScope {
    /// Whether this scope reads the USB port variable.
    const fn port(self) -> bool {
        matches!(self, Self::All | Self::Status | Self::RestoreUrl)
    }

    /// Whether this scope reads the radio IP variable.
    const fn radio_ip(self) -> bool {
        matches!(self, Self::All | Self::Status)
    }

    /// Whether this scope reads the identity variable.
    const fn identity(self) -> bool {
        matches!(self, Self::All | Self::Status)
    }

    /// Whether this scope reads the SSH port variable.
    const fn ssh_port(self) -> bool {
        matches!(self, Self::All | Self::Status)
    }

    /// Whether this scope reads the state directory variable.
    const fn state_dir(self) -> bool {
        matches!(self, Self::All | Self::Status | Self::RestoreUrl)
    }

    /// Whether this scope reads install-only variables.
    const fn all(self) -> bool {
        matches!(self, Self::All)
    }
}

/// Run the command selected on the command line, until `stop` ends it.
///
/// # Errors
///
/// Returns an error when the configuration cannot be loaded or resolved, when
/// a command fails, or when the output cannot be written.
pub async fn run(cli: Cli, stop: &Stop) -> Result<Exit> {
    match run_command(cli, stop).await {
        Err(Error::Stopped(signal)) => {
            aeprintln!("Stopped ({signal})");
            Ok(Exit::Signal(signal))
        }
        result => result,
    }
}

/// Run the command selected on the command line.
async fn run_command(cli: Cli, stop: &Stop) -> Result<Exit> {
    let Cli {
        config,
        verbose,
        command,
    } = cli;
    match command {
        Action::Config(args) => run_config(config, verbose, &args),
        Action::Install(args) => {
            let resolved = resolve(config.as_deref(), args.overrides(verbose), EnvScope::All)?;
            if args.check {
                let plan = install::check(&resolved, stop).await?;
                if plan.is_ready() {
                    aprintln!("Ready to install.");
                    Ok(Exit::Success)
                } else {
                    Ok(Exit::Failure)
                }
            } else {
                let report = install::install(&resolved, stop).await?;
                Ok(install_exit_code(&resolved, &report))
            }
        }
        Action::Status(args) => {
            let resolved = resolve(config.as_deref(), args.overrides(verbose), EnvScope::Status)?;
            let report = install::status(&resolved, stop).await?;
            Ok(status_exit_code(report.radio.is_some(), report.ssh_ok))
        }
        Action::Uninstall(args) => {
            let resolved = resolve(config.as_deref(), args.overrides(verbose), EnvScope::Status)?;
            let _report = install::uninstall(&resolved, stop).await?;
            Ok(Exit::Success)
        }
        Action::RestoreUrl(args) => {
            let resolved = resolve(
                config.as_deref(),
                args.overrides(verbose),
                EnvScope::RestoreUrl,
            )?;
            let _report = install::restore_url(&resolved, stop).await?;
            Ok(Exit::Success)
        }
    }
}

/// The exit code of an `install` after which SSH works: success only when nothing
/// that the user wanted is left to do.
const fn install_exit_code(config: &ResolvedConfig, report: &InstallReport) -> Exit {
    let is_url_left = config.restore_url && !report.url_restored;
    let is_reboot_left = config.verify_reboot && !report.verified_reboot;
    if is_url_left || is_reboot_left {
        Exit::Failure
    } else {
        Exit::Success
    }
}

/// The exit code of `status`: success only when the radio and SSH answered.
const fn status_exit_code(radio_present: bool, ssh_ok: bool) -> Exit {
    if radio_present && ssh_ok {
        Exit::Success
    } else {
        Exit::Failure
    }
}

/// Load the configuration, apply the overrides and resolve the paths.
///
/// The precedence is command line, then `TMD750_LINUX_*` environment
/// variables, then the configuration file, then the defaults. Environment
/// values are parsed only for settings the command uses and only when the
/// command line did not set the setting.
fn resolve(
    path: Option<&Path>,
    cli_overrides: ConfigOverrides,
    scope: EnvScope,
) -> Result<ResolvedConfig> {
    let loaded = Config::load(path)?;
    let overrides = merge_overrides(env_overrides_for(scope, &cli_overrides)?, cli_overrides);
    loaded.resolve(&overrides)
}

/// Read the `TMD750_LINUX_*` environment overrides for a command scope.
fn env_overrides_for(scope: EnvScope, cli: &ConfigOverrides) -> Result<ConfigOverrides> {
    let get = |name: &str| -> Result<Option<String>> {
        match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(Error::Config(format!("{name} is not valid Unicode")))
            }
        }
    };
    env_overrides_with(&get, scope, cli)
}

/// Read the `TMD750_LINUX_*` overrides from `get` for every setting.
#[cfg(test)]
fn env_overrides_from(get: &dyn Fn(&str) -> Option<String>) -> Result<ConfigOverrides> {
    let get_result = |name: &str| -> Result<Option<String>> { Ok(get(name)) };
    env_overrides_with(&get_result, EnvScope::All, &ConfigOverrides::default())
}

/// Read the `TMD750_LINUX_*` overrides from `get` for a scope and CLI overrides.
#[expect(
    clippy::too_many_lines,
    reason = "one field per environment variable keeps the precedence and scope rules together"
)]
fn env_overrides_with(
    get: &dyn Fn(&str) -> Result<Option<String>>,
    scope: EnvScope,
    cli: &ConfigOverrides,
) -> Result<ConfigOverrides> {
    let raw =
        |name: &str| -> Result<Option<String>> { Ok(get(name)?.filter(|value| !value.is_empty())) };
    let trimmed = |name: &str| -> Result<Option<String>> {
        Ok(get(name)?
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()))
    };
    let ipv4 = |name: &str| -> Result<Option<Ipv4Addr>> {
        trimmed(name)?
            .map(|text| parse_env_ipv4(name, &text))
            .transpose()
    };
    let u16_value = |name: &str| -> Result<Option<u16>> {
        trimmed(name)?
            .map(|text| parse_env_u16(name, &text))
            .transpose()
    };
    let u64_value = |name: &str| -> Result<Option<u64>> {
        trimmed(name)?
            .map(|text| parse_env_u64(name, &text))
            .transpose()
    };
    let bool_value = |name: &str| -> Result<Option<bool>> {
        trimmed(name)?
            .map(|text| parse_env_bool(name, &text))
            .transpose()
    };
    let host_key = |name: &str| -> Result<Option<HostKeyMode>> {
        trimmed(name)?
            .map(|text| parse_env_host_key(name, &text))
            .transpose()
    };
    let wlan_security = |name: &str| -> Result<Option<WlanSecurity>> {
        trimmed(name)?
            .map(|text| parse_env_wlan_security(name, &text))
            .transpose()
    };
    Ok(ConfigOverrides {
        port: if scope.port() && cli.port.is_none() {
            raw("TMD750_LINUX_PORT")?
        } else {
            None
        },
        laptop_ip: if scope.all() && cli.laptop_ip.is_none() {
            ipv4("TMD750_LINUX_LAPTOP_IP")?
        } else {
            None
        },
        radio_ip: if scope.radio_ip() && cli.radio_ip.is_none() {
            ipv4("TMD750_LINUX_RADIO_IP")?
        } else {
            None
        },
        identity: if scope.identity() && cli.identity.is_none() {
            raw("TMD750_LINUX_IDENTITY")?.map(PathBuf::from)
        } else {
            None
        },
        probe_url: if scope.all() && cli.probe_url.is_none() {
            raw("TMD750_LINUX_PROBE_URL")?
        } else {
            None
        },
        http_port: if scope.all() && cli.http_port.is_none() {
            u16_value("TMD750_LINUX_HTTP_PORT")?
        } else {
            None
        },
        ssh_port: if scope.ssh_port() && cli.ssh_port.is_none() {
            u16_value("TMD750_LINUX_SSH_PORT")?
        } else {
            None
        },
        state_dir: if scope.state_dir() && cli.state_dir.is_none() {
            raw("TMD750_LINUX_STATE_DIR")?.map(PathBuf::from)
        } else {
            None
        },
        timeout_seconds: if scope.all() && cli.timeout_seconds.is_none() {
            u64_value("TMD750_LINUX_TIMEOUT_SECONDS")?
        } else {
            None
        },
        verify_reboot: if scope.all() && cli.verify_reboot.is_none() {
            bool_value("TMD750_LINUX_VERIFY_REBOOT")?
        } else {
            None
        },
        restore_url: if scope.all() && cli.restore_url.is_none() {
            bool_value("TMD750_LINUX_RESTORE_URL")?
        } else {
            None
        },
        host_key: if scope.all() && cli.host_key.is_none() {
            host_key("TMD750_LINUX_HOST_KEY")?
        } else {
            None
        },
        callsign: if scope.all() && cli.callsign.is_none() {
            raw("TMD750_LINUX_CALLSIGN")?
        } else {
            None
        },
        gateway_callsign: if scope.all() && cli.gateway_callsign.is_none() {
            raw("TMD750_LINUX_GATEWAY_CALLSIGN")?
        } else {
            None
        },
        repeater_server: if scope.all() && cli.repeater_server.is_none() {
            raw("TMD750_LINUX_REPEATER_SERVER")?
        } else {
            None
        },
        wlan_ssid: if scope.all() && cli.wlan_ssid.is_none() {
            raw("TMD750_LINUX_WLAN_SSID")?
        } else {
            None
        },
        wlan_password: if scope.all() && cli.wlan_password.is_none() {
            raw("TMD750_LINUX_WLAN_PASSWORD")?
        } else {
            None
        },
        wlan_security: if scope.all() && cli.wlan_security.is_none() {
            wlan_security("TMD750_LINUX_WLAN_SECURITY")?
        } else {
            None
        },
        verbose: if cli.verbose.is_none() {
            bool_value("TMD750_LINUX_VERBOSE")?
        } else {
            None
        },
    })
}

/// Merge environment and command-line overrides; the command line wins.
fn merge_overrides(env: ConfigOverrides, cli: ConfigOverrides) -> ConfigOverrides {
    ConfigOverrides {
        port: cli.port.or(env.port),
        laptop_ip: cli.laptop_ip.or(env.laptop_ip),
        radio_ip: cli.radio_ip.or(env.radio_ip),
        identity: cli.identity.or(env.identity),
        probe_url: cli.probe_url.or(env.probe_url),
        http_port: cli.http_port.or(env.http_port),
        ssh_port: cli.ssh_port.or(env.ssh_port),
        state_dir: cli.state_dir.or(env.state_dir),
        timeout_seconds: cli.timeout_seconds.or(env.timeout_seconds),
        verify_reboot: cli.verify_reboot.or(env.verify_reboot),
        restore_url: cli.restore_url.or(env.restore_url),
        host_key: cli.host_key.or(env.host_key),
        callsign: cli.callsign.or(env.callsign),
        gateway_callsign: cli.gateway_callsign.or(env.gateway_callsign),
        repeater_server: cli.repeater_server.or(env.repeater_server),
        wlan_ssid: cli.wlan_ssid.or(env.wlan_ssid),
        wlan_password: cli.wlan_password.or(env.wlan_password),
        wlan_security: cli.wlan_security.or(env.wlan_security),
        verbose: cli.verbose.or(env.verbose),
    }
}

/// Parse an IPv4 address from an environment variable.
fn parse_env_ipv4(name: &str, value: &str) -> Result<Ipv4Addr> {
    value
        .parse()
        .map_err(|_| Error::Config(format!("{name} must be an IPv4 address, got {value:?}")))
}

/// Parse a `u16` from an environment variable.
fn parse_env_u16(name: &str, value: &str) -> Result<u16> {
    value
        .parse()
        .map_err(|_| Error::Config(format!("{name} must be a port number, got {value:?}")))
}

/// Parse a `u64` from an environment variable.
fn parse_env_u64(name: &str, value: &str) -> Result<u64> {
    value
        .parse()
        .map_err(|_| Error::Config(format!("{name} must be a number, got {value:?}")))
}

/// Parse a boolean from an environment variable.
fn parse_env_bool(name: &str, value: &str) -> Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(Error::Config(format!(
            "{name} must be true or false (or 1/0, yes/no, on/off), got {value:?}"
        ))),
    }
}

/// Parse a host key mode from an environment variable.
fn parse_env_host_key(name: &str, value: &str) -> Result<HostKeyMode> {
    match value.to_ascii_lowercase().as_str() {
        "generate" => Ok(HostKeyMode::Generate),
        "bundle" => Ok(HostKeyMode::Bundle),
        _ => Err(Error::Config(format!(
            "{name} must be generate or bundle, got {value:?}"
        ))),
    }
}

/// Parse a WLAN security mode from an environment variable.
fn parse_env_wlan_security(name: &str, value: &str) -> Result<WlanSecurity> {
    match value.to_ascii_lowercase().as_str() {
        "wpa2" => Ok(WlanSecurity::Wpa2),
        "wpa2-wpa3" => Ok(WlanSecurity::Wpa2Wpa3),
        "wpa3" => Ok(WlanSecurity::Wpa3),
        "open" => Ok(WlanSecurity::Open),
        _ => Err(Error::Config(format!(
            "{name} must be wpa2, wpa2-wpa3, wpa3, or open, got {value:?}"
        ))),
    }
}

/// Run the `config` command.
fn run_config(path: Option<PathBuf>, verbose: bool, args: &ConfigArgs) -> Result<Exit> {
    if args.print_default {
        aprintln!("{}", Config::EXAMPLE_TOML.trim_end());
        return Ok(Exit::Success);
    }
    if args.init {
        let target = path.unwrap_or_else(default_config_path);
        if target.exists() && !target.is_file() {
            return Err(Error::Config(format!(
                "configuration path is not a file: {}",
                target.display()
            )));
        }
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            state::ensure_dir(parent)?;
        }
        let mut options = OpenOptions::new();
        let _ = options.write(true).create_new(true);
        // The file can get a password.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;

            let _ = options.mode(0o600);
        }
        match options.open(&target) {
            Ok(mut file) => {
                file.write_all(Config::EXAMPLE_TOML.as_bytes())
                    .map_err(|error| Error::IoPath {
                        action: "could not write configuration file".to_owned(),
                        path: target.clone(),
                        source: error,
                    })?;
                aprintln!("Wrote configuration: {}", target.display());
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if target.is_file() {
                    aprintln!("Configuration already exists: {}", target.display());
                } else {
                    return Err(Error::Config(format!(
                        "configuration path is not a file: {}",
                        target.display()
                    )));
                }
            }
            Err(error) => {
                return Err(Error::IoPath {
                    action: "could not create configuration file".to_owned(),
                    path: target,
                    source: error,
                });
            }
        }
        return Ok(Exit::Success);
    }
    let resolved = resolve(path.as_deref(), no_overrides(verbose), EnvScope::All)?;
    let toml = resolved.to_toml()?;
    aprintln!("{}", toml.trim_end());
    aprintln!();
    aprintln!("Config path: {}", resolved.config_path.display());
    aprintln!("State directory: {}", resolved.state_dir.display());
    aprintln!("Identity: {}", resolved.identity.display());
    Ok(Exit::Success)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// Parse a command line, expecting success.
    fn parse(words: &[&str]) -> Cli {
        Cli::try_parse_from(words).expect("the command line should parse")
    }

    /// The overrides of an `install` command line.
    fn install_overrides(words: &[&str], verbose: bool) -> ConfigOverrides {
        match parse(words).command {
            Action::Install(args) => args.overrides(verbose),
            other => unreachable!("expected install, got {other:?}"),
        }
    }

    #[test]
    fn install_defaults_have_no_overrides() {
        let overrides = install_overrides(&["tmd750-linux", "install"], false);
        assert_eq!(overrides, ConfigOverrides::default(), "no overrides");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one test checks every install flag mapping in order"
    )]
    fn install_all_options_map_to_overrides() {
        let overrides = install_overrides(
            &[
                "tmd750-linux",
                "install",
                "--port",
                "/dev/ttyACM0",
                "--laptop-ip",
                "192.168.1.10",
                "--radio-ip",
                "192.168.1.42",
                "--identity",
                "/tmp/key",
                "--probe-url",
                "https://example.test/x",
                "--http-port",
                "8080",
                "--ssh-port",
                "2222",
                "--state-dir",
                "/tmp/state",
                "--timeout",
                "45",
                "--no-reboot",
                "--keep-url",
                "--host-key",
                "bundle",
                "--callsign",
                "W1AW   A",
                "--gateway-callsign",
                "W1AW   B",
                "--repeater-server",
                "dstargateway.org",
                "--wlan-ssid",
                "my-network",
                "--wlan-password",
                "secret",
                "--wlan-security",
                "wpa3",
                "--check",
            ],
            true,
        );
        assert_eq!(
            overrides.port.as_deref(),
            Some("/dev/ttyACM0"),
            "port override"
        );
        assert_eq!(
            overrides.laptop_ip,
            Some(Ipv4Addr::new(192, 168, 1, 10)),
            "laptop IP override"
        );
        assert_eq!(
            overrides.radio_ip,
            Some(Ipv4Addr::new(192, 168, 1, 42)),
            "radio IP override"
        );
        assert_eq!(
            overrides.identity,
            Some(PathBuf::from("/tmp/key")),
            "identity override"
        );
        assert_eq!(
            overrides.probe_url.as_deref(),
            Some("https://example.test/x"),
            "probe URL override"
        );
        assert_eq!(overrides.http_port, Some(8080), "HTTP port override");
        assert_eq!(overrides.ssh_port, Some(2222), "SSH port override");
        assert_eq!(
            overrides.state_dir,
            Some(PathBuf::from("/tmp/state")),
            "state directory override"
        );
        assert_eq!(overrides.timeout_seconds, Some(45), "timeout override");
        assert_eq!(overrides.verify_reboot, Some(false), "no-reboot override");
        assert_eq!(overrides.restore_url, Some(false), "keep-url override");
        assert_eq!(
            overrides.host_key,
            Some(HostKeyMode::Bundle),
            "host key override"
        );
        assert_eq!(
            overrides.callsign.as_deref(),
            Some("W1AW   A"),
            "callsign override"
        );
        assert_eq!(
            overrides.gateway_callsign.as_deref(),
            Some("W1AW   B"),
            "gateway callsign override"
        );
        assert_eq!(
            overrides.repeater_server.as_deref(),
            Some("dstargateway.org"),
            "repeater server override"
        );
        assert_eq!(
            overrides.wlan_ssid.as_deref(),
            Some("my-network"),
            "WLAN SSID override"
        );
        assert_eq!(
            overrides.wlan_password.as_deref(),
            Some("secret"),
            "WLAN password override"
        );
        assert_eq!(
            overrides.wlan_security,
            Some(WlanSecurity::Wpa3),
            "WLAN security override"
        );
        assert_eq!(overrides.verbose, Some(true), "verbose override");
    }

    #[test]
    fn wlan_security_maps_all_modes_and_ignores_case() {
        for (text, expected) in [
            ("wpa2", WlanSecurity::Wpa2),
            ("WPA2-WPA3", WlanSecurity::Wpa2Wpa3),
            ("Wpa3", WlanSecurity::Wpa3),
            ("OPEN", WlanSecurity::Open),
        ] {
            let overrides =
                install_overrides(&["tmd750-linux", "install", "--wlan-security", text], false);
            assert_eq!(
                overrides.wlan_security,
                Some(expected),
                "{text} maps to {expected:?}"
            );
        }
        assert!(
            Cli::try_parse_from(["tmd750-linux", "install", "--wlan-security", "wep"]).is_err(),
            "unknown WLAN security mode should fail"
        );
    }

    #[test]
    fn install_check_flag_parses() {
        match parse(&["tmd750-linux", "install", "--check"]).command {
            Action::Install(args) => assert!(args.check, "check flag"),
            other => unreachable!("expected install, got {other:?}"),
        }
        match parse(&["tmd750-linux", "install"]).command {
            Action::Install(args) => assert!(!args.check, "check defaults to false"),
            other => unreachable!("expected install, got {other:?}"),
        }
    }

    #[test]
    fn host_key_generate_maps_to_generate_and_ignores_case() {
        let overrides = install_overrides(
            &["tmd750-linux", "install", "--host-key", "GENERATE"],
            false,
        );
        assert_eq!(
            overrides.host_key,
            Some(HostKeyMode::Generate),
            "generate host key"
        );
    }

    #[test]
    fn host_key_rejects_unknown_modes() {
        let result = Cli::try_parse_from(["tmd750-linux", "install", "--host-key", "other"]);
        assert!(result.is_err(), "unknown host key mode should fail");
    }

    #[test]
    fn global_flags_before_subcommand() {
        let cli = parse(&[
            "tmd750-linux",
            "--config",
            "/tmp/config.toml",
            "-v",
            "status",
            "--radio-ip",
            "192.168.1.42",
        ]);
        assert_eq!(
            cli.config,
            Some(PathBuf::from("/tmp/config.toml")),
            "config path"
        );
        assert!(cli.verbose, "verbose flag");
        match cli.command {
            Action::Status(args) => {
                let overrides = args.overrides(cli.verbose);
                assert_eq!(
                    overrides.radio_ip,
                    Some(Ipv4Addr::new(192, 168, 1, 42)),
                    "radio IP override"
                );
                assert_eq!(overrides.verbose, Some(true), "verbose override");
                assert_eq!(overrides.port, None, "port stays unset");
            }
            other => unreachable!("expected status, got {other:?}"),
        }
    }

    #[test]
    fn global_flags_after_subcommand() {
        let cli = parse(&[
            "tmd750-linux",
            "uninstall",
            "--port",
            "/dev/ttyACM1",
            "--identity",
            "/tmp/key",
            "--ssh-port",
            "2200",
            "--state-dir",
            "/tmp/state",
            "--config",
            "/tmp/config.toml",
            "--verbose",
        ]);
        assert_eq!(
            cli.config,
            Some(PathBuf::from("/tmp/config.toml")),
            "config path"
        );
        assert!(cli.verbose, "verbose flag");
        match cli.command {
            Action::Uninstall(args) => {
                let overrides = args.overrides(cli.verbose);
                assert_eq!(
                    overrides.port.as_deref(),
                    Some("/dev/ttyACM1"),
                    "port override"
                );
                assert_eq!(
                    overrides.identity,
                    Some(PathBuf::from("/tmp/key")),
                    "identity override"
                );
                assert_eq!(overrides.ssh_port, Some(2200), "SSH port override");
                assert_eq!(
                    overrides.state_dir,
                    Some(PathBuf::from("/tmp/state")),
                    "state directory override"
                );
                assert_eq!(overrides.verbose, Some(true), "verbose override");
                assert_eq!(overrides.radio_ip, None, "radio IP stays unset");
            }
            other => unreachable!("expected uninstall, got {other:?}"),
        }
    }

    #[test]
    fn restore_url_maps_port_and_state_dir() {
        let cli = parse(&[
            "tmd750-linux",
            "restore-url",
            "--port",
            "/dev/ttyACM0",
            "--state-dir",
            "/tmp/state",
        ]);
        match cli.command {
            Action::RestoreUrl(args) => {
                let overrides = args.overrides(false);
                assert_eq!(
                    overrides.port.as_deref(),
                    Some("/dev/ttyACM0"),
                    "port override"
                );
                assert_eq!(
                    overrides.state_dir,
                    Some(PathBuf::from("/tmp/state")),
                    "state directory override"
                );
                assert_eq!(overrides.verbose, None, "verbose stays unset");
            }
            other => unreachable!("expected restore-url, got {other:?}"),
        }
    }

    #[test]
    fn config_flags_parse_and_conflict() {
        let cli = parse(&["tmd750-linux", "config", "--init"]);
        match cli.command {
            Action::Config(args) => {
                assert!(args.init, "init flag");
                assert!(!args.print_default, "print-default defaults to false");
            }
            other => unreachable!("expected config, got {other:?}"),
        }
        let cli = parse(&["tmd750-linux", "config", "--print-default"]);
        match cli.command {
            Action::Config(args) => {
                assert!(!args.init, "init defaults to false");
                assert!(args.print_default, "print-default flag");
            }
            other => unreachable!("expected config, got {other:?}"),
        }
        assert!(
            Cli::try_parse_from(["tmd750-linux", "config", "--init", "--print-default"]).is_err(),
            "init and print-default conflict"
        );
    }

    #[test]
    fn invalid_ip_is_rejected() {
        let result = Cli::try_parse_from(["tmd750-linux", "install", "--radio-ip", "not-an-ip"]);
        assert!(result.is_err(), "invalid IPv4 address should fail");
    }

    #[test]
    fn help_and_version_exit_zero() {
        let help = Cli::try_parse_from(["tmd750-linux", "--help"]);
        assert!(
            matches!(help, Err(error) if error.exit_code() == 0),
            "help exits with 0"
        );
        let version = Cli::try_parse_from(["tmd750-linux", "--version"]);
        assert!(
            matches!(version, Err(error) if error.exit_code() == 0),
            "version exits with 0"
        );
    }

    #[test]
    fn env_overrides_parse_values() {
        let values = std::collections::HashMap::from([
            ("TMD750_LINUX_PORT", "/dev/ttyACM0"),
            ("TMD750_LINUX_LAPTOP_IP", "192.168.1.10"),
            ("TMD750_LINUX_RADIO_IP", "192.168.1.42"),
            ("TMD750_LINUX_IDENTITY", "/tmp/key"),
            ("TMD750_LINUX_PROBE_URL", "https://example.test/x"),
            ("TMD750_LINUX_HTTP_PORT", "8080"),
            ("TMD750_LINUX_SSH_PORT", "2222"),
            ("TMD750_LINUX_STATE_DIR", "/tmp/state"),
            ("TMD750_LINUX_TIMEOUT_SECONDS", "45"),
            ("TMD750_LINUX_VERIFY_REBOOT", "false"),
            ("TMD750_LINUX_RESTORE_URL", "off"),
            ("TMD750_LINUX_HOST_KEY", "bundle"),
            ("TMD750_LINUX_CALLSIGN", "W1AW   A"),
            ("TMD750_LINUX_GATEWAY_CALLSIGN", "W1AW   B"),
            ("TMD750_LINUX_REPEATER_SERVER", "dstargateway.org"),
            ("TMD750_LINUX_WLAN_SSID", "my-network"),
            ("TMD750_LINUX_WLAN_PASSWORD", " secret "),
            ("TMD750_LINUX_WLAN_SECURITY", "WPA2-WPA3"),
            ("TMD750_LINUX_VERBOSE", "yes"),
        ]);
        let overrides = env_overrides_from(&|name| values.get(name).map(ToString::to_string))
            .expect("environment values should parse");
        assert_eq!(
            overrides.port.as_deref(),
            Some("/dev/ttyACM0"),
            "port override"
        );
        assert_eq!(
            overrides.laptop_ip,
            Some(Ipv4Addr::new(192, 168, 1, 10)),
            "laptop IP override"
        );
        assert_eq!(
            overrides.radio_ip,
            Some(Ipv4Addr::new(192, 168, 1, 42)),
            "radio IP override"
        );
        assert_eq!(
            overrides.identity,
            Some(PathBuf::from("/tmp/key")),
            "identity override"
        );
        assert_eq!(
            overrides.probe_url.as_deref(),
            Some("https://example.test/x"),
            "probe URL override"
        );
        assert_eq!(overrides.http_port, Some(8080), "HTTP port override");
        assert_eq!(overrides.ssh_port, Some(2222), "SSH port override");
        assert_eq!(
            overrides.state_dir,
            Some(PathBuf::from("/tmp/state")),
            "state directory override"
        );
        assert_eq!(overrides.timeout_seconds, Some(45), "timeout override");
        assert_eq!(
            overrides.verify_reboot,
            Some(false),
            "verify reboot override"
        );
        assert_eq!(overrides.restore_url, Some(false), "restore URL override");
        assert_eq!(
            overrides.host_key,
            Some(HostKeyMode::Bundle),
            "host key override"
        );
        assert_eq!(
            overrides.callsign.as_deref(),
            Some("W1AW   A"),
            "callsign override"
        );
        assert_eq!(
            overrides.gateway_callsign.as_deref(),
            Some("W1AW   B"),
            "gateway callsign override"
        );
        assert_eq!(
            overrides.repeater_server.as_deref(),
            Some("dstargateway.org"),
            "repeater server override"
        );
        assert_eq!(
            overrides.wlan_ssid.as_deref(),
            Some("my-network"),
            "WLAN SSID override"
        );
        assert_eq!(
            overrides.wlan_password.as_deref(),
            Some(" secret "),
            "WLAN password preserves exact string"
        );
        assert_eq!(
            overrides.wlan_security,
            Some(WlanSecurity::Wpa2Wpa3),
            "WLAN security override"
        );
        assert_eq!(overrides.verbose, Some(true), "verbose override");
    }

    #[test]
    fn env_overrides_ignore_empty_values() {
        let overrides = env_overrides_from(&|_| Some(String::new()))
            .expect("empty environment values should be ignored");
        assert_eq!(overrides, ConfigOverrides::default(), "no overrides");
    }

    #[test]
    fn env_overrides_preserve_path_whitespace() {
        let get = |name: &str| -> Result<Option<String>> {
            match name {
                "TMD750_LINUX_IDENTITY" => Ok(Some(" /tmp/key ".to_owned())),
                "TMD750_LINUX_CALLSIGN" => Ok(Some(" W1AW   A ".to_owned())),
                "TMD750_LINUX_GATEWAY_CALLSIGN" => Ok(Some(" W1AW   B ".to_owned())),
                "TMD750_LINUX_REPEATER_SERVER" => Ok(Some(" dstargateway.org ".to_owned())),
                "TMD750_LINUX_WLAN_SSID" => Ok(Some(" my-network ".to_owned())),
                "TMD750_LINUX_WLAN_PASSWORD" => Ok(Some(" secret ".to_owned())),
                _ => Ok(None),
            }
        };
        let overrides = env_overrides_with(&get, EnvScope::All, &ConfigOverrides::default())
            .expect("whitespace should parse");
        assert_eq!(
            overrides.identity,
            Some(PathBuf::from(" /tmp/key ")),
            "path whitespace is preserved"
        );
        assert_eq!(
            overrides.callsign.as_deref(),
            Some(" W1AW   A "),
            "callsign whitespace is preserved"
        );
        assert_eq!(
            overrides.gateway_callsign.as_deref(),
            Some(" W1AW   B "),
            "gateway callsign whitespace is preserved"
        );
        assert_eq!(
            overrides.repeater_server.as_deref(),
            Some(" dstargateway.org "),
            "repeater server whitespace is preserved"
        );
        assert_eq!(
            overrides.wlan_ssid.as_deref(),
            Some(" my-network "),
            "WLAN SSID whitespace is preserved"
        );
        assert_eq!(
            overrides.wlan_password.as_deref(),
            Some(" secret "),
            "WLAN password whitespace is preserved"
        );
    }

    #[test]
    fn env_overrides_skip_cli_overridden_and_out_of_scope_values() {
        let get = |name: &str| -> Result<Option<String>> {
            match name {
                "TMD750_LINUX_SSH_PORT" | "TMD750_LINUX_TIMEOUT_SECONDS" => {
                    Ok(Some("bad".to_owned()))
                }
                _ => Ok(None),
            }
        };
        let cli = ConfigOverrides {
            ssh_port: Some(2222),
            ..ConfigOverrides::default()
        };
        let overrides = env_overrides_with(&get, EnvScope::Status, &cli)
            .expect("CLI override and out-of-scope values should be skipped");
        assert_eq!(
            overrides.ssh_port, None,
            "CLI override skips the invalid environment port"
        );
        assert_eq!(
            overrides.timeout_seconds, None,
            "out-of-scope invalid environment timeout is ignored"
        );
        let overrides = env_overrides_with(&get, EnvScope::RestoreUrl, &ConfigOverrides::default())
            .expect("restore-url ignores the SSH port variable");
        assert_eq!(
            overrides.ssh_port, None,
            "status-only environment variable is ignored for restore-url"
        );
    }

    #[test]
    fn env_overrides_reject_invalid_values() {
        let result = env_overrides_from(&|name| {
            (name == "TMD750_LINUX_SSH_PORT").then(|| "not-a-port".to_owned())
        });
        assert!(result.is_err(), "invalid port should fail");
        let result = env_overrides_from(&|name| {
            (name == "TMD750_LINUX_VERIFY_REBOOT").then(|| "maybe".to_owned())
        });
        assert!(result.is_err(), "invalid boolean should fail");
        let result = env_overrides_from(&|name| {
            (name == "TMD750_LINUX_HOST_KEY").then(|| "other".to_owned())
        });
        assert!(result.is_err(), "invalid host key mode should fail");
        let result = env_overrides_from(&|name| {
            (name == "TMD750_LINUX_WLAN_SECURITY").then(|| "wep".to_owned())
        });
        assert!(result.is_err(), "invalid WLAN security mode should fail");
    }

    #[test]
    fn resolve_tracks_explicit_identity_and_ssh_port() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "ssh_port = 0\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        let resolved = loaded
            .resolve(&ConfigOverrides {
                ssh_port: Some(2222),
                ..ConfigOverrides::default()
            })
            .unwrap();
        assert_eq!(resolved.ssh_port, 2222, "the CLI port overrides the file");
        assert!(resolved.ssh_port_explicit, "the CLI port is explicit");
        assert!(
            !resolved.identity_explicit,
            "the default identity is not explicit"
        );

        fs::write(&path, "identity = \"/tmp/custom_key\"\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        let resolved = loaded.resolve(&ConfigOverrides::default()).unwrap();
        assert!(resolved.identity_explicit, "a file identity is explicit");
        assert_eq!(
            resolved.identity,
            PathBuf::from("/tmp/custom_key"),
            "the file identity is used"
        );
        assert!(
            !resolved.ssh_port_explicit,
            "an omitted port is not explicit"
        );
    }

    #[test]
    fn cli_overrides_take_precedence_over_env() {
        let env = ConfigOverrides {
            port: Some("/dev/env".to_owned()),
            ssh_port: Some(2200),
            verbose: Some(true),
            ..ConfigOverrides::default()
        };
        let cli = ConfigOverrides {
            port: Some("/dev/cli".to_owned()),
            ..ConfigOverrides::default()
        };
        let merged = merge_overrides(env, cli);
        assert_eq!(
            merged.port.as_deref(),
            Some("/dev/cli"),
            "command line port wins"
        );
        assert_eq!(merged.ssh_port, Some(2200), "environment SSH port kept");
        assert_eq!(merged.verbose, Some(true), "environment verbose kept");
    }

    #[test]
    fn install_exit_code_tells_when_something_is_left_to_do() {
        let mut config = Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap();
        let mut report = InstallReport {
            key_path: PathBuf::from("/tmp/key"),
            public_key_path: PathBuf::from("/tmp/key.pub"),
            radio_ip: None,
            ssh_command: String::new(),
            url_restored: true,
            verified_reboot: true,
            state_path: PathBuf::from("/tmp/state.json"),
            backup_files: Vec::new(),
            host_key_fingerprint: None,
        };
        let code = install_exit_code(&config, &report);
        assert_eq!(code, Exit::Success, "all is done");
        report.verified_reboot = false;
        let code = install_exit_code(&config, &report);
        assert_eq!(code, Exit::Failure, "the reboot is not verified");
        config.verify_reboot = false;
        let code = install_exit_code(&config, &report);
        assert_eq!(code, Exit::Success, "with --no-reboot");
        report.url_restored = false;
        let code = install_exit_code(&config, &report);
        assert_eq!(code, Exit::Failure, "the radio holds the temporary URL");
        config.restore_url = false;
        let code = install_exit_code(&config, &report);
        assert_eq!(code, Exit::Success, "with --keep-url");
    }

    #[test]
    fn status_exit_code_requires_radio_and_ssh() {
        assert_eq!(
            status_exit_code(true, true),
            Exit::Success,
            "radio and SSH are success"
        );
        assert_eq!(
            status_exit_code(false, true),
            Exit::Failure,
            "missing radio is failure"
        );
        assert_eq!(
            status_exit_code(true, false),
            Exit::Failure,
            "failed SSH is failure"
        );
    }
}
