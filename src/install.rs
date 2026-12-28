//! Install, status, uninstall and URL restore flows.
//!
//! [`install`] stores a temporary reflector hosts URL in the radio that starts a
//! root command channel, installs Dropbear and the SSH key on the persistent p19
//! overlay, restores the URL and verifies SSH before and after a reboot.
//! [`status`], [`uninstall`] and [`restore_url`] inspect or undo the
//! installation.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cli_console::{aeprintln, aprintln};
use kenwood_tmd750::tm_d750::Written;
use kenwood_tmd750::{Identity, TmD750};
use tmd750_panel::overlay::Overlay;

use crate::bundle;
use crate::config::{HostKeyMode, ResolvedConfig};
use crate::error::{Error, Result};
use crate::key::{self, SshKey};
use crate::overlay;
use crate::plan::Plan;
use crate::radio::{self, Changes};
use crate::server::RadioServer;
use crate::shell;
use crate::ssh::{self, SshTarget};
use crate::state::{self, State};
use crate::url;

/// Iteration bound of the `/p` command loop.
const LOOP_LIMIT: u32 = 300;
/// Timeout for one command on the radio.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout for the SSH check before the reboot.
const SSH_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Minimum wait for SSH after a reboot or USB read.
///
/// The radio's `QuickBoot` shutdown can stay in progress for several minutes.
const REBOOT_TIMEOUT: Duration = Duration::from_mins(10);

/// Use at least [`REBOOT_TIMEOUT`] for waits that follow a radio restart.
fn reboot_timeout(timeout: Duration) -> Duration {
    timeout.max(REBOOT_TIMEOUT)
}
/// Minimum free space on p19 in KiB.
const MIN_FREE_KIB: u64 = 4096;
/// `mDNS` name of the radio.
const MDNS_NAME: &str = "stm32mp1-ex5240.local";
/// Said when the state names no payload.
const URL_IS_BACK: &str = "The original reflector hosts URL is back in the radio already";

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    /// The private SSH key path on the laptop.
    pub key_path: PathBuf,
    /// The public SSH key path on the laptop.
    pub public_key_path: PathBuf,
    /// The radio's IPv4 address after the install.
    pub radio_ip: Option<Ipv4Addr>,
    /// The `ssh` command line to log in as root.
    pub ssh_command: String,
    /// Whether SSH was verified after the reboot.
    pub verified_reboot: bool,
    /// The state file path.
    pub state_path: PathBuf,
    /// Backup files saved on the laptop.
    pub backup_files: Vec<PathBuf>,
    /// The SSH host key fingerprint, when known.
    pub host_key_fingerprint: Option<String>,
}

/// What a status check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReport {
    /// Which radio answered on USB, when one did.
    pub radio: Option<Identity>,
    /// Whether the radio holds the original reflector hosts URL, when known.
    pub url_matches_original: Option<bool>,
    /// The private SSH key path.
    pub key_path: PathBuf,
    /// Whether SSH login as root succeeded.
    pub ssh_ok: bool,
    /// The SSH command output, when SSH succeeded.
    pub ssh_output: Option<String>,
    /// Whether `dropbear.service` is active, when checked.
    pub dropbear_active: Option<bool>,
    /// The `systemctl is-active` state text, when known.
    pub dropbear_state: Option<String>,
    /// The state file path.
    pub state_path: PathBuf,
}

/// What an uninstall did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallReport {
    /// Paths removed from the radio.
    pub removed: Vec<String>,
    /// Whether `/etc/passwd` was restored from the backup.
    pub passwd_restored: bool,
}

/// What a URL restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// The original reflector hosts URL, which the radio holds again.
    pub url: String,
    /// The `.d750` backup file, when the radio changed.
    pub backup_file: Option<PathBuf>,
}

/// Numbered progress lines for the installer.
struct Progress {
    /// The number of the last step.
    step: u32,
}

impl Progress {
    /// A progress counter before the first step.
    const fn new() -> Self {
        Self { step: 0 }
    }

    /// Print the next numbered step.
    fn begin(&mut self, message: &str) {
        self.step += 1;
        let step = self.step;
        aprintln!("{step}. {message}");
    }

    /// Print an indented detail line.
    fn detail(&self, message: &str) {
        debug_assert!(self.step > 0, "detail printed before the first step");
        aprintln!("   {message}");
    }

    /// Print the next step, for which the radio starts again.
    fn begin_session(&mut self, message: &str) {
        self.begin(message);
        self.detail("The radio stops receiving for about half a minute and then starts again");
    }

    /// Print what a step changed in the radio.
    fn changes(&self, changes: &Changes) {
        for line in changes.lines() {
            self.detail(&line);
        }
    }
}

/// The result of the install steps after the URL write.
struct InstallOutcome {
    /// The effective SSH host, an IPv4 address or the mDNS name.
    host: String,
    /// The radio's IPv4 address, when known.
    radio_ip: Option<Ipv4Addr>,
    /// Whether SSH was verified after the reboot.
    verified_reboot: bool,
    /// The SSH host key fingerprint, when known.
    host_key_fingerprint: Option<String>,
}

/// Install Dropbear and the SSH key on the radio, then verify SSH.
///
/// # Errors
///
/// Returns an error when the radio is not found or not ready, when the URL write
/// or a radio command fails, when SSH cannot be verified before the reboot, or
/// when the state cannot be saved. After the URL write, the original URL is
/// restored on a best-effort basis before the error is returned.
pub async fn install(config: &ResolvedConfig) -> Result<InstallReport> {
    bundle::verify()?;
    let state_path = State::path(&config.state_dir);
    let previous = load_state(&state_path)?;
    let mut progress = Progress::new();
    progress.begin("Selecting the laptop IPv4 address");
    let laptop_ip = config.laptop_ip.map_or_else(ssh::default_ipv4, Ok)?;
    progress.detail(&format!("Laptop IPv4 address: {laptop_ip}"));
    progress.begin(&format!(
        "Loading or generating the SSH key: {}",
        config.identity.display()
    ));
    let ssh_key = key::load_or_generate(&config.identity)?;
    progress.detail(&format!("Public key fingerprint: {}", ssh_key.fingerprint));
    let (server, payload) = prepare_server(config, &ssh_key, laptop_ip, &mut progress)?;
    let (mut radio, _identity) = find_radio(config, &mut progress).await?;
    progress.begin_session("Storing the settings and the temporary reflector hosts URL");
    let prepared = radio::prepare(&mut radio, config, &ssh_key, &payload, previous).await;
    let (mut state, changes) = prepared.inspect_err(advise_restore)?;
    progress.changes(&changes);
    progress.detail(&format!("State saved: {}", state_path.display()));

    let known_hosts = known_hosts_path(config);
    let outcome = {
        let mut steps = InstallSteps {
            config,
            radio: &mut radio,
            server: &server,
            ssh_key: &ssh_key,
            state: &mut state,
            state_path: &state_path,
            known_hosts: &known_hosts,
            progress,
        };
        steps.run().await
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            aeprintln!();
            aeprintln!("Install failed: {error}");
            restore_best_effort(&mut radio, &mut state, &config.state_dir).await;
            server.quit();
            server.shutdown();
            return Err(error);
        }
    };

    state.host_key_fingerprint = outcome.host_key_fingerprint;
    state.save(&state_path)?;
    server.shutdown();
    let verified_reboot = outcome.verified_reboot;
    let target = SshTarget {
        host: outcome.host.clone(),
        port: config.ssh_port,
    };
    let ssh_command = ssh::ssh_command_line(&ssh_key.private_path, &target);
    print_summary(
        config,
        &ssh_key,
        &state,
        &outcome.host,
        outcome.radio_ip,
        verified_reboot,
        &ssh_command,
    );
    let backup_files = state.backup_files.iter().map(PathBuf::from).collect();
    Ok(InstallReport {
        key_path: ssh_key.private_path.clone(),
        public_key_path: ssh_key.public_path.clone(),
        radio_ip: outcome.radio_ip,
        ssh_command,
        verified_reboot,
        state_path,
        backup_files,
        host_key_fingerprint: state.host_key_fingerprint.clone(),
    })
}

/// Read the radio and print what an install would change. Nothing is written.
///
/// # Errors
///
/// Returns an error when the radio is not found or cannot be read.
pub async fn check(config: &ResolvedConfig) -> Result<Plan> {
    let mut progress = Progress::new();
    let (mut radio, _identity) = find_radio(config, &mut progress).await?;
    progress.begin_session("Reading the radio's settings and WLAN networks");
    let plan = radio::check(&mut radio, config).await?;
    for line in plan.lines() {
        progress.detail(&line);
    }
    Ok(plan)
}

/// Load the state at `path`, or `None` when nothing was installed.
fn load_state(path: &Path) -> Result<Option<State>> {
    path.exists().then(|| State::load(path)).transpose()
}

/// Find the radio, wait until it answers, and print which one it is.
async fn find_radio(
    config: &ResolvedConfig,
    progress: &mut Progress,
) -> Result<(TmD750, Identity)> {
    progress.begin("Finding the radio on USB");
    let (radio, identity) = radio::find(config.port.as_deref()).await?;
    progress.detail(&format!("Radio: {identity} (port {})", radio.endpoint()));
    Ok((radio, identity))
}

/// Say how to go on when the call that stores the payload failed after a write.
fn advise_restore(error: &Error) {
    if let Error::Radio(error) = error
        && error.written() != Written::Nothing
    {
        aeprintln!(
            "The radio can hold the temporary URL. Run `tmd750-linux restore-url` when it answers again."
        );
    }
}

/// Start the HTTP server and build the URL payload.
fn prepare_server(
    config: &ResolvedConfig,
    ssh_key: &SshKey,
    laptop_ip: Ipv4Addr,
    progress: &mut Progress,
) -> Result<(RadioServer, String)> {
    progress.begin("Starting the local HTTP server");
    let server = RadioServer::start(
        laptop_ip,
        config.http_port,
        config.ssh_port,
        &ssh_key.public_key,
        config.host_key,
        LOOP_LIMIT,
    )?;
    server.set_verbose(config.verbose);
    progress.detail(&format!("Serving {}", server.base_url()));
    progress.begin("Building the reflector hosts URL payload");
    let payload = url::build_payload(config.probe_url.as_deref(), laptop_ip, server.port())?;
    progress.detail(&format!("Payload ({} bytes): {payload}", payload.len()));
    Ok((server, payload))
}

/// Put the original URL back and print what changed. Returns the backup file, when
/// the radio changed.
async fn restore_original_url(
    radio: &mut TmD750,
    state: &mut State,
    state_dir: &Path,
    progress: &mut Progress,
) -> Result<Option<PathBuf>> {
    progress.begin_session("Restoring the original reflector hosts URL");
    let changes = radio::restore(radio, state, state_dir).await?;
    progress.changes(&changes);
    Ok(changes.backup)
}

/// Put the original URL back after a failed install, unless it is back already.
async fn restore_best_effort(radio: &mut TmD750, state: &mut State, state_dir: &Path) {
    if state.url.payload.is_some() {
        aeprintln!("Restoring the original reflector hosts URL (best effort)");
        match radio::restore(radio, state, state_dir).await {
            Ok(changes) => {
                aeprintln!("Original URL restored.");
                for line in changes.lines() {
                    aeprintln!("{line}");
                }
            }
            Err(error) => {
                aeprintln!("Warning: could not restore the URL: {error}");
                aeprintln!("Run `tmd750-linux restore-url` after checking the radio.");
            }
        }
    }
    aeprintln!("State: {}", State::path(state_dir).display());
    aeprintln!("Backups: {}", state::backups_dir(state_dir).display());
}

/// Print the final install summary.
fn print_summary(
    config: &ResolvedConfig,
    ssh_key: &SshKey,
    state: &State,
    host: &str,
    radio_ip: Option<Ipv4Addr>,
    verified_reboot: bool,
    ssh_command: &str,
) {
    let state_path = State::path(&config.state_dir);
    let backups_dir = state::backups_dir(&config.state_dir);
    aprintln!();
    aprintln!("SSH access is ready.");
    aprintln!("  Private key: {}", ssh_key.private_path.display());
    aprintln!("  Radio:       root@{host}");
    if let Some(ip) = radio_ip
        && ip.to_string() != host
    {
        aprintln!("  IPv4:        {ip}");
    }
    aprintln!("  Command:     {ssh_command}");
    if let Some(fingerprint) = state.host_key_fingerprint.as_deref() {
        aprintln!("  Host key:    {fingerprint}");
    }
    let reboot_text = if !config.verify_reboot {
        "skipped"
    } else if verified_reboot {
        "yes"
    } else {
        "no"
    };
    aprintln!("  Verified after reboot: {reboot_text}");
    aprintln!("  Backups:     {}", backups_dir.display());
    aprintln!("  State:       {}", state_path.display());
    aprintln!("  Uninstall:   tmd750-linux uninstall");
    if config.verify_reboot && !verified_reboot {
        aprintln!(
            "Reboot verification failed. Power-cycle the radio and run `tmd750-linux status`."
        );
        aprintln!("Manual login: {ssh_command}");
    }
}

/// The install steps after the URL write.
struct InstallSteps<'a> {
    /// The resolved configuration.
    config: &'a ResolvedConfig,
    /// The radio on USB.
    radio: &'a mut TmD750,
    /// The local HTTP server.
    server: &'a RadioServer,
    /// The SSH key.
    ssh_key: &'a SshKey,
    /// The installer state.
    state: &'a mut State,
    /// The state file path.
    state_path: &'a Path,
    /// The dedicated `known_hosts` path.
    known_hosts: &'a Path,
    /// The progress counter.
    progress: Progress,
}

impl InstallSteps<'_> {
    /// Run all steps after the URL write.
    async fn run(&mut self) -> Result<InstallOutcome> {
        let radio_ip = self.wait_for_radio()?;
        let passwd = self.check_environment()?;
        self.backup_files(&passwd)?;
        self.install_bundle()?;
        self.verify_dropbear()?;
        self.install_authorized_keys()?;
        self.install_passwd(&passwd)?;
        self.install_optional_files()?;
        self.install_head_guard()?;
        self.install_units()?;
        self.start_dropbear()?;
        let target = self.verify_ssh(radio_ip)?;
        let host_key_fingerprint =
            ssh::host_key_fingerprint(self.known_hosts, &target.host, target.port);
        self.server.quit();
        self.restore_url().await?;
        let verified = self.verify_reboot(radio_ip, &target);
        let (host, effective_ip, verified_reboot) = match verified {
            Some((host, ip)) => (host, ip.or(Some(radio_ip)), true),
            None => (radio_ip.to_string(), Some(radio_ip), false),
        };
        Ok(InstallOutcome {
            host,
            radio_ip: effective_ip,
            verified_reboot,
            host_key_fingerprint,
        })
    }

    /// Save the state after a mutating step.
    fn save_state(&self) -> Result<()> {
        self.state.save(self.state_path)
    }

    /// The configured wait timeout.
    const fn timeout(&self) -> Duration {
        Duration::from_secs(self.config.timeout_seconds)
    }

    /// Run one command on the radio, printing it when verbose.
    fn run_command(&self, command: &str) -> Result<String> {
        if self.config.verbose {
            self.progress.detail(&format!("$ {command}"));
        }
        shell::run_checked(self.server, command, COMMAND_TIMEOUT)
    }

    /// Wait for the radio to contact the HTTP server.
    fn wait_for_radio(&mut self) -> Result<Ipv4Addr> {
        self.progress.begin(&format!(
            "Waiting for the radio to contact {} (timeout {} s)",
            self.server.base_url(),
            self.config.timeout_seconds
        ));
        let radio_ip = self.server.wait_for_radio(self.timeout())?;
        self.progress
            .detail(&format!("Radio contacted the server from {radio_ip}"));
        self.state.radio.ip = Some(radio_ip);
        self.state.save(self.state_path)?;
        Ok(radio_ip)
    }

    /// Check root, the p19 mount, free space, the WLAN MAC and the system files.
    fn check_environment(&mut self) -> Result<String> {
        self.progress.begin("Checking the radio environment");
        let id = self.run_command("id")?;
        if !id.contains(ssh::ROOT_MARKER) {
            return Err(Error::Message(format!(
                "expected a root shell, got: {}",
                id.trim()
            )));
        }
        let wget_help = self.run_command("wget --help 2>&1 || true")?;
        if !wget_help.contains("--post-file") && !wget_help.contains("--post-data") {
            return Err(Error::Message(
                "the radio's wget supports neither --post-file nor --post-data; the command channel cannot post output"
                    .to_owned(),
            ));
        }
        let mounts = self.run_command("grep ' /etc ' /proc/mounts")?;
        if !Overlay::Etc.is_mounted(&mounts) {
            return Err(Error::Message(format!(
                "p19 is not mounted on /etc as expected: {}",
                mounts.trim()
            )));
        }
        let free = self.run_command("df -Pk /mnt 2>/dev/null | awk 'NR==2 {print $4}'")?;
        let free_kib = free.trim().parse::<u64>().map_err(|error| {
            Error::Message(format!(
                "could not read the free space on /mnt: {error}: {}",
                free.trim()
            ))
        })?;
        if free_kib < MIN_FREE_KIB {
            return Err(Error::Message(format!(
                "p19 has {free_kib} KiB free; at least {MIN_FREE_KIB} KiB is required"
            )));
        }
        let mac_text = self.run_command("cat /sys/class/net/wlan0/address 2>/dev/null || true")?;
        let mac = ssh::normalize_mac(mac_text.trim());
        if let Some(mac) = &mac {
            self.state.radio.mac = Some(mac.clone());
            self.state.save(self.state_path)?;
        }
        let version = self.run_command(
            "cat /etc/version 2>/dev/null || cat /etc/os-release 2>/dev/null || echo unknown",
        )?;
        let passwd = self.run_command("cat /etc/passwd")?;
        self.progress.detail(&format!(
            "System: {}",
            version.lines().next().unwrap_or("unknown")
        ));
        self.progress
            .detail(&format!("Free space on p19: {free_kib} KiB"));
        Ok(passwd)
    }

    /// Back up the existing p19 files on the radio.
    fn backup_files(&mut self, passwd: &str) -> Result<()> {
        self.progress
            .begin("Backing up existing files on the radio");
        let backup_dir = overlay::backup_dir(&state::backup_stamp());
        let script = backup_script(&backup_dir);
        let _output = self.run_command(&script)?;
        self.state.p19_backup_dir = Some(backup_dir.clone());
        if self.state.original_passwd.is_none() {
            self.state.original_passwd = Some(passwd.to_owned());
        }
        self.save_state()?;
        self.progress
            .detail(&format!("Backup directory: {backup_dir}"));
        Ok(())
    }

    /// Download the bundle files, symlinks and checksums, then verify them.
    fn install_bundle(&mut self) -> Result<()> {
        self.progress.begin("Downloading the Dropbear bundle");
        let base = self.server.base_url();
        let include_host_key = matches!(self.config.host_key, HostKeyMode::Bundle);
        let bundle_hash = bundle_host_key_sha256()?;
        let remote_hash = self.remote_file_sha256(overlay::HOST_KEY)?;
        match host_key_action(self.config.host_key, remote_hash.as_deref(), &bundle_hash) {
            HostKeyAction::RemoveBundled => {
                let _output =
                    self.run_command(&format!("rm -f {}", ssh::shell_quote(overlay::HOST_KEY)))?;
                remove_known_hosts(self.known_hosts);
            }
            HostKeyAction::Overwrite => remove_known_hosts(self.known_hosts),
            HostKeyAction::Keep => {}
        }
        let script = bundle_script(base, include_host_key);
        let _output = self.run_command(&script)?;
        for file in bundle::FILES {
            if !include_host_key && file.path == bundle::HOST_KEY_PATH {
                continue;
            }
            push_unique(
                &mut self.state.installed_files,
                format!("{}/{}", overlay::DROPBEAR_DIR, file.path),
            );
        }
        for (path, _target) in bundle::SYMLINKS {
            push_unique(
                &mut self.state.installed_files,
                format!("{}/{}", overlay::DROPBEAR_DIR, path),
            );
        }
        self.save_state()?;
        Ok(())
    }

    /// Return the SHA-256 hex digest of a remote file, or `None` when absent.
    fn remote_file_sha256(&self, path: &str) -> Result<Option<String>> {
        let quoted = ssh::shell_quote(path);
        let output = self.run_command(&format!(
            "if [ -e {quoted} ]; then sha256sum {quoted}; else echo missing; fi"
        ))?;
        let text = output.trim();
        if text == "missing" {
            return Ok(None);
        }
        let digest = text.split_whitespace().next().ok_or_else(|| {
            Error::Message(format!("sha256sum returned no digest for {path}: {text}"))
        })?;
        if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::Message(format!(
                "sha256sum returned an invalid digest for {path}: {digest}"
            )));
        }
        Ok(Some(digest.to_owned()))
    }

    /// Verify that Dropbear runs and resolves its libraries.
    fn verify_dropbear(&mut self) -> Result<()> {
        self.progress.begin("Verifying the Dropbear runtime");
        let version_command = format!(
            "LD_LIBRARY_PATH={} {} -V",
            overlay::DROPBEAR_LIB_DIR,
            overlay::DROPBEAR_BIN
        );
        let version = self.run_command(&version_command)?;
        if !version.contains("Dropbear") {
            return Err(Error::Message(format!(
                "dropbear -V did not report Dropbear: {}",
                version.trim()
            )));
        }
        let list_command = format!(
            "LD_LIBRARY_PATH={} /lib/ld-linux-armhf.so.3 --list {}",
            overlay::DROPBEAR_LIB_DIR,
            overlay::DROPBEAR_BIN
        );
        let list = self.run_command(&list_command)?;
        if list.contains("not found") {
            return Err(Error::Message(format!(
                "a Dropbear library was not found: {}",
                list.trim()
            )));
        }
        self.progress
            .detail(version.lines().next().unwrap_or("Dropbear"));
        Ok(())
    }

    /// Install the public key at both `authorized_keys` paths.
    fn install_authorized_keys(&mut self) -> Result<()> {
        self.progress.begin("Installing the public key");
        let script = authorized_keys_script(self.server.base_url());
        let _output = self.run_command(&script)?;
        push_unique(
            &mut self.state.installed_files,
            overlay::AUTHORIZED_KEYS.to_owned(),
        );
        push_unique(
            &mut self.state.installed_files,
            overlay::AUTHORIZED_KEYS_PARITY.to_owned(),
        );
        self.save_state()?;
        Ok(())
    }

    /// Edit root's home in `/etc/passwd` and install it atomically.
    fn install_passwd(&mut self, passwd: &str) -> Result<()> {
        self.progress.begin("Updating /etc/passwd for root's home");
        let edited = overlay::edit_passwd(passwd, overlay::ROOT_HOME)?;
        if edited != passwd {
            self.server.set_file("passwd", edited.into_bytes());
            let script = passwd_script(self.server.base_url());
            let _output = self.run_command(&script)?;
        }
        let current = self.run_command("cat /etc/passwd")?;
        if overlay::root_home(&current) != Some(overlay::ROOT_HOME) {
            return Err(Error::Message(format!(
                "root's home in /etc/passwd is not {} after the edit",
                overlay::ROOT_HOME
            )));
        }
        push_unique(&mut self.state.installed_files, overlay::PASSWD.to_owned());
        self.save_state()?;
        Ok(())
    }

    /// Copy shadow and `ld.so.cache` to p19 when they are absent there.
    fn install_optional_files(&mut self) -> Result<()> {
        self.progress
            .begin("Copying shadow and ld.so.cache to p19 if absent");
        let upper = Overlay::Etc.upper();
        let shadow_script = format!(
            "set -e\nif [ -e {upper}/shadow ]; then echo present; elif [ -e {} ]; then cp {} {upper}/shadow && chmod {:o} {upper}/shadow && echo added; else echo absent; fi",
            overlay::SHADOW,
            overlay::SHADOW,
            overlay::MODE_SHADOW
        );
        let shadow = self.run_command(&shadow_script)?;
        if shadow.trim() == "added" {
            push_unique(&mut self.state.added_files, overlay::SHADOW.to_owned());
        }
        let cache_script = format!(
            "set -e\nif [ -e {upper}/ld.so.cache ]; then echo present; elif [ -e {} ]; then cp {} {upper}/ld.so.cache && chmod {:o} {upper}/ld.so.cache && echo added; else echo absent; fi",
            overlay::LD_SO_CACHE,
            overlay::LD_SO_CACHE,
            overlay::MODE_FILE
        );
        let cache = self.run_command(&cache_script)?;
        if cache.trim() == "added" {
            push_unique(&mut self.state.added_files, overlay::LD_SO_CACHE.to_owned());
        }
        self.save_state()?;
        Ok(())
    }

    /// Guard the panel profile so an interactive SSH login does not start a
    /// second panel program.
    fn install_head_guard(&mut self) -> Result<()> {
        self.progress.begin("Guarding the panel profile script");
        let path = ssh::shell_quote(overlay::HEAD_PROFILE);
        let exists = self.run_command(&format!(
            "if [ -f {path} ]; then echo present; else echo missing; fi"
        ))?;
        if exists.trim() == "missing" {
            self.progress.detail(&format!(
                "{} is not present; skipped",
                overlay::HEAD_PROFILE
            ));
            return Ok(());
        }
        let current = self.run_command(&format!("cat {path}"))?;
        let guarded = overlay::guard_head_profile(&current)?;
        if guarded == current {
            self.progress
                .detail(&format!("{} already has the guard", overlay::HEAD_PROFILE));
            return Ok(());
        }
        self.server
            .set_file("ex5240-head.sh", guarded.clone().into_bytes());
        let script = head_profile_script(self.server.base_url());
        let _output = self.run_command(&script)?;
        let written = self.run_command(&format!("cat {path}"))?;
        if written != guarded {
            return Err(Error::Message(format!(
                "{} does not match the guarded script after the write",
                overlay::HEAD_PROFILE
            )));
        }
        push_unique(
            &mut self.state.installed_files,
            overlay::HEAD_PROFILE.to_owned(),
        );
        self.save_state()?;
        self.progress
            .detail(&format!("Guarded {}", overlay::HEAD_PROFILE));
        Ok(())
    }

    /// Write the unit, drop-in, `armhf.conf` and wants symlink.
    fn install_units(&mut self) -> Result<()> {
        self.progress
            .begin("Writing the Dropbear unit, drop-in and library configuration");
        self.server.set_file(
            "dropbear.service",
            overlay::dropbear_unit(self.config.ssh_port).into_bytes(),
        );
        self.server.set_file(
            "10-dropbear.conf",
            overlay::wpa_dropin().as_bytes().to_vec(),
        );
        self.server
            .set_file("armhf.conf", overlay::armhf_conf().as_bytes().to_vec());
        let script = units_script(self.server.base_url());
        let _output = self.run_command(&script)?;
        for path in [
            overlay::UNIT.to_owned(),
            overlay::WANTS_LINK.to_owned(),
            overlay::DROPIN.to_owned(),
            overlay::ARMHF_CONF.to_owned(),
        ] {
            push_unique(&mut self.state.installed_files, path);
        }
        self.save_state()?;
        Ok(())
    }

    /// Start Dropbear and check that it is active with a host key and process.
    fn start_dropbear(&mut self) -> Result<()> {
        self.progress.begin("Starting Dropbear");
        let active = self.run_command(start_dropbear_script())?;
        if active.trim() != "active" {
            return Err(Error::Message(format!(
                "dropbear.service is not active: {}",
                active.trim()
            )));
        }
        let deadline = Instant::now() + reboot_timeout(self.timeout());
        loop {
            let host_key = self.run_command(&host_key_check_script())?;
            if host_key.trim() == "present" {
                break;
            }
            if Instant::now() >= deadline {
                return Err(Error::Message(format!(
                    "Dropbear host key {} was not created",
                    overlay::HOST_KEY
                )));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let process = self.run_command(
            "pid=$(systemctl show -p MainPID --value dropbear.service); test \"$pid\" -gt 0 && test -e \"/proc/$pid/exe\" && echo running || true",
        )?;
        if process.trim() != "running" {
            return Err(Error::Message(
                "dropbear.service is active but has no running process".to_owned(),
            ));
        }
        self.progress.detail("dropbear.service is active");
        Ok(())
    }

    /// Verify SSH login as root with the generated key.
    fn verify_ssh(&mut self, radio_ip: Ipv4Addr) -> Result<SshTarget> {
        self.progress
            .begin("Verifying SSH login with the generated key");
        remove_known_hosts(self.known_hosts);
        let mut candidates = vec![radio_ip.to_string()];
        if let Some(ip) = self.config.radio_ip {
            push_unique(&mut candidates, ip.to_string());
        }
        let (host, _output) = ssh::wait_for_ssh(
            &self.ssh_key.private_path,
            &candidates,
            self.config.ssh_port,
            self.known_hosts,
            SSH_CHECK_TIMEOUT,
        )?;
        let target = SshTarget {
            host,
            port: self.config.ssh_port,
        };
        let uname = ssh::verify(
            &self.ssh_key.private_path,
            &target,
            self.known_hosts,
            "id; uname -a",
        )?;
        if !uname.contains(ssh::ROOT_MARKER) {
            return Err(Error::Message(format!(
                "SSH login is not root: {}",
                uname.trim()
            )));
        }
        let resolved = target
            .host
            .parse::<Ipv4Addr>()
            .ok()
            .or_else(|| resolve_ipv4(&target.host));
        self.state.radio.ip = resolved;
        self.save_state()?;
        self.progress.detail(uname.trim());
        Ok(target)
    }

    /// Restore the original reflector hosts URL unless `--keep-url` was given.
    async fn restore_url(&mut self) -> Result<()> {
        if !self.config.restore_url {
            self.progress
                .begin("Keeping the injected reflector hosts URL");
            return Ok(());
        }
        let state_dir = &self.config.state_dir;
        let _backup =
            restore_original_url(self.radio, self.state, state_dir, &mut self.progress).await?;
        Ok(())
    }

    /// Wait for SSH after the URL restore before reading the pre-reboot PID.
    fn wait_for_pre_reboot_target(&self, radio_ip: Ipv4Addr, target: &SshTarget) -> SshTarget {
        let mut pre_reboot = vec![target.host.clone()];
        push_unique(&mut pre_reboot, radio_ip.to_string());
        match ssh::wait_for_ssh(
            &self.ssh_key.private_path,
            &pre_reboot,
            self.config.ssh_port,
            self.known_hosts,
            reboot_timeout(self.timeout()),
        ) {
            Ok((host, _)) => SshTarget {
                host,
                port: self.config.ssh_port,
            },
            Err(error) => {
                self.progress.detail(&format!(
                    "SSH is not ready before reboot; rebooting anyway: {error}"
                ));
                target.clone()
            }
        }
    }

    /// Reboot the radio and verify that Dropbear restarted.
    ///
    /// `QuickBoot` resume preserves the kernel boot ID and uptime but resets
    /// PIDs, so the Dropbear main PID is the restart marker.
    ///
    /// Returns the effective host and IPv4 address when verification succeeds.
    fn verify_reboot(
        &mut self,
        radio_ip: Ipv4Addr,
        target: &SshTarget,
    ) -> Option<(String, Option<Ipv4Addr>)> {
        if !self.config.verify_reboot {
            self.progress.begin("Skipping the reboot verification");
            self.progress
                .detail("Power-cycle the radio and run `tmd750-linux status`.");
            return None;
        }
        self.progress
            .begin("Rebooting the radio; power it on after the microphone LEDs turn off");
        let pre_target = self.wait_for_pre_reboot_target(radio_ip, target);
        let pre_pid =
            match ssh::dropbear_pid(&self.ssh_key.private_path, &pre_target, self.known_hosts) {
                Ok(pid) => Some(pid),
                Err(error) => {
                    self.progress.detail(&format!(
                        "Could not read the Dropbear PID before reboot: {error}"
                    ));
                    self.progress
                        .detail("Requiring an observed down and up transition.");
                    None
                }
            };
        if let Err(error) = ssh::reboot(&self.ssh_key.private_path, &pre_target, self.known_hosts) {
            self.progress
                .detail(&format!("Reboot command reported: {error}"));
        }
        self.progress.detail(
            "The radio may stay off after the long shutdown; wait for the microphone LEDs to turn off, then power it on.",
        );
        let deadline = ssh::deadline_after(reboot_timeout(self.timeout()));
        let mut seen_down = false;
        let mut last_error: Option<String> = None;
        loop {
            let candidates = self.reboot_candidates(radio_ip, &pre_target.host);
            for host in &candidates {
                let candidate = SshTarget {
                    host: host.clone(),
                    port: self.config.ssh_port,
                };
                match ssh::dropbear_pid(&self.ssh_key.private_path, &candidate, self.known_hosts) {
                    Ok(pid) => {
                        if !reboot_changed(pre_pid.as_deref(), seen_down, &pid) {
                            continue;
                        }
                        match ssh::verify(
                            &self.ssh_key.private_path,
                            &candidate,
                            self.known_hosts,
                            "id; uname -a",
                        ) {
                            Ok(uname) if uname.contains(ssh::ROOT_MARKER) => {
                                self.progress.detail(&format!(
                                    "Verified after reboot on {host}: {}",
                                    uname.trim()
                                ));
                                let resolved =
                                    host.parse::<Ipv4Addr>().ok().or_else(|| resolve_ipv4(host));
                                self.state.radio.ip = resolved;
                                if let Err(error) = self.save_state() {
                                    aeprintln!("Warning: could not save state: {error}");
                                }
                                return Some((host.clone(), resolved));
                            }
                            Ok(uname) => {
                                last_error = Some(format!(
                                    "{host}: SSH login is not root: {}",
                                    uname.trim()
                                ));
                            }
                            Err(error) => {
                                last_error = Some(format!("{host}: {error}"));
                            }
                        }
                    }
                    Err(error) => {
                        if host == &pre_target.host {
                            seen_down = true;
                        }
                        last_error = Some(format!("{host}: {error}"));
                    }
                }
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let detail = last_error.unwrap_or_else(|| "timed out".to_owned());
        aeprintln!("Warning: reboot verification failed: {detail}");
        self.progress
            .detail("Power-cycle the radio and run `tmd750-linux status`.");
        None
    }

    /// Candidate addresses to try after a reboot, refreshing ARP each time.
    fn reboot_candidates(&self, radio_ip: Ipv4Addr, target_host: &str) -> Vec<String> {
        let mut candidates = vec![target_host.to_owned()];
        push_unique(&mut candidates, radio_ip.to_string());
        if let Some(mac) = &self.state.radio.mac {
            for ip in ssh::find_ips_by_mac(mac) {
                push_unique(&mut candidates, ip.to_string());
            }
        }
        if let Some(ip) = self.config.radio_ip {
            push_unique(&mut candidates, ip.to_string());
        }
        push_unique(&mut candidates, MDNS_NAME.to_owned());
        candidates
    }
}

/// Whether a reboot was observed by a down/up transition or a changed PID.
fn reboot_changed(pre_pid: Option<&str>, seen_down: bool, current: &str) -> bool {
    seen_down || pre_pid.is_some_and(|before| current != before)
}

/// Resolve a host name to an IPv4 address.
fn resolve_ipv4(host: &str) -> Option<Ipv4Addr> {
    (host, 0)
        .to_socket_addrs()
        .ok()?
        .find_map(|addr| match addr.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        })
}

/// Show the radio identity, URL state, key and SSH status.
///
/// # Errors
///
/// Returns an error when an existing state file cannot be loaded or the output
/// cannot be written. A missing radio or a failed SSH check is reported in the
/// returned [`StatusReport`].
pub async fn status(config: &ResolvedConfig) -> Result<StatusReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let state_path = State::path(&config.state_dir);
    let state = load_state(&state_path)?;
    if let Some(state) = &state {
        progress.detail(&format!("State: {}", state_path.display()));
        progress.detail(&format!("Installed at: {}", state.installed_at));
    } else {
        progress.detail(&format!("No state file at {}", state_path.display()));
    }
    let (radio, url_matches_original) = status_radio(config, state.as_ref(), &mut progress).await;
    let ssh_status = status_ssh(config, state.as_ref(), &mut progress);
    aprintln!();
    aprintln!("Status summary:");
    aprintln!(
        "  Radio: {}",
        radio
            .as_ref()
            .map_or_else(|| "not found".to_owned(), ToString::to_string)
    );
    aprintln!(
        "  URL matches original: {}",
        match url_matches_original {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        }
    );
    aprintln!("  SSH: {}", if ssh_status.ok { "ok" } else { "failed" });
    aprintln!(
        "  Dropbear service: {}",
        ssh_status.dropbear_state.as_deref().unwrap_or("unknown")
    );
    Ok(StatusReport {
        radio,
        url_matches_original,
        key_path: effective_identity(config, state.as_ref()),
        ssh_ok: ssh_status.ok,
        ssh_output: ssh_status.output,
        dropbear_active: ssh_status.dropbear_active,
        dropbear_state: ssh_status.dropbear_state,
        state_path,
    })
}

/// Find out for `status` which radio answers, and whether it holds the original
/// URL.
///
/// A state without a payload answers the second question. Only otherwise is the
/// memory of the radio read, because the radio starts again for that.
async fn status_radio(
    config: &ResolvedConfig,
    state: Option<&State>,
    progress: &mut Progress,
) -> (Option<Identity>, Option<bool>) {
    let (mut radio, identity) = match find_radio(config, progress).await {
        Ok(found) => found,
        Err(error) => {
            aeprintln!("Warning: the radio does not answer on USB: {error}");
            return (None, None);
        }
    };
    let Some(url) = state.map(|state| &state.url) else {
        return (Some(identity), None);
    };
    if url.payload.is_none() {
        return (Some(identity), Some(true));
    }
    progress.begin_session("Reading the reflector hosts URL");
    match radio::read_url(&mut radio, url.slot).await {
        Ok(held) => {
            progress.detail(&format!("The {} is {held}", url.slot));
            (Some(identity), Some(held == url.original))
        }
        Err(error) => {
            aeprintln!("Warning: could not read the URL: {error}");
            (Some(identity), None)
        }
    }
}

/// The SSH and Dropbear status reported by `status`.
struct SshStatus {
    /// Whether SSH login as root succeeded.
    ok: bool,
    /// The SSH command output, when SSH succeeded.
    output: Option<String>,
    /// Whether `dropbear.service` is active, when checked.
    dropbear_active: Option<bool>,
    /// The `systemctl is-active` state text, when known.
    dropbear_state: Option<String>,
}

/// Check the SSH key, SSH login and Dropbear service for `status`.
fn status_ssh(
    config: &ResolvedConfig,
    state: Option<&State>,
    progress: &mut Progress,
) -> SshStatus {
    progress.begin("Checking the SSH key and SSH access");
    let identity = effective_identity(config, state);
    let key_exists = identity.exists();
    if key_exists {
        progress.detail(&format!("Private key: {}", identity.display()));
    } else {
        progress.detail(&format!("Private key missing: {}", identity.display()));
    }
    let known_hosts = known_hosts_path(config);
    let ip =
        preferred_radio_ip(config.radio_ip, state.and_then(|state| state.radio.ip)).or_else(|| {
            state
                .and_then(|state| state.radio.mac.as_deref())
                .and_then(ssh::find_ip_by_mac)
        });
    let Some(ip) = ip else {
        progress.detail("No radio IP is known; pass --radio-ip or run install first.");
        return SshStatus {
            ok: false,
            output: None,
            dropbear_active: None,
            dropbear_state: None,
        };
    };
    if !key_exists {
        return SshStatus {
            ok: false,
            output: None,
            dropbear_active: None,
            dropbear_state: None,
        };
    }
    let port = effective_ssh_port(config, state);
    let candidates = vec![ip.to_string()];
    let target = match ssh::wait_for_ssh(
        &identity,
        &candidates,
        port,
        &known_hosts,
        reboot_timeout(Duration::from_secs(config.timeout_seconds)),
    ) {
        Ok((host, _)) => SshTarget { host, port },
        Err(error) => {
            aeprintln!("Warning: SSH failed: {error}");
            SshTarget {
                host: ip.to_string(),
                port,
            }
        }
    };
    let mut ssh_ready = false;
    let mut ssh_ok = false;
    let mut ssh_output = None;
    match ssh::verify(&identity, &target, &known_hosts, "id; uname -a") {
        Ok(output) => {
            ssh_ready = true;
            let trimmed = output.trim().to_owned();
            ssh_ok = trimmed.contains(ssh::ROOT_MARKER);
            progress.detail(&format!("SSH: {}", trimmed.replace('\n', "; ")));
            ssh_output = Some(trimmed);
        }
        Err(error) => aeprintln!("Warning: SSH failed: {error}"),
    }
    let (dropbear_active, dropbear_state) = if ssh_ready {
        status_dropbear(&identity, &target, &known_hosts, progress)
    } else {
        (None, None)
    };
    SshStatus {
        ok: ssh_ok,
        output: ssh_output,
        dropbear_active,
        dropbear_state,
    }
}

/// Check the Dropbear service state over SSH.
fn status_dropbear(
    identity: &Path,
    target: &SshTarget,
    known_hosts: &Path,
    progress: &Progress,
) -> (Option<bool>, Option<String>) {
    match ssh::verify(
        identity,
        target,
        known_hosts,
        "systemctl is-active dropbear.service || true",
    ) {
        Ok(output) => {
            let state_text = output.trim().to_owned();
            let known = matches!(
                state_text.as_str(),
                "active" | "inactive" | "failed" | "activating" | "deactivating" | "reloading"
            );
            if known {
                progress.detail(&format!("Dropbear service: {state_text}"));
                (Some(state_text == "active"), Some(state_text))
            } else {
                progress.detail(&format!(
                    "Dropbear service: {}",
                    if state_text.is_empty() {
                        "unknown"
                    } else {
                        state_text.as_str()
                    }
                ));
                (None, (!state_text.is_empty()).then_some(state_text))
            }
        }
        Err(error) => {
            aeprintln!("Warning: could not check dropbear.service: {error}");
            (None, None)
        }
    }
}

/// The private key path to use: an explicit setting wins, otherwise the state.
fn effective_identity(config: &ResolvedConfig, state: Option<&State>) -> PathBuf {
    if config.identity_explicit {
        config.identity.clone()
    } else {
        state.map_or_else(|| config.identity.clone(), |state| state.key_path.clone())
    }
}

/// The SSH port to use: an explicit setting wins, otherwise the state.
fn effective_ssh_port(config: &ResolvedConfig, state: Option<&State>) -> u16 {
    if config.ssh_port_explicit {
        config.ssh_port
    } else {
        state
            .and_then(|state| state.ssh_port)
            .unwrap_or(config.ssh_port)
    }
}

/// The radio IP to use: an explicit setting wins over the state.
fn preferred_radio_ip(explicit: Option<Ipv4Addr>, state: Option<Ipv4Addr>) -> Option<Ipv4Addr> {
    explicit.or(state)
}

/// Remove Dropbear and its files from the radio over SSH. Restore the URL over
/// USB, unless that is done already.
///
/// # Errors
///
/// Returns an error when the state file is missing or invalid, the URL cannot be
/// restored, or the SSH cleanup fails.
#[expect(
    clippy::too_many_lines,
    reason = "the uninstall flow keeps SSH cleanup, state updates, and URL restore in order"
)]
pub async fn uninstall(config: &ResolvedConfig) -> Result<UninstallReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let state_path = State::path(&config.state_dir);
    let mut state = State::load(&state_path)?;
    let mut radio = if state.url.payload.is_some() {
        Some(find_radio(config, &mut progress).await?.0)
    } else {
        progress.detail(URL_IS_BACK);
        None
    };
    let known_hosts = known_hosts_path(config);
    let ip = preferred_radio_ip(config.radio_ip, state.radio.ip);
    let identity = effective_identity(config, Some(&state));
    let ssh_port = effective_ssh_port(config, Some(&state));
    let original_passwd_modified = state
        .original_passwd
        .as_deref()
        .and_then(overlay::root_home)
        .is_some_and(|home| home == overlay::ROOT_HOME);
    let mut removed = Vec::new();
    let mut passwd_restored = false;
    let mut ssh_error: Option<Error> = None;
    let mut cleanup_complete = false;
    if let Some(ip) = ip {
        progress.begin(&format!("Removing Dropbear over SSH from {ip}"));
        let target = match ssh::wait_for_ssh(
            &identity,
            &[ip.to_string()],
            ssh_port,
            &known_hosts,
            reboot_timeout(Duration::from_secs(config.timeout_seconds)),
        ) {
            Ok((host, _)) => Some(SshTarget {
                host,
                port: ssh_port,
            }),
            Err(error) => {
                aeprintln!("Warning: SSH cleanup failed: {error}");
                ssh_error = Some(error);
                None
            }
        };
        if let Some(target) = target {
            let script = uninstall_script(&state);
            match ssh::verify(&identity, &target, &known_hosts, &script) {
                Ok(output) => {
                    parse_uninstall_output(
                        &output,
                        &mut removed,
                        &mut passwd_restored,
                        &mut cleanup_complete,
                        &progress,
                    );
                    if !cleanup_complete {
                        ssh_error = Some(Error::Message(
                            "uninstall cleanup did not report completion".to_owned(),
                        ));
                    }
                }
                Err(error) => {
                    if let Error::SshCommand { output, .. } = &error
                        && output.contains("cleanup-complete")
                    {
                        parse_uninstall_output(
                            output,
                            &mut removed,
                            &mut passwd_restored,
                            &mut cleanup_complete,
                            &progress,
                        );
                    } else {
                        aeprintln!("Warning: SSH cleanup failed: {error}");
                        ssh_error = Some(error);
                    }
                }
            }
        }
    } else {
        aeprintln!("Warning: no radio IP is known; skipping the SSH cleanup");
        if !state.installed_files.is_empty() || !state.added_files.is_empty() {
            ssh_error = Some(Error::Message(
                "no radio IP is known; pass --radio-ip to run the SSH cleanup".to_owned(),
            ));
        }
    }
    if cleanup_complete {
        state.clear_install_fields();
        state.save(&state_path)?;
    }
    if ssh_error.is_none() {
        remove_known_hosts(&known_hosts);
    }

    if let Some(radio) = &mut radio {
        let _backup =
            restore_original_url(radio, &mut state, &config.state_dir, &mut progress).await?;
    }

    print_uninstall_summary(
        &state,
        &removed,
        passwd_restored,
        &state_path,
        original_passwd_modified,
    );
    if let Some(error) = ssh_error {
        return Err(error);
    }
    aprintln!("Uninstall complete.");
    Ok(UninstallReport {
        removed,
        passwd_restored,
    })
}

/// Parse the markers printed by [`uninstall_script`].
fn parse_uninstall_output(
    output: &str,
    removed: &mut Vec<String>,
    passwd_restored: &mut bool,
    cleanup_complete: &mut bool,
    progress: &Progress,
) {
    for line in output.lines() {
        let line = line.trim();
        if let Some(path) = line.strip_prefix("removed:") {
            removed.push(path.to_owned());
        } else if line == "passwd-restored" {
            *passwd_restored = true;
        } else if line == "cleanup-complete" {
            *cleanup_complete = true;
        }
    }
    if !output.trim().is_empty() {
        progress.detail(output.trim());
    }
}

/// Print the uninstall summary before the completion line.
fn print_uninstall_summary(
    state: &State,
    removed: &[String],
    passwd_restored: bool,
    state_path: &Path,
    original_passwd_modified: bool,
) {
    aprintln!();
    aprintln!("Uninstall summary:");
    if removed.is_empty() {
        aprintln!("  Removed: none");
    } else {
        aprintln!("  Removed:");
        for path in removed {
            aprintln!("    {path}");
        }
    }
    aprintln!("  URL restored: {}", state.url.original);
    aprintln!(
        "  Passwd restored: {}",
        if passwd_restored { "yes" } else { "no" }
    );
    aprintln!("  Private key kept: {}", state.key_path.display());
    aprintln!("  State: {}", state_path.display());
    if original_passwd_modified {
        aprintln!(
            "  Note: the saved passwd already had root home {}; it was restored as saved.",
            overlay::ROOT_HOME
        );
    }
}

/// Restore the original reflector hosts URL in the radio, unless that is done
/// already.
///
/// # Errors
///
/// Returns an error when the state file is missing or invalid, the radio is
/// not found, or the URL cannot be written.
pub async fn restore_url(config: &ResolvedConfig) -> Result<RestoreReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let mut state = State::load(&State::path(&config.state_dir))?;
    let backup_file = if state.url.payload.is_some() {
        let (mut radio, _identity) = find_radio(config, &mut progress).await?;
        restore_original_url(&mut radio, &mut state, &config.state_dir, &mut progress).await?
    } else {
        progress.detail(URL_IS_BACK);
        None
    };
    Ok(RestoreReport {
        url: state.url.original,
        backup_file,
    })
}

/// The dedicated `known_hosts` path inside the state directory.
fn known_hosts_path(config: &ResolvedConfig) -> PathBuf {
    config.state_dir.join("known_hosts")
}

/// Remove the dedicated `known_hosts` file.
///
/// The radio's host key is removed with `/etc/dropbear`, so the next install
/// must accept a new host key. A missing file is not an error.
fn remove_known_hosts(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        aeprintln!("Warning: could not remove {}: {error}", path.display());
    }
}

/// Add a candidate address when it is not already in the list.
fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// The SSH cleanup script for `uninstall`.
///
/// Cleanup and passwd restoration run first. Completion is reported before
/// Dropbear is stopped asynchronously as the last step so the SSH session
/// running the script receives the result.
fn uninstall_script(state: &State) -> String {
    let upper = Overlay::Etc.upper();
    let passwd = ssh::shell_quote(overlay::PASSWD);
    let mut lines = vec![
        "set -e".to_owned(),
        "systemctl disable dropbear.service 2>/dev/null || true".to_owned(),
        format!("rm -rf {}", ssh::shell_quote(overlay::DROPBEAR_DIR)),
        format!(
            "rm -f {} {} {} {}",
            ssh::shell_quote(overlay::UNIT),
            ssh::shell_quote(overlay::WANTS_LINK),
            ssh::shell_quote(overlay::DROPIN),
            ssh::shell_quote(overlay::ARMHF_CONF)
        ),
    ];
    for path in [
        overlay::DROPBEAR_DIR,
        overlay::UNIT,
        overlay::WANTS_LINK,
        overlay::DROPIN,
        overlay::ARMHF_CONF,
    ] {
        let quoted = ssh::shell_quote(path);
        lines.push(format!(
            "if [ ! -e {quoted} ] && [ ! -L {quoted} ]; then echo 'removed:{path}'; fi"
        ));
    }
    if state.added_files.iter().any(|path| path == overlay::SHADOW) {
        lines.push(format!("rm -f {upper}/shadow"));
        lines.push(format!(
            "if [ ! -e {upper}/shadow ]; then echo 'removed:{upper}/shadow'; fi"
        ));
    } else if let Some(dir) = &state.p19_backup_dir {
        let dir = ssh::shell_quote(dir);
        lines.push(format!(
            "if [ -f {dir}/shadow ]; then cp -a {dir}/shadow {upper}/shadow && chmod {:o} {upper}/shadow; fi",
            overlay::MODE_SHADOW
        ));
    }
    if state
        .added_files
        .iter()
        .any(|path| path == overlay::LD_SO_CACHE)
    {
        lines.push(format!("rm -f {upper}/ld.so.cache"));
        lines.push(format!(
            "if [ ! -e {upper}/ld.so.cache ]; then echo 'removed:{upper}/ld.so.cache'; fi"
        ));
    } else if let Some(dir) = &state.p19_backup_dir {
        let dir = ssh::shell_quote(dir);
        lines.push(format!(
            "if [ -f {dir}/ld.so.cache ]; then cp -a {dir}/ld.so.cache {upper}/ld.so.cache && chmod {:o} {upper}/ld.so.cache; fi",
            overlay::MODE_FILE
        ));
    }
    if let Some(dir) = &state.p19_backup_dir {
        let dir = ssh::shell_quote(dir);
        let wants_dir = ssh::shell_quote(overlay::WANTS_DIR);
        let wants = ssh::shell_quote(overlay::WANTS_LINK);
        lines.push(format!(
            "if [ -e {dir}/wants-dropbear.service ] || [ -L {dir}/wants-dropbear.service ]; then mkdir -p {wants_dir} && cp -a {dir}/wants-dropbear.service {wants}; fi"
        ));
    }
    if let Some(original) = &state.original_passwd {
        lines.push(format!(
            "printf '%s' {} > /etc/passwd.tmd750 && mv /etc/passwd.tmd750 {passwd} && chmod {:o} {passwd} && echo passwd-restored",
            ssh::shell_quote(original),
            overlay::MODE_FILE
        ));
    } else if let Some(dir) = &state.p19_backup_dir {
        let dir = ssh::shell_quote(dir);
        lines.push(format!(
            "if [ -f {dir}/passwd ]; then cp -a {dir}/passwd {passwd} && chmod {:o} {passwd} && echo passwd-restored; fi",
            overlay::MODE_FILE
        ));
    }
    if let Some(dir) = &state.p19_backup_dir {
        let dir = ssh::shell_quote(dir);
        let profile = ssh::shell_quote(overlay::HEAD_PROFILE);
        lines.push(format!(
            "if [ -f {dir}/{} ]; then cp -a {dir}/{} {profile} && chmod {:o} {profile} && echo profile-restored; fi",
            overlay::HEAD_PROFILE_BACKUP,
            overlay::HEAD_PROFILE_BACKUP,
            overlay::MODE_SCRIPT
        ));
    }
    lines.push("systemctl daemon-reload 2>/dev/null || true".to_owned());
    lines.push("echo cleanup-complete".to_owned());
    lines.push("systemctl --no-block stop dropbear.service 2>/dev/null || true".to_owned());
    lines.join("\n")
}

/// The p19 backup script. Every existing source must copy and verify.
fn backup_script(backup_dir: &str) -> String {
    backup_script_with_root("", backup_dir)
}

/// The p19 backup script with a path prefix for tests.
fn backup_script_with_root(root: &str, backup_dir: &str) -> String {
    let dir = ssh::shell_quote(backup_dir);
    let mut lines = vec!["set -e".to_owned(), format!("mkdir -p {dir}")];
    for (path, name) in [
        (overlay::PASSWD, "passwd"),
        (overlay::SHADOW, "shadow"),
        (overlay::DROPBEAR_DIR, "dropbear"),
        (overlay::UNIT, "dropbear.service"),
        (overlay::WANTS_LINK, "wants-dropbear.service"),
        (overlay::DROPIN, "10-dropbear.conf"),
        (overlay::ARMHF_CONF, "armhf.conf"),
        (overlay::LD_SO_CACHE, "ld.so.cache"),
        (overlay::HEAD_PROFILE, overlay::HEAD_PROFILE_BACKUP),
    ] {
        let quoted = ssh::shell_quote(&format!("{root}{path}"));
        let dest = ssh::shell_quote(&format!("{backup_dir}/{name}"));
        lines.push(format!(
            "if [ -e {quoted} ] || [ -L {quoted} ]; then cp -a {quoted} {dest} && ([ -e {dest} ] || [ -L {dest} ]); fi"
        ));
    }
    lines.join("\n")
}

/// The bundle download script.
fn bundle_script(base: &str, include_host_key: bool) -> String {
    let mut lines = vec![
        "set -e".to_owned(),
        format!(
            "mkdir -p {}/lib {}/.ssh",
            overlay::DROPBEAR_DIR,
            overlay::DROPBEAR_HOME
        ),
    ];
    for file in bundle::FILES {
        if !include_host_key && file.path == bundle::HOST_KEY_PATH {
            continue;
        }
        let dest = format!("{}/{}", overlay::DROPBEAR_DIR, file.path);
        let temp = format!("{dest}.tmp");
        let url = format!("{base}/bundle/{}", file.path);
        lines.push(format!(
            "wget -q -O {} {} && chmod {:o} {} && mv {} {}",
            ssh::shell_quote(&temp),
            ssh::shell_quote(&url),
            file.mode,
            ssh::shell_quote(&temp),
            ssh::shell_quote(&temp),
            ssh::shell_quote(&dest)
        ));
    }
    for (path, target) in bundle::SYMLINKS {
        let link = format!("{}/{}", overlay::DROPBEAR_DIR, path);
        lines.push(format!(
            "ln -sf {} {} && test -L {}",
            ssh::shell_quote(target),
            ssh::shell_quote(&link),
            ssh::shell_quote(&link)
        ));
    }
    lines.push(format!(
        "wget -q -O /tmp/tmd750_SHA256SUMS {base}/files/SHA256SUMS"
    ));
    lines.push(format!(
        "(cd {} && sha256sum -c /tmp/tmd750_SHA256SUMS)",
        ssh::shell_quote(overlay::DROPBEAR_DIR)
    ));
    lines.join("\n")
}

/// The authorized keys install script.
fn authorized_keys_script(base: &str) -> String {
    let home = overlay::DROPBEAR_HOME;
    let keys = ssh::shell_quote(overlay::AUTHORIZED_KEYS);
    let keys_temp = ssh::shell_quote(&format!("{}.tmp", overlay::AUTHORIZED_KEYS));
    let parity = ssh::shell_quote(overlay::AUTHORIZED_KEYS_PARITY);
    let parity_temp = ssh::shell_quote(&format!("{}.tmp", overlay::AUTHORIZED_KEYS_PARITY));
    format!(
        "set -e\n\
mkdir -p {home}/.ssh && chmod {:o} {home} {home}/.ssh\n\
wget -q -O {keys_temp} {base}/authorized_keys && chmod {:o} {keys_temp} && mv {keys_temp} {keys}\n\
wget -q -O {parity_temp} {base}/authorized_keys && chmod {:o} {parity_temp} && mv {parity_temp} {parity}\n\
test -s {keys} && test -s {parity}",
        overlay::MODE_DIR,
        overlay::MODE_KEY,
        overlay::MODE_KEY
    )
}

/// The panel profile install script.
fn head_profile_script(base: &str) -> String {
    let profile = ssh::shell_quote(overlay::HEAD_PROFILE);
    let temp = ssh::shell_quote(&format!("{}.tmd750", overlay::HEAD_PROFILE));
    format!(
        "set -e\n\
wget -q -O {temp} {base}/files/ex5240-head.sh && chmod {:o} {temp} && sh -n {temp} && mv {temp} {profile}\n\
grep -q '\\[e\\]x5240-Head_main' {profile}",
        overlay::MODE_SCRIPT
    )
}

/// The passwd install script.
fn passwd_script(base: &str) -> String {
    let passwd = ssh::shell_quote(overlay::PASSWD);
    let temp = ssh::shell_quote(&format!("{}.tmd750", overlay::PASSWD));
    format!(
        "set -e\n\
wget -q -O {temp} {base}/files/passwd && chmod {:o} {temp} && mv {temp} {passwd}",
        overlay::MODE_FILE
    )
}

/// The unit, drop-in and `armhf.conf` install script.
fn units_script(base: &str) -> String {
    let unit = ssh::shell_quote(overlay::UNIT);
    let unit_temp = ssh::shell_quote(&format!("{}.tmp", overlay::UNIT));
    let dropin = ssh::shell_quote(overlay::DROPIN);
    let dropin_temp = ssh::shell_quote(&format!("{}.tmp", overlay::DROPIN));
    let armhf = ssh::shell_quote(overlay::ARMHF_CONF);
    let armhf_temp = ssh::shell_quote(&format!("{}.tmp", overlay::ARMHF_CONF));
    let wants = ssh::shell_quote(overlay::WANTS_LINK);
    let wants_dir = ssh::shell_quote(overlay::WANTS_DIR);
    format!(
        "set -e\n\
mkdir -p {} {}\n\
wget -q -O {unit_temp} {base}/files/dropbear.service && chmod {:o} {unit_temp} && mv {unit_temp} {unit}\n\
wget -q -O {dropin_temp} {base}/files/10-dropbear.conf && chmod {:o} {dropin_temp} && mv {dropin_temp} {dropin}\n\
wget -q -O {armhf_temp} {base}/files/armhf.conf && chmod {:o} {armhf_temp} && mv {armhf_temp} {armhf}\n\
mkdir -p {wants_dir} && ln -sf {unit} {wants} && test -L {wants}\n\
test -s {unit} && test -s {dropin} && test -s {armhf}",
        overlay::DROPIN_DIR,
        overlay::ARMHF_CONF_DIR,
        overlay::MODE_FILE,
        overlay::MODE_FILE,
        overlay::MODE_FILE
    )
}

/// The command that reloads systemd and restarts Dropbear.
///
/// A stray Dropbear from an earlier install can hold port 22 while systemd
/// starts the new unit, so stop the service and kill any remaining process
/// before starting it again.
const fn start_dropbear_script() -> &'static str {
    "systemctl daemon-reload && (systemctl stop dropbear.service 2>/dev/null || true) && (pkill -x dropbear 2>/dev/null || true) && systemctl start dropbear.service && (systemctl is-active dropbear.service || true)"
}

/// Check whether Dropbear has generated its host key.
///
/// The remote check waits up to 30 seconds, keeping each `/p` command-loop
/// iteration bounded while the host-side loop waits up to the reboot timeout.
fn host_key_check_script() -> String {
    host_key_check_script_for(overlay::HOST_KEY, 30)
}

/// The host key check script with an explicit key path and wait bound for tests.
fn host_key_check_script_for(key: &str, attempts: u32) -> String {
    let key = ssh::shell_quote(key);
    format!(
        "i=0; while [ ! -s {key} ] && [ \"$i\" -lt {attempts} ]; do sleep 1; i=$((i+1)); done; test -s {key} && echo present || true"
    )
}

/// What to do with the remote Dropbear host key before downloading the bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostKeyAction {
    /// Keep the existing key.
    Keep,
    /// Remove the bundled key so Dropbear generates a unique one.
    RemoveBundled,
    /// Overwrite the key with the bundled key.
    Overwrite,
}

/// Decide what to do with the remote host key for the selected mode.
fn host_key_action(
    mode: HostKeyMode,
    remote_hash: Option<&str>,
    bundle_hash: &str,
) -> HostKeyAction {
    match mode {
        HostKeyMode::Generate => {
            if remote_hash == Some(bundle_hash) {
                HostKeyAction::RemoveBundled
            } else {
                HostKeyAction::Keep
            }
        }
        HostKeyMode::Bundle => {
            if remote_hash == Some(bundle_hash) {
                HostKeyAction::Keep
            } else {
                HostKeyAction::Overwrite
            }
        }
    }
}

/// The SHA-256 hex digest of the embedded bundle host key.
fn bundle_host_key_sha256() -> Result<String> {
    let file = bundle::file(bundle::HOST_KEY_PATH)
        .ok_or_else(|| Error::Message("the bundle has no host key".to_owned()))?;
    Ok(bundle::sha256_hex(file.bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::state::tests::sample_state;

    #[test]
    fn removes_known_hosts_and_ignores_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        fs::write(&path, "192.168.1.42 ssh-ed25519 AAAA\n").unwrap();
        remove_known_hosts(&path);
        assert!(!path.exists(), "known_hosts should be removed");
        remove_known_hosts(&path);
    }

    #[test]
    fn uninstall_script_cleans_up_before_stopping_dropbear() {
        let mut state = sample_state();
        state.original_passwd = Some("root:x:0:0:root:/home/root:/bin/sh\n".to_owned());
        let script = uninstall_script(&state);
        let lines: Vec<&str> = script.lines().collect();
        assert_eq!(lines.first().copied(), Some("set -e"), "fail fast");
        let passwd = script
            .find("echo passwd-restored")
            .expect("passwd restore marker");
        let stop = script
            .find("systemctl --no-block stop dropbear.service")
            .expect("asynchronous stop");
        let complete = script
            .find("echo cleanup-complete")
            .expect("completion marker");
        assert!(passwd < stop, "passwd restore happens before the stop");
        assert!(
            complete < stop,
            "completion is reported before the stop closes SSH"
        );
        assert!(
            script.contains("removed:/etc/dropbear"),
            "removed paths are confirmed with markers: {script}"
        );
        assert!(
            !script.contains("systemctl stop dropbear.service"),
            "the stop must not block the SSH session: {script}"
        );
    }

    #[test]
    fn uninstall_script_reports_confirmed_removals_only() {
        let mut state = sample_state();
        state.added_files.push(overlay::SHADOW.to_owned());
        state.added_files.push(overlay::LD_SO_CACHE.to_owned());
        let script = uninstall_script(&state);
        assert!(
            script.contains(
                "if [ ! -e /mnt/upper/shadow ]; then echo 'removed:/mnt/upper/shadow'; fi"
            ),
            "shadow removal is confirmed: {script}"
        );
        assert!(
            script.contains(
                "if [ ! -e /mnt/upper/ld.so.cache ]; then echo 'removed:/mnt/upper/ld.so.cache'; fi"
            ),
            "cache removal is confirmed: {script}"
        );
    }

    #[test]
    fn uninstall_output_parses_markers_after_ssh_disconnect() {
        let mut removed = Vec::new();
        let mut passwd_restored = false;
        let mut cleanup_complete = false;
        let mut progress = Progress::new();
        progress.begin("test");
        // `run_ssh` combines stdout and stderr when the asynchronous stop closes
        // the SSH session with a non-zero status.
        let output = "removed:/etc/dropbear\nremoved:/etc/systemd/system/dropbear.service\npasswd-restored\ncleanup-complete\nConnection to 192.168.88.28 closed by remote host.\n";
        parse_uninstall_output(
            output,
            &mut removed,
            &mut passwd_restored,
            &mut cleanup_complete,
            &progress,
        );
        assert_eq!(
            removed,
            vec![
                "/etc/dropbear".to_owned(),
                "/etc/systemd/system/dropbear.service".to_owned(),
            ],
            "removed paths are parsed"
        );
        assert!(passwd_restored, "the passwd marker is parsed");
        assert!(cleanup_complete, "the completion marker is parsed");
    }

    #[test]
    fn backup_script_fails_on_copy_errors_and_verifies_entries() {
        let script = backup_script("/etc/dropbear.backup-test-1");
        assert!(
            script.starts_with("set -e\n"),
            "backup fails fast: {script}"
        );
        assert!(
            script.contains("if [ -e /etc/dropbear ] || [ -L /etc/dropbear ]; then cp -a /etc/dropbear /etc/dropbear.backup-test-1/dropbear && ([ -e /etc/dropbear.backup-test-1/dropbear ] || [ -L /etc/dropbear.backup-test-1/dropbear ]); fi"),
            "copy is verified: {script}"
        );
        assert!(
            script.contains("if [ -e /etc/passwd ] || [ -L /etc/passwd ]; then cp -a /etc/passwd /etc/dropbear.backup-test-1/passwd && ([ -e /etc/dropbear.backup-test-1/passwd ] || [ -L /etc/dropbear.backup-test-1/passwd ]); fi"),
            "passwd copy is verified: {script}"
        );
        assert!(
            script.contains("cp -a /etc/systemd/system/multi-user.target.wants/dropbear.service /etc/dropbear.backup-test-1/wants-dropbear.service"),
            "the wants symlink is copied to its backup name: {script}"
        );
        assert!(
            script.contains(
                "cp -a /etc/profile.d/ex5240-head.sh /etc/dropbear.backup-test-1/ex5240-head.sh"
            ),
            "the panel profile is backed up: {script}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn backup_script_copies_wants_symlink_without_overwriting_unit()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let etc = temp.path().join("etc");
        fs::create_dir_all(etc.join("dropbear"))?;
        fs::create_dir_all(etc.join("systemd/system/multi-user.target.wants"))?;
        fs::create_dir_all(etc.join("ld.so.conf.d"))?;
        fs::create_dir_all(etc.join("profile.d"))?;
        fs::write(etc.join("profile.d/ex5240-head.sh"), "profile")?;
        fs::write(etc.join("passwd"), "passwd")?;
        fs::write(etc.join("shadow"), "shadow")?;
        fs::write(etc.join("systemd/system/dropbear.service"), "unit")?;
        std::os::unix::fs::symlink(
            "/etc/systemd/system/dropbear.service",
            etc.join("systemd/system/multi-user.target.wants/dropbear.service"),
        )?;
        fs::write(etc.join("ld.so.conf.d/armhf.conf"), "armhf")?;
        fs::write(etc.join("ld.so.cache"), "cache")?;
        let backup = temp.path().join("backup");
        let script = backup_script_with_root(
            &temp.path().display().to_string(),
            &backup.display().to_string(),
        );
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(&script)
            .status()?;
        assert!(status.success(), "backup script succeeds: {script}");
        let unit = backup.join("dropbear.service");
        assert!(
            !fs::symlink_metadata(&unit)?.file_type().is_symlink(),
            "the unit backup is a regular file, not the wants symlink"
        );
        assert_eq!(
            fs::read_to_string(&unit)?,
            "unit",
            "the unit file is not overwritten by the wants symlink"
        );
        let wants = backup.join("wants-dropbear.service");
        assert!(
            fs::symlink_metadata(&wants)?.file_type().is_symlink(),
            "the wants symlink is backed up under its own name"
        );
        assert_eq!(
            fs::read_link(&wants)?,
            PathBuf::from("/etc/systemd/system/dropbear.service"),
            "the wants symlink keeps its target"
        );
        assert_eq!(
            fs::read_to_string(backup.join("ex5240-head.sh"))?,
            "profile",
            "the panel profile is backed up"
        );
        Ok(())
    }

    #[test]
    fn install_scripts_fail_fast_and_verify_files() {
        let bundle = bundle_script("http://192.168.1.10:8000", false);
        assert!(bundle.starts_with("set -e\n"), "bundle fails fast");
        assert!(
            !bundle.contains("dropbear_ed25519_host_key"),
            "generate mode skips the bundled host key: {bundle}"
        );
        assert!(
            bundle.contains("test -L /etc/dropbear/lib/libz.so.1"),
            "symlinks are verified: {bundle}"
        );
        let bundle = bundle_script("http://192.168.1.10:8000", true);
        assert!(
            bundle.contains("dropbear_ed25519_host_key"),
            "bundle mode downloads the host key: {bundle}"
        );

        let keys = authorized_keys_script("http://192.168.1.10:8000");
        assert!(keys.starts_with("set -e\n"), "keys fail fast");
        assert!(
            keys.contains("test -s /etc/dropbear/home/.ssh/authorized_keys"),
            "keys are verified: {keys}"
        );

        let units = units_script("http://192.168.1.10:8000");
        assert!(units.starts_with("set -e\n"), "units fail fast");
        assert!(
            units.contains("test -L /etc/systemd/system/multi-user.target.wants/dropbear.service"),
            "wants link is verified: {units}"
        );
        assert!(
            units.contains("test -s /etc/systemd/system/dropbear.service"),
            "unit is verified: {units}"
        );

        let passwd = passwd_script("http://192.168.1.10:8000");
        assert!(passwd.starts_with("set -e\n"), "passwd fails fast");

        let profile = head_profile_script("http://192.168.1.10:8000");
        assert!(profile.starts_with("set -e\n"), "profile fails fast");
        assert!(
            profile.contains("wget -q -O /etc/profile.d/ex5240-head.sh.tmd750 http://192.168.1.10:8000/files/ex5240-head.sh"),
            "profile is downloaded: {profile}"
        );
        assert!(
            profile.contains("chmod 755 /etc/profile.d/ex5240-head.sh.tmd750"),
            "profile mode is set: {profile}"
        );
        assert!(
            profile.contains("sh -n /etc/profile.d/ex5240-head.sh.tmd750"),
            "profile syntax is checked before the move: {profile}"
        );
        assert!(
            profile.contains("grep -q '\\[e\\]x5240-Head_main' /etc/profile.d/ex5240-head.sh"),
            "the guard is verified: {profile}"
        );
    }

    #[test]
    fn start_dropbear_stops_and_kills_before_starting_fresh()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let script = start_dropbear_script();
        let position = |needle: &str| {
            script
                .find(needle)
                .ok_or_else(|| std::io::Error::other(format!("missing {needle:?}: {script}")))
        };
        let reload = position("systemctl daemon-reload")?;
        let stop = position("systemctl stop dropbear.service")?;
        let kill = position("pkill -x dropbear")?;
        let start = position("systemctl start dropbear.service")?;
        let active = position("systemctl is-active dropbear.service")?;
        assert!(
            reload < stop && stop < kill && kill < start && start < active,
            "Dropbear is reloaded, stopped and any stray killed before a fresh one starts: {script}"
        );
        assert!(
            script.contains("(systemctl stop dropbear.service 2>/dev/null || true)"),
            "a missing service is tolerated: {script}"
        );
        assert!(
            script.contains("(pkill -x dropbear 2>/dev/null || true)"),
            "no matching stray process is tolerated: {script}"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let temp = tempfile::tempdir()?;
            let bin = temp.path().join("bin");
            fs::create_dir(&bin)?;
            let log = temp.path().join("commands.log");
            let systemctl = bin.join("systemctl");
            fs::write(
                &systemctl,
                "#!/bin/sh\necho \"systemctl $*\" >> \"$LOG\"\nif [ \"$1\" = stop ]; then exit 3; fi\nexit 0\n",
            )?;
            fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755))?;
            let pkill = bin.join("pkill");
            fs::write(&pkill, "#!/bin/sh\necho \"pkill $*\" >> \"$LOG\"\nexit 1\n")?;
            fs::set_permissions(&pkill, fs::Permissions::from_mode(0o755))?;
            let status = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(script)
                .env("PATH", &bin)
                .env("LOG", &log)
                .status()?;
            assert!(
                status.success(),
                "stop and kill failures do not abort the start: {script}"
            );
            let recorded = fs::read_to_string(&log)?;
            assert_eq!(
                recorded.lines().collect::<Vec<_>>().as_slice(),
                [
                    "systemctl daemon-reload",
                    "systemctl stop dropbear.service",
                    "pkill -x dropbear",
                    "systemctl start dropbear.service",
                    "systemctl is-active dropbear.service",
                ],
                "a stray Dropbear is stopped and killed before a fresh one starts"
            );
        }
        Ok(())
    }

    #[test]
    fn host_key_check_reports_presence() {
        let script = host_key_check_script();
        assert!(
            script.contains("while [ ! -s /etc/dropbear/dropbear_ed25519_host_key ]"),
            "the remote check waits for the key: {script}"
        );
        assert!(
            script.contains(
                "test -s /etc/dropbear/dropbear_ed25519_host_key && echo present || true"
            ),
            "a present key is reported and an absent key is not an error: {script}"
        );

        #[cfg(unix)]
        {
            let temp = tempfile::tempdir().unwrap();
            let key = temp.path().join("dropbear_ed25519_host_key");
            let script = host_key_check_script_for(&key.display().to_string(), 1);
            let run = || {
                let output = std::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg(&script)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "the check never fails: {script}");
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            };

            assert_eq!(run(), "", "a missing key reports nothing");
            fs::write(&key, "").unwrap();
            assert_eq!(run(), "", "an empty key reports nothing");
            fs::write(&key, "key").unwrap();
            assert_eq!(run(), "present", "a non-empty key reports presence");
        }
    }

    #[test]
    fn host_key_action_handles_mode_transitions() {
        let bundle = "bundlehash";
        assert_eq!(
            host_key_action(HostKeyMode::Generate, Some(bundle), bundle),
            HostKeyAction::RemoveBundled,
            "generate removes the bundled key"
        );
        assert_eq!(
            host_key_action(HostKeyMode::Generate, Some("unique"), bundle),
            HostKeyAction::Keep,
            "generate preserves a unique key"
        );
        assert_eq!(
            host_key_action(HostKeyMode::Generate, None, bundle),
            HostKeyAction::Keep,
            "generate keeps a missing key for Dropbear to create"
        );
        assert_eq!(
            host_key_action(HostKeyMode::Bundle, Some("unique"), bundle),
            HostKeyAction::Overwrite,
            "bundle overwrites a different key"
        );
        assert_eq!(
            host_key_action(HostKeyMode::Bundle, None, bundle),
            HostKeyAction::Overwrite,
            "bundle writes a missing key"
        );
        assert_eq!(
            host_key_action(HostKeyMode::Bundle, Some(bundle), bundle),
            HostKeyAction::Keep,
            "bundle keeps an identical key"
        );
    }

    #[test]
    fn bundle_host_key_hash_matches_the_embedded_key() {
        let hash = bundle_host_key_sha256().unwrap();
        let file = bundle::file(bundle::HOST_KEY_PATH).unwrap();
        assert_eq!(
            hash,
            bundle::sha256_hex(file.bytes),
            "host key hash matches the embedded bytes"
        );
        assert_eq!(hash.len(), 64, "SHA-256 hex digest: {hash}");
        assert!(
            hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "hex digits only: {hash}"
        );
    }

    #[test]
    fn reboot_timeout_has_a_ten_minute_minimum() {
        assert_eq!(
            reboot_timeout(Duration::from_mins(2)),
            Duration::from_mins(10),
            "the default timeout is raised to ten minutes"
        );
        assert_eq!(
            reboot_timeout(Duration::from_mins(15)),
            Duration::from_mins(15),
            "a larger configured timeout is kept"
        );
    }

    #[test]
    fn reboot_changed_requires_a_new_pid_or_a_down_up_transition() {
        assert!(
            reboot_changed(Some("1397"), false, "1401"),
            "a changed Dropbear PID proves a reboot"
        );
        assert!(
            reboot_changed(Some("1397"), true, "1397"),
            "a down/up transition proves a reboot even when the PID is unchanged"
        );
        assert!(
            !reboot_changed(Some("1397"), false, "1397"),
            "an unchanged PID without a down/up transition is not a reboot"
        );
        assert!(
            reboot_changed(None, true, "any"),
            "without a pre-reboot PID, a down/up transition is required"
        );
        assert!(
            !reboot_changed(None, false, "any"),
            "without a pre-reboot PID or a down transition, verification fails"
        );
    }

    #[test]
    fn uninstall_script_restores_shadow_permissions_and_wants_link() {
        let mut state = sample_state();
        state.p19_backup_dir = Some("/etc/dropbear.backup-test".to_owned());
        let script = uninstall_script(&state);
        assert!(
            script.contains(
                "cp -a /etc/dropbear.backup-test/shadow /mnt/upper/shadow && chmod 400 /mnt/upper/shadow"
            ),
            "shadow restore preserves mode: {script}"
        );
        assert!(
            script.contains(
                "cp -a /etc/dropbear.backup-test/wants-dropbear.service /etc/systemd/system/multi-user.target.wants/dropbear.service"
            ),
            "wants link restore: {script}"
        );
        assert!(
            script.contains(
                "cp -a /etc/dropbear.backup-test/ex5240-head.sh /etc/profile.d/ex5240-head.sh && chmod 755 /etc/profile.d/ex5240-head.sh"
            ),
            "panel profile restore: {script}"
        );
    }

    #[test]
    fn explicit_radio_ip_wins_over_state() {
        let explicit = Ipv4Addr::new(192, 168, 1, 57);
        let state = Ipv4Addr::new(192, 168, 1, 42);
        assert_eq!(
            preferred_radio_ip(Some(explicit), Some(state)),
            Some(explicit),
            "explicit --radio-ip wins over a stale state IP"
        );
        assert_eq!(
            preferred_radio_ip(None, Some(state)),
            Some(state),
            "state IP is used when no override is given"
        );
    }

    #[test]
    fn recorded_key_and_port_are_defaults_unless_explicit() {
        let mut config = Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap();
        let mut state = sample_state();
        state.key_path = PathBuf::from("/tmp/recorded_key");
        state.ssh_port = Some(2222);
        assert_eq!(
            effective_identity(&config, Some(&state)),
            PathBuf::from("/tmp/recorded_key"),
            "the recorded key is the default"
        );
        assert_eq!(
            effective_ssh_port(&config, Some(&state)),
            2222,
            "the recorded port is the default"
        );

        config.identity = PathBuf::from("/tmp/explicit_key");
        config.identity_explicit = true;
        config.ssh_port = 2200;
        config.ssh_port_explicit = true;
        assert_eq!(
            effective_identity(&config, Some(&state)),
            PathBuf::from("/tmp/explicit_key"),
            "an explicit key overrides the state"
        );
        assert_eq!(
            effective_ssh_port(&config, Some(&state)),
            2200,
            "an explicit port overrides the state"
        );
    }
}
