//! Configuration loading, command-line overrides, and resolution.
//!
//! The configuration file is TOML. Every field is optional and has a default,
//! and an unknown field is an error so that a typo does not pass silently.
//! [`Config::load`] reads the default path (a missing default file is fine) or
//! an explicit path (a missing explicit file is an error). [`Config::apply`]
//! applies command-line overrides, and [`Config::resolve`] fills in platform
//! defaults and validates the result.

use std::io::ErrorKind;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{Error, Result};
use crate::url::{URL_FIELD_LEN, has_web_scheme};

/// The default port of the SSH server on the radio.
const DEFAULT_SSH_PORT: u16 = 22;
/// The default HTTP port of the laptop server. Zero selects an ephemeral port.
const DEFAULT_HTTP_PORT: u16 = 0;
/// The default time to wait for the radio, in seconds.
const DEFAULT_TIMEOUT_SECONDS: u64 = 120;
/// The largest accepted wait timeout, in seconds (24 hours).
const MAX_TIMEOUT_SECONDS: u64 = 86_400;

/// How the radio's SSH host key is provided.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostKeyMode {
    /// Let Dropbear generate a unique host key on first start (`dropbear -R`).
    #[default]
    Generate,
    /// Keep the host key from the embedded bundle.
    Bundle,
}

/// WLAN security mode written to the radio's access point list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WlanSecurity {
    /// WPA2 with a pre-shared key.
    Wpa2,
    /// WPA2/WPA3 mixed mode with a pre-shared key.
    #[default]
    Wpa2Wpa3,
    /// WPA3 with a pre-shared key.
    Wpa3,
    /// Open network without a password.
    Open,
}

/// The settings in the configuration file.
///
/// Missing fields take their defaults. Unknown fields are an error. File
/// values are used as written; environment values are trimmed by the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// USB serial port of the radio. `None` selects the main unit.
    pub port: Option<String>,
    /// IPv4 address of the laptop that the radio can reach. `None` uses the
    /// default route.
    pub laptop_ip: Option<Ipv4Addr>,
    /// IPv4 address of the radio for SSH. `None` uses the address observed by
    /// the HTTP server.
    pub radio_ip: Option<Ipv4Addr>,
    /// Private SSH key to use and install. `None` uses
    /// [`default_identity`].
    pub identity: Option<PathBuf>,
    /// First URL in the injected payload. `None` uses
    /// `http://<laptop-ip>:<port>/x`.
    pub probe_url: Option<String>,
    /// Port of the laptop HTTP server. Zero selects an ephemeral port.
    pub http_port: u16,
    /// Port of the Dropbear SSH server on the radio.
    pub ssh_port: u16,
    /// Directory for the state file and backups. `None` uses
    /// [`default_state_dir`].
    pub state_dir: Option<PathBuf>,
    /// Seconds to wait for the radio to contact the laptop.
    pub timeout_seconds: u64,
    /// Reboot the radio and verify SSH again after the install.
    pub verify_reboot: bool,
    /// Restore the original URL field after the install.
    pub restore_url: bool,
    /// How the radio's SSH host key is provided.
    pub host_key: HostKeyMode,
    /// Radio callsign written to the radio. `None` uses the radio's value or
    /// the installer default.
    pub callsign: Option<String>,
    /// Gateway callsign written to the radio. `None` derives it from the
    /// callsign or uses the installer default.
    pub gateway_callsign: Option<String>,
    /// Repeater server hostname written to the radio. `None` uses the radio's
    /// value or the installer default.
    pub repeater_server: Option<String>,
    /// WLAN SSID written to the radio's access point list. `None` keeps the
    /// radio's usable network.
    pub wlan_ssid: Option<String>,
    /// WLAN password written to the radio's access point list.
    #[serde(deserialize_with = "wlan_password")]
    pub wlan_password: Option<String>,
    /// WLAN security mode written to the radio's access point list. `None`
    /// uses the radio's value or the installer default.
    pub wlan_security: Option<WlanSecurity>,
    /// Print HTTP requests and commands.
    pub verbose: bool,
}

/// Read the WLAN password. The error for another type does not show the value, as
/// that of any other field does.
fn wlan_password<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let password = Option::deserialize(deserializer);
    password.map_err(|_shows_the_value| D::Error::custom("expected text in quotes"))
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: None,
            laptop_ip: None,
            radio_ip: None,
            identity: None,
            probe_url: None,
            http_port: DEFAULT_HTTP_PORT,
            ssh_port: DEFAULT_SSH_PORT,
            state_dir: None,
            timeout_seconds: DEFAULT_TIMEOUT_SECONDS,
            verify_reboot: true,
            restore_url: true,
            host_key: HostKeyMode::Generate,
            callsign: None,
            gateway_callsign: None,
            repeater_server: None,
            wlan_ssid: None,
            wlan_password: None,
            wlan_security: None,
            verbose: false,
        }
    }
}

/// Command-line overrides. A `None` field keeps the value from the file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigOverrides {
    /// Override for [`Config::port`].
    pub port: Option<String>,
    /// Override for [`Config::laptop_ip`].
    pub laptop_ip: Option<Ipv4Addr>,
    /// Override for [`Config::radio_ip`].
    pub radio_ip: Option<Ipv4Addr>,
    /// Override for [`Config::identity`].
    pub identity: Option<PathBuf>,
    /// Override for [`Config::probe_url`].
    pub probe_url: Option<String>,
    /// Override for [`Config::http_port`].
    pub http_port: Option<u16>,
    /// Override for [`Config::ssh_port`].
    pub ssh_port: Option<u16>,
    /// Override for [`Config::state_dir`].
    pub state_dir: Option<PathBuf>,
    /// Override for [`Config::timeout_seconds`].
    pub timeout_seconds: Option<u64>,
    /// Override for [`Config::verify_reboot`].
    pub verify_reboot: Option<bool>,
    /// Override for [`Config::restore_url`].
    pub restore_url: Option<bool>,
    /// Override for [`Config::host_key`].
    pub host_key: Option<HostKeyMode>,
    /// Override for [`Config::callsign`].
    pub callsign: Option<String>,
    /// Override for [`Config::gateway_callsign`].
    pub gateway_callsign: Option<String>,
    /// Override for [`Config::repeater_server`].
    pub repeater_server: Option<String>,
    /// Override for [`Config::wlan_ssid`].
    pub wlan_ssid: Option<String>,
    /// Override for [`Config::wlan_password`].
    pub wlan_password: Option<String>,
    /// Override for [`Config::wlan_security`].
    pub wlan_security: Option<WlanSecurity>,
    /// Override for [`Config::verbose`].
    pub verbose: Option<bool>,
}

/// The configuration and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    /// The parsed configuration.
    pub config: Config,
    /// The path that was read or would have been read.
    pub path: PathBuf,
    /// Whether the configuration file existed.
    pub existed: bool,
    /// Whether the configuration file set `identity` explicitly.
    pub identity_set: bool,
    /// Whether the configuration file set `ssh_port` explicitly.
    pub ssh_port_set: bool,
}

impl LoadedConfig {
    /// Apply overrides, fill defaults, and resolve explicit flags.
    ///
    /// Unlike [`Config::resolve`], this uses the file's key presence and the
    /// override presence to track whether `identity` and `ssh_port` were set
    /// explicitly. An empty identity path resolves as unset and is not
    /// explicit.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] when the resolved configuration is invalid.
    pub fn resolve(self, overrides: &ConfigOverrides) -> Result<ResolvedConfig> {
        let identity_explicit = match &overrides.identity {
            Some(path) => !path.as_os_str().is_empty(),
            None => {
                self.identity_set
                    && self
                        .config
                        .identity
                        .as_ref()
                        .is_some_and(|path| !path.as_os_str().is_empty())
            }
        };
        let ssh_port_explicit = overrides.ssh_port.is_some() || self.ssh_port_set;
        let mut config = self.config;
        config.apply(overrides);
        config.resolve_with_flags(self.path, identity_explicit, ssh_port_explicit)
    }
}

/// The configuration with every default filled in and every value validated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the resolved config mirrors the boolean settings and tracks explicit identity and port overrides"
)]
pub struct ResolvedConfig {
    /// USB serial port of the radio. `None` selects the main unit.
    pub port: Option<String>,
    /// IPv4 address of the laptop that the radio can reach.
    pub laptop_ip: Option<Ipv4Addr>,
    /// IPv4 address of the radio for SSH.
    pub radio_ip: Option<Ipv4Addr>,
    /// Private SSH key to use and install.
    pub identity: PathBuf,
    /// Whether `identity` was set explicitly instead of taking the default.
    #[serde(skip)]
    pub identity_explicit: bool,
    /// First URL in the injected payload.
    pub probe_url: Option<String>,
    /// Port of the laptop HTTP server. Zero selects an ephemeral port.
    pub http_port: u16,
    /// Port of the Dropbear SSH server on the radio.
    pub ssh_port: u16,
    /// Whether `ssh_port` was set explicitly instead of taking the default.
    #[serde(skip)]
    pub ssh_port_explicit: bool,
    /// Directory for the state file and backups.
    pub state_dir: PathBuf,
    /// Seconds to wait for the radio to contact the laptop.
    pub timeout_seconds: u64,
    /// Reboot the radio and verify SSH again after the install.
    pub verify_reboot: bool,
    /// Restore the original URL field after the install.
    pub restore_url: bool,
    /// How the radio's SSH host key is provided.
    pub host_key: HostKeyMode,
    /// Radio callsign written to the radio.
    pub callsign: Option<String>,
    /// Gateway callsign written to the radio.
    pub gateway_callsign: Option<String>,
    /// Repeater server hostname written to the radio.
    pub repeater_server: Option<String>,
    /// WLAN SSID written to the radio's access point list.
    pub wlan_ssid: Option<String>,
    /// WLAN password written to the radio's access point list. It is not
    /// serialized.
    #[serde(skip)]
    pub wlan_password: Option<String>,
    /// WLAN security mode written to the radio's access point list.
    pub wlan_security: Option<WlanSecurity>,
    /// Print HTTP requests and commands.
    pub verbose: bool,
    /// The configuration file path that was loaded or would have been loaded.
    #[serde(skip)]
    pub config_path: PathBuf,
}

impl Config {
    /// An example configuration file with every setting commented out.
    ///
    /// The commented values are examples. The defaults are described in each
    /// comment. Parsing this text gives [`Config::default`].
    pub const EXAMPLE_TOML: &str = "\
# tmd750-linux configuration
#
# Every setting is optional. The commented values are examples; the defaults
# are described in each comment. Empty strings for port, probe_url, identity,
# state_dir, wlan_ssid, and wlan_password resolve as unset. Whitespace-only
# callsign, gateway_callsign, and repeater_server values resolve as unset,
# while whitespace in wlan_ssid and wlan_password is preserved.
# Copy this text to the configuration file path printed by
# `tmd750-linux config`, or run `tmd750-linux config --init` to write it.

# USB serial port of the radio. Omit or leave empty to select the main unit.
# port = \"/dev/cu.usbmodem1101\"

# IPv4 address of the laptop that the radio can reach. Omit to use the
# default route.
# laptop_ip = \"192.168.1.10\"

# IPv4 address of the radio for SSH. Omit to use the address observed by the
# HTTP server.
# radio_ip = \"192.168.1.42\"

# Private SSH key to use and install. Omit or leave empty to use
# ~/.ssh/tmd750-linux_ed25519.
# identity = \"/home/you/.ssh/tmd750-linux_ed25519\"

# First URL in the injected payload. It must start with http:// or https://.
# Omit or leave empty to use http://<laptop-ip>:<port>/x.
# probe_url = \"http://192.168.1.10:8000/x\"

# Port of the laptop HTTP server. Zero selects an ephemeral port.
# http_port = 0

# Port of the Dropbear SSH server on the radio.
# ssh_port = 22

# Directory for the state file and backups. Omit or leave empty to use the
# platform data directory.
# state_dir = \"/home/you/.local/share/tmd750-linux\"

# Seconds to wait for the radio to contact the laptop. 1 to 86400.
# timeout_seconds = 120

# Reboot the radio and verify SSH again after the install.
# verify_reboot = true

# Restore the original URL field after the install.
# restore_url = true

# How the radio's SSH host key is provided: \"generate\" or \"bundle\".
# host_key = \"generate\"

# Radio callsign written to the radio. Omit to keep the radio's value or use
# the installer default.
# callsign = \"N0CALL A\"

# Gateway callsign written to the radio. Omit to derive it from the callsign
# or use the installer default.
# gateway_callsign = \"N0CALL B\"

# Repeater server hostname written to the radio. Omit to keep the radio's
# value or use dstargateway.org.
# repeater_server = \"dstargateway.org\"

# WLAN SSID written to the radio's access point list. Omit to keep the
# radio's usable network.
# wlan_ssid = \"my-network\"

# WLAN password written to the radio's access point list. The environment
# variable TMD750_LINUX_WLAN_PASSWORD keeps it out of this file.
# wlan_password = \"my-password\"

# WLAN security mode: \"wpa2\", \"wpa2-wpa3\", \"wpa3\", or \"open\".
# wlan_security = \"wpa2-wpa3\"

# Print HTTP requests and commands.
# verbose = false
";

    /// Load the configuration from `path`, or from [`default_config_path`]
    /// when `path` is `None`.
    ///
    /// A missing default configuration file gives [`Config::default`] with
    /// `existed` false. A missing explicit file is an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::IoPath`] when the file cannot be read, and
    /// [`Error::Config`] when it is not valid TOML, has an unknown field, or is
    /// missing and explicit. Value ranges are checked by [`Config::resolve`]
    /// after overrides are applied.
    pub fn load(path: Option<&Path>) -> Result<LoadedConfig> {
        path.map_or_else(
            || load_path(&default_config_path(), false),
            |path| load_path(path, true),
        )
    }

    /// Apply command-line overrides in place. A `None` override keeps the
    /// current value.
    pub fn apply(&mut self, overrides: &ConfigOverrides) {
        if let Some(port) = &overrides.port {
            self.port = Some(port.clone());
        }
        if let Some(laptop_ip) = overrides.laptop_ip {
            self.laptop_ip = Some(laptop_ip);
        }
        if let Some(radio_ip) = overrides.radio_ip {
            self.radio_ip = Some(radio_ip);
        }
        if let Some(identity) = &overrides.identity {
            self.identity = Some(identity.clone());
        }
        if let Some(probe_url) = &overrides.probe_url {
            self.probe_url = Some(probe_url.clone());
        }
        if let Some(http_port) = overrides.http_port {
            self.http_port = http_port;
        }
        if let Some(ssh_port) = overrides.ssh_port {
            self.ssh_port = ssh_port;
        }
        if let Some(state_dir) = &overrides.state_dir {
            self.state_dir = Some(state_dir.clone());
        }
        if let Some(timeout_seconds) = overrides.timeout_seconds {
            self.timeout_seconds = timeout_seconds;
        }
        if let Some(verify_reboot) = overrides.verify_reboot {
            self.verify_reboot = verify_reboot;
        }
        if let Some(restore_url) = overrides.restore_url {
            self.restore_url = restore_url;
        }
        if let Some(host_key) = overrides.host_key {
            self.host_key = host_key;
        }
        if let Some(callsign) = &overrides.callsign {
            self.callsign = Some(callsign.clone());
        }
        if let Some(gateway_callsign) = &overrides.gateway_callsign {
            self.gateway_callsign = Some(gateway_callsign.clone());
        }
        if let Some(repeater_server) = &overrides.repeater_server {
            self.repeater_server = Some(repeater_server.clone());
        }
        if let Some(wlan_ssid) = &overrides.wlan_ssid {
            self.wlan_ssid = Some(wlan_ssid.clone());
        }
        if let Some(wlan_password) = &overrides.wlan_password {
            self.wlan_password = Some(wlan_password.clone());
        }
        if let Some(wlan_security) = overrides.wlan_security {
            self.wlan_security = Some(wlan_security);
        }
        if let Some(verbose) = overrides.verbose {
            self.verbose = verbose;
        }
    }

    /// Fill in platform defaults and validate the configuration.
    ///
    /// Empty strings for `port`, `probe_url`, `identity`, `state_dir`,
    /// `wlan_ssid`, and `wlan_password` resolve as unset. Whitespace-only
    /// `callsign`, `gateway_callsign`, and `repeater_server` values resolve as
    /// unset, while whitespace in `wlan_ssid` and `wlan_password` is
    /// preserved. This method tracks explicit `identity` by a non-empty
    /// value and explicit `ssh_port` by a non-default value. Use
    /// [`LoadedConfig::resolve`] to track explicit keys from a file and
    /// overrides exactly.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] when `ssh_port` is zero, `timeout_seconds` is
    /// zero or greater than 86400, or `probe_url` is invalid.
    pub fn resolve(self, config_path: PathBuf) -> Result<ResolvedConfig> {
        let identity_explicit = self
            .identity
            .as_ref()
            .is_some_and(|path| !path.as_os_str().is_empty());
        let ssh_port_explicit = self.ssh_port != DEFAULT_SSH_PORT;
        self.resolve_with_flags(config_path, identity_explicit, ssh_port_explicit)
    }

    /// Fill in platform defaults and validate with explicit flags supplied by
    /// the caller.
    fn resolve_with_flags(
        self,
        config_path: PathBuf,
        identity_explicit: bool,
        ssh_port_explicit: bool,
    ) -> Result<ResolvedConfig> {
        self.validate()?;
        let port = self.port.filter(|value| !value.is_empty());
        let probe_url = self.probe_url.filter(|value| !value.is_empty());
        let identity = self
            .identity
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(default_identity);
        let state_dir = self
            .state_dir
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(default_state_dir);
        let non_empty = |value: Option<String>| value.filter(|text| !text.is_empty());
        let non_blank = |value: Option<String>| value.filter(|text| !text.trim().is_empty());
        Ok(ResolvedConfig {
            port,
            laptop_ip: self.laptop_ip,
            radio_ip: self.radio_ip,
            identity,
            identity_explicit,
            probe_url,
            http_port: self.http_port,
            ssh_port: self.ssh_port,
            ssh_port_explicit,
            state_dir,
            timeout_seconds: self.timeout_seconds,
            verify_reboot: self.verify_reboot,
            restore_url: self.restore_url,
            host_key: self.host_key,
            callsign: non_blank(self.callsign),
            gateway_callsign: non_blank(self.gateway_callsign),
            repeater_server: non_blank(self.repeater_server),
            wlan_ssid: non_empty(self.wlan_ssid),
            wlan_password: non_empty(self.wlan_password),
            wlan_security: self.wlan_security,
            verbose: self.verbose,
            config_path,
        })
    }

    /// Serialize the configuration as pretty TOML. Unset optional fields are
    /// omitted.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TomlSerialize`] when the value cannot be serialized.
    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Check the value ranges.
    fn validate(&self) -> Result<()> {
        if self.ssh_port == 0 {
            return Err(Error::Config(
                "ssh_port must be between 1 and 65535".to_owned(),
            ));
        }
        if self.timeout_seconds == 0 || self.timeout_seconds > MAX_TIMEOUT_SECONDS {
            return Err(Error::Config(format!(
                "timeout_seconds must be between 1 and {MAX_TIMEOUT_SECONDS}"
            )));
        }
        if let Some(probe_url) = self.probe_url.as_deref().filter(|url| !url.is_empty()) {
            if probe_url.len() > URL_FIELD_LEN {
                return Err(Error::Config(format!(
                    "probe_url is {} bytes; the URL field holds at most {URL_FIELD_LEN}",
                    probe_url.len()
                )));
            }
            if !probe_url.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
                return Err(Error::Config(
                    "probe_url contains a byte that is not printable ASCII".to_owned(),
                ));
            }
            if !has_web_scheme(probe_url) {
                return Err(Error::Config(format!(
                    "probe_url must start with http:// or https://: {probe_url}"
                )));
            }
        }
        Ok(())
    }
}

impl ResolvedConfig {
    /// Serialize the resolved configuration as pretty TOML. Unset optional
    /// fields are omitted; `config_path` is not included. A comment stands for
    /// `wlan_password`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TomlSerialize`] when the value cannot be serialized.
    pub fn to_toml(&self) -> Result<String> {
        let mut text = toml::to_string_pretty(self)?;
        if self.wlan_password.is_some() {
            text.push_str("# wlan_password is set, but not shown\n");
        }
        Ok(text)
    }
}

/// Read and parse one configuration file. A missing file is an error only
/// when `explicit` is true.
fn load_path(path: &Path, explicit: bool) -> Result<LoadedConfig> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if explicit {
                return Err(Error::Config(format!(
                    "configuration file not found: {}",
                    path.display()
                )));
            }
            return Ok(LoadedConfig {
                config: Config::default(),
                path: path.to_path_buf(),
                existed: false,
                identity_set: false,
                ssh_port_set: false,
            });
        }
        Err(error) => {
            return Err(Error::IoPath {
                action: "could not read configuration file".to_owned(),
                path: path.to_path_buf(),
                source: error,
            });
        }
    };
    let refused = |problem: &str| {
        let path = path.display();
        Error::Config(format!(
            "could not parse configuration file {path}: {problem}"
        ))
    };
    let value: toml::Value =
        toml::from_str(&text).map_err(|error| refused(&syntax_problem(&text, &error)))?;
    let (identity_set, ssh_port_set) = value.as_table().map_or((false, false), |table| {
        (
            table.contains_key("identity"),
            table.contains_key("ssh_port"),
        )
    });
    let config = value.try_into().map_err(|error: toml::de::Error| {
        // The name of the field is on a line of its own.
        refused(&error.to_string().trim_end().replace('\n', " "))
    })?;
    Ok(LoadedConfig {
        config,
        path: path.to_path_buf(),
        existed: true,
        identity_set,
        ssh_port_set,
    })
}

/// What is wrong in `text`, and where. The line itself can have the WLAN password,
/// so it is not shown, as the text of `error` does.
fn syntax_problem(text: &str, error: &toml::de::Error) -> String {
    let start = error.span().map_or(0, |span| span.start);
    let before = text.get(..start).unwrap_or_default();
    let line = before.matches('\n').count() + 1;
    let in_line = before.chars().rev().take_while(|sign| *sign != '\n');
    let column = in_line.count() + 1;
    let problem = error.message().replace('\n', ", ");
    format!("line {line}, column {column}: {problem}")
}

/// The default configuration file path for the current platform.
///
/// * macOS: `~/Library/Application Support/tmd750-linux/config.toml`
/// * Linux: `$XDG_CONFIG_HOME/tmd750-linux/config.toml`, or
///   `~/.config/tmd750-linux/config.toml`
/// * Windows: `%APPDATA%\tmd750-linux\config.toml`
///
/// When no home or configuration directory is available, the fallback is the
/// relative path `tmd750-linux/config.toml`.
#[must_use]
pub fn default_config_path() -> PathBuf {
    config_dir().map_or_else(
        || PathBuf::from("tmd750-linux").join("config.toml"),
        |dir| dir.join("config.toml"),
    )
}

/// The default state and backup directory for the current platform.
///
/// * macOS: `~/Library/Application Support/tmd750-linux`
/// * Linux: `$XDG_DATA_HOME/tmd750-linux`, or
///   `~/.local/share/tmd750-linux`
/// * Windows: `%LOCALAPPDATA%\tmd750-linux`
///
/// When no home or data directory is available, the fallback is the relative
/// path `tmd750-linux`.
#[must_use]
pub fn default_state_dir() -> PathBuf {
    state_dir().unwrap_or_else(|| PathBuf::from("tmd750-linux"))
}

/// The default private SSH key path, `~/.ssh/tmd750-linux_ed25519`.
///
/// When no home directory is available, the fallback is the relative path
/// `.ssh/tmd750-linux_ed25519`.
#[must_use]
pub fn default_identity() -> PathBuf {
    home_dir().map_or_else(
        || PathBuf::from(".ssh").join("tmd750-linux_ed25519"),
        |home| home.join(".ssh").join("tmd750-linux_ed25519"),
    )
}

/// The application configuration directory, including the `tmd750-linux`
/// component.
#[cfg(target_os = "macos")]
fn config_dir() -> Option<PathBuf> {
    home_dir().map(|home| {
        home.join("Library")
            .join("Application Support")
            .join("tmd750-linux")
    })
}

/// The application configuration directory, including the `tmd750-linux`
/// component.
#[cfg(all(unix, not(target_os = "macos")))]
fn config_dir() -> Option<PathBuf> {
    env_path_absolute("XDG_CONFIG_HOME")
        .or_else(|| home_dir().map(|home| home.join(".config")))
        .map(|dir| dir.join("tmd750-linux"))
}

/// The application configuration directory, including the `tmd750-linux`
/// component.
#[cfg(windows)]
fn config_dir() -> Option<PathBuf> {
    env_path("APPDATA").map(|dir| dir.join("tmd750-linux"))
}

/// The application state directory, including the `tmd750-linux` component.
#[cfg(target_os = "macos")]
fn state_dir() -> Option<PathBuf> {
    config_dir()
}

/// The application state directory, including the `tmd750-linux` component.
#[cfg(all(unix, not(target_os = "macos")))]
fn state_dir() -> Option<PathBuf> {
    env_path_absolute("XDG_DATA_HOME")
        .or_else(|| home_dir().map(|home| home.join(".local").join("share")))
        .map(|dir| dir.join("tmd750-linux"))
}

/// The application state directory, including the `tmd750-linux` component.
#[cfg(windows)]
fn state_dir() -> Option<PathBuf> {
    env_path("LOCALAPPDATA").map(|dir| dir.join("tmd750-linux"))
}

/// The user's home directory from the platform environment.
#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    env_path("USERPROFILE").or_else(|| {
        let drive = env_path("HOMEDRIVE")?;
        let path = env_path("HOMEPATH")?;
        let mut home = drive.into_os_string();
        home.push(path);
        Some(PathBuf::from(home))
    })
}

/// The user's home directory from the platform environment.
#[cfg(not(windows))]
fn home_dir() -> Option<PathBuf> {
    env_path("HOME")
}

/// A non-empty path from an environment variable.
fn env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name)?;
    if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

/// A non-empty absolute path from an environment variable.
#[cfg(all(unix, not(target_os = "macos")))]
fn env_path_absolute(name: &str) -> Option<PathBuf> {
    let path = env_path(name)?;
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn defaults_are_sane() {
        let config = Config::default();
        assert_eq!(config.port, None, "port defaults to auto");
        assert_eq!(config.laptop_ip, None, "laptop_ip defaults to auto");
        assert_eq!(config.radio_ip, None, "radio_ip defaults to auto");
        assert_eq!(config.identity, None, "identity defaults to auto");
        assert_eq!(config.probe_url, None, "probe_url defaults to auto");
        assert_eq!(config.http_port, 0, "http_port defaults to ephemeral");
        assert_eq!(config.ssh_port, 22, "ssh_port defaults to 22");
        assert_eq!(config.state_dir, None, "state_dir defaults to platform");
        assert_eq!(config.timeout_seconds, 120, "timeout defaults to 120");
        assert!(config.verify_reboot, "reboot verification defaults on");
        assert!(config.restore_url, "URL restore defaults on");
        assert_eq!(
            config.host_key,
            HostKeyMode::Generate,
            "host key defaults to generate"
        );
        assert_eq!(config.callsign, None, "callsign defaults to auto");
        assert_eq!(
            config.gateway_callsign, None,
            "gateway_callsign defaults to auto"
        );
        assert_eq!(
            config.repeater_server, None,
            "repeater_server defaults to auto"
        );
        assert_eq!(config.wlan_ssid, None, "wlan_ssid defaults to auto");
        assert_eq!(config.wlan_password, None, "wlan_password defaults to auto");
        assert_eq!(config.wlan_security, None, "wlan_security defaults to auto");
        assert!(!config.verbose, "verbose defaults off");
    }

    #[test]
    fn example_toml_parses_to_defaults() {
        let config: Config = toml::from_str(Config::EXAMPLE_TOML).unwrap();
        assert_eq!(config, Config::default(), "example is all comments");
    }

    #[test]
    fn load_missing_default_is_fine_but_missing_explicit_errors() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("missing.toml");
        let loaded = load_path(&missing, false).unwrap();
        assert!(!loaded.existed, "missing default did not exist");
        assert_eq!(
            loaded.config,
            Config::default(),
            "missing default is default"
        );
        assert_eq!(loaded.path, missing, "path is reported");
        assert!(!loaded.identity_set, "no identity in a missing file");
        assert!(!loaded.ssh_port_set, "no ssh_port in a missing file");
        let error = load_path(&missing, true).unwrap_err();
        assert!(
            matches!(&error, Error::Config(_)),
            "explicit missing file is a config error: {error}"
        );
    }

    #[test]
    fn load_reads_values_and_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "ssh_port = 2222\nlaptop_ip = \"192.168.1.10\"\nverbose = true\n",
        )
        .unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        assert!(loaded.existed, "file existed");
        assert_eq!(loaded.path, path, "path is reported");
        assert_eq!(loaded.config.ssh_port, 2222, "ssh_port read");
        assert!(loaded.ssh_port_set, "ssh_port presence is tracked");
        assert!(!loaded.identity_set, "identity presence is tracked");
        assert_eq!(
            loaded.config.laptop_ip,
            Some(Ipv4Addr::new(192, 168, 1, 10)),
            "laptop_ip read"
        );
        assert!(loaded.config.verbose, "verbose read");
        assert_eq!(loaded.config.http_port, 0, "missing field takes default");
        assert_eq!(
            loaded.config.timeout_seconds, 120,
            "missing timeout default"
        );
        assert!(loaded.config.verify_reboot, "missing bool default");
        assert_eq!(
            loaded.config.host_key,
            HostKeyMode::Generate,
            "missing host_key default"
        );
    }

    #[test]
    fn load_rejects_unknown_fields() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "ssh_prot = 2222\n").unwrap();
        let error = Config::load(Some(&path)).unwrap_err();
        assert!(
            matches!(&error, Error::Config(text) if text.contains("`ssh_prot`")),
            "the unknown field is named: {error}"
        );
        assert!(
            error.to_string().contains("config.toml"),
            "the config path is named: {error}"
        );
    }

    #[test]
    fn resolve_rejects_invalid_values_from_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "ssh_port = 0\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        assert!(
            matches!(
                loaded.resolve(&ConfigOverrides::default()).unwrap_err(),
                Error::Config(_)
            ),
            "zero ssh_port is rejected at resolve"
        );
        std::fs::write(&path, "timeout_seconds = 0\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        assert!(
            matches!(
                loaded.resolve(&ConfigOverrides::default()).unwrap_err(),
                Error::Config(_)
            ),
            "zero timeout is rejected at resolve"
        );
        std::fs::write(&path, "timeout_seconds = 86401\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        assert!(
            matches!(
                loaded.resolve(&ConfigOverrides::default()).unwrap_err(),
                Error::Config(_)
            ),
            "timeout above the upper bound is rejected at resolve"
        );
    }

    #[test]
    fn valid_override_replaces_an_invalid_file_value() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "ssh_port = 0\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        assert!(loaded.ssh_port_set, "the file set ssh_port");
        let resolved = loaded
            .resolve(&ConfigOverrides {
                ssh_port: Some(2222),
                ..ConfigOverrides::default()
            })
            .unwrap();
        assert_eq!(resolved.ssh_port, 2222, "the valid override wins");
        assert!(resolved.ssh_port_explicit, "the override is explicit");
    }

    #[test]
    fn loaded_resolve_tracks_explicit_identity_and_ssh_port() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "ssh_port = 22\nidentity = \"\"\n").unwrap();
        let loaded = Config::load(Some(&path)).unwrap();
        let resolved = loaded.resolve(&ConfigOverrides::default()).unwrap();
        assert!(
            resolved.ssh_port_explicit,
            "a file ssh_port of 22 is explicit"
        );
        assert!(
            !resolved.identity_explicit,
            "an empty file identity is not explicit"
        );

        std::fs::write(&path, "identity = \"/tmp/custom_key\"\n").unwrap();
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

        let loaded = Config::load(Some(&path)).unwrap();
        let resolved = loaded
            .resolve(&ConfigOverrides {
                identity: Some(PathBuf::new()),
                ..ConfigOverrides::default()
            })
            .unwrap();
        assert!(
            !resolved.identity_explicit,
            "an empty CLI identity overrides the file and is not explicit"
        );
        assert_eq!(
            resolved.identity,
            default_identity(),
            "an empty CLI identity resolves to the default"
        );
    }

    #[test]
    fn host_key_mode_uses_lowercase_names() {
        let config: Config = toml::from_str("host_key = \"bundle\"\n").unwrap();
        assert_eq!(config.host_key, HostKeyMode::Bundle, "bundle parsed");
        let text = config.to_toml().unwrap();
        assert!(
            text.contains("host_key = \"bundle\""),
            "lowercase name: {text}"
        );
        let config: Config = toml::from_str("host_key = \"generate\"\n").unwrap();
        assert_eq!(config.host_key, HostKeyMode::Generate, "generate parsed");
    }

    #[test]
    fn apply_overrides_only_some_fields() {
        let mut config = Config::default();
        let overrides = ConfigOverrides {
            port: Some("/dev/ttyACM0".to_owned()),
            laptop_ip: Some(Ipv4Addr::new(10, 0, 0, 5)),
            radio_ip: Some(Ipv4Addr::new(10, 0, 0, 6)),
            identity: Some(PathBuf::from("/tmp/key")),
            probe_url: Some("https://example.test/x".to_owned()),
            http_port: Some(8080),
            ssh_port: Some(2222),
            state_dir: Some(PathBuf::from("/tmp/state")),
            timeout_seconds: Some(30),
            verify_reboot: Some(false),
            restore_url: Some(false),
            host_key: Some(HostKeyMode::Bundle),
            callsign: Some("W1AW   A".to_owned()),
            gateway_callsign: Some("W1AW   B".to_owned()),
            repeater_server: Some("dstargateway.org".to_owned()),
            wlan_ssid: Some("my-network".to_owned()),
            wlan_password: Some("secret".to_owned()),
            wlan_security: Some(WlanSecurity::Wpa3),
            verbose: Some(true),
        };
        config.apply(&overrides);
        assert_eq!(config.port.as_deref(), Some("/dev/ttyACM0"), "port applied");
        assert_eq!(
            config.laptop_ip,
            Some(Ipv4Addr::new(10, 0, 0, 5)),
            "laptop_ip applied"
        );
        assert_eq!(
            config.radio_ip,
            Some(Ipv4Addr::new(10, 0, 0, 6)),
            "radio_ip applied"
        );
        assert_eq!(
            config.identity.as_deref(),
            Some(Path::new("/tmp/key")),
            "identity applied"
        );
        assert_eq!(
            config.probe_url.as_deref(),
            Some("https://example.test/x"),
            "probe_url applied"
        );
        assert_eq!(config.http_port, 8080, "http_port applied");
        assert_eq!(config.ssh_port, 2222, "ssh_port applied");
        assert_eq!(
            config.state_dir.as_deref(),
            Some(Path::new("/tmp/state")),
            "state_dir applied"
        );
        assert_eq!(config.timeout_seconds, 30, "timeout applied");
        assert!(!config.verify_reboot, "verify_reboot applied");
        assert!(!config.restore_url, "restore_url applied");
        assert_eq!(config.host_key, HostKeyMode::Bundle, "host_key applied");
        assert_eq!(
            config.callsign.as_deref(),
            Some("W1AW   A"),
            "callsign applied"
        );
        assert_eq!(
            config.gateway_callsign.as_deref(),
            Some("W1AW   B"),
            "gateway_callsign applied"
        );
        assert_eq!(
            config.repeater_server.as_deref(),
            Some("dstargateway.org"),
            "repeater_server applied"
        );
        assert_eq!(
            config.wlan_ssid.as_deref(),
            Some("my-network"),
            "wlan_ssid applied"
        );
        assert_eq!(
            config.wlan_password.as_deref(),
            Some("secret"),
            "wlan_password applied"
        );
        assert_eq!(
            config.wlan_security,
            Some(WlanSecurity::Wpa3),
            "wlan_security applied"
        );
        assert!(config.verbose, "verbose applied");

        let unchanged = Config {
            ssh_port: 2200,
            verbose: true,
            ..Config::default()
        };
        let mut config = unchanged.clone();
        config.apply(&ConfigOverrides::default());
        assert_eq!(config, unchanged, "empty overrides change nothing");
    }

    #[test]
    fn resolve_fills_defaults() {
        let path = PathBuf::from("/tmp/config.toml");
        let resolved = Config::default().resolve(path.clone()).unwrap();
        assert_eq!(resolved.port, None, "port stays unset");
        assert_eq!(resolved.probe_url, None, "probe_url stays unset");
        assert_eq!(resolved.identity, default_identity(), "identity default");
        assert!(!resolved.identity_explicit, "identity is not explicit");
        assert_eq!(resolved.state_dir, default_state_dir(), "state_dir default");
        assert!(!resolved.ssh_port_explicit, "ssh_port is not explicit");
        assert_eq!(resolved.http_port, 0, "http_port default");
        assert_eq!(resolved.ssh_port, 22, "ssh_port default");
        assert_eq!(resolved.timeout_seconds, 120, "timeout default");
        assert!(resolved.verify_reboot, "verify_reboot default");
        assert!(resolved.restore_url, "restore_url default");
        assert_eq!(resolved.host_key, HostKeyMode::Generate, "host_key default");
        assert_eq!(resolved.callsign, None, "callsign stays unset");
        assert_eq!(
            resolved.gateway_callsign, None,
            "gateway_callsign stays unset"
        );
        assert_eq!(
            resolved.repeater_server, None,
            "repeater_server stays unset"
        );
        assert_eq!(resolved.wlan_ssid, None, "wlan_ssid stays unset");
        assert_eq!(resolved.wlan_password, None, "wlan_password stays unset");
        assert_eq!(resolved.wlan_security, None, "wlan_security stays unset");
        assert!(!resolved.verbose, "verbose default");
        assert_eq!(resolved.config_path, path, "config_path kept");
    }

    #[test]
    fn resolve_treats_empty_strings_as_unset() {
        let config = Config {
            port: Some(String::new()),
            probe_url: Some(String::new()),
            identity: Some(PathBuf::new()),
            state_dir: Some(PathBuf::new()),
            ..Config::default()
        };
        let resolved = config.resolve(PathBuf::from("config.toml")).unwrap();
        assert_eq!(resolved.port, None, "empty port is unset");
        assert_eq!(resolved.probe_url, None, "empty probe_url is unset");
        assert_eq!(
            resolved.identity,
            default_identity(),
            "empty identity default"
        );
        assert!(
            !resolved.identity_explicit,
            "empty identity is not explicit"
        );
        assert_eq!(
            resolved.state_dir,
            default_state_dir(),
            "empty state_dir default"
        );
    }

    #[test]
    fn resolve_treats_whitespace_only_dstar_overrides_as_unset() {
        let config = Config {
            callsign: Some("   ".to_owned()),
            gateway_callsign: Some("\t\n".to_owned()),
            repeater_server: Some(" ".to_owned()),
            ..Config::default()
        };
        let resolved = config.resolve(PathBuf::from("config.toml")).unwrap();
        assert_eq!(resolved.callsign, None, "blank callsign is unset");
        assert_eq!(
            resolved.gateway_callsign, None,
            "blank gateway_callsign is unset"
        );
        assert_eq!(
            resolved.repeater_server, None,
            "blank repeater_server is unset"
        );
    }

    #[test]
    fn resolve_preserves_wlan_whitespace() {
        let config = Config {
            wlan_ssid: Some("  my network  ".to_owned()),
            wlan_password: Some("  secret  ".to_owned()),
            ..Config::default()
        };
        let resolved = config.resolve(PathBuf::from("config.toml")).unwrap();
        assert_eq!(
            resolved.wlan_ssid.as_deref(),
            Some("  my network  "),
            "SSID whitespace is preserved"
        );
        assert_eq!(
            resolved.wlan_password.as_deref(),
            Some("  secret  "),
            "password whitespace is preserved"
        );
    }

    #[test]
    fn resolve_rejects_zero_ports_and_timeouts() {
        let config = Config {
            ssh_port: 0,
            ..Config::default()
        };
        assert!(
            matches!(
                config.resolve(PathBuf::from("config.toml")).unwrap_err(),
                Error::Config(_)
            ),
            "zero ssh_port is rejected"
        );
        let config = Config {
            timeout_seconds: 0,
            ..Config::default()
        };
        assert!(
            matches!(
                config.resolve(PathBuf::from("config.toml")).unwrap_err(),
                Error::Config(_)
            ),
            "zero timeout is rejected"
        );
        let config = Config {
            timeout_seconds: MAX_TIMEOUT_SECONDS + 1,
            ..Config::default()
        };
        assert!(
            matches!(
                config.resolve(PathBuf::from("config.toml")).unwrap_err(),
                Error::Config(_)
            ),
            "timeout above the upper bound is rejected"
        );
    }

    #[test]
    fn resolve_validates_probe_url() {
        for probe_url in [
            "ftp://example.test/x",
            "-O/tmp/x",
            "http://example.test/\u{e9}",
        ] {
            let config = Config {
                probe_url: Some(probe_url.to_owned()),
                ..Config::default()
            };
            assert!(
                matches!(
                    config.resolve(PathBuf::from("config.toml")).unwrap_err(),
                    Error::Config(_)
                ),
                "invalid probe URL is rejected: {probe_url}"
            );
        }
        let too_long = format!("http://example.test/{}", "a".repeat(URL_FIELD_LEN));
        let config = Config {
            probe_url: Some(too_long),
            ..Config::default()
        };
        assert!(
            matches!(
                config.resolve(PathBuf::from("config.toml")).unwrap_err(),
                Error::Config(_)
            ),
            "too-long probe URL is rejected"
        );
    }

    #[test]
    fn to_toml_round_trips_config() {
        let config = Config {
            port: Some("/dev/ttyACM0".to_owned()),
            laptop_ip: Some(Ipv4Addr::new(192, 168, 1, 10)),
            radio_ip: Some(Ipv4Addr::new(192, 168, 1, 42)),
            identity: Some(PathBuf::from("/tmp/key")),
            probe_url: Some("http://192.168.1.10:8000/x".to_owned()),
            http_port: 8000,
            ssh_port: 2222,
            state_dir: Some(PathBuf::from("/tmp/state")),
            timeout_seconds: 60,
            verify_reboot: false,
            restore_url: false,
            host_key: HostKeyMode::Bundle,
            callsign: Some("W1AW   A".to_owned()),
            gateway_callsign: Some("W1AW   B".to_owned()),
            repeater_server: Some("dstargateway.org".to_owned()),
            wlan_ssid: Some("my-network".to_owned()),
            wlan_password: Some("secret".to_owned()),
            wlan_security: Some(WlanSecurity::Wpa2Wpa3),
            verbose: true,
        };
        let text = config.to_toml().unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed, config, "TOML round trip");
    }

    #[test]
    fn wlan_security_uses_kebab_case_names() {
        for (text, expected) in [
            ("wpa2", WlanSecurity::Wpa2),
            ("wpa2-wpa3", WlanSecurity::Wpa2Wpa3),
            ("wpa3", WlanSecurity::Wpa3),
            ("open", WlanSecurity::Open),
        ] {
            let config: Config = toml::from_str(&format!("wlan_security = \"{text}\"\n")).unwrap();
            assert_eq!(config.wlan_security, Some(expected), "{text} parsed");
        }
        let text = Config {
            wlan_security: Some(WlanSecurity::Wpa2Wpa3),
            ..Config::default()
        }
        .to_toml()
        .unwrap();
        assert!(
            text.contains("wlan_security = \"wpa2-wpa3\""),
            "kebab-case name: {text}"
        );
    }

    #[test]
    fn to_toml_omits_unset_options() {
        let text = Config::default().to_toml().unwrap();
        assert!(
            !text.lines().any(|line| line.starts_with("port =")),
            "unset port omitted: {text}"
        );
        assert!(
            !text.contains("probe_url"),
            "unset probe_url omitted: {text}"
        );
        assert!(
            text.contains("ssh_port = 22"),
            "set ssh_port present: {text}"
        );
    }

    #[test]
    fn resolved_to_toml_contains_paths_and_omits_config_path() {
        let resolved = Config::default()
            .resolve(PathBuf::from("/tmp/config.toml"))
            .unwrap();
        let text = resolved.to_toml().unwrap();
        let value: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(
            value.get("ssh_port").and_then(toml::Value::as_integer),
            Some(22),
            "ssh_port serialized"
        );
        assert_eq!(
            value.get("host_key").and_then(toml::Value::as_str),
            Some("generate"),
            "host_key serialized"
        );
        assert!(
            value
                .get("identity")
                .and_then(toml::Value::as_str)
                .is_some(),
            "identity serialized"
        );
        assert!(
            value
                .get("state_dir")
                .and_then(toml::Value::as_str)
                .is_some(),
            "state_dir serialized"
        );
        assert!(
            value.get("config_path").is_none(),
            "config_path is omitted from round-trippable TOML"
        );
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.ssh_port, 22, "resolved TOML parses as Config");
        assert!(!text.contains("wlan_password"), "no password is set");
    }

    #[test]
    fn resolved_to_toml_does_not_show_the_password() {
        let config = Config {
            wlan_password: Some("secret".to_owned()),
            ..Config::default()
        };
        let resolved = config.resolve(PathBuf::from("/tmp/config.toml")).unwrap();
        let text = resolved.to_toml().unwrap();
        assert!(!text.contains("secret"), "the password: {text}");
        assert!(text.contains("# wlan_password is set"), "a note: {text}");
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.wlan_password, None, "it is a comment");
    }

    #[test]
    fn default_paths_have_platform_names() {
        let config = default_config_path();
        assert_eq!(
            config.file_name(),
            Some(std::ffi::OsStr::new("config.toml")),
            "config file name"
        );
        assert_eq!(
            config.parent().and_then(Path::file_name),
            Some(std::ffi::OsStr::new("tmd750-linux")),
            "config directory name"
        );
        let state = default_state_dir();
        assert_eq!(
            state.file_name(),
            Some(std::ffi::OsStr::new("tmd750-linux")),
            "state directory name"
        );
        let identity = default_identity();
        assert_eq!(
            identity.file_name(),
            Some(std::ffi::OsStr::new("tmd750-linux_ed25519")),
            "identity file name"
        );
        assert_eq!(
            identity.parent().and_then(Path::file_name),
            Some(std::ffi::OsStr::new(".ssh")),
            "identity directory name"
        );
    }
}
