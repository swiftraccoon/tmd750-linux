//! SSH command construction, verification, and local network discovery.
//!
//! The installer talks to the radio as `root` with a dedicated key and a
//! dedicated `known_hosts` file, which an [`SshClient`] holds. It also finds the
//! radio's address from the local ARP table when the DHCP lease changes.

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cli_console::aeprintln;
use ssh_key::{HashAlg, PublicKey};

use crate::error::{Error, Result};
use crate::stop::Stop;

/// SSH connection target for the radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    /// Host name or IPv4 address of the radio.
    pub host: String,
    /// TCP port of the SSH server.
    pub port: u16,
}

/// Address used only to select the default route interface.
const ROUTE_PROBE_ADDRESS: &str = "192.0.2.1:80";

/// Output marker that proves the remote shell is root.
pub(crate) const ROOT_MARKER: &str = "uid=0(root)";

/// Command used to probe an SSH login.
const PROBE_COMMAND: &str = "id";

/// Command used to reboot the radio.
const REBOOT_COMMAND: &str = "systemctl reboot";

/// Command that prints what [`parse_dropbear_run`] reads, a line each.
const DROPBEAR_RUN_COMMAND: &str = "systemctl show -p MainPID --value dropbear.service && \
    cat /proc/sys/kernel/random/boot_id && \
    systemctl show -p ExecMainStartTimestampMonotonic --value dropbear.service";

/// The null device for OpenSSH configuration options.
#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
/// The null device for OpenSSH configuration options.
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";

/// ARP lookup commands for macOS.
const ARP_MACOS: &[(&str, &[&str])] = &[("arp", &["-an"])];

/// ARP lookup commands for Linux.
const ARP_LINUX: &[(&str, &[&str])] = &[("ip", &["neigh"]), ("arp", &["-an"])];

/// ARP lookup commands for Windows.
const ARP_WINDOWS: &[(&str, &[&str])] = &[("arp", &["-a"])];

/// Build an `ssh` command for the radio.
///
/// The command uses the given private key, restricts identities to that key,
/// disables password and passphrase prompts, isolates user and global SSH
/// configuration, accepts a new host key on first use, writes host keys to
/// `known_hosts` when one is given, and uses server keepalives.
#[must_use]
pub fn ssh_command(
    key: &Path,
    target: &SshTarget,
    known_hosts: Option<&Path>,
    command: &str,
) -> Command {
    let mut cmd = Command::new("ssh");
    let _ = cmd.arg("-i").arg(key);
    let _ = cmd.arg("-p").arg(target.port.to_string());
    let _ = cmd.arg("-F").arg(NULL_DEVICE);
    let _ = cmd.arg("-o").arg("IdentitiesOnly=yes");
    let _ = cmd.arg("-o").arg("BatchMode=yes");
    let _ = cmd.arg("-o").arg("ConnectTimeout=5");
    let _ = cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");
    let _ = cmd
        .arg("-o")
        .arg(format!("GlobalKnownHostsFile={NULL_DEVICE}"));
    let _ = cmd.arg("-o").arg("HashKnownHosts=no");
    let _ = cmd.arg("-o").arg("UpdateHostKeys=no");
    let _ = cmd.arg("-o").arg("ControlMaster=no");
    let _ = cmd.arg("-o").arg("ServerAliveInterval=5");
    let _ = cmd.arg("-o").arg("ServerAliveCountMax=3");
    if let Some(path) = known_hosts {
        let _ = cmd.arg("-o").arg(format!(
            "UserKnownHostsFile={}",
            quote_ssh_option_value(path.to_string_lossy().as_ref())
        ));
    }
    let _ = cmd.arg("-o").arg("LogLevel=ERROR");
    let _ = cmd.arg(format!("root@{}", target.host));
    let _ = cmd.arg(command);
    let _ = cmd.stdin(Stdio::null());
    cmd
}

/// Build the manual `ssh` command line printed for the user.
///
/// The port is omitted when it is 22. The key path and target are quoted for
/// the current platform. The printed line is a manual login command; it omits
/// the installer's `-o` options.
#[must_use]
pub fn ssh_command_line(key: &Path, target: &SshTarget) -> String {
    let mut line = String::from("ssh -i ");
    line.push_str(&display_quote(key.to_string_lossy().as_ref()));
    if target.port != 22 {
        line.push_str(" -p ");
        line.push_str(&target.port.to_string());
    }
    line.push(' ');
    line.push_str(&display_quote(&format!("root@{}", target.host)));
    line
}

/// Quote a value for the printed command line on the current platform.
pub(crate) fn display_quote(value: &str) -> String {
    #[cfg(windows)]
    {
        if value.is_empty() {
            return String::from("\"\"");
        }
        let safe = value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b'=' | b',' | b'\\'
                )
        });
        if safe {
            return value.to_owned();
        }
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push('"');
        for character in value.chars() {
            if character == '"' {
                quoted.push_str("\\\"");
            } else {
                quoted.push(character);
            }
        }
        quoted.push('"');
        quoted
    }
    #[cfg(not(windows))]
    {
        shell_quote(value)
    }
}

/// Quote a value for an OpenSSH `-o` option.
///
/// OpenSSH splits unquoted option values at whitespace, so a path containing
/// spaces must be wrapped in double quotes with embedded quotes and
/// backslashes escaped. `%` is escaped as `%%` because OpenSSH expands `%`
/// tokens. OpenSSH also expands `${VAR}` and a leading `~`, and passes embedded
/// newlines through; paths that contain those forms are used as OpenSSH
/// interprets them.
fn quote_ssh_option_value(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

/// Create the parent directory of a dedicated `known_hosts` file.
fn ensure_known_hosts_parent(known_hosts: &Path) -> Result<()> {
    if let Some(parent) = known_hosts.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Ssh(format!(
                "could not create the known_hosts directory {}: {error}",
                parent.display()
            ))
        })?;
    }
    Ok(())
}

/// Logs in to the radio as root with one key.
///
/// Every `ssh` that it starts is out of reach of Ctrl-C, so that a command which
/// changes the radio is not cut off. The [`Stop`] ends the waits instead.
#[derive(Debug, Clone)]
pub struct SshClient {
    key: PathBuf,
    port: u16,
    known_hosts: PathBuf,
    stop: Stop,
    /// Where `ssh` is looked for, unless that is the `PATH` of this program.
    search_path: Option<OsString>,
}

impl SshClient {
    /// A client that logs in at `port` with the private key `key`, and keeps the
    /// host keys of the radio in the file `known_hosts`.
    #[must_use]
    pub fn new(key: &Path, port: u16, known_hosts: &Path, stop: &Stop) -> Self {
        Self {
            key: key.to_owned(),
            port,
            known_hosts: known_hosts.to_owned(),
            stop: stop.clone(),
            search_path: None,
        }
    }

    /// Look for `ssh` in `path`, a list like that of the variable `PATH`.
    #[must_use]
    pub fn with_search_path(mut self, path: OsString) -> Self {
        self.search_path = Some(path);
        self
    }

    /// The radio at `host`, with the port of this client.
    #[must_use]
    pub fn target(&self, host: &str) -> SshTarget {
        SshTarget {
            host: host.to_owned(),
            port: self.port,
        }
    }

    /// Run `command` on the radio at `host` and return its standard output. A stop
    /// does not end it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Ssh`] if `ssh` cannot be started or the `known_hosts`
    /// directory cannot be created, and [`Error::SshCommand`] when the remote
    /// command exits with a non-zero status.
    pub fn run(&self, host: &str, command: &str) -> Result<String> {
        ensure_known_hosts_parent(&self.known_hosts)?;
        let target = self.target(host);
        let mut ssh = ssh_command(&self.key, &target, Some(&self.known_hosts), command);
        if let Some(path) = &self.search_path {
            let _ = ssh.env("PATH", path);
        }
        keep_from_ctrl_c(&mut ssh);
        let output = ssh
            .output()
            .map_err(|err| Error::Ssh(format!("could not run ssh for root@{host}: {err}")))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
            (true, true) => String::new(),
            (true, false) => stderr.into_owned(),
            (false, true) => stdout.into_owned(),
            (false, false) => format!("{stdout}\n{stderr}"),
        };
        Err(Error::SshCommand {
            target: format!("root@{host}"),
            command: command.to_owned(),
            exit_code: output.status.code(),
            output: combined,
        })
    }

    /// Like [`Self::run`], for a command that only reads: a stop ends the wait.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::run`], and [`Error::Stopped`] after a stop.
    pub fn ask(&self, host: &str, command: &str) -> Result<String> {
        let (client, host, command) = (self.clone(), host.to_owned(), command.to_owned());
        self.stop.wait_for(move || client.run(&host, &command))?
    }

    /// Wait until one of `hosts` accepts a root SSH login, and return it.
    ///
    /// They are tried in order until `timeout` expires. The error has the last SSH
    /// failure then, so a host key mismatch or a connection error is visible.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Ssh`] if `hosts` is empty or if the timeout expires, and
    /// [`Error::Stopped`] after a stop.
    pub fn wait_for_login(&self, hosts: &[String], timeout: Duration) -> Result<String> {
        let probe = |target: &SshTarget| self.ask(&target.host, PROBE_COMMAND);
        let (host, _id) = wait_for_ssh_with(hosts, self.port, timeout, &self.stop, probe)?;
        Ok(host)
    }

    /// Ask the radio to reboot. A stop does not end the call.
    ///
    /// A successful `systemctl reboot` normally exits zero. A dropped connection
    /// can make `ssh` exit non-zero even though the reboot started, so the error
    /// is returned for the caller to report while it verifies the restart.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::run`].
    pub fn reboot(&self, host: &str) -> Result<()> {
        let _output = self.run(host, REBOOT_COMMAND)?;
        Ok(())
    }

    /// Read which run of Dropbear answers.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::ask`], and [`Error::Ssh`] when the radio
    /// returns no process ID or no boot ID.
    pub fn dropbear_run(&self, host: &str) -> Result<DropbearRun> {
        parse_dropbear_run(&self.ask(host, DROPBEAR_RUN_COMMAND)?)
    }

    /// The SHA-256 fingerprint of the host key that the radio at `host` has shown,
    /// as [`host_key_fingerprint`] finds it.
    #[must_use]
    pub fn fingerprint(&self, host: &str) -> Option<String> {
        host_key_fingerprint(&self.known_hosts, host, self.port)
    }

    /// Accept another host key at the next login.
    ///
    /// A failure to remove the file is only a warning: the next login then says that
    /// the host key has changed.
    pub fn forget_host_keys(&self) {
        let removed = std::fs::remove_file(&self.known_hosts);
        if let Err(error) = removed
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let file = self.known_hosts.display();
            aeprintln!("Warning: could not remove {file}: {error}");
        }
    }
}

/// Keep Ctrl-C from `command`. A terminal sends it to the whole process group.
#[cfg(unix)]
fn keep_from_ctrl_c(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;

    let _ = command.process_group(0);
}

/// Keep Ctrl-C from `command`. A console sends it to the whole process group.
#[cfg(windows)]
fn keep_from_ctrl_c(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    let _ = command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}

/// One run of Dropbear on the radio. Another one means that the radio or the
/// service has started again.
///
/// The process ID alone does not tell: a start can give the same one again. Nor
/// does the boot ID: `QuickBoot` keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropbearRun {
    pid: String,
    boot_id: String,
    /// When systemd started it, in microseconds. Empty where systemd does not say.
    started: String,
}

/// Parse the output of [`DROPBEAR_RUN_COMMAND`].
fn parse_dropbear_run(output: &str) -> Result<DropbearRun> {
    let mut lines = output.lines();
    Ok(DropbearRun {
        pid: parse_pid(lines.next().unwrap_or_default())?,
        boot_id: parse_boot_id(lines.next().unwrap_or_default())?,
        started: lines.next().unwrap_or_default().trim().to_owned(),
    })
}

/// Parse the first non-empty line as a numeric PID.
fn parse_pid(output: &str) -> Result<String> {
    let pid = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| Error::Ssh("the radio returned an empty Dropbear PID".to_owned()))?;
    if pid.is_empty()
        || !pid.bytes().all(|byte| byte.is_ascii_digit())
        || pid.bytes().all(|byte| byte == b'0')
    {
        return Err(Error::Ssh(format!(
            "the radio returned an invalid Dropbear PID: {pid}"
        )));
    }
    Ok(pid.to_owned())
}

/// Parse the first non-empty line as a kernel boot ID.
fn parse_boot_id(output: &str) -> Result<String> {
    let id = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| Error::Ssh("the radio returned an empty boot ID".to_owned()))?;
    if !is_boot_id(id) {
        return Err(Error::Ssh(format!(
            "the radio returned an invalid boot ID: {id}"
        )));
    }
    Ok(id.to_owned())
}

/// Whether `id` has the UUID shape of a Linux kernel boot ID.
fn is_boot_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// Return the SHA-256 fingerprint of the radio's host key from `known_hosts`.
///
/// A line for the host and port is preferred. A bare host line matches only
/// port 22; a non-default port matches `[host]:port`. Hashed entries cannot be
/// matched directly. When no line matches, the fingerprint is returned only if
/// the file contains exactly one distinct key.
#[must_use]
pub fn host_key_fingerprint(known_hosts: &Path, host: &str, port: u16) -> Option<String> {
    let contents = std::fs::read_to_string(known_hosts).ok()?;
    let bracketed = format!("[{host}]:{port}");
    let mut distinct: Vec<String> = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('@') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(host_field) = fields.next() else {
            continue;
        };
        let Some(key_type) = fields.next() else {
            continue;
        };
        let Some(key_data) = fields.next() else {
            continue;
        };
        let openssh = format!("{key_type} {key_data}");
        let Ok(public_key) = PublicKey::from_openssh(&openssh) else {
            continue;
        };
        let fingerprint = public_key.fingerprint(HashAlg::Sha256).to_string();
        if !distinct.contains(&fingerprint) {
            distinct.push(fingerprint.clone());
        }
        let matches_host = host_field == bracketed.as_str() || (port == 22 && host_field == host);
        if matches_host {
            return Some(fingerprint);
        }
    }
    if distinct.len() == 1 {
        distinct.pop()
    } else {
        None
    }
}

/// Wait for a root SSH login using a probe function, retaining the last error.
///
/// Returns the address that answered and the output of the probe.
fn wait_for_ssh_with(
    candidates: &[String],
    port: u16,
    timeout: Duration,
    stop: &Stop,
    mut probe: impl FnMut(&SshTarget) -> Result<String>,
) -> Result<(String, String)> {
    if candidates.is_empty() {
        return Err(Error::Ssh("no candidate radio addresses".to_string()));
    }
    let deadline = deadline_after(timeout);
    let mut last_error: Option<String> = None;
    loop {
        for host in candidates {
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break;
            }
            let target = SshTarget {
                host: host.clone(),
                port,
            };
            match probe(&target) {
                Ok(output) if output.contains(ROOT_MARKER) => {
                    return Ok((host.clone(), output));
                }
                Ok(output) => {
                    last_error = Some(format!("{host}: SSH login is not root: {}", output.trim()));
                }
                Err(error @ Error::Stopped(_)) => return Err(error),
                Err(error) => last_error = Some(format!("{host}: {error}")),
            }
        }
        let now = Instant::now();
        if deadline.is_some_and(|deadline| now >= deadline) {
            let detail = last_error.unwrap_or_else(|| "no SSH response".to_owned());
            return Err(Error::Ssh(format!(
                "timed out after {} waiting for SSH on {} (last error: {detail})",
                format_duration(timeout),
                candidates.join(", ")
            )));
        }
        let sleep = deadline.map_or(Duration::from_secs(1), |deadline| {
            deadline
                .saturating_duration_since(now)
                .min(Duration::from_secs(1))
        });
        stop.sleep(sleep)?;
    }
}

/// Format a duration for a message, keeping subsecond values visible.
pub(crate) fn format_duration(duration: Duration) -> String {
    if duration.as_secs() > 0 {
        format!("{} seconds", duration.as_secs())
    } else {
        format!("{} ms", duration.as_millis())
    }
}

/// Compute a deadline, or `None` when the duration overflows `Instant`.
pub(crate) fn deadline_after(timeout: Duration) -> Option<Instant> {
    Instant::now().checked_add(timeout)
}

/// Return the local IPv4 address used for the default route.
///
/// # Errors
///
/// Returns an error if no local socket can be opened, the default route probe
/// fails, or the selected address is not IPv4 or is unspecified.
pub fn default_ipv4() -> Result<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0")
        .map_err(|error| Error::Ssh(format!("could not open the route probe socket: {error}")))?;
    socket
        .connect(ROUTE_PROBE_ADDRESS)
        .map_err(|error| Error::Ssh(format!("could not probe the default route: {error}")))?;
    let local = socket
        .local_addr()
        .map_err(|error| Error::Ssh(format!("could not read the route probe address: {error}")))?;
    match local.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Ok(ip),
        IpAddr::V4(_) => Err(Error::Ssh(
            "the default route selected the unspecified IPv4 address".to_string(),
        )),
        IpAddr::V6(_) => Err(Error::Ssh(
            "default route does not use an IPv4 address".to_string(),
        )),
    }
}

/// Find the IPv4 addresses that currently own a MAC address.
///
/// The local neighbor table is read with `arp -an` on `macOS`, `ip neigh` and
/// `arp -an` on Linux, and `arp -a` on Windows. All matching addresses are
/// returned in table order.
#[must_use]
pub fn find_ips_by_mac(mac: &str) -> Vec<Ipv4Addr> {
    let Some(wanted) = normalize_mac(mac) else {
        return Vec::new();
    };
    let commands: &[(&str, &[&str])] = match std::env::consts::OS {
        "linux" => ARP_LINUX,
        "windows" => ARP_WINDOWS,
        _ => ARP_MACOS,
    };
    let mut found = Vec::new();
    for &(program, args) in commands {
        let Ok(output) = Command::new(program).args(args.iter().copied()).output() else {
            continue;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        for (ip, entry_mac) in parse_arp(&text) {
            if entry_mac == wanted && !found.contains(&ip) {
                found.push(ip);
            }
        }
    }
    found
}

/// Parse an ARP or neighbor table in `macOS`, Linux, or Windows format.
///
/// Each returned entry is an IPv4 address and its normalized MAC address.
#[must_use]
pub fn parse_arp(text: &str) -> Vec<(Ipv4Addr, String)> {
    let mut entries = Vec::new();
    for line in text.lines() {
        if let Some(entry) = parse_arp_line(line) {
            entries.push(entry);
        }
    }
    entries
}

/// Parse one line of an ARP or neighbor table.
fn parse_arp_line(line: &str) -> Option<(Ipv4Addr, String)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    if let Some(ip_token) = tokens
        .iter()
        .find(|token| token.starts_with('(') && token.ends_with(')'))
    {
        let ip_text = ip_token.strip_prefix('(')?.strip_suffix(')')?;
        let ip = ip_text.parse::<Ipv4Addr>().ok()?;
        let at = tokens.iter().position(|token| *token == "at")?;
        let mac = normalize_mac(tokens.get(at + 1)?)?;
        return Some((ip, mac));
    }
    if let Some(lladdr) = tokens.iter().position(|token| *token == "lladdr") {
        let ip = tokens.first()?.parse::<Ipv4Addr>().ok()?;
        let mac = normalize_mac(tokens.get(lladdr + 1)?)?;
        return Some((ip, mac));
    }
    let ip = tokens.first()?.parse::<Ipv4Addr>().ok()?;
    let mac = normalize_mac(tokens.get(1)?)?;
    Some((ip, mac))
}

/// Normalize a MAC address to lowercase colon-separated form.
///
/// Accepts colon-separated, hyphen-separated, and 12-digit hexadecimal forms.
/// Each group may have one or two digits.
#[must_use]
pub fn normalize_mac(mac: &str) -> Option<String> {
    let trimmed = mac.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() == 12 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let mut normalized = String::with_capacity(17);
        for (index, byte) in trimmed.bytes().enumerate() {
            if index > 0 && index % 2 == 0 {
                normalized.push(':');
            }
            normalized.push(char::from(byte.to_ascii_lowercase()));
        }
        return Some(normalized);
    }
    let separator = if trimmed.contains(':') {
        ':'
    } else if trimmed.contains('-') {
        '-'
    } else {
        return None;
    };
    let mut normalized = String::with_capacity(17);
    let mut count = 0_usize;
    for part in trimmed.split(separator) {
        if count >= 6
            || part.is_empty()
            || part.len() > 2
            || !part.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        if count > 0 {
            normalized.push(':');
        }
        if part.len() == 1 {
            normalized.push('0');
        }
        for byte in part.bytes() {
            normalized.push(char::from(byte.to_ascii_lowercase()));
        }
        count += 1;
    }
    (count == 6).then_some(normalized)
}

/// Quote a value for a POSIX shell command line.
///
/// Safe characters are returned unchanged. Other values are wrapped in single
/// quotes, with embedded single quotes escaped.
#[must_use]
pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return String::from("''");
    }
    let safe = value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b'=' | b','
            )
    });
    if safe {
        return value.to_string();
    }
    shell_quote_always(value)
}

/// Quote a value for a POSIX shell command line, always with single quotes.
pub(crate) fn shell_quote_always(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::stop::tests::assert_stops;

    #[test]
    fn command_line_omits_default_port() {
        let target = SshTarget {
            host: "192.168.1.42".to_string(),
            port: 22,
        };
        let line = ssh_command_line(Path::new("/tmp/key"), &target);

        assert_eq!(
            line, "ssh -i /tmp/key root@192.168.1.42",
            "default port should be omitted"
        );
    }

    #[test]
    fn command_line_includes_custom_port_and_quotes_key() {
        let target = SshTarget {
            host: "192.168.1.42".to_string(),
            port: 2222,
        };
        let line = ssh_command_line(Path::new("/tmp/my key"), &target);
        #[cfg(windows)]
        let expected = "ssh -i \"/tmp/my key\" -p 2222 root@192.168.1.42";
        #[cfg(not(windows))]
        let expected = "ssh -i '/tmp/my key' -p 2222 root@192.168.1.42";

        assert_eq!(
            line, expected,
            "custom port and quoted key path should be printed"
        );
    }

    #[test]
    fn ssh_command_contains_expected_options() {
        let target = SshTarget {
            host: "192.168.1.42".to_string(),
            port: 2222,
        };
        let cmd = ssh_command(
            Path::new("/tmp/key"),
            &target,
            Some(Path::new("/tmp/known_hosts")),
            "id",
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();

        assert_eq!(args[0], "-i", "key option should come first");
        assert_eq!(args[1], "/tmp/key", "key path should follow -i");
        assert!(args.contains(&"-p".to_string()), "port option should exist");
        assert!(args.contains(&"2222".to_string()), "port should be 2222");
        assert!(args.contains(&"-F".to_string()), "user config is disabled");
        assert!(
            args.contains(&NULL_DEVICE.to_string()),
            "null device is used"
        );
        assert!(
            args.contains(&"IdentitiesOnly=yes".to_string()),
            "IdentitiesOnly should be set"
        );
        assert!(
            args.contains(&"BatchMode=yes".to_string()),
            "BatchMode should be set"
        );
        assert!(
            args.contains(&"ConnectTimeout=5".to_string()),
            "ConnectTimeout should be set"
        );
        assert!(
            args.contains(&"StrictHostKeyChecking=accept-new".to_string()),
            "StrictHostKeyChecking should accept new hosts"
        );
        assert!(
            args.contains(&format!("GlobalKnownHostsFile={NULL_DEVICE}")),
            "global known_hosts should be isolated"
        );
        assert!(
            args.contains(&"HashKnownHosts=no".to_string()),
            "known_hosts hashing should be disabled"
        );
        assert!(
            args.contains(&"UpdateHostKeys=no".to_string()),
            "host key updates should be disabled"
        );
        assert!(
            args.contains(&"ControlMaster=no".to_string()),
            "control masters should be disabled"
        );
        assert!(
            args.contains(&"ServerAliveInterval=5".to_string()),
            "server keepalives should be enabled"
        );
        assert!(
            args.contains(&"ServerAliveCountMax=3".to_string()),
            "server keepalive count should be set"
        );
        assert!(
            args.contains(&"UserKnownHostsFile=\"/tmp/known_hosts\"".to_string()),
            "known_hosts path should be quoted"
        );
        assert!(
            args.contains(&"LogLevel=ERROR".to_string()),
            "LogLevel should be ERROR"
        );
        assert!(
            args.contains(&"root@192.168.1.42".to_string()),
            "target should be root@host"
        );
        assert_eq!(args.last().map(String::as_str), Some("id"), "command last");
    }

    #[test]
    fn ssh_command_without_known_hosts_omits_the_option() {
        let target = SshTarget {
            host: "192.168.1.42".to_string(),
            port: 22,
        };
        let cmd = ssh_command(Path::new("/tmp/key"), &target, None, "id");
        let args: Vec<String> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("UserKnownHostsFile=")),
            "no known_hosts option when none is given: {args:?}"
        );
    }

    #[test]
    fn ssh_command_quotes_known_hosts_path_with_spaces() {
        let target = SshTarget {
            host: "192.168.1.42".to_string(),
            port: 22,
        };
        let cmd = ssh_command(
            Path::new("/tmp/key"),
            &target,
            Some(Path::new(
                "/Users/example/Library/Application Support/tmd750-linux/known_hosts",
            )),
            "id",
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();

        assert!(
            args.contains(
                &"UserKnownHostsFile=\"/Users/example/Library/Application Support/tmd750-linux/known_hosts\""
                    .to_string()
            ),
            "a path with spaces must be quoted for OpenSSH: {args:?}"
        );
    }

    #[test]
    fn ssh_option_quoting_escapes_quotes_backslashes_and_percent() {
        assert_eq!(
            quote_ssh_option_value(r#"a "b" c\d"#),
            r#""a \"b\" c\\d""#,
            "embedded quotes and backslashes are escaped"
        );
        assert_eq!(
            quote_ssh_option_value("/tmp/a%20b"),
            "\"/tmp/a%%20b\"",
            "percent tokens are escaped"
        );
    }

    #[test]
    fn dropbear_pid_is_trimmed_and_validated() {
        assert_eq!(parse_pid(" 1397 \n").unwrap(), "1397", "the PID is trimmed");
        assert!(parse_pid(" \n").is_err(), "an empty PID is an error");
        assert!(
            parse_pid("not-a-pid").is_err(),
            "a non-numeric PID is an error"
        );
        assert!(
            parse_pid("0").is_err(),
            "systemd's zero PID for an inactive service is an error"
        );
        assert!(
            parse_pid("warning\n1397\n").is_err(),
            "a warning line is not silently accepted"
        );
    }

    #[test]
    fn boot_id_is_trimmed_and_validated() {
        assert_eq!(
            parse_boot_id(" 12345678-1234-1234-1234-123456789abc \n").unwrap(),
            "12345678-1234-1234-1234-123456789abc",
            "boot ID is trimmed"
        );
        assert!(
            parse_boot_id(" \n").is_err(),
            "an empty boot ID is an error"
        );
        assert!(
            parse_boot_id("1234-abcd").is_err(),
            "a non-UUID boot ID is an error"
        );
        assert!(
            parse_boot_id("warning\n12345678-1234-1234-1234-123456789abc\n").is_err(),
            "a warning line is not silently accepted"
        );
    }

    #[test]
    fn forgets_host_keys_and_ignores_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, "192.168.1.42 ssh-ed25519 AAAA\n").unwrap();
        let ssh = SshClient::new(&dir.path().join("key"), 22, &path, &Stop::default());
        ssh.forget_host_keys();
        assert!(!path.exists(), "known_hosts should be removed");
        ssh.forget_host_keys();
    }

    /// Make a program of a shell script.
    ///
    /// A shell writes the file. Linux runs none that is open for writing, and what
    /// another test starts meanwhile would have it open if this process had.
    #[cfg(unix)]
    pub(crate) fn write_program(path: &Path, script: &str) {
        const WRITE: &str = r#"printf '#!/bin/sh\n%s\n' "$1" > "$0" && chmod 755 "$0""#;

        let mut shell = Command::new("/bin/sh");
        let _ = shell.args(["-c", WRITE]).arg(path).arg(script);
        assert!(shell.status().unwrap().success(), "{}", path.display());
    }

    /// A list for [`SshClient::with_search_path`] that begins with `dir`.
    #[cfg(unix)]
    pub(crate) fn search_path_from(dir: &Path) -> OsString {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::iter::once(dir.to_owned()).chain(std::env::split_paths(&path));
        std::env::join_paths(dirs).unwrap()
    }

    /// A client whose `ssh` is `script`.
    #[cfg(unix)]
    fn client_with(dir: &Path, script: &str, stop: &Stop) -> SshClient {
        write_program(&dir.join("ssh"), script);
        SshClient::new(&dir.join("key"), 22, &dir.join("known_hosts"), stop)
            .with_search_path(search_path_from(dir))
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_ends_each_wait_for_ssh() {
        const LONG: Duration = Duration::from_secs(60);
        let hosts = ["192.0.2.1".to_owned()];
        let dir = tempfile::tempdir().unwrap();

        let hangs = |stop: &Stop| client_with(dir.path(), "exec sleep 60", stop);
        assert_stops(|stop| hangs(&stop).ask("192.0.2.1", "id"));
        assert_stops(|stop| hangs(&stop).wait_for_login(&hosts, LONG));
        assert_stops(|stop| hangs(&stop).dropbear_run("192.0.2.1"));

        let refused = |stop: &Stop| client_with(dir.path(), "exit 255", stop);
        assert_stops(|stop| refused(&stop).wait_for_login(&hosts, LONG));
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_leaves_a_command_that_changes_the_radio_alone() {
        let dir = tempfile::tempdir().unwrap();
        let stop = Stop::default();
        stop.ask(cli_console::Signal::Interrupt);
        let own = format!("ps -o pgid= -p $$ -p {}", std::process::id());
        let groups = client_with(dir.path(), &own, &stop).run("radio", "");
        let groups = groups.unwrap();
        let groups: Vec<&str> = groups.split_whitespace().collect();
        assert_eq!(groups.len(), 2, "that of ssh and that of this program");
        assert_ne!(groups[0], groups[1], "Ctrl-C goes to this program alone");
    }

    #[test]
    fn a_restart_is_another_run_of_dropbear() {
        const BOOT: &str = "12345678-1234-1234-1234-123456789abc";
        const OTHER_BOOT: &str = "87654321-1234-1234-1234-123456789abc";
        let run = |pid: &str, boot: &str, started: &str| {
            parse_dropbear_run(&format!("{pid}\n{boot}\n{started}\n")).unwrap()
        };
        let before = run("1397", BOOT, "8123456");
        assert_eq!(run("1397", BOOT, "8123456"), before, "it still runs");
        for (after, what) in [
            (run("1398", BOOT, "8123456"), "process"),
            (run("1397", OTHER_BOOT, "8123456"), "boot"),
            (run("1397", BOOT, "8123999"), "time of the start"),
        ] {
            assert_ne!(after, before, "another {what}");
        }
        let without_time = parse_dropbear_run(&format!("1397\n{BOOT}\n\n")).unwrap();
        assert_eq!(without_time.started, "", "systemd need not say when");
        assert!(
            parse_dropbear_run(&format!("0\n{BOOT}\n0\n")).is_err(),
            "Dropbear does not run"
        );
        assert!(parse_dropbear_run("1397\n").is_err(), "no boot ID");
    }

    #[test]
    fn wait_for_ssh_reports_the_last_error() {
        let candidates = vec!["192.168.1.42".to_owned()];
        let stop = Stop::default();
        let short = Duration::from_millis(10);
        let error = wait_for_ssh_with(&candidates, 22, short, &stop, |_target| {
            Err(Error::Ssh("host key changed".to_owned()))
        })
        .unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("host key changed"),
            "the last SSH error must be included: {text}"
        );
        assert!(
            text.contains("192.168.1.42"),
            "the candidate must be named: {text}"
        );
        assert!(
            text.contains("ms"),
            "subsecond timeouts are shown in milliseconds: {text}"
        );
    }

    #[test]
    fn wait_for_ssh_rejects_a_non_root_login() {
        let candidates = vec!["192.168.1.42".to_owned()];
        let stop = Stop::default();
        let short = Duration::from_millis(10);
        let error = wait_for_ssh_with(&candidates, 22, short, &stop, |_target| {
            Ok("uid=1000(user)\n".to_owned())
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("not root"),
            "a non-root login is reported: {error}"
        );
    }

    #[test]
    fn wait_for_ssh_tries_candidates_in_order() {
        let candidates = vec!["first".to_owned(), "second".to_owned()];
        let mut tried = Vec::new();
        let stop = Stop::default();
        let second = Duration::from_secs(1);
        let (host, output) = wait_for_ssh_with(&candidates, 22, second, &stop, |target| {
            tried.push(target.host.clone());
            if target.host == "second" {
                Ok("uid=0(root)\n".to_owned())
            } else {
                Err(Error::Ssh("not ready".to_owned()))
            }
        })
        .unwrap();
        assert_eq!(host, "second", "the answering candidate is returned");
        assert!(output.contains(ROOT_MARKER), "root output is returned");
        assert_eq!(
            tried,
            vec!["first".to_owned(), "second".to_owned()],
            "candidates are tried in order"
        );
    }

    #[test]
    fn parses_macos_arp_output() {
        let text = "? (192.168.1.42) at 0:11:22:33:44:55 on en0 ifscope [ethernet]\n\
                    ? (192.168.1.43) at a:b:c:d:e:f on en0 ifscope permanent [ethernet]\n\
                    ? (192.168.1.44) at (incomplete) on en0 ifscope [ethernet]\n";
        let entries = parse_arp(text);

        assert_eq!(entries.len(), 2, "incomplete entries should be skipped");
        assert_eq!(
            entries[0],
            (
                "192.168.1.42".parse::<Ipv4Addr>().unwrap(),
                "00:11:22:33:44:55".to_string()
            ),
            "macOS entry should be normalized"
        );
        assert_eq!(
            entries[1],
            (
                "192.168.1.43".parse::<Ipv4Addr>().unwrap(),
                "0a:0b:0c:0d:0e:0f".to_string()
            ),
            "short macOS MAC groups should be padded"
        );
    }

    #[test]
    fn parses_linux_neighbor_and_arp_output() {
        let neighbor = "192.168.1.50 dev wlan0 lladdr 00:11:22:33:44:55 REACHABLE\n\
                        192.168.1.51 dev wlan0 FAILED\n";
        let entries = parse_arp(neighbor);
        assert_eq!(
            entries.len(),
            1,
            "failed neighbor entries should be skipped"
        );
        assert_eq!(
            entries[0],
            (
                "192.168.1.50".parse::<Ipv4Addr>().unwrap(),
                "00:11:22:33:44:55".to_string()
            ),
            "neighbor entry should be parsed"
        );

        let arp = "? (192.168.1.52) at 00:11:22:33:44:66 [ether] on wlan0\n";
        let entries = parse_arp(arp);
        assert_eq!(entries.len(), 1, "Linux arp entry should be parsed");
        assert_eq!(
            entries[0],
            (
                "192.168.1.52".parse::<Ipv4Addr>().unwrap(),
                "00:11:22:33:44:66".to_string()
            ),
            "Linux arp entry should be normalized"
        );
    }

    #[test]
    fn parses_windows_arp_output() {
        let text = "Interface: 192.168.1.2 --- 0x4\n\
                    \x20 Internet Address      Physical Address      Type\n\
                    \x20 192.168.1.60          00-11-22-33-44-77     dynamic\n\
                    \x20 192.168.1.61          ff-ff-ff-ff-ff-ff     static\n";
        let entries = parse_arp(text);

        assert_eq!(entries.len(), 2, "Windows entries should be parsed");
        assert_eq!(
            entries[0],
            (
                "192.168.1.60".parse::<Ipv4Addr>().unwrap(),
                "00:11:22:33:44:77".to_string()
            ),
            "Windows dynamic entry should be normalized"
        );
        assert_eq!(
            entries[1],
            (
                "192.168.1.61".parse::<Ipv4Addr>().unwrap(),
                "ff:ff:ff:ff:ff:ff".to_string()
            ),
            "Windows static entry should be normalized"
        );
    }

    #[test]
    fn parses_arp_with_tabs_and_extra_spaces() {
        let text = "?   (192.168.1.70)\tat\t00:11:22:33:44:88  on en0\n\
                    192.168.1.71\tdev\twlan0\tlladdr\t00:11:22:33:44:99\tREACHABLE\n";
        let entries = parse_arp(text);
        assert_eq!(entries.len(), 2, "tab-separated entries are parsed");
        assert_eq!(
            entries[0].1, "00:11:22:33:44:88",
            "macOS tab entry is normalized"
        );
        assert_eq!(
            entries[1].1, "00:11:22:33:44:99",
            "Linux tab entry is normalized"
        );
    }

    #[test]
    fn skips_ipv6_arp_entries() {
        let text = "fe80::1 dev wlan0 lladdr 00:11:22:33:44:55 REACHABLE\n";
        assert!(
            parse_arp(text).is_empty(),
            "IPv6 neighbor entries are skipped"
        );
    }

    #[test]
    fn normalizes_mac_addresses() {
        assert_eq!(
            normalize_mac("00:11:22:33:44:55"),
            Some("00:11:22:33:44:55".to_string()),
            "colon form should be preserved"
        );
        assert_eq!(
            normalize_mac("00-11-22-33-44-55"),
            Some("00:11:22:33:44:55".to_string()),
            "hyphen form should become colon form"
        );
        assert_eq!(
            normalize_mac("001122334455"),
            Some("00:11:22:33:44:55".to_string()),
            "bare hex should be split into groups"
        );
        assert_eq!(
            normalize_mac("A:B:C:D:E:F"),
            Some("0a:0b:0c:0d:0e:0f".to_string()),
            "short groups should be padded and lowercased"
        );
        assert_eq!(normalize_mac("00:11:22:33:44"), None, "five groups fail");
        assert_eq!(
            normalize_mac("00:11:22:33:44:55:66"),
            None,
            "seven groups fail"
        );
        assert_eq!(normalize_mac("00:11:22:33:44:zz"), None, "bad hex fails");
        assert_eq!(
            normalize_mac("00:11-22:33:44:55"),
            None,
            "mixed separators fail"
        );
        assert_eq!(
            normalize_mac("00112233445z"),
            None,
            "invalid 12-digit form fails"
        );
        assert_eq!(normalize_mac(""), None, "empty input fails");
    }

    #[test]
    fn quotes_shell_values() {
        assert_eq!(shell_quote("plain"), "plain", "safe value stays unchanged");
        assert_eq!(
            shell_quote("/tmp/my key"),
            "'/tmp/my key'",
            "space should be quoted"
        );
        assert_eq!(
            shell_quote("it's"),
            "'it'\\''s'",
            "single quote should be escaped"
        );
        assert_eq!(
            shell_quote("a$b`c\nd"),
            "'a$b`c\nd'",
            "dollar, backtick and newline are quoted"
        );
        assert_eq!(shell_quote(""), "''", "empty value should be quoted");
    }

    #[test]
    fn invalid_mac_finds_no_address() {
        assert!(
            find_ips_by_mac("not-a-mac").is_empty(),
            "invalid MAC returns no addresses"
        );
    }

    #[test]
    fn reads_host_key_fingerprint_from_known_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let private =
            ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519)
                .unwrap();
        let public = private.public_key();
        let expected = public.fingerprint(HashAlg::Sha256).to_string();
        let line = format!("192.168.1.42 {}\n", public.to_openssh().unwrap());
        std::fs::write(&path, line).unwrap();

        assert_eq!(
            host_key_fingerprint(&path, "192.168.1.42", 22),
            Some(expected.clone()),
            "matching host should return the fingerprint"
        );
        assert_eq!(
            host_key_fingerprint(&path, "192.168.1.43", 22),
            Some(expected),
            "another host should fall back to the only key"
        );
        assert_eq!(
            host_key_fingerprint(&dir.path().join("missing"), "192.168.1.42", 22),
            None,
            "missing file should return none"
        );

        std::fs::write(&path, "not a key\n").unwrap();
        assert_eq!(
            host_key_fingerprint(&path, "192.168.1.42", 22),
            None,
            "malformed line should return none"
        );
    }

    #[test]
    fn host_key_fingerprint_handles_ports_hashes_and_multiple_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let first = ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519)
            .unwrap();
        let second =
            ssh_key::PrivateKey::random(&mut rand_core::OsRng, ssh_key::Algorithm::Ed25519)
                .unwrap();
        let first_fp = first.public_key().fingerprint(HashAlg::Sha256).to_string();
        let second_fp = second.public_key().fingerprint(HashAlg::Sha256).to_string();
        let contents = format!(
            "@cert-authority example.test {}\n\
             [192.168.1.42]:2222 {}\n\
             |1|salt|hash {}\n",
            first.public_key().to_openssh().unwrap(),
            second.public_key().to_openssh().unwrap(),
            first.public_key().to_openssh().unwrap()
        );
        std::fs::write(&path, contents).unwrap();

        assert_eq!(
            host_key_fingerprint(&path, "192.168.1.42", 2222),
            Some(second_fp),
            "bracketed host and port matches"
        );
        assert_eq!(
            host_key_fingerprint(&path, "192.168.1.42", 22),
            None,
            "multiple distinct keys do not fall back for another port"
        );
        assert_eq!(
            host_key_fingerprint(&path, "other", 22),
            None,
            "multiple distinct keys do not fall back for another host"
        );
        let only_hashed = format!(
            "|1|salt|hash {}\n",
            first.public_key().to_openssh().unwrap()
        );
        std::fs::write(&path, only_hashed).unwrap();
        assert_eq!(
            host_key_fingerprint(&path, "192.168.1.42", 22),
            Some(first_fp),
            "a single hashed key falls back"
        );
    }
}
