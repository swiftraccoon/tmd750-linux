//! Install, status, uninstall and URL restore flows.
//!
//! [`install`] stores a temporary reflector hosts URL in the radio that starts a
//! root command channel, installs Dropbear and the SSH key on the persistent p19
//! overlay, restores the URL and verifies SSH before and after a reboot.
//! [`status`], [`uninstall`] and [`restore_url`] inspect or undo the
//! installation. A [`Stop`] ends each of them early.

use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cli_console::{aeprintln, aprintln};
use kenwood_tmd750::radio::readiness::ControlHost;
use kenwood_tmd750::tm_d750::Written;
use kenwood_tmd750::{Identity, TmD750, TmD750Error};
use tmd750_panel::overlay::Overlay;

use crate::bundle;
use crate::config::{HostKeyMode, ResolvedConfig, default_state_dir};
use crate::error::{Error, Result};
use crate::key::{self, SshKey};
use crate::overlay;
use crate::plan::{self, Plan};
use crate::radio::{self, Changes};
use crate::server::RadioServer;
use crate::shell;
use crate::ssh::{self, SshClient};
use crate::state::{self, State};
use crate::stop::Stop;
use crate::url;

#[cfg(test)]
#[cfg(unix)]
mod simulation;

/// Iteration bound of the `/p` command loop.
const LOOP_LIMIT: u32 = 300;
/// Timeout for one command on the radio.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout for an SSH login to a radio that is on. A shorter configured one wins.
const SSH_CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Command that shows who is logged in, and to which system.
const SYSTEM_COMMAND: &str = "id; uname -a";
/// Stores every changed file. The radio cuts the power of the panel whenever it
/// starts again, which damages a file that only the memory holds.
const SYNC_COMMAND: &str = "sync";
/// Command that prints the MAC address of the panel's WLAN interface.
const MAC_COMMAND: &str = "cat /sys/class/net/wlan0/address 2>/dev/null || true";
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
/// Said when there is no radio to log in to.
const NO_HOST: &str = "No radio with an install is on record; --radio-ip names one";
/// What [`uninstall_script`] prints before a path that it has removed.
const REMOVED: &str = "removed:";
/// What it prints before a file that it has changed back.
const RESTORED: &str = "restored:";
/// What it prints before a copy that stays.
const KEPT: &str = "kept:";
/// What it prints when it is done.
const CLEANUP_COMPLETE: &str = "cleanup-complete";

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
    /// Whether the radio holds the original reflector hosts URL again.
    pub url_restored: bool,
    /// Whether another run of Dropbear answered after the reboot.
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
    /// What stays on the radio: root's home of the install, when it has files that
    /// are not from one, copies that no install has recorded as its own, and the
    /// backups that version 0.2.0 and earlier made there.
    pub kept: Vec<String>,
    /// Whether root has the home directory again that `/etc/passwd` named before
    /// the install.
    pub passwd_restored: bool,
}

/// What a URL restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// The reflector hosts URL of the radio: the original one, or one that the user
    /// has stored since the install.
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

/// Install Dropbear and the SSH key on the radio, then verify SSH.
///
/// When only the original URL could not be restored or the reboot not be verified,
/// the [`InstallReport`] says so.
///
/// # Errors
///
/// Returns an error when the radio is not found or not ready, when the URL write
/// or a radio command fails, when SSH cannot be verified before the reboot, or
/// when the state cannot be saved. After the URL write, the original URL is
/// restored on a best-effort basis before the error is returned, also with
/// [`Error::Stopped`].
pub async fn install(config: &ResolvedConfig, stop: &Stop) -> Result<InstallReport> {
    bundle::verify()?;
    let mut progress = Progress::new();
    let setup = Setup::new(config, stop, &mut progress)?;
    let (mut radio, _identity) = find_radio(config, stop, &mut progress).await?;
    install_on(&mut radio, setup, progress).await
}

/// What an install has before it looks for the radio.
struct Setup<'a> {
    config: &'a ResolvedConfig,
    stop: &'a Stop,
    /// The state of an earlier install.
    previous: Option<State>,
    ssh_key: SshKey,
    ssh: SshClient,
    server: RadioServer,
    /// The reflector hosts URL that makes the radio contact the server.
    payload: String,
    /// How long the radio can take until SSH answers after it has started again.
    restart_timeout: Duration,
}

impl<'a> Setup<'a> {
    /// Load or generate the SSH key, start the HTTP server and build the payload.
    fn new(config: &'a ResolvedConfig, stop: &'a Stop, progress: &mut Progress) -> Result<Self> {
        let previous = load_state(&State::path(&config.state_dir))?;
        note_left_to_do(config, stop, previous.as_ref());
        progress.begin("Selecting the laptop IPv4 address");
        let laptop_ip = config.laptop_ip.map_or_else(ssh::default_ipv4, Ok)?;
        progress.detail(&format!("Laptop IPv4 address: {laptop_ip}"));
        progress.begin(&format!(
            "Loading or generating the SSH key: {}",
            config.identity.display()
        ));
        let ssh_key = key::load_or_generate(&config.identity)?;
        progress.detail(&format!("Public key fingerprint: {}", ssh_key.fingerprint));
        progress.begin("Starting the local HTTP server");
        let server = RadioServer::start(
            laptop_ip,
            config.http_port,
            config.ssh_port,
            &ssh_key.public_key,
            config.host_key,
            LOOP_LIMIT,
        )?
        .with_stop(stop.clone());
        server.set_verbose(config.verbose);
        progress.detail(&format!("Serving {}", server.base_url()));
        progress.begin("Building the reflector hosts URL payload");
        let payload = url::build_payload(config.probe_url.as_deref(), laptop_ip, server.port())?;
        progress.detail(&format!("Payload ({} bytes): {payload}", payload.len()));
        let known_hosts = known_hosts_path(config);
        Ok(Self {
            config,
            stop,
            previous,
            ssh: SshClient::new(&ssh_key.private_path, config.ssh_port, &known_hosts, stop),
            ssh_key,
            server,
            payload,
            restart_timeout: reboot_timeout(Duration::from_secs(config.timeout_seconds)),
        })
    }
}

/// Install on `radio`, from the first programming session to the summary.
async fn install_on<H: ControlHost>(
    radio: &mut TmD750<H>,
    setup: Setup<'_>,
    mut progress: Progress,
) -> Result<InstallReport> {
    let Setup { config, stop, .. } = setup;
    progress.begin_session("Storing the settings and the temporary reflector hosts URL");
    let prepare = async |radio: &mut TmD750<H>| {
        stop.set_left_to_do(Some(left_to_do(config)));
        let previous = setup.previous.clone();
        radio::prepare(radio, config, &setup.ssh_key, &setup.payload, previous).await
    };
    let prepared = radio::stoppable(radio, stop, prepare).await;
    let (state, changes) = prepared.inspect_err(|error| {
        let is_written = |error: &TmD750Error| error.written() != Written::Nothing;
        if !matches!(error, Error::Radio(error) if is_written(error)) {
            note_left_to_do(config, stop, setup.previous.as_ref());
        }
    })?;
    progress.changes(&changes);
    let state_path = State::path(&config.state_dir);
    progress.detail(&format!("State saved: {}", state_path.display()));
    let steps = InstallSteps {
        setup,
        progress,
        state,
    };
    steps.run(radio).await
}

/// Read the radio, and print what an install would change and what blocks it.
///
/// # Errors
///
/// Returns an error when the radio is not found or cannot be read, and
/// [`Error::Stopped`] after a stop.
pub async fn check(config: &ResolvedConfig, stop: &Stop) -> Result<Plan> {
    let mut progress = Progress::new();
    let (mut radio, _identity) = find_radio(config, stop, &mut progress).await?;
    progress.begin_session("Reading the radio's settings and WLAN networks");
    let read = async |radio: &mut TmD750| radio::check(radio, config).await;
    let plan = radio::stoppable(&mut radio, stop, read).await?;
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
    stop: &Stop,
    progress: &mut Progress,
) -> Result<(TmD750, Identity)> {
    progress.begin("Finding the radio on USB");
    let (radio, identity) = radio::find(config.port.as_deref(), stop).await?;
    progress.detail(&format!("Radio: {identity} (port {})", radio.endpoint()));
    Ok((radio, identity))
}

/// Note what the user has to do if the program ends now: something, as long as the
/// radio can hold the payload of `state`.
fn note_left_to_do(config: &ResolvedConfig, stop: &Stop, state: Option<&State>) {
    let has_payload = state.is_some_and(|state| state.url.payload.is_some());
    stop.set_left_to_do(has_payload.then(|| left_to_do(config)));
}

/// How the user takes the temporary URL out of the radio.
fn left_to_do(config: &ResolvedConfig) -> String {
    format!(
        "The radio can still hold the temporary reflector hosts URL. To put the original one back:\n\
         \x20 1. Turn the radio off and on.\n\
         \x20 2. Turn WLAN (Menu 710) off.\n\
         \x20 3. Run `{}`.\n\
         \x20 4. Turn WLAN on again.",
        restore_command(config)
    )
}

/// The command that puts the original URL back, for the same radio and state.
fn restore_command(config: &ResolvedConfig) -> String {
    let mut command = "tmd750-linux restore-url".to_owned();
    if config.state_dir != default_state_dir() {
        command.push_str(" --state-dir ");
        command.push_str(&ssh::display_quote(&config.state_dir.to_string_lossy()));
    }
    if let Some(port) = &config.port {
        command.push_str(" --port ");
        command.push_str(&ssh::display_quote(port));
    }
    command
}

/// Put the original URL back for a command that the user can stop. Returns the
/// backup file, when the radio changed.
async fn restore_original_url<H: ControlHost>(
    radio: &mut TmD750<H>,
    state: &mut State,
    config: &ResolvedConfig,
    stop: &Stop,
    progress: &mut Progress,
) -> Result<Option<PathBuf>> {
    let restore = async |radio: &mut TmD750<H>| {
        progress.begin_session("Restoring the original reflector hosts URL");
        radio::restore(radio, state, &config.state_dir).await
    };
    let restored = radio::stoppable(radio, stop, restore).await;
    note_left_to_do(config, stop, Some(state));
    let changes = restored?;
    progress.changes(&changes);
    Ok(changes.backup)
}

/// What to check when the radio has not contacted the server at `url`.
fn contact_checks(url: &str) -> String {
    format!(
        "The radio did not download from {url}. Check that:\n\
         - WLAN (Menu 710) is on, and Menu 711 has the right network name and password (--wlan-ssid, --wlan-password)\n\
         - the radio and this computer are in the same network, and it lets them reach each other; a guest network often does not\n\
         - the address is the one that this computer has in that network (--laptop-ip)\n\
         - the firewall of this computer lets the radio connect to that TCP port (--http-port sets a fixed one)"
    )
}

/// The install steps after the URL write.
struct InstallSteps<'a> {
    setup: Setup<'a>,
    progress: Progress,
    /// The state of this install.
    state: State,
}

impl InstallSteps<'_> {
    /// Run all steps after the URL write, and put the original URL back in any case.
    async fn run<H: ControlHost>(mut self, radio: &mut TmD750<H>) -> Result<InstallReport> {
        let Setup { config, stop, .. } = self.setup;
        let installed = self.install_on_panel();
        self.setup.server.quit();
        let host = match installed {
            Ok(host) => host,
            Err(error) => {
                let text = error.to_string();
                aeprintln!();
                aeprintln!(
                    "Install failed: {}",
                    text.lines().next().unwrap_or_default()
                );
                let _is_back = self.restore_url(radio).await;
                let backups_dir = state::backups_dir(&config.state_dir);
                aeprintln!("State: {}", State::path(&config.state_dir).display());
                aeprintln!("Backups: {}", backups_dir.display());
                return Err(error);
            }
        };
        let url_restored = if config.restore_url {
            self.restore_url(radio).await
        } else {
            self.progress
                .begin("Keeping the injected reflector hosts URL");
            self.progress.detail(&format!(
                "`{}` puts the original one back",
                restore_command(config)
            ));
            stop.set_left_to_do(None);
            false
        };
        // A radio that could not be restored has to be turned off and on first.
        let is_ready = url_restored || !config.restore_url;
        let verified_host = is_ready.then(|| self.verify_reboot(&host)).flatten();
        let verified_reboot = verified_host.is_some();
        let host = verified_host.unwrap_or(host);

        let key_path = self.setup.ssh_key.private_path.clone();
        let backup_files = self.state.backup_files.iter().map(PathBuf::from);
        let report = InstallReport {
            public_key_path: self.setup.ssh_key.public_path.clone(),
            radio_ip: self.state.radio.ip,
            ssh_command: ssh::ssh_command_line(&key_path, &self.setup.ssh.target(&host)),
            key_path,
            url_restored,
            verified_reboot,
            state_path: State::path(&config.state_dir),
            backup_files: backup_files.collect(),
            host_key_fingerprint: self.state.host_key_fingerprint.clone(),
        };
        print_summary(config, &host, &report);
        stop.check()?;
        Ok(report)
    }

    /// Run the steps on the panel, up to the first SSH login. Returns the host that
    /// has answered.
    fn install_on_panel(&mut self) -> Result<String> {
        self.wait_for_radio()?;
        let passwd = self.check_environment()?;
        self.record_originals(&passwd)?;
        self.install_bundle()?;
        self.verify_dropbear()?;
        self.install_authorized_keys()?;
        self.install_passwd(&passwd)?;
        self.install_optional_files()?;
        self.install_head_guard()?;
        self.install_units()?;
        self.start_dropbear()?;
        self.verify_ssh()
    }

    /// Save the state after a mutating step.
    fn save_state(&self) -> Result<()> {
        self.state.save(&State::path(&self.setup.config.state_dir))
    }

    /// Run one command on the radio, printing it when verbose.
    fn run_command(&self, command: &str) -> Result<String> {
        if self.setup.config.verbose {
            self.progress.detail(&format!("$ {command}"));
        }
        shell::run_checked(&self.setup.server, command, COMMAND_TIMEOUT)
    }

    /// Wait for the radio to contact the HTTP server.
    fn wait_for_radio(&mut self) -> Result<()> {
        let Setup { config, server, .. } = &self.setup;
        self.progress.begin(&format!(
            "Waiting for the radio to contact {} (timeout {} s)",
            server.base_url(),
            config.timeout_seconds
        ));
        let timeout = Duration::from_secs(config.timeout_seconds);
        let contact = server.wait_for_radio(timeout).map_err(|error| match error {
            Error::Server(text) => {
                Error::Server(format!("{text}\n{}", contact_checks(server.base_url())))
            }
            error => error,
        });
        let radio_ip = contact?;
        self.progress
            .detail(&format!("Radio contacted the server from {radio_ip}"));
        self.state.radio.ip = Some(radio_ip);
        self.save_state()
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
                "p19 has {free_kib} KiB free; at least {MIN_FREE_KIB} KiB is required. Version 0.2.0 and earlier made a backup there at each install. Nothing uses {}*, so these directories can be removed",
                overlay::OLD_BACKUPS
            )));
        }
        let mac = self.run_command(MAC_COMMAND)?;
        if let Some(mac) = ssh::normalize_mac(mac.trim()) {
            self.recognize_radio(mac)?;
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

    /// Record which radio this is. When the state is that of another one, that goes
    /// to a state directory of its own, and nothing of it counts for this radio.
    fn recognize_radio(&mut self, mac: String) -> Result<()> {
        let Setup {
            config,
            previous,
            ssh_key,
            ..
        } = &self.setup;
        let is_other = |state: &&State| state.radio.mac.as_ref().is_some_and(|known| *known != mac);
        if let Some(other) = previous.as_ref().filter(is_other) {
            let state_dir = other.save_aside(&config.state_dir)?;
            let backup_files = self.state.backup_files.iter();
            let backup_files = backup_files.skip(other.backup_files.len()).cloned();
            self.state.backup_files = backup_files.collect();
            self.state.other_lists_backup = None;
            self.state.clear_install_fields();
            self.state.set_key(ssh_key);
            self.state.ssh_port = Some(config.ssh_port);
            self.progress.detail(&format!(
                "This is another radio than at the last install. Its state is kept; use it with --state-dir {}",
                ssh::display_quote(&state_dir.to_string_lossy())
            ));
        }
        self.state.radio.mac = Some(mac);
        self.save_state()
    }

    /// Record, in the state on this computer, the two files of the firmware that
    /// the install edits, as they were before the first install.
    fn record_originals(&mut self, passwd: &str) -> Result<()> {
        self.progress
            .begin("Saving the original files on this computer");
        let path = ssh::shell_quote(overlay::HEAD_PROFILE);
        let profile = self.run_command(&format!("if [ -f {path} ]; then cat {path}; fi"))?;
        let recorded = self.state.original_passwd.take();
        let original = overlay::original_passwd(passwd, recorded.as_deref());
        self.state.original_passwd = original.map(str::to_owned);
        if !profile.is_empty() {
            let recorded = self.state.original_head_profile.take();
            let original = overlay::original_head_profile(&profile, recorded.as_deref());
            self.state.original_head_profile = Some(original);
        }
        self.save_state()?;
        self.progress.detail(&if self.state.original_passwd.is_none() {
            format!(
                "An earlier install is there, and no record of {} from before it. An uninstall will set root's home to {}",
                overlay::PASSWD,
                overlay::FACTORY_ROOT_HOME
            )
        } else if overlay::is_edited_passwd(passwd) {
            "An earlier install is there. Its record of the original files is kept".to_owned()
        } else {
            let state_path = State::path(&self.setup.config.state_dir);
            format!("They are in {}", state_path.display())
        });
        Ok(())
    }

    /// Download the bundle files, symlinks and checksums, then verify them.
    fn install_bundle(&mut self) -> Result<()> {
        self.progress.begin("Downloading the Dropbear bundle");
        let host_key = self.setup.config.host_key;
        let include_host_key = matches!(host_key, HostKeyMode::Bundle);
        let bundle_hash = bundle_host_key_sha256()?;
        let remote_hash = self.remote_file_sha256(overlay::HOST_KEY)?;
        match host_key_action(host_key, remote_hash.as_deref(), &bundle_hash) {
            HostKeyAction::RemoveBundled => {
                let _output =
                    self.run_command(&format!("rm -f {}", ssh::shell_quote(overlay::HOST_KEY)))?;
                self.setup.ssh.forget_host_keys();
            }
            HostKeyAction::Overwrite => self.setup.ssh.forget_host_keys(),
            HostKeyAction::Keep => {}
        }
        // They are on record before the first one is there. So an uninstall knows of
        // them when this fails.
        let files = bundle::FILES.iter().map(|file| file.path);
        let files = files.filter(|path| include_host_key || *path != bundle::HOST_KEY_PATH);
        let links = bundle::SYMLINKS.iter().map(|(path, _target)| *path);
        for path in files.chain(links) {
            let path = format!("{}/{path}", overlay::DROPBEAR_DIR);
            push_unique(&mut self.state.installed_files, path);
        }
        self.save_state()?;
        let script = bundle_script(self.setup.server.base_url(), include_host_key);
        let _output = self.run_command(&script)?;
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
        let script = authorized_keys_script(self.setup.server.base_url());
        let _output = self.run_command(&script)?;
        self.state.set_key(&self.setup.ssh_key);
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
            let server = &self.setup.server;
            server.set_file("passwd", edited.into_bytes());
            let _output = self.run_command(&passwd_script(server.base_url()))?;
        }
        let current = self.run_command("cat /etc/passwd")?;
        if !overlay::is_edited_passwd(&current) {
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
        } else {
            let server = &self.setup.server;
            server.set_file("ex5240-head.sh", guarded.clone().into_bytes());
            let _output = self.run_command(&head_profile_script(server.base_url()))?;
            let written = self.run_command(&format!("cat {path}"))?;
            if written != guarded {
                return Err(Error::Message(format!(
                    "{} does not match the guarded script after the write",
                    overlay::HEAD_PROFILE
                )));
            }
            self.progress
                .detail(&format!("Guarded {}", overlay::HEAD_PROFILE));
        }
        push_unique(
            &mut self.state.installed_files,
            overlay::HEAD_PROFILE.to_owned(),
        );
        self.save_state()
    }

    /// Write the unit, drop-in, `armhf.conf` and wants symlink.
    fn install_units(&mut self) -> Result<()> {
        self.progress
            .begin("Writing the Dropbear unit, drop-in and library configuration");
        let Setup { config, server, .. } = &self.setup;
        server.set_file(
            "dropbear.service",
            overlay::dropbear_unit(config.ssh_port).into_bytes(),
        );
        server.set_file(
            "10-dropbear.conf",
            overlay::wpa_dropin().as_bytes().to_vec(),
        );
        server.set_file("armhf.conf", overlay::armhf_conf().as_bytes().to_vec());
        let _output = self.run_command(&units_script(server.base_url()))?;
        self.state.ssh_port = Some(config.ssh_port);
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

    /// Start Dropbear and check that its service is active and its process runs.
    ///
    /// The host key can be missing here: `dropbear -R` makes one for the first
    /// connection, which is the SSH login that follows.
    fn start_dropbear(&mut self) -> Result<()> {
        self.progress.begin("Starting Dropbear");
        let active = self.run_command(start_dropbear_script())?;
        if active.trim() != "active" {
            return Err(Error::Message(format!(
                "dropbear.service is not active: {}",
                active.trim()
            )));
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

    /// Verify SSH login as root with the generated key. Returns the host that has
    /// answered.
    fn verify_ssh(&mut self) -> Result<String> {
        self.progress
            .begin("Verifying SSH login with the generated key");
        let ssh = &self.setup.ssh;
        ssh.forget_host_keys();
        let mut hosts = Vec::new();
        for ip in self
            .state
            .radio
            .ip
            .iter()
            .chain(&self.setup.config.radio_ip)
        {
            push_unique(&mut hosts, ip.to_string());
        }
        let host = ssh.wait_for_login(&hosts, SSH_CHECK_TIMEOUT)?;
        let system = ssh.ask(&host, SYSTEM_COMMAND)?;
        self.progress.detail(system.trim());
        // This login has made the host key, which the restart for the URL must not
        // destroy.
        let _nothing = ssh.ask(&host, SYNC_COMMAND)?;
        self.state.radio.ip = host.parse().ok();
        self.state.host_key_fingerprint = ssh.fingerprint(&host);
        self.save_state()?;
        Ok(host)
    }

    /// Put the original URL back, which a stop does not end. Returns whether the
    /// radio holds it.
    ///
    /// A failure is a warning, because SSH works without it. A second attempt is
    /// made only when the radio has left programming mode after the first one.
    async fn restore_url<H: ControlHost>(&mut self, radio: &mut TmD750<H>) -> bool {
        let Setup { config, stop, .. } = self.setup;
        self.progress
            .begin_session("Restoring the original reflector hosts URL");
        let mut restored = radio::restore(radio, &mut self.state, &config.state_dir).await;
        if let Err(Error::Radio(error)) = &restored
            && !error.needs_power_cycle()
        {
            aeprintln!("Warning: {error}");
            self.progress.detail("Trying it once more");
            restored = radio::restore(radio, &mut self.state, &config.state_dir).await;
        }
        note_left_to_do(config, stop, Some(&self.state));
        match restored {
            Ok(changes) => self.progress.changes(&changes),
            Err(error) => aeprintln!("Warning: could not restore the URL: {error}"),
        }
        self.state.url.payload.is_none()
    }

    /// Reboot the radio, unless that is not wanted, and wait until SSH answers again.
    /// Returns the host that has answered.
    fn verify_reboot(&mut self, host: &str) -> Option<String> {
        if self.setup.stop.check().is_err() {
            return None;
        }
        if !self.setup.config.verify_reboot {
            self.progress.begin("Skipping the reboot verification");
            return None;
        }
        self.progress
            .begin("Rebooting the radio; power it on after the microphone LEDs turn off");
        let host = match self.reboot(host) {
            Ok(host) => host,
            Err(Error::Stopped(_)) => return None,
            Err(error) => {
                aeprintln!("Warning: reboot verification failed: {error}");
                return None;
            }
        };
        let ip = host.parse().ok().or_else(|| resolve_ipv4(&host));
        self.state.radio.ip = ip.or(self.state.radio.ip);
        if let Err(error) = self.save_state() {
            aeprintln!("Warning: could not save the state: {error}");
        }
        Some(host)
    }

    /// Reboot the radio that answers at `host`, and wait until another run of
    /// Dropbear does. Returns the host at which that is.
    ///
    /// Without the run from before the reboot there would be nothing to compare, so
    /// the radio is not rebooted then.
    fn reboot(&self, host: &str) -> Result<String> {
        let ssh = &self.setup.ssh;
        let timeout = self.setup.restart_timeout;
        // The radio has just started again, because its URL was written.
        let host = ssh.wait_for_login(&self.hosts_after_restart(host), timeout)?;
        let before = ssh.dropbear_run(&host)?;
        let mut sent = ssh.reboot(&host);
        if let Err(error) = &sent {
            self.progress
                .detail(&format!("Reboot command reported: {error}"));
        }
        self.progress.detail(
            "The radio may stay off after the long shutdown; wait for the microphone LEDs to turn off, then power it on.",
        );
        let deadline = ssh::deadline_after(timeout);
        loop {
            let mut last_error = String::new();
            for host in self.hosts_after_restart(&host) {
                let system = match ssh.dropbear_run(&host) {
                    Ok(run) if run == before => {
                        // The command can have been lost on the way. When it has
                        // arrived after all, another one changes nothing.
                        if sent.is_err() {
                            sent = ssh.reboot(&host);
                        }
                        Err(Error::Ssh(
                            "Dropbear has not started again since before the reboot".to_owned(),
                        ))
                    }
                    Ok(_other_run) => ssh.ask(&host, SYSTEM_COMMAND),
                    Err(error) => Err(error),
                };
                match system {
                    Ok(system) => {
                        self.progress.detail(&format!(
                            "Verified after reboot on {host}: {}",
                            system.trim()
                        ));
                        return Ok(host);
                    }
                    Err(error @ Error::Stopped(_)) => return Err(error),
                    Err(error) => last_error = format!("{host}: {error}"),
                }
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(Error::Ssh(format!(
                    "timed out after {} (last error: {last_error})",
                    ssh::format_duration(timeout)
                )));
            }
            self.setup.stop.sleep(Duration::from_secs(1))?;
        }
    }

    /// Where the radio that answered at `host` can be after it has started again.
    fn hosts_after_restart(&self, host: &str) -> Vec<String> {
        let mut hosts = vec![host.to_owned()];
        let radio = &self.state.radio;
        let found = radio.mac.as_deref().map(ssh::find_ips_by_mac);
        let ips = radio.ip.into_iter().chain(found.unwrap_or_default());
        for ip in ips.chain(self.setup.config.radio_ip) {
            push_unique(&mut hosts, ip.to_string());
        }
        push_unique(&mut hosts, MDNS_NAME.to_owned());
        hosts
    }
}

/// Print how to log in, and what is left to check.
fn print_summary(config: &ResolvedConfig, host: &str, report: &InstallReport) {
    let answer = |is_done, is_wanted| match (is_done, is_wanted) {
        (true, _) => "yes",
        (false, true) => "no",
        (false, false) => "skipped",
    };
    aprintln!();
    aprintln!("SSH access is ready.");
    aprintln!("  Private key: {}", report.key_path.display());
    aprintln!("  Radio:       root@{host}");
    if let Some(ip) = report.radio_ip
        && ip.to_string() != host
    {
        aprintln!("  IPv4:        {ip}");
    }
    aprintln!("  Command:     {}", report.ssh_command);
    if let Some(fingerprint) = &report.host_key_fingerprint {
        aprintln!("  Host key:    {fingerprint}");
    }
    aprintln!(
        "  Original URL restored: {}",
        answer(report.url_restored, config.restore_url)
    );
    aprintln!(
        "  Verified after reboot: {}",
        answer(report.verified_reboot, config.verify_reboot)
    );
    let backups_dir = state::backups_dir(&config.state_dir);
    aprintln!("  Backups:     {}", backups_dir.display());
    aprintln!("  State:       {}", report.state_path.display());
    aprintln!("  Uninstall:   tmd750-linux uninstall");
    if !report.verified_reboot {
        aprintln!(
            "To check SSH after a restart, turn the radio off and on and run `tmd750-linux status`."
        );
    }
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

/// Make a failure a warning for a command that goes on without the result. A stop
/// stays an error.
fn or_warn<T>(result: Result<T>, what: &str) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ Error::Stopped(_)) => Err(error),
        Err(error) => {
            aeprintln!("Warning: {what}: {error}");
            Ok(None)
        }
    }
}

/// Show the radio identity, URL state, key and SSH status.
///
/// # Errors
///
/// Returns an error when an existing state file cannot be loaded, and
/// [`Error::Stopped`] after a stop. A missing radio or a failed SSH check is
/// reported in the returned [`StatusReport`].
pub async fn status(config: &ResolvedConfig, stop: &Stop) -> Result<StatusReport> {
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
    // SSH comes first, because the radio starts again when its URL is read.
    let ssh_status = status_ssh(config, state.as_ref(), stop, &mut progress)?;
    let (radio, url_matches_original) =
        status_radio(config, state.as_ref(), stop, &mut progress).await?;
    let ssh_ok = ssh_status.output.is_some();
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
    aprintln!("  SSH: {}", if ssh_ok { "ok" } else { "failed" });
    aprintln!(
        "  Dropbear service: {}",
        ssh_status.dropbear_state.as_deref().unwrap_or("unknown")
    );
    Ok(StatusReport {
        radio,
        url_matches_original,
        key_path: effective_identity(config, state.as_ref()),
        ssh_ok,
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
    stop: &Stop,
    progress: &mut Progress,
) -> Result<(Option<Identity>, Option<bool>)> {
    let found = find_radio(config, stop, progress).await;
    let Some((mut radio, identity)) = or_warn(found, "the radio does not answer on USB")? else {
        return Ok((None, None));
    };
    let Some(url) = state.map(|state| &state.url) else {
        return Ok((Some(identity), None));
    };
    if url.payload.is_none() {
        return Ok((Some(identity), Some(true)));
    }
    progress.begin_session("Reading the reflector hosts URL");
    let read = async |radio: &mut TmD750| radio::read_url(radio, url.slot).await;
    let held = radio::stoppable(&mut radio, stop, read).await;
    let held = or_warn(held, "could not read the URL")?;
    if let Some(held) = &held {
        progress.detail(&format!("The {} is {held}", url.slot));
    }
    Ok((Some(identity), held.map(|held| held == url.original)))
}

/// The SSH and Dropbear status reported by `status`.
#[derive(Default)]
struct SshStatus {
    /// The SSH command output, when the login as root succeeded.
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
    stop: &Stop,
    progress: &mut Progress,
) -> Result<SshStatus> {
    progress.begin("Checking the SSH key and SSH access");
    let identity = effective_identity(config, state);
    if !identity.exists() {
        progress.detail(&format!("Private key missing: {}", identity.display()));
        return Ok(SshStatus::default());
    }
    progress.detail(&format!("Private key: {}", identity.display()));
    let hosts = ssh_hosts(config, state);
    if hosts.is_empty() {
        progress.detail(NO_HOST);
        return Ok(SshStatus::default());
    }
    let ssh = recorded_ssh(config, state, stop);
    let login = ssh.wait_for_login(&hosts, ssh_check_timeout(config));
    let system = login.and_then(|host| Ok((ssh.ask(&host, SYSTEM_COMMAND)?, host)));
    let Some((system, host)) = or_warn(system, "SSH failed")? else {
        progress.detail("SSH needs the radio on Wi-Fi. If it was just turned on, try again later");
        return Ok(SshStatus::default());
    };
    let system = system.trim();
    progress.detail(&format!("SSH: {}", system.replace('\n', "; ")));
    let service = ssh.ask(&host, "systemctl is-active dropbear.service || true");
    let service = or_warn(service, "could not check dropbear.service")?;
    let service = service.map(|text| text.trim().to_owned());
    let dropbear_state = service.filter(|text| !text.is_empty());
    let shown = dropbear_state.as_deref().unwrap_or("unknown");
    progress.detail(&format!("Dropbear service: {shown}"));
    let is_known = matches!(
        shown,
        "active" | "inactive" | "failed" | "activating" | "deactivating" | "reloading"
    );
    Ok(SshStatus {
        output: Some(system.to_owned()),
        dropbear_active: is_known.then_some(shown == "active"),
        dropbear_state,
    })
}

/// The client for the SSH server that `state` records. Explicit settings win.
fn recorded_ssh(config: &ResolvedConfig, state: Option<&State>, stop: &Stop) -> SshClient {
    let identity = effective_identity(config, state);
    let port = effective_ssh_port(config, state);
    SshClient::new(&identity, port, &known_hosts_path(config), stop)
}

/// How long a radio that is on can take to answer over SSH.
fn ssh_check_timeout(config: &ResolvedConfig) -> Duration {
    SSH_CHECK_TIMEOUT.min(Duration::from_secs(config.timeout_seconds))
}

/// Where the SSH server of an install can be: only at `--radio-ip` when that is
/// given, and nowhere when `state` names no installed file.
fn ssh_hosts(config: &ResolvedConfig, state: Option<&State>) -> Vec<String> {
    if let Some(ip) = config.radio_ip {
        return vec![ip.to_string()];
    }
    let mut hosts = Vec::new();
    if let Some(state) = state.filter(|state| state.is_installed()) {
        let found = state.radio.mac.as_deref().map(ssh::find_ips_by_mac);
        for ip in found.into_iter().flatten().chain(state.radio.ip) {
            push_unique(&mut hosts, ip.to_string());
        }
    }
    hosts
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

/// Remove Dropbear and its files from the radio over SSH. Restore the URL over
/// USB, unless that is done already.
///
/// The settings in [`plan::MENUS`] stay as they are. SSH is not tried when the
/// state names no installed file, unless a radio IP is configured.
///
/// # Errors
///
/// Returns an error when the state file is missing or invalid, the URL cannot be
/// restored, or the SSH cleanup fails, and [`Error::Stopped`] after a stop.
pub async fn uninstall(config: &ResolvedConfig, stop: &Stop) -> Result<UninstallReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let state = State::load(&State::path(&config.state_dir))?;
    note_left_to_do(config, stop, Some(&state));
    let radio = if state.url.payload.is_some() {
        Some(find_radio(config, stop, &mut progress).await?.0)
    } else {
        progress.detail(URL_IS_BACK);
        None
    };
    let ssh = recorded_ssh(config, Some(&state), stop);
    uninstall_from(radio, state, config, &ssh, stop, progress).await
}

/// Uninstall over `ssh`, and put the original URL back into `radio`. That one is
/// there when `state` names a payload.
async fn uninstall_from<H: ControlHost>(
    radio: Option<TmD750<H>>,
    mut state: State,
    config: &ResolvedConfig,
    ssh: &SshClient,
    stop: &Stop,
    mut progress: Progress,
) -> Result<UninstallReport> {
    let cleanup = match clean_panel(config, &mut state, ssh, &mut progress) {
        // The one on USB can be that other radio.
        Err(error @ Error::OtherRadio(_)) => return Err(error),
        cleanup => cleanup,
    };
    if let Some(mut radio) = radio {
        if let Err(error) = &cleanup {
            aeprintln!("Warning: SSH cleanup failed: {error}");
        }
        let restored = restore_original_url(&mut radio, &mut state, config, stop, &mut progress);
        let _backup = restored.await?;
    }
    let cleanup = cleanup?;
    aprintln!();
    for line in uninstall_summary(config, &state, &cleanup) {
        aprintln!("{line}");
    }
    aprintln!("Uninstall complete.");
    Ok(UninstallReport {
        passwd_restored: cleanup.restored.iter().any(|path| path == overlay::PASSWD),
        removed: cleanup.removed,
        kept: cleanup.kept,
    })
}

/// What an uninstall did on the panel.
#[derive(Debug, Default, PartialEq, Eq)]
struct Cleanup {
    /// Files and directories that are gone.
    removed: Vec<String>,
    /// Files without the edit of an install again.
    restored: Vec<String>,
    /// What stays, as in [`UninstallReport::kept`].
    kept: Vec<String>,
    /// Whether the panel profile has a guard that is not the one of an install.
    has_other_guard: bool,
}

impl Cleanup {
    /// Read the output of [`uninstall_script`]. `None` when that did not get to its
    /// end.
    fn read(output: &str) -> Option<Self> {
        let files_after = |marker: &str| {
            let lines = output.lines().map(str::trim);
            let files = lines.filter_map(|line| line.strip_prefix(marker));
            files.map(str::to_owned).collect()
        };
        output.contains(CLEANUP_COMPLETE).then(|| Self {
            removed: files_after(REMOVED),
            restored: files_after(RESTORED),
            kept: files_after(KEPT),
            has_other_guard: false,
        })
    }
}

/// Remove the files of an install over SSH, and take its edits out of the others.
/// `state` is saved without them.
///
/// Without `--radio-ip` this is refused on another radio than that of `state`.
fn clean_panel(
    config: &ResolvedConfig,
    state: &mut State,
    ssh: &SshClient,
    progress: &mut Progress,
) -> Result<Cleanup> {
    progress.begin("Removing Dropbear over SSH");
    let hosts = ssh_hosts(config, Some(state));
    if hosts.is_empty() {
        if state.is_installed() {
            return Err(Error::Message(
                "the address of the radio is not on record; --radio-ip sets it".to_owned(),
            ));
        }
        progress.detail(NO_HOST);
        return Ok(Cleanup::default());
    }
    let host = ssh.wait_for_login(&hosts, ssh_check_timeout(config))?;
    progress.detail(&format!("Logged in at {host}"));
    let mac = ssh.ask(&host, MAC_COMMAND)?;
    if config.radio_ip.is_none()
        && let Some(known) = &state.radio.mac
        && let Some(found) = ssh::normalize_mac(mac.trim())
        && found != *known
    {
        return Err(Error::OtherRadio(format!(
            "the radio at {host} is not the one of this state: its MAC address is {found} and not {known}"
        )));
    }

    let passwd = ssh.ask(&host, &format!("cat {}", overlay::PASSWD))?;
    let passwd = overlay::restore_passwd(&passwd, state.original_passwd.as_deref());
    let profile = format!("cat {} 2>/dev/null || true", overlay::HEAD_PROFILE);
    let guarded = ssh.ask(&host, &profile)?;
    let profile = overlay::unguard_head_profile(&guarded);
    let script = uninstall_script(&state.added_files, passwd.as_deref(), profile.as_deref());
    let output = match ssh.run(&host, &script) {
        // The end of Dropbear can cut the connection off.
        Err(Error::SshCommand { output, .. }) if output.contains(CLEANUP_COMPLETE) => output,
        output => output?,
    };
    let mut cleanup = Cleanup::read(&output)
        .ok_or_else(|| Error::Message("uninstall cleanup did not report completion".to_owned()))?;
    cleanup.has_other_guard = overlay::has_other_guard(&guarded);
    let original = state.original_head_profile.take();
    state.clear_install_fields();
    // The panel does not have this one back.
    state.original_head_profile = original.filter(|_script| cleanup.has_other_guard);
    state.save(&State::path(&config.state_dir))?;
    ssh.forget_host_keys();
    Ok(cleanup)
}

/// What an uninstall did and what stays, a line each.
fn uninstall_summary(config: &ResolvedConfig, state: &State, cleanup: &Cleanup) -> Vec<String> {
    let mut lines = vec!["Uninstall summary:".to_owned()];
    for (what, files) in [
        ("Removed", &cleanup.removed),
        ("Changed back", &cleanup.restored),
    ] {
        let none = if files.is_empty() { " nothing" } else { "" };
        lines.push(format!("  {what}:{none}"));
        lines.extend(files.iter().map(|file| format!("    {file}")));
    }
    let url = &state.url.original;
    lines.push(format!("  Original reflector hosts URL: {url}"));

    lines.push("What stays:".to_owned());
    lines.push(format!(
        "  The settings that an install can change, in Menus {}",
        plan::MENUS.join(", ")
    ));
    if let Some(file) = state.backup_files.first() {
        lines.push(format!(
            "  The backup with their values from before the first install: {file}"
        ));
    }
    for file in &cleanup.kept {
        let why = if file.starts_with(overlay::OLD_BACKUPS) {
            "version 0.2.0 or an earlier one made this backup, and nothing uses it"
        } else if file == overlay::DROPBEAR_HOME {
            "it was root's home, and has files that are not from an install"
        } else {
            "no install has recorded that it added it"
        };
        lines.push(format!("  {file} on the panel; {why}"));
    }
    if cleanup.has_other_guard {
        lines.push(format!(
            "  The guard in {}, because it is not the one that an install writes",
            overlay::HEAD_PROFILE
        ));
        if state.original_head_profile.is_some() {
            lines.push(
                "  That script from before the first install: original_head_profile in the state"
                    .to_owned(),
            );
        }
    }
    lines.push(format!("  The private key: {}", state.key_path.display()));
    let state_path = State::path(&config.state_dir);
    lines.push(format!("  The state: {}", state_path.display()));
    lines
}

/// Restore the original reflector hosts URL in the radio, unless that is done
/// already.
///
/// # Errors
///
/// Returns an error when the state file is missing or invalid, the radio is
/// not found, or the URL cannot be written, and [`Error::Stopped`] after a stop.
pub async fn restore_url(config: &ResolvedConfig, stop: &Stop) -> Result<RestoreReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let mut state = State::load(&State::path(&config.state_dir))?;
    note_left_to_do(config, stop, Some(&state));
    let backup_file = if state.url.payload.is_some() {
        let (mut radio, _identity) = find_radio(config, stop, &mut progress).await?;
        restore_original_url(&mut radio, &mut state, config, stop, &mut progress).await?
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

/// Add a candidate address when it is not already in the list.
fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// The SSH cleanup script for `uninstall`.
///
/// It removes what every install writes, and the copies in `added_files`. `passwd`
/// and `profile` are those files without the edit of an install, unless they have
/// none.
///
/// Completion is reported before Dropbear is stopped asynchronously as the last
/// step, so the SSH session running the script receives the result.
fn uninstall_script(added_files: &[String], passwd: Option<&str>, profile: Option<&str>) -> String {
    let mut lines = vec![
        "set -e".to_owned(),
        "systemctl disable dropbear.service 2>/dev/null || true".to_owned(),
        remove_dropbear_script(),
    ];
    let mut remove = |path: &str| {
        lines.push(format!("rm -rf {}", ssh::shell_quote(path)));
        lines.push(format!("echo '{REMOVED}{path}'"));
    };
    for path in [
        overlay::UNIT,
        overlay::WANTS_LINK,
        overlay::DROPIN,
        overlay::ARMHF_CONF,
    ] {
        remove(path);
    }
    let upper = Overlay::Etc.upper();
    let copies = [
        (overlay::SHADOW, format!("{upper}/shadow")),
        (overlay::LD_SO_CACHE, format!("{upper}/ld.so.cache")),
    ];
    let is_added = |path: &str| added_files.iter().any(|added| added == path);
    for (_path, copy) in copies.iter().filter(|(path, _copy)| is_added(path)) {
        remove(copy);
    }
    for (_path, copy) in copies.iter().filter(|(path, _copy)| !is_added(path)) {
        lines.push(format!("if [ -e {copy} ]; then echo '{KEPT}{copy}'; fi"));
    }
    lines.push(format!(
        "for dir in {}*; do if [ -d \"$dir\" ]; then echo \"{KEPT}$dir\"; fi; done",
        overlay::OLD_BACKUPS
    ));
    for (path, text, mode) in [
        (overlay::PASSWD, passwd, overlay::MODE_FILE),
        (overlay::HEAD_PROFILE, profile, overlay::MODE_SCRIPT),
    ] {
        let Some(text) = text else { continue };
        let temp = format!("{path}.tmd750");
        lines.push(format!("printf '%s' {} > {temp}", ssh::shell_quote(text)));
        lines.push(format!("chmod {mode:o} {temp}"));
        lines.push(format!("mv {temp} {path}"));
        lines.push(format!("echo '{RESTORED}{path}'"));
    }
    lines.push("systemctl daemon-reload 2>/dev/null || true".to_owned());
    lines.push(SYNC_COMMAND.to_owned());
    lines.push(format!("echo {CLEANUP_COMPLETE}"));
    lines.push("systemctl --no-block stop dropbear.service 2>/dev/null || true".to_owned());
    lines.join("\n")
}

/// The commands that remove the directory of Dropbear. Root's home is in it, and
/// stays when it has more than the key of an install.
fn remove_dropbear_script() -> String {
    let (dir, home) = (overlay::DROPBEAR_DIR, overlay::DROPBEAR_HOME);
    format!(
        "rm -f {}\n\
rmdir {home}/.ssh {home} 2>/dev/null || true\n\
if [ -e {home} ]; then\n\
  for path in {dir}/*; do\n\
    if [ \"$path\" != {home} ]; then\n\
      rm -rf \"$path\"\n\
      echo \"{REMOVED}$path\"\n\
    fi\n\
  done\n\
  echo '{KEPT}{home}'\n\
else\n\
  rm -rf {dir}\n\
  echo '{REMOVED}{dir}'\n\
fi",
        overlay::AUTHORIZED_KEYS
    )
}

/// The commands that download `url` to the file `path` with the permissions `mode`.
/// The file is as it was when one of them fails.
///
/// In all scripts with `set -e` a command has a line of its own, because the shell
/// goes on after a failure before `&&`.
fn download(url: &str, path: &str, mode: u32) -> String {
    let temp = ssh::shell_quote(&format!("{path}.tmd750"));
    let (url, path) = (ssh::shell_quote(url), ssh::shell_quote(path));
    format!("wget -q -O {temp} {url}\nchmod {mode:o} {temp}\nmv {temp} {path}")
}

/// The bundle download script.
fn bundle_script(base: &str, include_host_key: bool) -> String {
    let dir = overlay::DROPBEAR_DIR;
    let mut lines = vec![
        "set -e".to_owned(),
        format!("mkdir -p {dir}/lib {}/.ssh", overlay::DROPBEAR_HOME),
    ];
    for file in bundle::FILES {
        if !include_host_key && file.path == bundle::HOST_KEY_PATH {
            continue;
        }
        let url = format!("{base}/bundle/{}", file.path);
        lines.push(download(&url, &format!("{dir}/{}", file.path), file.mode));
    }
    for (path, target) in bundle::SYMLINKS {
        let link = ssh::shell_quote(&format!("{dir}/{path}"));
        lines.push(format!("ln -sf {} {link}", ssh::shell_quote(target)));
        lines.push(format!("test -L {link}"));
    }
    lines.push(format!(
        "wget -q -O /tmp/tmd750_SHA256SUMS {base}/files/SHA256SUMS"
    ));
    lines.push(format!("cd {dir}"));
    lines.push("sha256sum -c /tmp/tmd750_SHA256SUMS".to_owned());
    lines.join("\n")
}

/// The authorized keys install script.
fn authorized_keys_script(base: &str) -> String {
    let home = overlay::DROPBEAR_HOME;
    let mut lines = vec![
        "set -e".to_owned(),
        format!("mkdir -p {home}/.ssh"),
        format!("chmod {:o} {home} {home}/.ssh", overlay::MODE_DIR),
    ];
    for path in [overlay::AUTHORIZED_KEYS, overlay::AUTHORIZED_KEYS_PARITY] {
        let url = format!("{base}/authorized_keys");
        lines.push(download(&url, path, overlay::MODE_KEY));
        lines.push(format!("test -s {path}"));
    }
    lines.join("\n")
}

/// The panel profile install script.
fn head_profile_script(base: &str) -> String {
    let profile = ssh::shell_quote(overlay::HEAD_PROFILE);
    let temp = ssh::shell_quote(&format!("{}.tmd750", overlay::HEAD_PROFILE));
    format!(
        "set -e\n\
wget -q -O {temp} {base}/files/ex5240-head.sh\n\
chmod {:o} {temp}\n\
sh -n {temp}\n\
mv {temp} {profile}\n\
grep -q '\\[e\\]x5240-Head_main' {profile}",
        overlay::MODE_SCRIPT
    )
}

/// The passwd install script.
fn passwd_script(base: &str) -> String {
    let url = format!("{base}/files/passwd");
    let download = download(&url, overlay::PASSWD, overlay::MODE_FILE);
    format!("set -e\n{download}")
}

/// The unit, drop-in and `armhf.conf` install script.
fn units_script(base: &str) -> String {
    let mut lines = vec![
        "set -e".to_owned(),
        format!(
            "mkdir -p {} {} {}",
            overlay::DROPIN_DIR,
            overlay::ARMHF_CONF_DIR,
            overlay::WANTS_DIR
        ),
    ];
    for (name, path) in [
        ("dropbear.service", overlay::UNIT),
        ("10-dropbear.conf", overlay::DROPIN),
        ("armhf.conf", overlay::ARMHF_CONF),
    ] {
        let url = format!("{base}/files/{name}");
        lines.push(download(&url, path, overlay::MODE_FILE));
        lines.push(format!("test -s {}", ssh::shell_quote(path)));
    }
    let link = ssh::shell_quote(overlay::WANTS_LINK);
    lines.push(format!("ln -sf {} {link}", ssh::shell_quote(overlay::UNIT)));
    lines.push(format!("test -L {link}"));
    lines.join("\n")
}

/// The command that reloads systemd and restarts Dropbear.
///
/// A stray Dropbear from an earlier install can hold port 22 while systemd
/// starts the new unit, so stop the service and kill any remaining process
/// before starting it again.
const fn start_dropbear_script() -> &'static str {
    "systemctl daemon-reload && (systemctl stop dropbear.service 2>/dev/null || true) && (pkill -x dropbear 2>/dev/null || true) && systemctl start dropbear.service && (systemctl is-active dropbear.service || true)"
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
    #[cfg(unix)]
    use std::fs;

    use super::*;
    use crate::config::Config;
    use crate::state::tests::{installed_state, sample_state};

    #[test]
    fn uninstall_script_cleans_up_before_stopping_dropbear() {
        let passwd = "root:x:0:0:root:/home/root:/bin/sh\n";
        let script = uninstall_script(&[], Some(passwd), None);
        let lines: Vec<&str> = script.lines().collect();
        assert_eq!(lines.first().copied(), Some("set -e"), "fail fast");
        let passwd = script
            .find("echo 'restored:/etc/passwd'")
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
        let added = [overlay::SHADOW, overlay::LD_SO_CACHE].map(str::to_owned);
        let script = uninstall_script(&added, None, None);
        for path in ["/mnt/upper/shadow", "/mnt/upper/ld.so.cache"] {
            assert!(
                script.contains(&format!("\nrm -rf {path}\necho 'removed:{path}'\n")),
                "`set -e` ends the script when {path} cannot be removed: {script}"
            );
        }
    }

    #[test]
    fn no_script_goes_on_after_a_failure() {
        let base = "http://192.168.1.10:8000";
        for script in [
            uninstall_script(&[], Some("passwd"), Some("profile")),
            bundle_script(base, true),
            authorized_keys_script(base),
            head_profile_script(base),
            passwd_script(base),
            units_script(base),
        ] {
            assert!(script.starts_with("set -e\n"), "it fails fast: {script}");
            let line = script.lines().find(|line| line.contains("&&"));
            assert_eq!(line, None, "`set -e` ignores a failure before `&&`");
        }
    }

    #[test]
    fn uninstall_output_parses_markers_after_ssh_disconnect() {
        // `SshClient::run` combines stdout and stderr when the asynchronous stop
        // closes the SSH session with a non-zero status.
        let output = "removed:/etc/dropbear\nremoved:/etc/systemd/system/dropbear.service\nkept:/mnt/upper/shadow\nrestored:/etc/passwd\ncleanup-complete\nConnection to 198.51.100.28 closed by remote host.\n";
        let expected = Cleanup {
            removed: vec![
                "/etc/dropbear".to_owned(),
                "/etc/systemd/system/dropbear.service".to_owned(),
            ],
            restored: vec!["/etc/passwd".to_owned()],
            kept: vec!["/mnt/upper/shadow".to_owned()],
            has_other_guard: false,
        };
        assert_eq!(Cleanup::read(output), Some(expected), "each marker");
        let cut_off = "removed:/etc/dropbear\nConnection reset by peer\n";
        assert_eq!(Cleanup::read(cut_off), None, "without the last marker");
    }

    #[test]
    fn uninstall_summary_names_what_stays() {
        let config = Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap();
        let mut state = sample_state();
        state.backup_files = ["first.d750", "second.d750"].map(str::to_owned).to_vec();
        let old_backup = "/etc/dropbear.backup-20261225T170304Z";
        let cleanup = Cleanup {
            kept: ["/mnt/upper/shadow", old_backup]
                .map(str::to_owned)
                .to_vec(),
            has_other_guard: true,
            ..Cleanup::default()
        };
        state.original_head_profile = Some("script".to_owned());
        let text = uninstall_summary(&config, &state, &cleanup).join("\n");
        let (done, stays) = text.split_once("What stays:").unwrap();
        assert!(done.contains("Removed: nothing"), "what is done: {done}");
        for part in plan::MENUS.into_iter().chain([
            "first.d750",
            "original_head_profile",
            "/mnt/upper/shadow",
            overlay::HEAD_PROFILE,
        ]) {
            assert!(stays.contains(part), "{part} is named: {stays}");
        }
        assert!(!text.contains("second.d750"), "only the first one: {text}");
        let named = format!("{old_backup} on the panel; version 0.2.0 or an earlier one");
        assert!(stays.contains(&named), "whose backup it is: {stays}");
    }

    #[test]
    fn install_scripts_verify_files() {
        let bundle = bundle_script("http://192.168.1.10:8000", false);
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
        assert!(
            keys.contains("test -s /etc/dropbear/home/.ssh/authorized_keys"),
            "keys are verified: {keys}"
        );

        let units = units_script("http://192.168.1.10:8000");
        assert!(
            units.contains("test -L /etc/systemd/system/multi-user.target.wants/dropbear.service"),
            "wants link is verified: {units}"
        );
        assert!(
            units.contains("test -s /etc/systemd/system/dropbear.service"),
            "unit is verified: {units}"
        );

        let profile = head_profile_script("http://192.168.1.10:8000");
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
    fn explicit_radio_ip_wins_over_state() {
        let mut config = Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap();
        let mut state = installed_state();
        state.radio.mac = None;
        state.radio.ip = Some(Ipv4Addr::new(192, 168, 1, 42));
        assert_eq!(
            ssh_hosts(&config, Some(&state)),
            ["192.168.1.42"],
            "state IP is used when no override is given"
        );
        state.clear_install_fields();
        for state in [None, Some(&state)] {
            let hosts = ssh_hosts(&config, state);
            assert_eq!(hosts, Vec::<String>::new(), "nothing is installed");
        }
        config.radio_ip = Some(Ipv4Addr::new(192, 168, 1, 57));
        assert_eq!(
            ssh_hosts(&config, Some(&installed_state())),
            ["192.168.1.57"],
            "explicit --radio-ip wins over a stale state IP"
        );
    }

    #[test]
    fn the_command_that_is_left_to_run_finds_the_same_state_and_radio() {
        let mut config = Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap();
        assert_eq!(
            restore_command(&config),
            "tmd750-linux restore-url",
            "nothing else is needed"
        );
        config.state_dir = PathBuf::from("/tmp/a state");
        config.port = Some("/dev/ttyACM0".to_owned());
        let command = restore_command(&config);
        assert!(
            command.contains(" --state-dir ") && command.contains("/tmp/a state"),
            "the state: {command}"
        );
        assert!(
            command.ends_with(" --port /dev/ttyACM0"),
            "the port: {command}"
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
