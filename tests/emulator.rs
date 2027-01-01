//! What the installer does with the radio, tried on the main unit's own firmware
//! in an emulator.
//!
//! The firmware is not part of this repository. `TMD750_V102_RELEASE` names a
//! decrypted 1.02 release, raw or gzip-compressed. For 1.03, `TMD750_V103_DECK`
//! names the decrypted image of the main unit, or `TMD750_V103_ZIP` the update
//! archive, for which `TMD750_V103_KEY` and `TMD750_V103_PREFIX_MASK` have to be
//! set as well. Each test runs on every firmware that is named.
//!
//! ```text
//! TMD750_V102_RELEASE=release.bin.gz cargo test --release --features emulator \
//!     --test emulator -- --ignored
//! ```

use clap as _;
use cli_console as _;
use kenwood_tmd750 as _;
use kenwood_transport as _;
use rand_core as _;
use serde as _;
use serde_json as _;
use sha2 as _;
use ssh_key as _;
use tempfile as _;
use thiserror as _;
use time as _;
use tiny_http as _;
use tmd750_emu as _;
use tmd750_fw as _;
use tmd750_linux as _;
use tmd750_panel as _;
use tokio as _;
use toml as _;

#[cfg(feature = "emulator")]
mod emulator {
    use std::path::PathBuf;
    use std::time::Duration;
    use std::{env, fs};

    use kenwood_tmd750::memory::AccessPointList;
    use kenwood_tmd750::protocol::mcp::regions;
    use kenwood_tmd750::{Change, Configuration, Profile, Setting, Settings, TmD750};
    use serde_json::json;
    use tempfile::TempDir;
    use tmd750_emu::radio::{EmulatedHost, EmulatedRadio, Port};
    use tmd750_fw::release::{FirmwareFile, Part};
    use tmd750_linux::Error;
    use tmd750_linux::config::{Config, ResolvedConfig};
    use tmd750_linux::key::SshKey;
    use tmd750_linux::radio::{Changes, check, prepare, read_url, restore};
    use tmd750_linux::state::State;
    use tmd750_linux::url::{UrlSlot, build_payload, factory_url};

    type Failure = Box<dyn std::error::Error + Send + Sync>;
    type TestResult = Result<(), Failure>;

    const URL: &str = "https://example.com/hosts.txt";
    /// How long a radio may take to start.
    const START: Duration = Duration::from_secs(60);

    /// Whether the test runs as root, which can write a `0o500` directory.
    #[cfg(unix)]
    fn is_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .is_some_and(|uid| uid.trim() == "0")
    }

    /// The main unit's firmware of each version that the environment names.
    fn images() -> Result<Vec<Vec<u8>>, Failure> {
        let mut files = Vec::new();
        for name in ["TMD750_V102_RELEASE", "TMD750_V103_DECK"] {
            if let Some(path) = env::var_os(name) {
                files.push(FirmwareFile::open(path)?);
            }
        }
        if env::var_os("TMD750_V103_DECK").is_none()
            && let Some(path) = env::var_os("TMD750_V103_ZIP")
        {
            let mut archive = FirmwareFile::open(path)?;
            if archive.is_locked() {
                let mask = env::var("TMD750_V103_PREFIX_MASK").map_err(|_| {
                    std::io::Error::other("TMD750_V103_ZIP is locked; set TMD750_V103_PREFIX_MASK")
                })?;
                let key = env::var("TMD750_V103_KEY").map_err(|_| {
                    std::io::Error::other("TMD750_V103_ZIP is locked; set TMD750_V103_KEY")
                })?;
                archive.unlock(mask.parse()?, key.parse()?)?;
            }
            files.push(archive);
        }
        if files.is_empty() {
            eprintln!(
                "skipped: set TMD750_V102_RELEASE, TMD750_V103_DECK, or TMD750_V103_ZIP with TMD750_V103_KEY and TMD750_V103_PREFIX_MASK"
            );
        }
        let images = files.iter().map(|file| Ok(file.read_part(Part::Deck)?));
        images.collect()
    }

    /// The payload of an install that serves its files at `port`.
    fn payload(port: u16) -> Result<String, Error> {
        build_payload(None, [192, 0, 2, 1].into(), port)
    }

    /// A factory-new radio, and the folder of an installer.
    struct Bench {
        emulated: EmulatedRadio,
        radio: TmD750<EmulatedHost>,
        files: TempDir,
    }

    impl Bench {
        async fn new(image: &[u8]) -> Result<Self, Failure> {
            let emulated = EmulatedRadio::power_on(image)?;
            // The port appears when the radio has started.
            drop(emulated.connect(Port::PanelUsb).await?);
            let mut radio = TmD750::find_with(emulated.host())?;
            eprintln!("on {}", radio.wait_until_ready(START).await?);
            Ok(Self {
                emulated,
                radio,
                files: tempfile::tempdir()?,
            })
        }

        /// The configuration of an install that adds the network `home`.
        fn config(&self) -> Result<ResolvedConfig, Error> {
            let config = Config {
                state_dir: Some(self.files.path().to_owned()),
                wlan_ssid: Some("home".to_owned()),
                wlan_password: Some("a password".to_owned()),
                ..Config::default()
            };
            config.resolve(self.files.path().join("config.toml"))
        }

        fn state_file(&self) -> PathBuf {
            State::path(self.files.path())
        }

        /// Prepare an install that serves its files at `port`.
        async fn prepare(
            &mut self,
            port: u16,
            previous: Option<State>,
        ) -> Result<(State, Changes), Error> {
            let config = self.config()?;
            self.prepare_with(&config, port, previous).await
        }

        async fn prepare_with(
            &mut self,
            config: &ResolvedConfig,
            port: u16,
            previous: Option<State>,
        ) -> Result<(State, Changes), Error> {
            let key = SshKey {
                private_path: PathBuf::from("/tmp/key"),
                public_path: PathBuf::from("/tmp/key.pub"),
                public_key: "ssh-ed25519 AAAA".to_owned(),
                fingerprint: "SHA256:key".to_owned(),
            };
            prepare(&mut self.radio, config, &key, &payload(port)?, previous).await
        }

        /// Put the URL of `state` back.
        async fn restore(&mut self, state: &mut State) -> Result<Changes, Error> {
            restore(&mut self.radio, state, self.files.path()).await
        }

        /// Change settings as a user would, before the installer comes.
        async fn change(&mut self, changes: impl IntoIterator<Item = Change> + Send) -> TestResult {
            let backup = self.files.path().join("before-the-test.d750");
            let _report = self.radio.change_settings(backup, changes).await?;
            Ok(())
        }

        /// The settings of all profiles, the channels, the lists and the Wi-Fi
        /// networks.
        async fn memory(&mut self) -> Result<Configuration, Failure> {
            let regions = [regions::menu_regions(), AccessPointList::regions()].concat();
            Ok(self.radio.read_memory(&regions).await?)
        }

        /// How often the radio has started, once it answers.
        async fn starts(&mut self) -> Result<u32, Failure> {
            let _identity = self.radio.wait_until_ready(START).await?;
            Ok(self.emulated.starts()?)
        }
    }

    /// Check that a radio holds `expected` and nothing else.
    fn assert_holds(found: &Configuration, expected: &Configuration, what: &str) -> TestResult {
        let settings = Settings::new(expected.clone())?;
        let differences = settings.differences(&Settings::new(found.clone())?);
        assert_eq!(differences, [], "{what}");
        assert!(found == expected, "{what}: a byte outside of the settings");
        Ok(())
    }

    /// The change that stores `url` in `setting` of `profile`, by the library alone.
    fn url_change(setting: Setting, profile: Profile, url: &str) -> Result<Change, Failure> {
        let change = setting.to(url)?;
        Ok(change.in_profile(profile).allow_shell_commands())
    }

    /// Prepare an install on a radio that uses the URL in `setting` of `profile`,
    /// and restore that URL. The radio holds the plan then, and else what it held
    /// before.
    async fn prepare_and_restore(
        bench: &mut Bench,
        setting: Setting,
        profile: Profile,
    ) -> TestResult {
        let before = bench.memory().await?;
        let settings = Settings::new(before.clone())?;
        let original = settings.get_in(setting, profile);
        assert!(settings.get(Setting::Wlan).is_off(), "there is work to do");

        let config = bench.config()?;
        let starts = bench.starts().await?;
        let plan = check(&mut bench.radio, &config).await?;
        assert_eq!(bench.starts().await?, starts + 1, "check: one session");
        assert!(plan.is_ready(), "ready: {:?}", plan.blockers);
        let mut planned = before.clone();
        planned.change_settings(plan.changes)?;
        let network = plan.network.ok_or("no network is planned")?;
        network.list.store(&mut planned)?;
        assert_holds(&bench.memory().await?, &before, "check writes nothing")?;

        let starts = bench.starts().await?;
        let (mut state, changes) = bench.prepare(8000, None).await?;
        assert_eq!(bench.starts().await?, starts + 1, "prepare: one session");
        assert_eq!(state.url.original, original.as_str(), "the original URL");
        assert_eq!(state.radio.serial_number, None, "the emulator has none");
        assert_eq!(State::load(&bench.state_file())?, state, "saved");
        let backup = changes.backup.ok_or("no backup")?;
        assert_eq!(state.backup_files, [backup.display().to_string()], "backup");
        assert!(backup.is_file(), "the backup exists");
        let found = bench.memory().await?;
        let mut expected = planned.clone();
        expected.change_settings([url_change(setting, profile, &payload(8000)?)?])?;
        assert_holds(&found, &expected, "the plan and the payload")?;
        let settings = Settings::new(found)?;
        assert_eq!(UrlSlot::in_use(&settings)?, state.url.slot, "still in use");
        assert!(settings.get(Setting::Wlan).is_on(), "in the profile in use");

        let starts = bench.starts().await?;
        let _changes = bench.restore(&mut state).await?;
        // The plan has turned WLAN on, so the first session turns it off.
        assert_eq!(bench.starts().await?, starts + 2, "restore: two sessions");
        assert_eq!(state.url.payload, None, "the payload is gone");
        assert_eq!(state.backup_files.len(), 2, "a backup of each session");
        assert_eq!(State::load(&bench.state_file())?, state, "saved");
        assert_holds(&bench.memory().await?, &planned, "the plan alone")
    }

    #[tokio::test(start_paused = true)]
    #[ignore = "requires the firmware of a TM-D750"]
    async fn a_factory_new_radio_is_prepared_and_restored() -> TestResult {
        for image in images()? {
            let mut bench = Bench::new(&image).await?;
            prepare_and_restore(&mut bench, Setting::ReflectorHostsUrl, Profile::PmOff).await?;
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    #[ignore = "requires the firmware of a TM-D750"]
    async fn the_second_url_of_another_profile_is_prepared_and_restored() -> TestResult {
        for image in images()? {
            let mut bench = Bench::new(&image).await?;
            let in_pm1 = [
                Setting::ReflectorHostsUrl2.to(URL)?,
                Setting::ReflectorHostsUrlSelect.to("2")?,
            ];
            let in_pm1 = in_pm1.map(|change| change.in_profile(Profile::Pm1));
            let to_pm1 = [Setting::ActiveProfile.to("PM1")?];
            bench.change(to_pm1.into_iter().chain(in_pm1)).await?;
            prepare_and_restore(&mut bench, Setting::ReflectorHostsUrl2, Profile::Pm1).await?;
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    #[ignore = "requires the firmware of a TM-D750"]
    async fn a_blocked_install_writes_nothing() -> TestResult {
        for image in images()? {
            let mut bench = Bench::new(&image).await?;
            let direct = Setting::DvGatewayMode.to("Direct Mode")?;
            bench.change([direct]).await?;
            let before = bench.memory().await?;
            let mut config = bench.config()?;
            config.wlan_ssid = None;
            config.wlan_password = None;
            let result = bench.prepare_with(&config, 8000, None).await;
            let Err(Error::NotReady { blockers }) = result else {
                return Err(format!("not blocked: {result:?}").into());
            };
            assert!(
                matches!(blockers.as_slice(), [gateway, network]
                    if gateway.contains("Menu 650") && network.contains("Menu 711")),
                "the gateway is on, and there is no network: {blockers:?}"
            );
            assert_holds(&bench.memory().await?, &before, "nothing was written")?;
            assert!(!bench.state_file().exists(), "no state");
            let backups = fs::read_dir(bench.files.path().join("backups"))?;
            assert_eq!(backups.count(), 0, "no backup");
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    #[ignore = "requires the firmware of a TM-D750"]
    async fn a_payload_is_never_taken_for_the_original_url() -> TestResult {
        for image in images()? {
            let mut bench = Bench::new(&image).await?;
            bench.change([Setting::ReflectorHostsUrl.to(URL)?]).await?;
            let (first, _changes) = bench.prepare(8000, None).await?;
            let (second, changes) = bench.prepare(9000, Some(first)).await?;
            assert_eq!(second.url.original, URL, "the state knows it");
            assert!(changes.backup.is_some(), "another payload: {changes:?}");
            assert_eq!(second.backup_files.len(), 2, "both backups");
            let (second, changes) = bench.prepare(9000, Some(second)).await?;
            assert_eq!(second.url.original, URL, "still");
            assert_eq!(changes.backup, None, "the radio holds all of it");
            assert_eq!(second.backup_files.len(), 2, "no other backup");
            assert_eq!(
                State::load(&bench.state_file())?,
                second,
                "saved without a backup"
            );

            fs::remove_file(bench.state_file())?;
            assert!(!bench.state_file().exists(), "no state file");
            let (mut unknown, changes) = bench.prepare(9001, None).await?;
            assert_eq!(unknown.url.original, factory_url(), "no state knows it");
            assert!(
                changes
                    .notes
                    .iter()
                    .any(|note| note.contains("factory URL")),
                "the user is told: {changes:?}"
            );
            let slot = unknown.url.slot;
            let held = read_url(&mut bench.radio, slot).await?;
            assert_eq!(held, payload(9001)?, "the payload");
            let _changes = bench.restore(&mut unknown).await?;
            let held = read_url(&mut bench.radio, slot).await?;
            assert_eq!(held, factory_url(), "the factory URL");
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    #[ignore = "requires the firmware of a TM-D750"]
    async fn a_state_of_version_1_puts_its_url_back() -> TestResult {
        for image in images()? {
            let mut bench = Bench::new(&image).await?;
            let in_pm_off = |url: &str| url_change(Setting::ReflectorHostsUrl, Profile::PmOff, url);
            let to_pm1 = Setting::ActiveProfile.to("PM1")?;
            bench.change([in_pm_off(&payload(8000)?)?, to_pm1]).await?;
            let mut expected = bench.memory().await?;
            expected.change_settings([in_pm_off(URL)?])?;

            let version_1 = json!({
                "version": 1,
                "installed_at": "20261225T170304Z",
                "radio": {
                    "model": "TM-D750",
                    "firmware": "1.03",
                    "radio_type": "K,2,1",
                    "ip": null,
                    "mac": null
                },
                "key_path": "/tmp/key",
                "public_key": "ssh-ed25519 AAAA",
                "original_primary_field": URL,
                "original_copies": ["", "", ""],
                "injected_payload": payload(8000)?,
                "backup_files": ["url-write-1.d750"],
                "installed_files": [],
                "p19_backup_dir": null,
                "original_passwd": null,
                "added_files": [],
                "host_key_fingerprint": null
            });
            fs::write(bench.state_file(), version_1.to_string())?;
            let mut state = State::load(&bench.state_file())?;
            let changes = bench.restore(&mut state).await?;
            assert_holds(&bench.memory().await?, &expected, "the URL of PM Off")?;
            let names_backup = |note: &String| note.ends_with("url-write-1.d750");
            assert!(
                changes.notes.iter().any(names_backup),
                "the other lists: {changes:?}"
            );
            assert_eq!(State::load(&bench.state_file())?, state, "saved");
            assert_eq!(state.url.payload, None, "the payload is gone");
        }
        Ok(())
    }

    /// The state is saved first, then the backup, which fails here.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    #[ignore = "requires the firmware of a TM-D750"]
    async fn the_earlier_state_comes_back_when_nothing_was_written() -> TestResult {
        use std::os::unix::fs::PermissionsExt as _;
        use std::path::Path;

        use kenwood_tmd750::tm_d750::Written;

        fn allow(dir: &Path, mode: u32) -> std::io::Result<()> {
            fs::set_permissions(dir, fs::Permissions::from_mode(mode))
        }

        for image in images()? {
            if is_root() {
                eprintln!("skipped: root can write a 0o500 directory");
                return Ok(());
            }
            let mut bench = Bench::new(&image).await?;
            let (first, _changes) = bench.prepare(8000, None).await?;
            let before = bench.memory().await?;
            let backups = bench.files.path().join("backups");
            for previous in [Some(first), None] {
                if previous.is_none() {
                    fs::remove_file(bench.state_file())?;
                }
                allow(&backups, 0o500)?;
                let result = bench.prepare(9000, previous.clone()).await;
                allow(&backups, 0o700)?;
                let Err(Error::Radio(error)) = result else {
                    return Err(format!("no failed call: {result:?}").into());
                };
                assert_eq!(error.written(), Written::Nothing, "{error}");
                let state = State::load(&bench.state_file()).ok();
                assert_eq!(state, previous, "as if it had not been called");
            }
            assert_holds(&bench.memory().await?, &before, "nothing was written")?;
        }
        Ok(())
    }
}
