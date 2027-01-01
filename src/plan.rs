//! What an install changes in the radio's settings and Wi-Fi networks.
//!
//! The panel downloads its reflector list while WLAN is on, the radio joins a
//! network by itself and the update method is automatic. [`Plan::new`] compares
//! what the radio holds with that, and fills in the D-STAR gateway settings that
//! hold nothing. What only the user can decide is a blocker.

use kenwood_tmd750::memory::{AccessPoint, AccessPointError, AccessPointList, AccessPointSecurity};
use kenwood_tmd750::radio::WRITE_TARGETS;
use kenwood_tmd750::types::{DstarCallsign, DvGatewayMode};
use kenwood_tmd750::{Change, Setting, Settings};

use crate::config::{ResolvedConfig, WlanSecurity};
use crate::error::Result;
use crate::url::{UrlSlot, is_payload, runs_commands};

/// The own callsign for a radio that has none.
const DEFAULT_CALLSIGN: &str = "N0CALL A";
/// The repeater server for a radio that has none.
const DEFAULT_REPEATER_SERVER: &str = "dstargateway.org";
/// The own callsigns that Menu 651 selects as `Callsign 1` to `Callsign 6`.
const OWN_CALLSIGNS: [Setting; 6] = [
    Setting::DvGatewayMyCallsign1,
    Setting::DvGatewayMyCallsign2,
    Setting::DvGatewayMyCallsign3,
    Setting::DvGatewayMyCallsign4,
    Setting::DvGatewayMyCallsign5,
    Setting::DvGatewayMyCallsign6,
];
/// The blocker of a radio that joins no network.
const NO_NETWORK: &str = "Menu 711 (WLAN) has no usable access point; supply --wlan-ssid and --wlan-password or configure one in Menu 711";

/// The menus of all that an install can change. An uninstall leaves them as they
/// are.
pub const MENUS: [&str; 9] = [
    "651", "660", "661", "662", "664", "710", "711", "980", "986",
];

/// What an install changes in the radio, apart from the URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The settings that get another value, in the profile in use.
    pub changes: Vec<Change>,
    /// The Wi-Fi network that is added or changed.
    pub network: Option<NetworkChange>,
    /// What the user has to do before an install can begin.
    pub blockers: Vec<String>,
}

/// A Wi-Fi network that is added or changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkChange {
    /// All networks of the radio, with this one.
    pub list: AccessPointList,
    /// Its place in Menu 711, its name and its security.
    pub description: String,
}

impl Plan {
    /// Plan an install with `config` on the radio that holds `settings`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Networks`](crate::Error::Networks) when the memory of
    /// `settings` was read without the Wi-Fi networks.
    pub fn new(settings: &Settings, config: &ResolvedConfig) -> Result<Self> {
        let networks = AccessPointList::read(settings.configuration())?;
        let mut plan = Self {
            changes: Vec::new(),
            network: None,
            blockers: Vec::new(),
        };
        plan.check_radio(settings);
        let url = url_blocker(settings);
        plan.blockers
            .extend(url.unwrap_or_else(|error| Some(error.to_string())));
        plan.set_callsigns(settings, config);
        let server = settings.get(Setting::DvGatewayRepeaterServer);
        let has_server = server.is_recognized() && !server.as_str().trim().is_empty();
        let default = (!has_server).then_some(DEFAULT_REPEATER_SERVER);
        if let Some(server) = config.repeater_server.as_deref().or(default) {
            plan.set(settings, Setting::DvGatewayRepeaterServer, server);
        }
        for setting in [Setting::DvGatewayType, Setting::DvGatewayInterface] {
            if !settings.get(setting).is_recognized() {
                let default = setting.factory_default().unwrap_or_default();
                plan.set(settings, setting, default);
            }
        }
        plan.set(settings, Setting::DvGatewayReflectorHosts, "Auto Update");
        plan.set(settings, Setting::Wlan, "On");
        plan.set(settings, Setting::UsbFunction, "COM+AF In/Out");
        plan.set_network(&networks, config);
        Ok(plan)
    }

    /// Whether an install can begin.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        self.blockers.is_empty()
    }

    /// The changes and the blockers, a line each.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let settings = self.changes.iter().map(ToString::to_string);
        let network = self.network.iter().map(|network| &network.description);
        let changes: Vec<String> = settings.chain(network.cloned()).collect();
        let heading = if changes.is_empty() {
            "No changes planned"
        } else {
            "Planned changes:"
        };
        let mut lines = vec![heading.to_owned()];
        lines.extend(changes.iter().map(|change| format!("- {change}")));
        if !self.is_ready() {
            lines.push("Blockers:".to_owned());
            lines.extend(self.blockers.iter().map(|blocker| format!("- {blocker}")));
        }
        lines
    }

    /// Give `setting` the value `wanted`, unless it has it.
    fn set(&mut self, settings: &Settings, setting: Setting, wanted: &str) {
        match setting.to(wanted) {
            Ok(change) if settings.get(setting).as_str() == change.value().as_str() => {}
            Ok(change) => self.changes.push(change),
            Err(error) => self.blockers.push(error.to_string()),
        }
    }

    /// The radio has to be a supported one, with its DV gateway off.
    fn check_radio(&mut self, settings: &Settings) {
        let radio = settings.identity();
        if !radio.is_write_target() {
            let targets: Vec<String> = WRITE_TARGETS.iter().map(ToString::to_string).collect();
            self.blockers.push(format!(
                "The radio is {radio}; an install supports {}",
                targets.join(" and ")
            ));
        }
        let mode = settings.dv_gateway_mode();
        if mode != DvGatewayMode::Off {
            self.blockers.push(format!(
                "Menu 650 (DV Gateway Mode) is {mode}; set it to Off and run install again"
            ));
        }
    }

    /// An own callsign (Menu 651), and a gateway callsign with the letter of
    /// another module (Menu 660).
    fn set_callsigns(&mut self, settings: &Settings, config: &ResolvedConfig) {
        let has_callsign = |setting: &Setting| stored_callsign(settings, *setting).is_some();
        let selected = settings.dv_gateway_callsign_setting().filter(has_callsign);
        let own_setting = selected
            .or_else(|| OWN_CALLSIGNS.into_iter().find(has_callsign))
            .unwrap_or(Setting::DvGatewayMyCallsign1);
        let index = OWN_CALLSIGNS.iter().position(|own| *own == own_setting);
        let selection = format!("Callsign {}", index.unwrap_or_default() + 1);
        self.set(settings, Setting::DvGatewayMyCallsign, &selection);

        let stored = stored_callsign(settings, own_setting);
        let default = stored.is_none().then_some(DEFAULT_CALLSIGN);
        let wanted = config.callsign.as_deref().or(default);
        if let Some(wanted) = wanted {
            self.set(settings, own_setting, wanted);
        }
        let own = wanted.map_or(stored, |wanted| accepted_callsign(own_setting, wanted));
        // Without an own callsign, a blocker says why.
        let Some(own) = own else { return };

        let gateway = Setting::DvGatewayCallsign;
        let is_another_module = |callsign: DstarCallsign| callsign.module() != own.module();
        if let Some(given) = &config.gateway_callsign {
            self.set(settings, gateway, given);
            if !accepted_callsign(gateway, given).is_none_or(is_another_module) {
                self.blockers.push(
                    "Menu 660 (Gateway Callsign) suffix must differ from Menu 651 (DV Gateway My Callsign)"
                        .to_owned(),
                );
            }
        } else {
            let stored = settings.get(gateway);
            if !accepted_callsign(gateway, stored.as_str()).is_some_and(is_another_module) {
                self.set(settings, gateway, own.direct_mode_gateway().as_str());
            }
        }
    }

    /// A network that the radio joins by itself (Menu 711).
    fn set_network(&mut self, networks: &AccessPointList, config: &ResolvedConfig) {
        let usable = networks.iter().find(|(_, network)| is_usable(network));
        let is_given = config.wlan_ssid.is_some()
            || config.wlan_password.is_some()
            || config.wlan_security.is_some();
        if !is_given {
            if usable.is_none() {
                self.blockers.push(NO_NETWORK.to_owned());
            }
            return;
        }
        let place = config.wlan_ssid.as_ref().map_or_else(
            || {
                let (slot, network) = usable.ok_or_else(|| NO_NETWORK.to_owned())?;
                Ok((slot, network.ssid()))
            },
            |ssid| {
                let slot = networks.find_ssid(ssid).or_else(|| networks.first_empty());
                let slot = slot.ok_or_else(|| AccessPointError::Full.to_string())?;
                Ok((slot, ssid.clone()))
            },
        );
        match place.and_then(|(slot, ssid)| change_network(networks, config, slot, &ssid)) {
            Ok(change) => self.network = change,
            Err(blocker) => self.blockers.push(blocker),
        }
    }
}

/// Why an install could not put the URL in use back, which it replaces. A payload
/// does not go back.
fn url_blocker(settings: &Settings) -> Result<Option<String>> {
    let slot = UrlSlot::in_use(settings)?;
    let held = slot.read(settings)?;
    let why = if held.is_empty() {
        "is empty, and an install could not put that back".to_owned()
    } else if !is_payload(&held) && runs_commands(&held) {
        format!(
            "is {held:?}. The radio's shell can run a part of it, so an install would not put it back"
        )
    } else {
        return Ok(None);
    };
    Ok(Some(format!(
        "The {slot} {why}; store a plain URL with tmd750-repl first"
    )))
}

/// The callsign that `setting` holds in the profile in use.
fn stored_callsign(settings: &Settings, setting: Setting) -> Option<DstarCallsign> {
    let callsign = settings.get(setting);
    let callsign = callsign.is_recognized().then_some(callsign)?;
    DstarCallsign::new(callsign.as_str()).ok()
}

/// The callsign that `setting` stores for `text`, when it takes it.
fn accepted_callsign(setting: Setting, text: &str) -> Option<DstarCallsign> {
    let change = setting.to(text).ok()?;
    DstarCallsign::new(change.value().as_str()).ok()
}

/// Whether the radio joins `network` by itself, and has what it needs for it.
fn is_usable(network: &AccessPoint) -> bool {
    network.auto_reconnect()
        && !network.ssid().trim().is_empty()
        && (network.security() == AccessPointSecurity::Open || !network.password().is_empty())
}

/// Put the configured network named `ssid` into `slot`.
///
/// What is not configured stays as it is in the slot. `None` when the slot holds
/// all of it. The error is a blocker.
fn change_network(
    networks: &AccessPointList,
    config: &ResolvedConfig,
    slot: usize,
    ssid: &str,
) -> std::result::Result<Option<NetworkChange>, String> {
    let before = networks.get(slot);
    let security = config.wlan_security.map_or_else(
        || before.map_or(AccessPointSecurity::WpaPskSae, AccessPoint::security),
        access_point_security,
    );
    let password = config.wlan_password.as_deref();
    let password = password.or_else(|| before.map(AccessPoint::password));
    let password = password.unwrap_or_default();
    let name = security_name(security);
    if security != AccessPointSecurity::Open && password.is_empty() {
        return Err(format!(
            "Menu 711 (WLAN) network {ssid:?} needs a password for {name} security"
        ));
    }
    let refused = |error| format!("Menu 711 (WLAN) network {ssid:?}: {error}");
    let network = AccessPoint::new(ssid, security, password).map_err(refused)?;
    if before == Some(&network) {
        return Ok(None);
    }
    let mut list = networks.clone();
    list.set(slot, network).map_err(refused)?;
    Ok(Some(NetworkChange {
        list,
        description: format!(
            "Menu 711 (WLAN) access point {}: {ssid} ({name}, enabled)",
            slot + 1
        ),
    }))
}

/// The security that the radio stores for a configured one.
const fn access_point_security(security: WlanSecurity) -> AccessPointSecurity {
    match security {
        WlanSecurity::Wpa2 => AccessPointSecurity::Wpa2Psk,
        WlanSecurity::Wpa2Wpa3 => AccessPointSecurity::WpaPskSae,
        WlanSecurity::Wpa3 => AccessPointSecurity::Sae,
        WlanSecurity::Open => AccessPointSecurity::Open,
    }
}

/// The name of a security mode for messages.
const fn security_name(security: AccessPointSecurity) -> &'static str {
    match security {
        AccessPointSecurity::Wpa2Psk => "WPA2",
        AccessPointSecurity::WpaPskSae => "WPA2/WPA3",
        AccessPointSecurity::Sae => "WPA3",
        AccessPointSecurity::Open => "Open",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use kenwood_tmd750::memory::menu_field;
    use kenwood_tmd750::types::{FirmwareIdentity, RadioModel, RadioType, Region};
    use kenwood_tmd750::{Configuration, Identity, Profile};

    use super::*;
    use crate::config::Config;
    use crate::url::factory_url;

    /// The memory of an [`empty_radio`], but for `changes` and the network `home`: WLAN
    /// is off, and the DV gateway has no callsign.
    pub(crate) fn radio_with<const N: usize>(changes: [(Setting, &str); N]) -> Configuration {
        let mut memory = empty_radio("1.03");
        let mut networks = AccessPointList::default();
        let slot = networks.upsert(network("home", "a password")).unwrap();
        assert_eq!(slot, 0, "the first slot");
        networks.store(&mut memory).unwrap();
        change(&mut memory, changes);
        memory
    }

    /// The memory of a radio in which every byte is 0, but for its first reflector
    /// hosts URL.
    fn empty_radio(firmware: &str) -> Configuration {
        let identity = Identity {
            model: RadioModel::TmD750,
            firmware: FirmwareIdentity::new(firmware).unwrap(),
            radio_type: RadioType::new("K,2,1").unwrap(),
        };
        let networks = AccessPointList::regions()
            .into_iter()
            .flat_map(Region::pages);
        let pages = Settings::pages().iter().copied().chain(networks);
        let pages = pages.map(|page| (page, vec![0; page.len()]));
        let mut memory = Configuration::from_pages(identity, pages).unwrap();
        change(&mut memory, [(Setting::ReflectorHostsUrl, factory_url())]);
        memory
    }

    pub(crate) fn change<const N: usize>(
        memory: &mut Configuration,
        changes: [(Setting, &str); N],
    ) {
        let changes = changes.map(|(setting, value)| setting.to(value).unwrap());
        memory.change_settings(changes).unwrap();
    }

    /// Fill a field of PM Off with `byte`, also one that no menu offers.
    fn fill(memory: &mut Configuration, field: &str, byte: u8) {
        let field = menu_field(field).unwrap().descriptor;
        let region = field.region(Some(Profile::PmOff)).unwrap();
        memory.bytes_mut(region).unwrap().fill(byte);
    }

    fn network(ssid: &str, password: &str) -> AccessPoint {
        AccessPoint::new(ssid, AccessPointSecurity::WpaPskSae, password).unwrap()
    }

    /// The settings with which nothing is left to do.
    pub(crate) const READY: [(Setting, &str); 4] = [
        (Setting::DvGatewayMyCallsign1, "W1AW   A"),
        (Setting::DvGatewayCallsign, "W1AW   B"),
        (Setting::DvGatewayRepeaterServer, "gateway.example"),
        (Setting::Wlan, "On"),
    ];

    pub(crate) fn resolved(config: Config) -> ResolvedConfig {
        config.resolve(PathBuf::from("config.toml")).unwrap()
    }

    fn plan(memory: &Configuration, config: Config) -> Plan {
        let settings = Settings::new(memory.clone()).unwrap();
        Plan::new(&settings, &resolved(config)).unwrap()
    }

    /// The changes as text, with no blocker.
    fn changes(memory: &Configuration, config: Config) -> Vec<String> {
        let plan = plan(memory, config);
        assert_eq!(plan.blockers, Vec::<String>::new(), "no blockers");
        plan.changes.iter().map(ToString::to_string).collect()
    }

    /// The only blocker.
    fn blocker(memory: &Configuration, config: Config) -> String {
        let mut blockers = plan(memory, config).blockers;
        let blocker = blockers.pop().unwrap();
        assert_eq!(blockers, Vec::<String>::new(), "one blocker");
        blocker
    }

    #[test]
    fn an_empty_radio_gets_everything() {
        let config = Config {
            wlan_ssid: Some("home".to_owned()),
            wlan_password: Some("a password".to_owned()),
            ..Config::default()
        };
        let mut memory = empty_radio("1.03");
        fill(&mut memory, "dv.GatewayType", 0xFF);
        fill(&mut memory, "radio.DvGatewayInterface", 0xFF);
        let plan = plan(&memory, config);
        assert_eq!(
            plan.lines(),
            [
                "Planned changes:",
                "- Menu 651 DV Gateway My Callsign 1: \"N0CALL A\"",
                "- Menu 660 DV Gateway Callsign: \"N0CALL B\"",
                "- Menu 661 DV Gateway Repeater Server: \"dstargateway.org\"",
                "- Menu 662 DV Gateway Type: Global",
                "- Menu 986 DV Gateway Interface: USB (Panel)",
                "- Menu 710 WLAN: On",
                "- Menu 711 (WLAN) access point 1: home (WPA2/WPA3, enabled)",
            ],
            "every change once"
        );
        let list = plan.network.unwrap().list;
        assert_eq!(
            list.get(0),
            Some(&network("home", "a password")),
            "the network joins by itself"
        );
    }

    #[test]
    fn a_ready_radio_needs_nothing() {
        let plan = plan(&radio_with(READY), Config::default());
        assert!(plan.is_ready(), "no blockers: {:?}", plan.blockers);
        assert_eq!(plan.lines(), ["No changes planned"], "no changes");
        assert_eq!(plan.network, None, "no network");
    }

    #[test]
    fn each_needed_setting_is_changed_back() {
        let memory = radio_with([
            (Setting::DvGatewayMyCallsign1, "W1AW   A"),
            (Setting::DvGatewayCallsign, "W1AW   B"),
            (Setting::DvGatewayRepeaterServer, "gateway.example"),
            (Setting::DvGatewayReflectorHosts, "SD Card"),
        ]);
        assert_eq!(
            changes(&memory, Config::default()),
            [
                "Menu 664 DV Gateway Reflector Hosts: Auto Update",
                "Menu 710 WLAN: On",
            ],
            "what the download needs"
        );
    }

    #[test]
    fn the_menu_of_every_change_is_named() {
        let mut memory = empty_radio("1.03");
        change(&mut memory, [(Setting::DvGatewayReflectorHosts, "SD Card")]);
        let drive = Setting::UsbFunction.to("Mass Storage").unwrap();
        memory.change_settings([drive.allow_disconnect()]).unwrap();
        fill(&mut memory, "dv.GatewayType", 0xFF);
        fill(&mut memory, "radio.DvGatewayInterface", 0xFF);
        let config = Config {
            wlan_ssid: Some("home".to_owned()),
            wlan_password: Some("a password".to_owned()),
            ..Config::default()
        };
        let plan = plan(&memory, config);
        let menu = |change: &Change| change.setting().menu().unwrap().number();
        let mut menus: Vec<&str> = plan.changes.iter().map(menu).collect();
        menus.extend(plan.network.map(|_network| "711"));
        menus.sort_unstable();
        menus.dedup();
        assert_eq!(menus, MENUS, "each of them, and no other");
    }

    #[test]
    fn a_gateway_in_use_and_a_missing_network_both_block() {
        let mut memory = empty_radio("1.03");
        change(&mut memory, READY);
        change(&mut memory, [(Setting::DvGatewayMode, "Direct Mode")]);
        let plan = plan(&memory, Config::default());
        assert!(!plan.is_ready(), "blocked");
        let mode = "Menu 650 (DV Gateway Mode) is Direct; set it to Off and run install again";
        assert_eq!(plan.blockers, [mode, NO_NETWORK], "both blockers");
        assert_eq!(
            plan.lines(),
            [
                "No changes planned".to_owned(),
                "Blockers:".to_owned(),
                format!("- {mode}"),
                format!("- {NO_NETWORK}"),
            ],
            "each printed once"
        );
    }

    #[test]
    fn other_firmware_blocks() {
        let mut memory = empty_radio("1.00");
        change(&mut memory, READY);
        let config = Config {
            wlan_ssid: Some("open".to_owned()),
            wlan_security: Some(WlanSecurity::Open),
            ..Config::default()
        };
        assert_eq!(
            blocker(&memory, config),
            "The radio is TM-D750 / 1.00 / K,2,1; an install supports TM-D750 / 1.02 / K,2,1 and TM-D750 / 1.03 / K,2,1",
            "firmware 1.00"
        );
    }

    #[test]
    fn a_url_that_could_not_be_put_back_blocks() {
        let mut memory = radio_with(READY);
        let with_url = |memory: &mut Configuration, url: &str| {
            let change = Setting::ReflectorHostsUrl.to(url).unwrap();
            memory
                .change_settings([change.allow_shell_commands()])
                .unwrap();
        };
        with_url(&mut memory, "'https://example.test/hosts.txt?a=1&b=2'");
        let text = blocker(&memory, Config::default());
        for part in [
            "reflector hosts URL 1 of PM Off",
            "'https://example.test/hosts.txt?a=1&b=2'",
            "tmd750-repl",
        ] {
            assert!(text.contains(part), "{part} is named: {text}");
        }

        with_url(&mut memory, "http://example.test/hosts.txt");
        assert!(plan(&memory, Config::default()).is_ready(), "a plain URL");
        let payload = crate::url::build_payload(None, std::net::Ipv4Addr::LOCALHOST, 8000);
        with_url(&mut memory, &payload.unwrap());
        assert!(plan(&memory, Config::default()).is_ready(), "a payload");

        // Nothing, no text, and then neither of the two URLs.
        for (field, byte) in [
            ("dv.ReflectorHostsUrlList[0].Url", 0),
            ("dv.ReflectorHostsUrlList[0].Url", 0x80),
            ("dv.ReflectorHostsSelect", 0xFF),
        ] {
            fill(&mut memory, field, byte);
            let text = blocker(&memory, Config::default());
            for part in ["reflector hosts URL", "PM Off"] {
                assert!(text.contains(part), "{field}: {part} is named: {text}");
            }
        }
    }

    #[test]
    fn another_stored_callsign_is_selected_before_a_default_is_written() {
        let mut memory = radio_with([
            (Setting::DvGatewayMyCallsign3, "K1ABC  C"),
            (Setting::DvGatewayCallsign, "K1ABC  D"),
            (Setting::DvGatewayRepeaterServer, "gateway.example"),
            (Setting::Wlan, "On"),
        ]);
        let select = ["Menu 651 DV Gateway My Callsign: Callsign 3"];
        let found = changes(&memory, Config::default());
        assert_eq!(found, select, "the selected callsign is empty");
        fill(&mut memory, "dv.MyCallsignSelectDvGateway", 0xFF);
        let found = changes(&memory, Config::default());
        assert_eq!(found, select, "the selection is no number of a callsign");
    }

    #[test]
    fn a_given_callsign_goes_where_menu_651_points() {
        let mut memory = radio_with(READY);
        change(&mut memory, [(Setting::DvGatewayMyCallsign2, "K1ABC  C")]);
        change(&mut memory, [(Setting::DvGatewayMyCallsign, "Callsign 2")]);
        let config = Config {
            callsign: Some(" n0call b".to_owned()),
            ..Config::default()
        };
        assert_eq!(
            changes(&memory, config),
            [
                "Menu 651 DV Gateway My Callsign 2: \"N0CALL B\"",
                "Menu 660 DV Gateway Callsign: \"N0CALL C\"",
            ],
            "the own callsign, and a gateway callsign with another letter"
        );
    }

    #[test]
    fn a_stored_gateway_callsign_stays_when_its_module_is_another_one() {
        let mut memory = radio_with(READY);
        for kept in ["K1ABC  Z", "W1AW   C"] {
            change(&mut memory, [(Setting::DvGatewayCallsign, kept)]);
            assert_eq!(
                changes(&memory, Config::default()),
                Vec::<String>::new(),
                "{kept} stays"
            );
        }
        change(&mut memory, [(Setting::DvGatewayCallsign, "K1ABC  A")]);
        assert_eq!(
            changes(&memory, Config::default()),
            ["Menu 660 DV Gateway Callsign: \"W1AW   B\""],
            "the module of the own callsign"
        );
    }

    #[test]
    fn callsigns_that_do_not_fit_block() {
        let memory = radio_with(READY);
        let equal = Config {
            gateway_callsign: Some("k1abc  a".to_owned()),
            ..Config::default()
        };
        let blocker = |config| blocker(&memory, config);
        assert!(
            blocker(equal).contains("suffix must differ"),
            "both have module A"
        );
        let too_long = Config {
            callsign: Some("N0CALL AB".to_owned()),
            ..Config::default()
        };
        let text = blocker(too_long);
        assert!(text.starts_with("Menu 651 "), "names the menu: {text}");
        let reserved = Config {
            gateway_callsign: Some("N0CALL G".to_owned()),
            ..Config::default()
        };
        let text = blocker(reserved);
        assert!(text.starts_with("Menu 660 "), "names the menu: {text}");
    }

    #[test]
    fn a_network_without_a_password_is_no_use() {
        let mut memory = radio_with(READY);
        let mut networks = AccessPointList::default();
        networks.set(0, network("home", "")).unwrap();
        networks.store(&mut memory).unwrap();
        assert_eq!(blocker(&memory, Config::default()), NO_NETWORK, "WPA2/WPA3");

        let mut manual = network("home", "a password");
        manual.set_auto_reconnect(false);
        networks.set(0, manual).unwrap();
        networks.store(&mut memory).unwrap();
        assert_eq!(
            blocker(&memory, Config::default()),
            NO_NETWORK,
            "the radio does not join it by itself"
        );

        let open = AccessPoint::new("cafe", AccessPointSecurity::Open, "").unwrap();
        networks.set(0, open).unwrap();
        networks.store(&mut memory).unwrap();
        assert!(plan(&memory, Config::default()).is_ready(), "an open one");
    }

    /// The networks after a plan without a blocker.
    fn networks(memory: &Configuration, config: Config) -> AccessPointList {
        let plan = plan(memory, config);
        assert_eq!(plan.blockers, Vec::<String>::new(), "no blockers");
        plan.network.unwrap().list
    }

    #[test]
    fn a_given_network_replaces_the_one_with_its_name_or_takes_an_empty_slot() {
        let memory = radio_with(READY);
        let same = Config {
            wlan_ssid: Some("home".to_owned()),
            wlan_password: Some("another password".to_owned()),
            wlan_security: Some(WlanSecurity::Wpa3),
            ..Config::default()
        };
        let list = networks(&memory, same);
        let changed = list.get(0).unwrap();
        assert_eq!(changed.password(), "another password", "password");
        assert_eq!(changed.security(), AccessPointSecurity::Sae, "security");
        assert_eq!(list.len(), 1, "no second one");

        let other = Config {
            wlan_ssid: Some("other".to_owned()),
            wlan_password: Some("a password".to_owned()),
            ..Config::default()
        };
        let list = networks(&memory, other);
        assert_eq!(list.get(0), Some(&network("home", "a password")), "kept");
        assert_eq!(list.get(1), Some(&network("other", "a password")), "added");
    }

    #[test]
    fn a_password_alone_goes_to_the_network_that_the_radio_joins() {
        let mut memory = radio_with(READY);
        let mut list = AccessPointList::default();
        let mut manual = network("home", "old password");
        manual.set_auto_reconnect(false);
        list.set(0, manual.clone()).unwrap();
        list.set(1, network("home", "old password")).unwrap();
        list.store(&mut memory).unwrap();
        let config = Config {
            wlan_password: Some("another password".to_owned()),
            ..Config::default()
        };
        let list = networks(&memory, config);
        assert_eq!(list.get(0), Some(&manual), "not this one");
        assert_eq!(
            list.get(1),
            Some(&network("home", "another password")),
            "but this one"
        );
    }

    #[test]
    fn networks_that_cannot_be_stored_block() {
        let mut memory = radio_with(READY);
        let given = |password: Option<&str>, security| Config {
            wlan_ssid: Some("other".to_owned()),
            wlan_password: password.map(str::to_owned),
            wlan_security: security,
            ..Config::default()
        };
        assert_eq!(
            blocker(&memory, given(None, None)),
            "Menu 711 (WLAN) network \"other\" needs a password for WPA2/WPA3 security",
            "no password"
        );
        let text = blocker(&memory, given(Some("short"), Some(WlanSecurity::Wpa2)));
        assert!(text.contains("8 to 63 characters"), "too short: {text}");

        let mut full = AccessPointList::default();
        while full.first_empty().is_some() {
            let ssid = format!("network {}", full.len());
            let _slot = full.upsert(network(&ssid, "a password")).unwrap();
        }
        full.store(&mut memory).unwrap();
        assert_eq!(
            blocker(&memory, given(Some("a password"), None)),
            "the access point list is full; clear a slot in Menu 711",
            "no slot"
        );
    }
}
