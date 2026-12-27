//! Install, status, uninstall and URL restore flows.
//!
//! [`install`] finds the radio on USB, writes a temporary reflector hosts URL
//! that starts a root command channel, installs Dropbear and the SSH key on the
//! persistent p19 overlay, restores the URL and verifies SSH before and after a
//! reboot. [`status`], [`uninstall`] and [`restore_url`] inspect or undo the
//! installation.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cli_console::{aeprintln, aprintln};
use kenwood_tmd750::memory::{AccessPoint, AccessPointList, AccessPointSecurity};
use kenwood_tmd750::{Change, Setting, Settings, UsbRadio};

use crate::bundle;
use crate::config::{HostKeyMode, ResolvedConfig, WlanSecurity};
use crate::error::{Error, Result};
use crate::key::{self, SshKey};
use crate::overlay;
use crate::radio::{self, RadioIdentity, UrlState};
use crate::server::RadioServer;
use crate::shell;
use crate::ssh::{self, SshTarget};
use crate::state::{self, RadioRecord, State};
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
/// Default Menu 651 MY callsign written when the radio has none.
const DEFAULT_MY_CALLSIGN: &str = "N0CALL A";
/// Default Menu 660 gateway callsign derived from the default MY callsign.
const DEFAULT_GATEWAY_CALLSIGN: &str = "N0CALL B";
/// Default Menu 661 repeater server written when the radio has none.
const DEFAULT_REPEATER_SERVER: &str = "dstargateway.org";
/// Default Menu 662 gateway type written when the radio value is unrecognized.
const DEFAULT_GATEWAY_TYPE: &str = "Global";
/// Default Menu 986 gateway interface written when the radio value is unrecognized.
const DEFAULT_GATEWAY_INTERFACE: &str = "USB (Panel)";
/// Menu 664 value needed to fetch the reflector hosts URL from the internet.
const REFLECTOR_HOSTS_AUTO_UPDATE: &str = "Auto Update";
/// Menu 710 value needed for the WLAN connection.
const WLAN_ON: &str = "On";
/// Menu 980 value needed for USB serial and audio.
const USB_FUNCTION_COM_AF: &str = "COM+AF In/Out";
/// Gateway callsign suffixes accepted by the radio, in order.
const GATEWAY_SUFFIXES: &[u8] = b"ABCDEFHJKLMNOPQRTUVWXYZ";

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
    /// The radio identity and USB port, when the radio answered.
    pub radio: Option<RadioIdentity>,
    /// The current reflector hosts URL field and copies, when read.
    pub url: Option<UrlState>,
    /// Whether the current URL matches the original saved in the state.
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
    /// Whether the original reflector hosts URL was restored.
    pub url_restored: bool,
    /// Whether `/etc/passwd` was restored from the backup.
    pub passwd_restored: bool,
}

/// What a URL restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// The restored primary URL field.
    pub restored_primary: String,
    /// The restored three URL copies.
    pub restored_copies: [String; 3],
    /// The `.d750` backup file, when the radio changed.
    pub backup_file: Option<PathBuf>,
}

/// What a read-only check of the radio's D-STAR and WLAN settings found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    /// Whether the radio is ready for install without blockers.
    pub ready: bool,
    /// The settings and access-point changes that install would make.
    pub changes: Vec<String>,
    /// The conditions that prevent install.
    pub blockers: Vec<String>,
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
/// Returns an error when the radio is not found or not writable, when the URL
/// write or a radio command fails, when SSH cannot be verified before the
/// reboot, or when the state cannot be saved. After the URL write, the original
/// URL is restored on a best-effort basis before the error is returned.
pub async fn install(config: &ResolvedConfig) -> Result<InstallReport> {
    bundle::verify()?;
    let mut progress = Progress::new();
    let (mut radio, identity) = prepare_radio(config, &mut progress).await?;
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
    let written = write_url_and_state(
        config,
        &mut radio,
        &ssh_key,
        &identity,
        &payload,
        &mut progress,
    )
    .await?;
    let WrittenState {
        mut state,
        state_path,
        backups_dir,
        original_primary,
        original_copies,
    } = written;

    let known_hosts = known_hosts_path(config);
    let outcome = {
        let mut steps = InstallSteps {
            config,
            radio: &mut radio,
            server: &server,
            ssh_key: &ssh_key,
            state: &mut state,
            state_path: &state_path,
            backups_dir: &backups_dir,
            known_hosts: &known_hosts,
            original_primary: &original_primary,
            original_copies: &original_copies,
            progress,
        };
        steps.run().await
    };
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            let error = restore_after_failure(
                &mut radio,
                &mut state,
                &state_path,
                &backups_dir,
                &original_primary,
                &original_copies,
                error,
            )
            .await;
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

/// The planned D-STAR and WLAN configuration changes for a radio.
#[derive(Debug, Clone)]
struct RadioPlan {
    /// The setting changes to apply.
    changes: Vec<Change>,
    /// The updated access-point list, when Menu 711 changes.
    access_points: Option<AccessPointList>,
    /// Human-readable descriptions of every planned change.
    descriptions: Vec<String>,
    /// Conditions that prevent the install.
    blockers: Vec<String>,
}

/// Check the radio's D-STAR and WLAN settings without writing anything.
///
/// Prints the planned changes and blockers and returns the report.
///
/// # Errors
///
/// Returns an error when the radio is not found or cannot be read.
pub async fn check(config: &ResolvedConfig) -> Result<CheckReport> {
    let mut progress = Progress::new();
    progress.begin("Reading the radio's D-STAR and WLAN settings");
    let mut radio = radio::find(config.port.as_deref())?;
    let identity = radio::identify(&mut radio).await?;
    radio::check_write_target(&identity.identity)?;
    let (settings, access_points) = radio.read_settings_and_access_points().await?;
    progress.detail(&format!(
        "Radio: {} (DV Gateway Mode: {}, port {})",
        identity.identity, identity.gateway, identity.port
    ));
    let plan = plan_radio(&settings, &access_points, config);
    print_plan(&plan, &progress);
    Ok(CheckReport {
        ready: plan.blockers.is_empty(),
        changes: plan.descriptions,
        blockers: plan.blockers,
    })
}

/// Find the radio, identify it, check that it is a writable target, and
/// configure the D-STAR and WLAN settings that the host-file fetch needs.
async fn prepare_radio(
    config: &ResolvedConfig,
    progress: &mut Progress,
) -> Result<(UsbRadio, RadioIdentity)> {
    progress.begin("Finding the radio on USB");
    let mut radio = radio::find(config.port.as_deref())?;
    let identity = radio::identify(&mut radio).await?;
    progress.detail(&format!(
        "Radio: {} (DV Gateway Mode: {}, port {})",
        identity.identity, identity.gateway, identity.port
    ));
    radio::check_write_target(&identity.identity)?;
    progress.begin("Reading the radio's D-STAR and WLAN settings");
    let (settings, access_points) = radio.read_settings_and_access_points().await?;
    let plan = plan_radio(&settings, &access_points, config);
    print_plan(&plan, progress);
    if !plan.blockers.is_empty() {
        return Err(Error::Message(
            "the radio is not ready for install; fix the blockers above and run install again"
                .to_owned(),
        ));
    }
    if plan.changes.is_empty() && plan.access_points.is_none() {
        return Ok((radio, identity));
    }
    let backups_dir = config.state_dir.join("backups");
    state::ensure_dir(&backups_dir)?;
    let backup = backups_dir.join(format!("settings-{}.d750", state::backup_stamp()));
    progress.begin("Writing the radio's D-STAR and WLAN settings");
    let report = radio
        .change_memory_with_access_points(&backup, move |memory| {
            if let Some(list) = plan.access_points {
                list.store(memory)?;
            }
            memory.change_settings(plan.changes)?;
            Ok(())
        })
        .await?;
    if let Some(backup) = report.backup_file() {
        progress.detail(&format!("Backup: {}", backup.display()));
    }
    progress.begin("Verifying the radio's D-STAR and WLAN settings");
    let (settings_after, access_points_after) = radio.read_settings_and_access_points().await?;
    let after_plan = plan_radio(&settings_after, &access_points_after, config);
    let mut remaining = after_plan.blockers;
    remaining.extend(
        after_plan
            .descriptions
            .into_iter()
            .map(|change| format!("still needs change: {change}")),
    );
    if !remaining.is_empty() {
        return Err(Error::Message(format!(
            "the radio's settings did not verify:\n{}",
            remaining.join("\n")
        )));
    }
    progress.detail("The radio's D-STAR and WLAN settings verified");
    Ok((radio, identity))
}

/// The lines that describe a radio plan once.
fn plan_lines(plan: &RadioPlan) -> Vec<String> {
    let mut lines = Vec::new();
    if plan.descriptions.is_empty() {
        lines.push("No changes planned".to_owned());
    } else {
        lines.push("Planned changes:".to_owned());
        lines.extend(plan.descriptions.iter().map(|change| format!("- {change}")));
    }
    if !plan.blockers.is_empty() {
        lines.push("Blockers:".to_owned());
        lines.extend(plan.blockers.iter().map(|blocker| format!("- {blocker}")));
    }
    lines
}

/// Print the planned changes and blockers of a radio plan.
fn print_plan(plan: &RadioPlan, progress: &Progress) {
    for line in plan_lines(plan) {
        progress.detail(&line);
    }
}

/// Plan the D-STAR and WLAN settings changes and collect every blocker.
#[expect(
    clippy::too_many_lines,
    reason = "the planner checks each D-STAR and WLAN setting in order and collects every blocker"
)]
fn plan_radio(
    settings: &Settings,
    access_points: &AccessPointList,
    config: &ResolvedConfig,
) -> RadioPlan {
    let mut plan = RadioPlan {
        changes: Vec::new(),
        access_points: None,
        descriptions: Vec::new(),
        blockers: Vec::new(),
    };
    let gateway_mode = settings.get(Setting::DvGatewayMode);
    if gateway_mode != "Off" {
        plan.blockers.push(format!(
            "Menu 650 (DV Gateway Mode) is {gateway_mode}; set it to Off and run install again"
        ));
    }
    let selection = settings.get(Setting::DvGatewayMyCallsign);
    let selected_slot = callsign_slot(selection.as_str());
    let slot_valid = |setting: Setting| {
        let value = settings.get(setting);
        value.is_recognized() && valid_my_callsign(value.as_str())
    };
    let callsign_setting = match selected_slot {
        Some(setting) if slot_valid(setting) => setting,
        _ => {
            let setting = CALLSIGN_SLOTS
                .iter()
                .map(|(setting, _)| *setting)
                .find(|&setting| slot_valid(setting))
                .unwrap_or(Setting::DvGatewayMyCallsign1);
            if let Some(selection) = callsign_selection(setting) {
                plan_setting(&mut plan, settings, Setting::DvGatewayMyCallsign, selection);
            }
            setting
        }
    };
    let current_my = settings.get(callsign_setting);
    let existing_my_valid = current_my.is_recognized() && valid_my_callsign(current_my.as_str());
    let my_desired = config.callsign.as_ref().map_or_else(
        || {
            if existing_my_valid {
                current_my.as_str().to_owned()
            } else {
                DEFAULT_MY_CALLSIGN.to_owned()
            }
        },
        |supplied| normalize_my_callsign(supplied).unwrap_or_else(|| supplied.clone()),
    );
    if config.callsign.is_some() || !existing_my_valid {
        plan_setting(&mut plan, settings, callsign_setting, &my_desired);
    }
    let current_gateway = settings.get(Setting::DvGatewayCallsign);
    let existing_gateway_valid = current_gateway.is_recognized()
        && valid_gateway_callsign(current_gateway.as_str())
        && gateway_suffix_differs(&my_desired, current_gateway.as_str());
    let gateway_desired = config.gateway_callsign.as_ref().map_or_else(
        || {
            if existing_gateway_valid {
                current_gateway.as_str().to_owned()
            } else {
                derive_gateway_callsign(&my_desired)
            }
        },
        |supplied| supplied.trim().to_ascii_uppercase(),
    );
    if config.gateway_callsign.is_some() || !existing_gateway_valid {
        plan_setting(
            &mut plan,
            settings,
            Setting::DvGatewayCallsign,
            &gateway_desired,
        );
    }
    if config.gateway_callsign.is_some()
        && valid_gateway_callsign(&gateway_desired)
        && !gateway_suffix_differs(&my_desired, &gateway_desired)
    {
        plan.blockers.push(
            "Menu 660 (Gateway Callsign) suffix must differ from Menu 651 (DV Gateway My Callsign)"
                .to_owned(),
        );
    }
    let current_server = settings.get(Setting::DvGatewayRepeaterServer);
    let existing_server_valid =
        current_server.is_recognized() && !current_server.as_str().trim().is_empty();
    let server_desired = config.repeater_server.as_ref().map_or_else(
        || {
            if existing_server_valid {
                current_server.as_str().to_owned()
            } else {
                DEFAULT_REPEATER_SERVER.to_owned()
            }
        },
        Clone::clone,
    );
    if config.repeater_server.is_some() || !existing_server_valid {
        plan_setting(
            &mut plan,
            settings,
            Setting::DvGatewayRepeaterServer,
            &server_desired,
        );
    }
    if !settings.get(Setting::DvGatewayType).is_recognized() {
        plan_setting(
            &mut plan,
            settings,
            Setting::DvGatewayType,
            DEFAULT_GATEWAY_TYPE,
        );
    }
    if !settings.get(Setting::DvGatewayInterface).is_recognized() {
        plan_setting(
            &mut plan,
            settings,
            Setting::DvGatewayInterface,
            DEFAULT_GATEWAY_INTERFACE,
        );
    }
    plan_setting(
        &mut plan,
        settings,
        Setting::DvGatewayReflectorHosts,
        REFLECTOR_HOSTS_AUTO_UPDATE,
    );
    plan_setting(&mut plan, settings, Setting::Wlan, WLAN_ON);
    plan_setting(
        &mut plan,
        settings,
        Setting::UsbFunction,
        USB_FUNCTION_COM_AF,
    );
    let (access_points_update, access_points_description) =
        plan_access_points(access_points, config, &mut plan.blockers);
    if let Some(description) = &access_points_description {
        plan.descriptions.push(description.clone());
    }
    plan.access_points = access_points_update;
    plan
}

/// Add a setting change to the plan when the radio holds another value.
fn plan_setting(plan: &mut RadioPlan, settings: &Settings, setting: Setting, desired: &str) {
    let current = settings.get(setting);
    match setting.to(desired) {
        Ok(change) => {
            if current.as_str() != change.value().as_str() {
                plan.descriptions.push(change.to_string());
                plan.changes.push(change);
            }
        }
        Err(error) => {
            plan.blockers.push(format!("{setting}: {error}"));
        }
    }
}

/// Plan the Menu 711 access-point change and collect its blockers.
fn plan_access_points(
    list: &AccessPointList,
    config: &ResolvedConfig,
    blockers: &mut Vec<String>,
) -> (Option<AccessPointList>, Option<String>) {
    let supplied = config.wlan_ssid.is_some()
        || config.wlan_password.is_some()
        || config.wlan_security.is_some();
    if !supplied {
        if list.iter().any(|(_, network)| is_usable_network(network)) {
            return (None, None);
        }
        blockers.push(
            "Menu 711 (WLAN) has no usable access point; supply --wlan-ssid and --wlan-password or configure one in Menu 711"
                .to_owned(),
        );
        return (None, None);
    }
    let (slot, ssid) = if let Some(ssid) = &config.wlan_ssid {
        let Some(slot) = list.find_ssid(ssid).or_else(|| list.first_empty()) else {
            blockers.push("the access point list is full; clear a slot in Menu 711".to_owned());
            return (None, None);
        };
        (slot, ssid.clone())
    } else {
        let Some((slot, network)) = list.iter().find(|(_, network)| is_usable_network(network))
        else {
            blockers.push(
                "Menu 711 (WLAN) has no usable access point; supply --wlan-ssid and --wlan-password or configure one in Menu 711"
                    .to_owned(),
            );
            return (None, None);
        };
        (slot, network.ssid())
    };
    let raw_existing = list.get(slot);
    let existing = raw_existing.filter(|network| !network.is_empty());
    let security = config.wlan_security.map_or_else(
        || existing.map_or(AccessPointSecurity::WpaPskSae, AccessPoint::security),
        access_point_security,
    );
    let password = config
        .wlan_password
        .clone()
        .or_else(|| existing.map(|network| network.password().to_owned()))
        .unwrap_or_default();
    if security != AccessPointSecurity::Open && password.is_empty() {
        blockers.push(format!(
            "Menu 711 (WLAN) network {ssid:?} needs a password for {} security",
            access_point_security_name(security)
        ));
        return (None, None);
    }
    let network = if let Some(raw_existing) = raw_existing {
        let mut network = raw_existing.clone();
        if let Err(error) = network
            .set_ssid(&ssid)
            .and_then(|()| network.set_password(&password))
        {
            blockers.push(format!("Menu 711 (WLAN) network {ssid:?}: {error}"));
            return (None, None);
        }
        network.set_security(security);
        network.set_enabled(true);
        network
    } else {
        match AccessPoint::new(&ssid, security, &password, true) {
            Ok(network) => network,
            Err(error) => {
                blockers.push(format!("Menu 711 (WLAN) network {ssid:?}: {error}"));
                return (None, None);
            }
        }
    };
    if existing == Some(&network) {
        return (None, None);
    }
    let mut updated = list.clone();
    if let Err(error) = updated.set(slot, network) {
        blockers.push(format!("Menu 711 (WLAN): {error}"));
        return (None, None);
    }
    let description = format!(
        "Menu 711 (WLAN) access point {}: {ssid} ({}, enabled)",
        slot + 1,
        access_point_security_name(security)
    );
    (Some(updated), Some(description))
}

/// Whether a network is enabled, has a name, and has the credentials it needs.
fn is_usable_network(network: &AccessPoint) -> bool {
    network.is_enabled()
        && !network.ssid().trim().is_empty()
        && (network.security() == AccessPointSecurity::Open || !network.password().is_empty())
}

/// Map the configured WLAN security to the radio's access-point security.
const fn access_point_security(security: WlanSecurity) -> AccessPointSecurity {
    match security {
        WlanSecurity::Wpa2 => AccessPointSecurity::Wpa2Psk,
        WlanSecurity::Wpa2Wpa3 => AccessPointSecurity::WpaPskSae,
        WlanSecurity::Wpa3 => AccessPointSecurity::Sae,
        WlanSecurity::Open => AccessPointSecurity::Open,
    }
}

/// The name of an access-point security mode for messages.
const fn access_point_security_name(security: AccessPointSecurity) -> &'static str {
    match security {
        AccessPointSecurity::Wpa2Psk => "WPA2",
        AccessPointSecurity::WpaPskSae => "WPA2/WPA3",
        AccessPointSecurity::Sae => "WPA3",
        AccessPointSecurity::Open => "Open",
    }
}

/// Derive a Menu 660 gateway callsign from a Menu 651 MY callsign.
fn derive_gateway_callsign(my_callsign: &str) -> String {
    let Some(normalized) = normalize_my_callsign(my_callsign) else {
        return DEFAULT_GATEWAY_CALLSIGN.to_owned();
    };
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return DEFAULT_GATEWAY_CALLSIGN.to_owned();
    }
    let mut result: String = trimmed.chars().take(7).collect();
    let mut length = result.chars().count();
    while length < 7 {
        result.push(' ');
        length += 1;
    }
    let suffix = trimmed.as_bytes().get(7).copied();
    result.push(next_gateway_suffix(suffix));
    result
}

/// The next gateway callsign suffix after `current`, skipping G, I and S.
fn next_gateway_suffix(current: Option<u8>) -> char {
    let Some(current) = current else {
        return 'A';
    };
    let next = GATEWAY_SUFFIXES
        .iter()
        .position(|&suffix| suffix == current)
        .map_or(0, |index| (index + 1) % GATEWAY_SUFFIXES.len());
    GATEWAY_SUFFIXES.get(next).copied().map_or('A', char::from)
}

/// Whether two callsigns have no conflicting eighth-character suffix.
fn gateway_suffix_differs(my_callsign: &str, gateway_callsign: &str) -> bool {
    let my = my_callsign.trim().to_ascii_uppercase();
    let gateway = gateway_callsign.trim().to_ascii_uppercase();
    match (my.as_bytes().get(7), gateway.as_bytes().get(7)) {
        (Some(my), Some(gateway)) => my != gateway,
        _ => true,
    }
}

/// Whether a Menu 660 Gateway Callsign is non-empty and valid.
///
/// The radio accepts one to eight uppercase letters, digits and spaces. When
/// the eighth character is present, it must be a letter other than G, I or S.
fn valid_gateway_callsign(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.len() > 8 {
        return false;
    }
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' ')
    {
        return false;
    }
    text.as_bytes()
        .get(7)
        .is_none_or(|suffix| suffix.is_ascii_uppercase() && !matches!(suffix, b'G' | b'I' | b'S'))
}

/// The Menu 651 callsign slots and their selection labels.
const CALLSIGN_SLOTS: [(Setting, &str); 6] = [
    (Setting::DvGatewayMyCallsign1, "Callsign 1"),
    (Setting::DvGatewayMyCallsign2, "Callsign 2"),
    (Setting::DvGatewayMyCallsign3, "Callsign 3"),
    (Setting::DvGatewayMyCallsign4, "Callsign 4"),
    (Setting::DvGatewayMyCallsign5, "Callsign 5"),
    (Setting::DvGatewayMyCallsign6, "Callsign 6"),
];

/// Map the Menu 651 selection text to the callsign slot setting.
fn callsign_slot(selection: &str) -> Option<Setting> {
    CALLSIGN_SLOTS
        .iter()
        .find_map(|(setting, label)| (*label == selection).then_some(*setting))
}

/// The Menu 651 selection text for a callsign slot setting.
fn callsign_selection(setting: Setting) -> Option<&'static str> {
    CALLSIGN_SLOTS
        .iter()
        .find_map(|(slot, label)| (*slot == setting).then_some(*label))
}

/// Normalize a Menu 651 MY callsign with the radio's rule.
fn normalize_my_callsign(value: &str) -> Option<String> {
    Setting::DvGatewayMyCallsign1
        .to(value)
        .ok()
        .map(|change| change.value().as_str().to_owned())
}

/// Whether a Menu 651 MY callsign is non-empty and valid.
fn valid_my_callsign(value: &str) -> bool {
    normalize_my_callsign(value).is_some_and(|text| !text.trim().is_empty())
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

/// The state and original URL values after the URL write.
struct WrittenState {
    /// The installer state.
    state: State,
    /// The state file path.
    state_path: PathBuf,
    /// The laptop backup directory.
    backups_dir: PathBuf,
    /// The original primary URL field.
    original_primary: String,
    /// The original three URL copies.
    original_copies: [String; 3],
}

/// Write the URL, keep the original values and save the state.
///
/// The current URL is read and the state is saved before the radio is
/// written, so a failed radio write still leaves the original URL fields on
/// disk for `restore-url`. The state is saved again after the write, so a
/// failed final save also leaves the original fields on disk.
async fn write_url_and_state(
    config: &ResolvedConfig,
    radio: &mut UsbRadio,
    ssh_key: &SshKey,
    identity: &RadioIdentity,
    payload: &str,
    progress: &mut Progress,
) -> Result<WrittenState> {
    let state_path = State::path(&config.state_dir);
    let existing = if state_path.exists() {
        Some(State::load(&state_path)?)
    } else {
        None
    };
    let backups_dir = config.state_dir.join("backups");
    state::ensure_dir(&backups_dir)?;
    progress.begin("Reading the reflector hosts URL");
    let current = radio::read_url(radio).await?;
    progress.detail(&format!("Current URL field: {}", current.primary));
    let (mut original_primary, mut original_copies) = match &existing {
        Some(previous)
            if previous.injected_payload.as_deref() == Some(current.primary.as_str()) =>
        {
            (
                previous.original_primary_field.clone(),
                previous.original_copies.clone(),
            )
        }
        _ => (current.primary, current.copies),
    };
    let write_backup = backups_dir.join(format!("url-write-{}.d750", state::backup_stamp()));
    let write_backup_text = write_backup.display().to_string();
    let inputs = StateInputs {
        config,
        ssh_key,
        identity,
        payload,
        original_primary: &original_primary,
        original_copies: &original_copies,
        write_backup: &write_backup_text,
    };
    let mut state = prepare_state(existing, &inputs)?;
    state.save(&state_path)?;
    progress.detail(&format!("State saved: {}", state_path.display()));
    progress.begin("Writing the reflector hosts URL");
    let write_report = match radio::write_url(radio, payload, &write_backup).await {
        Ok(report) => report,
        Err(error) => {
            let restored =
                restore_best_effort(radio, &original_primary, &original_copies, &backups_dir).await;
            if restored {
                state.injected_payload = None;
                if let Err(save_error) = state.save(&state_path) {
                    aeprintln!("Warning: could not save state: {save_error}");
                }
            }
            return Err(error);
        }
    };
    let backup = write_report.backup_file.display().to_string();
    if !state.backup_files.contains(&backup) {
        state.backup_files.push(backup);
    }
    original_primary = write_report.value.original_primary_field.clone();
    original_copies = write_report.value.original_copies.clone();
    state.original_primary_field.clone_from(&original_primary);
    state.original_copies.clone_from(&original_copies);
    if let Err(error) = state.save(&state_path) {
        let restored =
            restore_best_effort(radio, &original_primary, &original_copies, &backups_dir).await;
        if restored {
            state.injected_payload = None;
            if let Err(save_error) = state.save(&state_path) {
                aeprintln!("Warning: could not save state: {save_error}");
            }
        }
        return Err(error);
    }
    Ok(WrittenState {
        state,
        state_path,
        backups_dir,
        original_primary,
        original_copies,
    })
}

/// The values needed to build the state for an install.
struct StateInputs<'a> {
    /// The resolved configuration.
    config: &'a ResolvedConfig,
    /// The SSH key.
    ssh_key: &'a SshKey,
    /// The radio identity.
    identity: &'a RadioIdentity,
    /// The payload written to the URL field.
    payload: &'a str,
    /// The original primary URL field.
    original_primary: &'a str,
    /// The original three URL copies.
    original_copies: &'a [String; 3],
    /// The planned `.d750` write backup path.
    write_backup: &'a str,
}

/// Build the state for an install, preserving the previous radio IP and MAC.
fn prepare_state(existing: Option<State>, inputs: &StateInputs<'_>) -> Result<State> {
    let (previous_ip, previous_mac) = existing.as_ref().map_or((None, None), |previous| {
        (previous.radio.ip, previous.radio.mac.clone())
    });
    let record = RadioRecord {
        model: inputs.identity.identity.model.to_string(),
        firmware: inputs.identity.identity.firmware.to_string(),
        radio_type: inputs.identity.identity.radio_type.to_string(),
        ip: previous_ip,
        mac: previous_mac,
    };
    let mut state = match existing {
        Some(mut previous) => {
            previous.radio = record;
            previous.key_path.clone_from(&inputs.ssh_key.private_path);
            previous.public_key.clone_from(&inputs.ssh_key.public_key);
            previous.original_primary_field.clear();
            previous
                .original_primary_field
                .push_str(inputs.original_primary);
            previous.original_copies.clone_from(inputs.original_copies);
            previous.injected_payload = Some(inputs.payload.to_owned());
            previous.reset_for_install();
            previous
        }
        None => State::new(
            record,
            inputs.ssh_key.private_path.clone(),
            inputs.ssh_key.public_key.clone(),
            inputs.original_primary.to_owned(),
            inputs.original_copies.clone(),
            inputs.payload.to_owned(),
        )?,
    };
    state.ssh_port = Some(inputs.config.ssh_port);
    if !state
        .backup_files
        .iter()
        .any(|path| path == inputs.write_backup)
    {
        state.backup_files.push(inputs.write_backup.to_owned());
    }
    Ok(state)
}

/// Restore the URL on a best-effort basis without touching the state.
///
/// Returns whether the restore succeeded.
async fn restore_best_effort(
    radio: &mut UsbRadio,
    original_primary: &str,
    original_copies: &[String; 3],
    backups_dir: &Path,
) -> bool {
    aeprintln!("Restoring the original reflector hosts URL (best effort)");
    let backup = backups_dir.join(format!("url-restore-{}.d750", state::backup_stamp()));
    match radio::restore_url(radio, original_primary, original_copies, &backup).await {
        Ok(_report) => {
            aeprintln!("Original URL restored. Backup: {}", backup.display());
            true
        }
        Err(error) => {
            aeprintln!("Warning: could not restore the URL: {error}");
            aeprintln!("Run `tmd750-linux restore-url` after checking the radio.");
            false
        }
    }
}

/// Restore the URL on a best-effort basis and return the original error.
async fn restore_after_failure(
    radio: &mut UsbRadio,
    state: &mut State,
    state_path: &Path,
    backups_dir: &Path,
    original_primary: &str,
    original_copies: &[String; 3],
    error: Error,
) -> Error {
    aeprintln!();
    aeprintln!("Install failed: {error}");
    aeprintln!("Restoring the original reflector hosts URL (best effort)");
    let restore_backup = backups_dir.join(format!("url-restore-{}.d750", state::backup_stamp()));
    match radio::restore_url(radio, original_primary, original_copies, &restore_backup).await {
        Ok(report) => {
            state.injected_payload = None;
            push_unique(
                &mut state.backup_files,
                restore_backup.display().to_string(),
            );
            push_unique(
                &mut state.backup_files,
                report.backup_file.display().to_string(),
            );
            if let Err(save_error) = state.save(state_path) {
                aeprintln!("Warning: could not save state: {save_error}");
            }
            aeprintln!(
                "Original URL restored. Backup: {}",
                restore_backup.display()
            );
        }
        Err(restore_error) => {
            aeprintln!("Warning: could not restore the URL: {restore_error}");
            aeprintln!("Run `tmd750-linux restore-url` after checking the radio.");
            if let Err(save_error) = state.save(state_path) {
                aeprintln!("Warning: could not save state: {save_error}");
            }
        }
    }
    aeprintln!("State: {}", state_path.display());
    aeprintln!("Backups: {}", backups_dir.display());
    error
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
    let backups_dir = config.state_dir.join("backups");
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

/// The install steps after the URL write and the state save.
struct InstallSteps<'a> {
    /// The resolved configuration.
    config: &'a ResolvedConfig,
    /// The USB radio.
    radio: &'a mut UsbRadio,
    /// The local HTTP server.
    server: &'a RadioServer,
    /// The SSH key.
    ssh_key: &'a SshKey,
    /// The installer state.
    state: &'a mut State,
    /// The state file path.
    state_path: &'a Path,
    /// The laptop backup directory.
    backups_dir: &'a Path,
    /// The dedicated `known_hosts` path.
    known_hosts: &'a Path,
    /// The original primary URL field.
    original_primary: &'a str,
    /// The original three URL copies.
    original_copies: &'a [String; 3],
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
        if !mounts.contains("overlay") || !mounts.contains("upperdir=/mnt/upper") {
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
        let upper = overlay::UPPER_DIR;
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
        self.progress
            .begin("Restoring the original reflector hosts URL");
        let backup = self
            .backups_dir
            .join(format!("url-restore-{}.d750", state::backup_stamp()));
        let report = radio::restore_url(
            self.radio,
            self.original_primary,
            self.original_copies,
            &backup,
        )
        .await?;
        self.state.injected_payload = None;
        push_unique(&mut self.state.backup_files, backup.display().to_string());
        push_unique(
            &mut self.state.backup_files,
            report.backup_file.display().to_string(),
        );
        self.state.save(self.state_path)?;
        self.progress.detail(&format!(
            "Original URL restored; backup: {}",
            backup.display()
        ));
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
    let state = if state_path.exists() {
        Some(State::load(&state_path)?)
    } else {
        None
    };
    if let Some(state) = &state {
        progress.detail(&format!("State: {}", state_path.display()));
        progress.detail(&format!("Installed at: {}", state.installed_at));
    } else {
        progress.detail(&format!("No state file at {}", state_path.display()));
    }
    let (radio_identity, url_state) = status_radio(config, &mut progress).await;
    let url_matches_original = match (&url_state, &state) {
        (Some(url), Some(state)) => {
            Some(url.primary == state.original_primary_field && url.copies == state.original_copies)
        }
        _ => None,
    };
    if let Some(matches) = url_matches_original {
        progress.detail(&format!(
            "URL matches the original: {}",
            if matches { "yes" } else { "no" }
        ));
    }
    let ssh_status = status_ssh(config, state.as_ref(), &mut progress);
    aprintln!();
    aprintln!("Status summary:");
    aprintln!(
        "  Radio: {}",
        radio_identity.as_ref().map_or_else(
            || "not found".to_owned(),
            |identity| identity.identity.to_string()
        )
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
        radio: radio_identity,
        url: url_state,
        url_matches_original,
        key_path: effective_identity(config, state.as_ref()),
        ssh_ok: ssh_status.ok,
        ssh_output: ssh_status.output,
        dropbear_active: ssh_status.dropbear_active,
        dropbear_state: ssh_status.dropbear_state,
        state_path,
    })
}

/// Read the radio identity and URL field for `status`.
async fn status_radio(
    config: &ResolvedConfig,
    progress: &mut Progress,
) -> (Option<RadioIdentity>, Option<UrlState>) {
    progress.begin("Reading the radio over USB");
    let mut radio = match radio::find(config.port.as_deref()) {
        Ok(radio) => radio,
        Err(error) => {
            aeprintln!("Warning: radio not found on USB: {error}");
            return (None, None);
        }
    };
    let identity = match radio::identify(&mut radio).await {
        Ok(identity) => identity,
        Err(error) => {
            aeprintln!("Warning: could not identify the radio: {error}");
            return (None, None);
        }
    };
    progress.detail(&format!(
        "Radio: {} (DV Gateway Mode: {}, port {})",
        identity.identity, identity.gateway, identity.port
    ));
    let url = match radio::read_url(&mut radio).await {
        Ok(url) => {
            progress.detail(&format!("URL field: {}", url.primary));
            for (index, copy) in url.copies.iter().enumerate() {
                progress.detail(&format!("URL copy {}: {copy}", index + 1));
            }
            Some(url)
        }
        Err(error) => {
            aeprintln!("Warning: could not read the URL field: {error}");
            None
        }
    };
    (Some(identity), url)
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

/// Remove Dropbear and its files from the radio and restore the URL.
///
/// # Errors
///
/// Returns an error when the state file is missing or invalid, the radio is
/// not found, the URL cannot be restored, or the SSH cleanup fails.
#[expect(
    clippy::too_many_lines,
    reason = "the uninstall flow keeps SSH cleanup, state updates, and URL restore in order"
)]
pub async fn uninstall(config: &ResolvedConfig) -> Result<UninstallReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let state_path = State::path(&config.state_dir);
    let mut state = State::load(&state_path)?;
    progress.begin("Finding the radio on USB");
    let mut radio = radio::find(config.port.as_deref())?;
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

    progress.begin("Restoring the original reflector hosts URL");
    let backups_dir = config.state_dir.join("backups");
    state::ensure_dir(&backups_dir)?;
    let backup = backups_dir.join(format!("url-restore-{}.d750", state::backup_stamp()));
    let report = radio::restore_url(
        &mut radio,
        &state.original_primary_field,
        &state.original_copies,
        &backup,
    )
    .await?;
    state.injected_payload = None;
    push_unique(&mut state.backup_files, backup.display().to_string());
    push_unique(
        &mut state.backup_files,
        report.backup_file.display().to_string(),
    );
    state.save(&state_path)?;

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
        url_restored: true,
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
    aprintln!("  URL restored: {}", state.original_primary_field);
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

/// Restore the original reflector hosts URL in the radio.
///
/// # Errors
///
/// Returns an error when the state file is missing or invalid, the radio is
/// not found, or the URL cannot be written.
pub async fn restore_url(config: &ResolvedConfig) -> Result<RestoreReport> {
    let mut progress = Progress::new();
    progress.begin("Loading the installer state");
    let state_path = State::path(&config.state_dir);
    let mut state = State::load(&state_path)?;
    progress.begin("Finding the radio on USB");
    let mut radio = radio::find(config.port.as_deref())?;
    progress.begin("Restoring the original reflector hosts URL");
    let backups_dir = config.state_dir.join("backups");
    state::ensure_dir(&backups_dir)?;
    let backup = backups_dir.join(format!("url-restore-{}.d750", state::backup_stamp()));
    let report = radio::restore_url(
        &mut radio,
        &state.original_primary_field,
        &state.original_copies,
        &backup,
    )
    .await?;
    state.injected_payload = None;
    push_unique(&mut state.backup_files, backup.display().to_string());
    push_unique(
        &mut state.backup_files,
        report.backup_file.display().to_string(),
    );
    state.save(&state_path)?;
    progress.detail(&format!("Primary field: {}", state.original_primary_field));
    for (index, copy) in state.original_copies.iter().enumerate() {
        progress.detail(&format!("Copy {}: {copy}", index + 1));
    }
    progress.detail(&format!("Backup: {}", backup.display()));
    Ok(RestoreReport {
        restored_primary: state.original_primary_field.clone(),
        restored_copies: state.original_copies.clone(),
        backup_file: Some(report.backup_file),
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
    let upper = overlay::UPPER_DIR;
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
    use kenwood_tmd750::DvGatewayMode;
    use kenwood_tmd750::Profile;
    use kenwood_tmd750::memory::{Configuration, menu_field};
    use kenwood_tmd750::regions::ACCESS_POINT_LIST;
    use kenwood_tmd750::{Address, Page};

    fn sample_state() -> State {
        State::new(
            RadioRecord {
                model: "TM-D750".to_owned(),
                firmware: "1.03".to_owned(),
                radio_type: "K,2,1".to_owned(),
                ip: Some(Ipv4Addr::new(192, 168, 1, 42)),
                mac: Some("aa:bb:cc:dd:ee:ff".to_owned()),
            },
            PathBuf::from("/tmp/key"),
            "ssh-ed25519 AAAA".to_owned(),
            "http://xlx.example/xlx_hostfile.txt".to_owned(),
            [
                "http://xlx.example/xlx_hostfile.txt".to_owned(),
                "http://xlx.example/xlx_hostfile.txt".to_owned(),
                "http://xlx.example/xlx_hostfile.txt".to_owned(),
            ],
            "http://192.168.1.10:8000/x".to_owned(),
        )
        .unwrap()
    }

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

    fn test_identity() -> kenwood_tmd750::Identity {
        kenwood_tmd750::Identity {
            model: kenwood_tmd750::RadioModel::TmD750,
            firmware: kenwood_tmd750::FirmwareIdentity::new("1.03").unwrap(),
            radio_type: kenwood_tmd750::RadioType::new("K,2,1").unwrap(),
        }
    }

    fn empty_settings() -> Settings {
        let pages = Settings::pages()
            .iter()
            .map(|page| (*page, vec![0_u8; page.len()]));
        let configuration = Configuration::from_pages(test_identity(), pages).unwrap();
        Settings::new(configuration).expect("valid settings")
    }

    fn access_point_configuration() -> Configuration {
        let pages = [
            (
                Page::new(Address::new(0x5_1480).unwrap(), 256).unwrap(),
                vec![0_u8; 256],
            ),
            (
                Page::new(Address::new(0x5_1580).unwrap(), 256).unwrap(),
                vec![0_u8; 256],
            ),
            (
                Page::new(Address::new(0x5_1680).unwrap(), 256).unwrap(),
                vec![0_u8; 256],
            ),
            (
                Page::new(Address::new(0x5_1780).unwrap(), 128).unwrap(),
                vec![0_u8; 128],
            ),
        ];
        Configuration::from_pages(test_identity(), pages).unwrap()
    }

    fn settings_with(changes: impl IntoIterator<Item = Change>) -> Settings {
        empty_settings()
            .plan(changes)
            .expect("valid settings plan")
            .after()
            .clone()
    }

    fn valid_settings() -> Settings {
        settings_with([
            Setting::DvGatewayMode
                .to("Off")
                .expect("valid gateway mode"),
            Setting::DvGatewayMyCallsign
                .to("Callsign 1")
                .expect("valid callsign selection"),
            Setting::DvGatewayMyCallsign1
                .to("W1AW   A")
                .expect("valid MY callsign"),
            Setting::DvGatewayCallsign
                .to("W1AW   B")
                .expect("valid gateway callsign"),
            Setting::DvGatewayRepeaterServer
                .to("dstargateway.org")
                .expect("valid repeater server"),
            Setting::DvGatewayType
                .to("Global")
                .expect("valid gateway type"),
            Setting::DvGatewayReflectorHosts
                .to("Auto Update")
                .expect("valid reflector hosts"),
            Setting::DvGatewayInterface
                .to("USB (Panel)")
                .expect("valid gateway interface"),
            Setting::Wlan.to("On").expect("valid WLAN switch"),
            Setting::UsbFunction
                .to("COM+AF In/Out")
                .expect("valid USB function"),
        ])
    }

    fn patch_field_byte(settings: &Settings, name: &str, value: u8) -> Settings {
        let mut configuration = settings.configuration().clone();
        let field = menu_field(name).unwrap();
        let region = field.descriptor.region(Some(Profile::PmOff)).unwrap();
        let bytes = configuration.bytes_mut(region).unwrap();
        if let Some(byte) = bytes.first_mut() {
            *byte = value;
        }
        Settings::new(configuration).expect("valid settings")
    }

    fn clear_field(settings: &Settings, name: &str) -> Settings {
        let mut configuration = settings.configuration().clone();
        let field = menu_field(name).unwrap();
        let region = field.descriptor.region(Some(Profile::PmOff)).unwrap();
        let bytes = configuration.bytes_mut(region).unwrap();
        for byte in bytes {
            *byte = 0;
        }
        Settings::new(configuration).expect("valid settings")
    }

    fn usable_access_point() -> AccessPoint {
        AccessPoint::new("home", AccessPointSecurity::WpaPskSae, "secret", true).unwrap()
    }

    fn access_points_with(network: AccessPoint) -> AccessPointList {
        let mut list = AccessPointList::default();
        list.set(0, network).unwrap();
        list
    }

    fn default_config() -> ResolvedConfig {
        Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap()
    }

    fn config_with_wlan(ssid: &str, password: &str) -> ResolvedConfig {
        Config {
            wlan_ssid: Some(ssid.to_owned()),
            wlan_password: Some(password.to_owned()),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap()
    }

    #[test]
    fn reset_radio_with_wlan_credentials_plans_all_changes() {
        let settings = patch_field_byte(
            &patch_field_byte(&empty_settings(), "dv.GatewayType", 0xFF),
            "radio.DvGatewayInterface",
            0xFF,
        );
        let plan = plan_radio(
            &settings,
            &AccessPointList::default(),
            &config_with_wlan("home", "secret"),
        );
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let changed: Vec<Setting> = plan.changes.iter().map(Change::setting).collect();
        for setting in [
            Setting::DvGatewayMyCallsign1,
            Setting::DvGatewayCallsign,
            Setting::DvGatewayRepeaterServer,
            Setting::DvGatewayType,
            Setting::DvGatewayInterface,
            Setting::Wlan,
        ] {
            assert!(changed.contains(&setting), "plans {setting}: {changed:?}");
        }
        let updated = plan.access_points.as_ref().expect("plans an access point");
        let network = updated.get(0).expect("slot 0");
        assert_eq!(network.ssid(), "home", "new SSID");
        assert_eq!(network.password(), "secret", "new password");
        assert_eq!(
            network.security(),
            AccessPointSecurity::WpaPskSae,
            "default security"
        );
        assert!(network.is_enabled(), "network is enabled");
    }

    #[test]
    fn existing_valid_settings_need_no_changes() {
        let plan = plan_radio(
            &valid_settings(),
            &access_points_with(usable_access_point()),
            &default_config(),
        );
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        assert!(
            plan.changes.is_empty(),
            "no setting changes: {:?}",
            plan.descriptions
        );
        assert!(plan.access_points.is_none(), "no access point change");
        assert!(plan.descriptions.is_empty(), "no planned changes");
    }

    #[test]
    fn gateway_on_and_missing_wlan_credentials_report_both_blockers() {
        let settings = patch_field_byte(&valid_settings(), "dv.DvGatewayModeDvGateway", 1);
        let plan = plan_radio(&settings, &AccessPointList::default(), &default_config());
        assert_eq!(plan.blockers.len(), 2, "both blockers: {:?}", plan.blockers);
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| blocker.contains("Menu 650")),
            "reports Menu 650: {:?}",
            plan.blockers
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| blocker.contains("Menu 711")),
            "reports Menu 711: {:?}",
            plan.blockers
        );
    }

    #[test]
    fn invalid_callsign_and_server_report_both_changes() {
        let settings = clear_field(
            &clear_field(
                &valid_settings(),
                "dv.MyCallsignDvGatewayList[0].MyCallsignDvGateway",
            ),
            "dv.GatewayRepeaterServer",
        );
        let plan = plan_radio(
            &settings,
            &access_points_with(usable_access_point()),
            &default_config(),
        );
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let changed: Vec<Setting> = plan.changes.iter().map(Change::setting).collect();
        assert!(
            changed.contains(&Setting::DvGatewayMyCallsign1),
            "plans the default callsign: {changed:?}"
        );
        let callsign = plan
            .changes
            .iter()
            .find(|change| change.setting() == Setting::DvGatewayMyCallsign1)
            .expect("plans the default callsign");
        assert_eq!(
            callsign.value().as_str(),
            DEFAULT_MY_CALLSIGN,
            "writes the default MY callsign"
        );
        assert!(
            changed.contains(&Setting::DvGatewayRepeaterServer),
            "plans the default server: {changed:?}"
        );
    }

    #[test]
    fn gateway_callsign_derivation_uses_a_different_suffix() {
        assert_eq!(
            derive_gateway_callsign(DEFAULT_MY_CALLSIGN),
            DEFAULT_GATEWAY_CALLSIGN,
            "default MY callsign derives the default gateway callsign"
        );
        assert_eq!(
            derive_gateway_callsign("W1AW   A"),
            "W1AW   B",
            "custom MY callsign derives a different suffix"
        );
        assert_eq!(
            derive_gateway_callsign("W1AW   F"),
            "W1AW   H",
            "skips reserved suffix G"
        );
        assert_eq!(
            derive_gateway_callsign("W1AW   H"),
            "W1AW   J",
            "skips reserved suffix I"
        );
        assert_eq!(
            derive_gateway_callsign("W1AW   R"),
            "W1AW   T",
            "skips reserved suffix S"
        );
        assert_eq!(
            derive_gateway_callsign("W1AW   Z"),
            "W1AW   A",
            "wraps after Z"
        );
        assert_eq!(
            derive_gateway_callsign("W1AW"),
            "W1AW   A",
            "pads a short callsign"
        );
        assert_eq!(
            derive_gateway_callsign(""),
            DEFAULT_GATEWAY_CALLSIGN,
            "falls back for an invalid callsign"
        );
        let settings = clear_field(&valid_settings(), "dv.GatewayCallsign");
        let plan = plan_radio(
            &settings,
            &access_points_with(usable_access_point()),
            &default_config(),
        );
        let change = plan
            .changes
            .iter()
            .find(|change| change.setting() == Setting::DvGatewayCallsign)
            .expect("plans the derived gateway callsign");
        assert_eq!(
            change.value().as_str(),
            "W1AW   B",
            "derives the gateway callsign from Menu 651"
        );
    }

    #[test]
    fn non_open_network_with_empty_password_is_not_usable() {
        let non_open = AccessPoint::new("home", AccessPointSecurity::Wpa2Psk, "", true).unwrap();
        assert!(
            !is_usable_network(&non_open),
            "non-open network without a password is not usable"
        );
        let open = AccessPoint::new("cafe", AccessPointSecurity::Open, "", true).unwrap();
        assert!(
            is_usable_network(&open),
            "open network without a password is usable"
        );
        let plan = plan_radio(
            &valid_settings(),
            &access_points_with(non_open),
            &default_config(),
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| blocker.contains("Menu 711 (WLAN) has no usable access point")),
            "reports the missing-credentials blocker: {:?}",
            plan.blockers
        );
    }

    #[test]
    fn access_point_plan_updates_a_matching_ssid() {
        let mut list = AccessPointList::default();
        list.set(
            2,
            AccessPoint::new("home", AccessPointSecurity::Wpa2Psk, "old", false).unwrap(),
        )
        .unwrap();
        let config = Config {
            wlan_ssid: Some("home".to_owned()),
            wlan_password: Some("new".to_owned()),
            wlan_security: Some(WlanSecurity::Wpa3),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(&valid_settings(), &list, &config);
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let updated = plan.access_points.as_ref().expect("updates the list");
        let network = updated.get(2).expect("slot 2");
        assert_eq!(network.ssid(), "home", "same SSID");
        assert_eq!(network.password(), "new", "new password");
        assert_eq!(network.security(), AccessPointSecurity::Sae, "new security");
        assert!(network.is_enabled(), "network is enabled");
        assert!(
            updated.get(0).expect("slot 0").is_empty(),
            "slot 0 stays empty"
        );
    }

    #[test]
    fn access_point_plan_uses_the_first_empty_slot() {
        let mut list = AccessPointList::default();
        list.set(
            0,
            AccessPoint::new("existing", AccessPointSecurity::Wpa2Psk, "pass", true).unwrap(),
        )
        .unwrap();
        let plan = plan_radio(&valid_settings(), &list, &config_with_wlan("new", "secret"));
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let updated = plan.access_points.as_ref().expect("updates the list");
        let network = updated.get(1).expect("slot 1");
        assert_eq!(network.ssid(), "new", "first empty slot");
        assert_eq!(network.password(), "secret", "new password");
        assert_eq!(
            network.security(),
            AccessPointSecurity::WpaPskSae,
            "default security"
        );
        assert!(network.is_enabled(), "network is enabled");
        assert_eq!(
            updated.get(0).expect("slot 0").ssid(),
            "existing",
            "slot 0 is preserved"
        );
    }

    #[test]
    fn access_point_plan_reports_a_full_list() {
        let mut list = AccessPointList::default();
        let slots = list.iter().count();
        for slot in 0..slots {
            list.set(
                slot,
                AccessPoint::new(
                    &format!("net{slot}"),
                    AccessPointSecurity::Wpa2Psk,
                    "pass",
                    true,
                )
                .unwrap(),
            )
            .unwrap();
        }
        let plan = plan_radio(&valid_settings(), &list, &config_with_wlan("new", "secret"));
        assert!(plan.access_points.is_none(), "no access point update");
        assert!(
            plan.blockers.iter().any(|blocker| blocker.contains("full")),
            "reports the full list: {:?}",
            plan.blockers
        );
    }

    #[test]
    fn valid_gateway_callsign_accepts_short_and_suffixed_forms() {
        assert!(valid_gateway_callsign("W1AW"), "short callsign is valid");
        assert!(
            valid_gateway_callsign("W1AW   Z"),
            "suffixed callsign is valid"
        );
        assert!(
            !valid_gateway_callsign("W1AW   G"),
            "reserved suffix G is rejected"
        );
        assert!(
            valid_gateway_callsign("W1AW    "),
            "trailing spaces are trimmed before validation"
        );
        assert!(!valid_gateway_callsign(""), "empty callsign is rejected");
        assert!(
            !valid_gateway_callsign("W1AW   ZZ"),
            "more than eight characters is rejected"
        );
    }

    #[test]
    fn callsign_slot_maps_menu_651_selection() {
        assert_eq!(
            callsign_slot("Callsign 1"),
            Some(Setting::DvGatewayMyCallsign1),
            "slot 1"
        );
        assert_eq!(
            callsign_slot("Callsign 6"),
            Some(Setting::DvGatewayMyCallsign6),
            "slot 6"
        );
        assert_eq!(callsign_slot("Callsign 7"), None, "unknown slot");
    }

    #[test]
    fn callsign_plan_selects_a_valid_slot_when_the_selected_slot_is_empty() {
        let settings = clear_field(
            &valid_settings(),
            "dv.MyCallsignDvGatewayList[0].MyCallsignDvGateway",
        );
        let settings = settings
            .plan([Setting::DvGatewayMyCallsign3.to("K1ABC  C").unwrap()])
            .unwrap()
            .after()
            .clone();
        let plan = plan_radio(
            &settings,
            &access_points_with(usable_access_point()),
            &default_config(),
        );
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let selection = plan
            .changes
            .iter()
            .find(|change| change.setting() == Setting::DvGatewayMyCallsign)
            .expect("selects the valid slot");
        assert_eq!(selection.value().as_str(), "Callsign 3", "selects slot 3");
        assert!(
            !plan
                .changes
                .iter()
                .any(|change| change.setting() == Setting::DvGatewayMyCallsign1),
            "does not write the default callsign: {:?}",
            plan.descriptions
        );

        let unrecognized = patch_field_byte(&settings, "dv.MyCallsignSelectDvGateway", 0xFF);
        let plan = plan_radio(
            &unrecognized,
            &access_points_with(usable_access_point()),
            &default_config(),
        );
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let selection = plan
            .changes
            .iter()
            .find(|change| change.setting() == Setting::DvGatewayMyCallsign)
            .expect("selects the valid slot");
        assert_eq!(
            selection.value().as_str(),
            "Callsign 3",
            "unrecognized selection scans slots"
        );
    }

    #[test]
    fn non_open_wlan_without_password_reports_a_blocker() {
        let config = Config {
            wlan_ssid: Some("home".to_owned()),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(&valid_settings(), &AccessPointList::default(), &config);
        assert!(plan.access_points.is_none(), "no access point update");
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| blocker.contains("password")),
            "reports the missing password: {:?}",
            plan.blockers
        );

        let open = Config {
            wlan_ssid: Some("home".to_owned()),
            wlan_security: Some(WlanSecurity::Open),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(&valid_settings(), &AccessPointList::default(), &open);
        assert!(
            plan.blockers.is_empty(),
            "open needs no password: {:?}",
            plan.blockers
        );
        let updated = plan.access_points.as_ref().expect("plans an access point");
        assert_eq!(
            updated.get(0).unwrap().security(),
            AccessPointSecurity::Open,
            "open security"
        );
    }

    #[test]
    fn lowercase_callsign_normalizes_and_derives_gateway() {
        assert_eq!(
            derive_gateway_callsign("w1aw   a"),
            "W1AW   B",
            "normalizes before deriving"
        );
        let settings = clear_field(&valid_settings(), "dv.GatewayCallsign");
        let config = Config {
            callsign: Some("k1abc  c".to_owned()),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(
            &settings,
            &access_points_with(usable_access_point()),
            &config,
        );
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let my = plan
            .changes
            .iter()
            .find(|change| change.setting() == Setting::DvGatewayMyCallsign1)
            .expect("plans the normalized MY callsign");
        assert_eq!(my.value().as_str(), "K1ABC  C", "uppercase MY callsign");
        let gateway = plan
            .changes
            .iter()
            .find(|change| change.setting() == Setting::DvGatewayCallsign)
            .expect("plans the derived gateway callsign");
        assert_eq!(
            gateway.value().as_str(),
            "K1ABC  D",
            "derives from the normalized MY callsign"
        );
    }

    #[test]
    fn gateway_suffix_comparison_normalizes_callsigns() {
        assert!(
            !gateway_suffix_differs("w1aw   a", "W1AW   A"),
            "lowercase suffix equals uppercase"
        );
        assert!(
            !gateway_suffix_differs("W1AW   A", " w1aw   a "),
            "trimmed lowercase suffix equals uppercase"
        );
        assert!(
            gateway_suffix_differs("W1AW   A", "W1AW   B"),
            "different suffixes differ"
        );
        let config = Config {
            callsign: Some("W1AW   A".to_owned()),
            gateway_callsign: Some("w1aw   a".to_owned()),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(
            &valid_settings(),
            &access_points_with(usable_access_point()),
            &config,
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| blocker.contains("suffix must differ")),
            "reports the equal suffix: {:?}",
            plan.blockers
        );
    }

    #[test]
    fn access_point_update_preserves_unknown_bytes() {
        let mut configuration = access_point_configuration();
        {
            let bytes = configuration.bytes_mut(ACCESS_POINT_LIST).unwrap();
            let entry = &mut bytes[..128];
            entry[..4].copy_from_slice(b"home");
            entry[32] = 0;
            entry[33..40].copy_from_slice(b"oldpass");
            entry[97] = 1;
            for byte in &mut entry[98..128] {
                *byte = 0xAB;
            }
        }
        let list = AccessPointList::read(&configuration).unwrap();
        let config = Config {
            wlan_ssid: Some("home".to_owned()),
            wlan_password: Some("newpass".to_owned()),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(&valid_settings(), &list, &config);
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let updated = plan.access_points.as_ref().expect("updates the list");
        let mut stored = access_point_configuration();
        updated.store(&mut stored).unwrap();
        let bytes = stored.bytes(ACCESS_POINT_LIST).unwrap();
        assert_eq!(&bytes[98..128], &[0xAB; 30], "unknown bytes preserved");
        assert_eq!(
            updated.get(0).unwrap().password(),
            "newpass",
            "password updated"
        );
    }

    #[test]
    fn single_wlan_flag_updates_the_first_usable_slot() {
        let mut list = AccessPointList::default();
        list.set(
            0,
            AccessPoint::new("home", AccessPointSecurity::Wpa2Psk, "old0", false).unwrap(),
        )
        .unwrap();
        list.set(
            1,
            AccessPoint::new("home", AccessPointSecurity::Sae, "old1", true).unwrap(),
        )
        .unwrap();
        let config = Config {
            wlan_password: Some("new".to_owned()),
            ..Config::default()
        }
        .resolve(PathBuf::from("config.toml"))
        .unwrap();
        let plan = plan_radio(&valid_settings(), &list, &config);
        assert!(plan.blockers.is_empty(), "no blockers: {:?}", plan.blockers);
        let updated = plan.access_points.as_ref().expect("updates the list");
        let slot0 = updated.get(0).unwrap();
        assert_eq!(slot0.password(), "old0", "disabled duplicate unchanged");
        assert!(!slot0.is_enabled(), "disabled duplicate stays disabled");
        let slot1 = updated.get(1).unwrap();
        assert_eq!(slot1.password(), "new", "usable slot updated");
        assert_eq!(
            slot1.security(),
            AccessPointSecurity::Sae,
            "security preserved"
        );
    }

    #[test]
    fn plan_lines_print_each_plan_item_once() {
        let empty = plan_radio(
            &valid_settings(),
            &access_points_with(usable_access_point()),
            &default_config(),
        );
        let lines = plan_lines(&empty);
        assert_eq!(
            lines,
            vec!["No changes planned".to_owned()],
            "empty plan prints once"
        );

        let settings = patch_field_byte(&valid_settings(), "dv.DvGatewayModeDvGateway", 1);
        let blocked = plan_radio(&settings, &AccessPointList::default(), &default_config());
        let lines = plan_lines(&blocked);
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("Menu 650"))
                .count(),
            1,
            "blocker printed once: {lines:?}"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("Menu 711"))
                .count(),
            1,
            "WLAN blocker printed once: {lines:?}"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.as_str() == "Blockers:")
                .count(),
            1,
            "blocker heading printed once: {lines:?}"
        );

        let reset = plan_radio(
            &empty_settings(),
            &AccessPointList::default(),
            &config_with_wlan("home", "secret"),
        );
        let lines = plan_lines(&reset);
        assert_eq!(
            lines.len(),
            reset.descriptions.len() + 1,
            "planned changes printed once: {lines:?}"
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
    fn prepare_state_resets_per_install_fields_and_preserves_identity() {
        use kenwood_tmd750::types::{FirmwareIdentity, RadioModel, RadioType};

        let mut existing = sample_state();
        existing.installed_files.push("/etc/old".to_owned());
        existing.added_files.push("/etc/shadow".to_owned());
        existing.original_passwd = Some("old".to_owned());
        existing.p19_backup_dir = Some("/etc/dropbear.backup-old".to_owned());
        existing.host_key_fingerprint = Some("SHA256:old".to_owned());
        existing.backup_files.push("old.d750".to_owned());
        let config = Config::default()
            .resolve(PathBuf::from("config.toml"))
            .unwrap();
        let ssh_key = SshKey {
            private_path: PathBuf::from("/tmp/key"),
            public_path: PathBuf::from("/tmp/key.pub"),
            public_key: "ssh-ed25519 AAAA".to_owned(),
            fingerprint: "SHA256:new".to_owned(),
        };
        let identity = RadioIdentity {
            identity: kenwood_tmd750::Identity {
                model: RadioModel::TmD750,
                firmware: FirmwareIdentity::new("1.03").unwrap(),
                radio_type: RadioType::new("K,2,1").unwrap(),
            },
            gateway: DvGatewayMode::Off,
            port: "/dev/tty".to_owned(),
        };
        let copies = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        let inputs = StateInputs {
            config: &config,
            ssh_key: &ssh_key,
            identity: &identity,
            payload: "payload",
            original_primary: "primary",
            original_copies: &copies,
            write_backup: "new.d750",
        };
        let state = prepare_state(Some(existing), &inputs).unwrap();
        assert_eq!(
            state.radio.ip,
            Some(Ipv4Addr::new(192, 168, 1, 42)),
            "radio IP is preserved"
        );
        assert_eq!(
            state.radio.mac.as_deref(),
            Some("aa:bb:cc:dd:ee:ff"),
            "radio MAC is preserved"
        );
        assert!(state.installed_files.is_empty(), "installed files reset");
        assert!(state.added_files.is_empty(), "added files reset");
        assert_eq!(state.original_passwd, None, "original passwd reset");
        assert_eq!(state.p19_backup_dir, None, "backup dir reset");
        assert_eq!(state.host_key_fingerprint, None, "fingerprint reset");
        assert_eq!(
            state.original_primary_field, "primary",
            "original primary updated"
        );
        assert_eq!(state.original_copies, ["a", "b", "c"], "copies updated");
        assert!(
            state.backup_files.contains(&"old.d750".to_owned()),
            "backup history kept"
        );
        assert!(
            state.backup_files.contains(&"new.d750".to_owned()),
            "new backup recorded"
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
