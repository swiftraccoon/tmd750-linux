//! What the installer does with the radio, in one programming session a call.
//!
//! A call that writes while WLAN is on has a short session before it, in which
//! the library turns WLAN off, because the panel can crash in a long session
//! otherwise. The next session turns it on again first. At the panel's USB port,
//! a call that reads has one too.
//!
//! The radio stops receiving for a session, which reads its memory in about half
//! a minute, and starts again afterwards. The library saves a backup before it
//! writes, and checks what it wrote.
//!
//! All calls but [`find`] take a radio on any [`ControlHost`], so that the tests
//! make the same calls to the radio's firmware in an emulator.

use std::convert::Infallible;
use std::fs;
use std::future::pending;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cli_console::aeprintln;
use kenwood_tmd750::memory::{AccessPointList, MemoryPart};
use kenwood_tmd750::radio::readiness::ControlHost;
use kenwood_tmd750::settings::Difference;
use kenwood_tmd750::tm_d750::{Failure, Written};
use kenwood_tmd750::{Configuration, Identity, Settings, TmD750, TmD750Error};

use crate::config::ResolvedConfig;
use crate::error::{Error, Result};
use crate::key::SshKey;
use crate::plan::Plan;
use crate::state::{self, State, UrlRecord};
use crate::stop::Stop;
use crate::url::{UrlSlot, factory_url, is_payload, runs_commands};

#[cfg(test)]
pub(crate) mod fake;

/// How long [`find`] waits for a radio that was just turned on.
const READY_TIMEOUT: Duration = Duration::from_secs(60);

/// What a call changed in the radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// What the user should know, a line each.
    pub notes: Vec<String>,
    /// The file with what the radio held before. `None` when nothing had to be
    /// written.
    pub backup: Option<PathBuf>,
}

impl Changes {
    /// The notes, and where the backup is.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.notes.clone();
        lines.push(self.backup.as_ref().map_or_else(
            || "Nothing had to be written to the radio".to_owned(),
            |file| format!("Backup: {}", file.display()),
        ));
        lines
    }
}

/// Find the radio on USB, or at `port`, and wait until it answers.
///
/// # Errors
///
/// Returns [`Error::Find`] when it is not connected, [`Error::Radio`] when it does
/// not answer, and [`Error::Stopped`] after a stop.
pub async fn find(port: Option<&str>, stop: &Stop) -> Result<(TmD750, Identity)> {
    let mut radio = port.map_or_else(TmD750::find, TmD750::at)?;
    let wait = async |radio: &mut TmD750| Ok(radio.wait_until_ready(READY_TIMEOUT).await?);
    let identity = stoppable(&mut radio, stop, wait).await?;
    Ok((radio, identity))
}

/// Make one call to the radio, which `stop` ends as long as nothing is written.
///
/// A call that has begun to write goes on to its end. In both cases the radio
/// leaves programming mode.
///
/// # Errors
///
/// Returns [`Error::Stopped`] when `stop` has ended the call, and else the errors
/// of `call`.
pub(crate) async fn stoppable<H: ControlHost, T>(
    radio: &mut TmD750<H>,
    stop: &Stop,
    call: impl AsyncFnOnce(&mut TmD750<H>) -> Result<T>,
) -> Result<T> {
    stop.check()?;
    let handle = radio.stop_handle();
    let watch = async {
        stop.asked().await;
        handle.stop();
        pending::<Infallible>().await
    };
    let result = tokio::select! {
        biased;
        result = call(radio) => result,
        never = watch => match never {},
    };
    // A stop that came too late for this call is not meant for the next one.
    let _taken = tokio::time::timeout(Duration::ZERO, handle.stopped()).await;
    match result {
        Err(Error::Radio(error)) if matches!(error.failure(), Failure::Stopped) => {
            stop.check().and(Err(error.into()))
        }
        result => result,
    }
}

/// Read what an install with `config` would change, and change none of it.
///
/// # Errors
///
/// Returns [`Error::Radio`] when the radio cannot be read.
pub async fn check<H: ControlHost>(radio: &mut TmD750<H>, config: &ResolvedConfig) -> Result<Plan> {
    let settings = Settings::pages().iter().map(|page| page.region());
    let regions: Vec<_> = settings.chain(AccessPointList::regions()).collect();
    let memory = radio.read_memory(&regions).await?;
    Plan::new(&Settings::new(memory)?, config)
}

/// Make the changes of the [`Plan`] and store `payload` as the URL in use.
///
/// The state, which holds the original URL, is saved before anything is written.
/// `previous` is the state of an earlier install. When the radio still holds a
/// payload, the original URL is the one that `previous` has for it, or else the
/// [`factory_url`]. A payload that an earlier install left in another place is
/// taken out.
///
/// # Errors
///
/// Returns [`Error::NotReady`] when only the user can go on, and [`Error::Radio`]
/// when the call failed; [`TmD750Error::written`] tells whether the radio holds
/// the payload. Unless anything was written, the state file is as it was.
pub async fn prepare<H: ControlHost>(
    radio: &mut TmD750<H>,
    config: &ResolvedConfig,
    key: &SshKey,
    payload: &str,
    previous: Option<State>,
) -> Result<(State, Changes)> {
    let backup = new_backup(&config.state_dir, "install")?;
    let preparation = Preparation {
        config: config.clone(),
        serial_number: serial_number(radio).await?,
        key: key.clone(),
        payload: payload.to_owned(),
        previous: previous.clone(),
        backup: backup.clone(),
    };
    let report = radio
        .change_memory_with(&backup, &[MemoryPart::AccessPoints], move |memory| {
            Ok(preparation.apply(memory)?)
        })
        .await
        .map_err(|error| {
            if error.written() == Written::Nothing {
                put_state_back(&State::path(&config.state_dir), previous.as_ref());
            }
            blockers(&error).unwrap_or_else(|| error.into())
        })?;
    let mut notes = texts_of(report.changed());
    let backup = report.backup_file().map(Path::to_owned);
    let (mut state, others) = report.into_value();
    notes.extend(others);
    if backup.is_none() && state.backup_files.pop().is_some() {
        state.save(&State::path(&config.state_dir))?;
    }
    Ok((state, Changes { notes, backup }))
}

/// Put the original URL of `state` back in the place of the payload, and save that
/// it is.
///
/// A plain URL in that place is not from an install. It stays, and counts as the
/// original one from then on.
///
/// # Errors
///
/// Returns [`Error::OtherRadio`] when the radio has another serial number than the
/// one of `state`, [`Error::Value`] when it does not take the URL, [`Error::Radio`]
/// when the call failed, and the errors of [`State::save`]. Returns [`Error::Url`]
/// when the radio's shell can run a part of the original URL: the factory URL has
/// taken the place of the payload then, and counts as the original one.
pub async fn restore<H: ControlHost>(
    radio: &mut TmD750<H>,
    state: &mut State,
    state_dir: &Path,
) -> Result<Changes> {
    if let Some(known) = &state.radio.serial_number
        && serial_number(radio).await?.as_ref() != Some(known)
    {
        return Err(Error::OtherRadio(format!(
            "the radio at {} is not the one of this state: it has another serial number",
            radio.endpoint()
        )));
    }
    let (slot, original) = (state.url.slot, state.url.put_back()?);
    let backup = new_backup(state_dir, "restore")?;
    let report = radio
        .change_memory(&backup, move |memory| {
            let held = slot.read(&Settings::new(memory.clone())?);
            // A payload runs commands, and so does what is left of one.
            let other = held
                .ok()
                .filter(|url| !url.is_empty() && !runs_commands(url));
            if other.is_none() {
                memory.change_settings([original])?;
            }
            Ok(other)
        })
        .await?;
    let mut notes = texts_of(report.changed());
    let backup = report.backup_file().map(Path::to_owned);
    let other = report.into_value();
    if let Some(held) = other.filter(|held| *held != state.url.original) {
        notes.push(format!(
            "The {slot} is {held}, which is not from an install, so it stays. Before the install it was {}",
            state.url.original
        ));
        state.url.original = held;
    }
    let refused = state.url.refused();
    if let Some(others) = state.other_lists_backup.take() {
        notes.push(format!(
            "Three other host lists may still hold the text of version 0.1.1, which has no effect there. Their old URLs are in {others}"
        ));
    }
    if refused.is_some() {
        factory_url().clone_into(&mut state.url.original);
    }
    state.url.payload = None;
    let saved = backup.iter().map(|file| file.display().to_string());
    state.backup_files.extend(saved);
    state.save(&State::path(state_dir))?;
    refused.map_or(Ok(Changes { notes, backup }), |text| Err(Error::Url(text)))
}

/// Read the URL that the radio holds at `slot`.
///
/// # Errors
///
/// Returns [`Error::Radio`] when the radio cannot be read, and the errors of
/// [`UrlSlot::read`].
pub async fn read_url<H: ControlHost>(radio: &mut TmD750<H>, slot: UrlSlot) -> Result<String> {
    slot.read(&radio.read_settings().await?)
}

/// The serial number that the radio tells, or `None` when it tells none.
async fn serial_number<H: ControlHost>(radio: &mut TmD750<H>) -> Result<Option<String>> {
    let mut connection = radio.connect().await?;
    let information = connection.get_serial_information().await.ok();
    Ok(information.map(|information| information.serial_number().to_owned()))
}

/// What [`prepare`] works with while the radio waits.
struct Preparation {
    config: ResolvedConfig,
    serial_number: Option<String>,
    key: SshKey,
    payload: String,
    previous: Option<State>,
    backup: PathBuf,
}

impl Preparation {
    /// Change `memory`, and save the state with which it can be changed back.
    ///
    /// Returns the state, and a note for each thing that is no changed setting.
    fn apply(&self, memory: &mut Configuration) -> Result<(State, Vec<String>)> {
        let settings = Settings::new(memory.clone())?;
        let mut plan = Plan::new(&settings, &self.config)?;
        if !plan.is_ready() {
            return Err(Error::NotReady {
                blockers: plan.blockers,
            });
        }
        let mut notes = Vec::new();
        if let Some(network) = plan.network {
            network.list.store(memory)?;
            notes.push(network.description);
        }

        let slot = UrlSlot::in_use(&settings)?;
        let held = slot.read(&settings)?;
        let known = self.previous.as_ref().map(|state| &state.url);
        let original = match known {
            _ if !is_payload(&held) => held,
            Some(url) if url.slot == slot => {
                notes.extend(url.refused());
                url.restorable().to_owned()
            }
            _ => {
                notes.push(format!(
                    "The {slot} was the text of an install that no state file knows. The factory URL counts as the original one."
                ));
                factory_url().to_owned()
            }
        };
        let holds_payload = |slot: UrlSlot| slot.read(&settings).is_ok_and(|url| is_payload(&url));
        if let Some(url) = known.filter(|url| url.slot != slot && holds_payload(url.slot)) {
            notes.extend(url.refused());
            plan.changes.push(url.put_back()?);
        }
        plan.changes.push(slot.change(&self.payload)?);
        memory.change_settings(plan.changes)?;

        let url = UrlRecord {
            slot,
            original,
            payload: Some(self.payload.clone()),
        };
        // Refuse now what could not be taken back later.
        memory.clone().change_settings([url.put_back()?])?;
        let mut state = State::begin(
            self.previous.as_ref(),
            settings.identity(),
            &self.key,
            self.config.ssh_port,
            url,
        )?;
        state.radio.serial_number.clone_from(&self.serial_number);
        state.backup_files.push(self.backup.display().to_string());
        state.save(&State::path(&self.config.state_dir))?;
        Ok((state, notes))
    }
}

/// The path of a new backup, made before an `install` or a `restore`.
fn new_backup(state_dir: &Path, step: &str) -> Result<PathBuf> {
    let dir = state::backups_dir(state_dir);
    state::ensure_dir(&dir)?;
    Ok(dir.join(format!("before-{step}-{}.d750", state::backup_stamp())))
}

/// The text of each changed setting.
fn texts_of(changed: &[Difference]) -> Vec<String> {
    changed.iter().map(ToString::to_string).collect()
}

/// The blockers of the plan, when they are what ended the call.
fn blockers(error: &TmD750Error) -> Option<Error> {
    let Failure::Change(error) = error.failure() else {
        return None;
    };
    match error.downcast_ref()? {
        Error::NotReady { blockers } => Some(Error::NotReady {
            blockers: blockers.clone(),
        }),
        _ => None,
    }
}

/// Make the state file say again what it said before a call that wrote nothing
/// to the radio.
fn put_state_back(path: &Path, previous: Option<&State>) {
    if State::load(path).ok().as_ref() == previous {
        return;
    }
    let put_back = previous.map_or_else(
        || fs::remove_file(path).map_err(Error::from),
        |state| state.save(path),
    );
    if let Err(error) = put_back {
        aeprintln!("Warning: could not put the state back: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use cli_console::Signal;
    use kenwood_tmd750::protocol::mcp::HeaderCommand;
    use kenwood_tmd750::{Profile, Setting};
    use tempfile::{TempDir, tempdir};

    use super::fake::{Event, FakeRadio};
    use super::*;
    use crate::config::Config;
    use crate::plan::tests::{READY, change, radio_with, resolved};
    use crate::stop::tests::{SOON, stop_in_a_moment};

    const URL: &str = "https://example.com/hosts.txt";
    /// A URL that the user stores after an install.
    const URL_BY_HAND: &str = "https://example.net/by-hand.txt";
    /// A URL of which the shell of the radio runs a part.
    const COMMAND_URL: &str = "http://example.test/x;reboot";

    /// A payload for the server at `port`.
    fn payload(port: u16) -> String {
        crate::url::build_payload(None, [192, 0, 2, 1].into(), port).unwrap()
    }

    /// A configuration that keeps the state in `dir`.
    fn config(dir: &TempDir) -> ResolvedConfig {
        resolved(Config {
            state_dir: Some(dir.path().to_owned()),
            ..Config::default()
        })
    }

    fn key() -> SshKey {
        SshKey {
            private_path: PathBuf::from("/tmp/key"),
            public_path: PathBuf::from("/tmp/key.pub"),
            public_key: "ssh-ed25519 AAAA".to_owned(),
            fingerprint: "SHA256:key".to_owned(),
        }
    }

    /// The memory of a radio that needs no change but the URL, which is [`URL`].
    fn ready_radio() -> Configuration {
        let mut memory = radio_with(READY);
        change(&mut memory, [(Setting::ReflectorHostsUrl, URL)]);
        memory
    }

    fn slot(profile: Profile, number: u8) -> UrlSlot {
        UrlSlot::new(profile, number).unwrap()
    }

    fn url(memory: &Configuration, slot: UrlSlot) -> String {
        slot.read(&Settings::new(memory.clone()).unwrap()).unwrap()
    }

    /// Prepare an install that serves `port` and keeps its state in `dir`.
    fn apply(
        dir: &TempDir,
        memory: &mut Configuration,
        port: u16,
        previous: Option<State>,
    ) -> Result<(State, Vec<String>)> {
        let preparation = Preparation {
            config: config(dir),
            serial_number: None,
            key: key(),
            payload: payload(port),
            previous,
            backup: PathBuf::from("backup.d750"),
        };
        preparation.apply(memory)
    }

    /// Make the first install on `radio`, which `stop` can end.
    async fn prepare_first(
        radio: &mut TmD750<FakeRadio>,
        dir: &TempDir,
        stop: &Stop,
    ) -> Result<(State, Changes)> {
        let (config, key, payload) = (config(dir), key(), payload(8000));
        let call = async |radio: &mut TmD750<FakeRadio>| {
            prepare(radio, &config, &key, &payload, None).await
        };
        stoppable(radio, stop, call).await
    }

    #[tokio::test]
    async fn a_stop_ends_the_wait_for_a_silent_radio() {
        let fake = FakeRadio::holding(ready_radio());
        fake.expect(Event::Mute);
        let start = Instant::now();
        let wait =
            async |radio: &mut TmD750<FakeRadio>| Ok(radio.wait_until_ready(READY_TIMEOUT).await?);
        let result = stoppable(&mut fake.connect(), &stop_in_a_moment(), wait).await;
        assert!(
            matches!(result, Err(Error::Stopped(Signal::Interrupt))),
            "it was stopped: {result:?}"
        );
        assert!(start.elapsed() < SOON, "soon: {:?}", start.elapsed());
    }

    #[tokio::test]
    async fn a_stop_before_the_first_write_changes_nothing() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let stop = Stop::default();
        fake.expect(Event::CtrlC(HeaderCommand::Read, stop.clone()));
        let result = prepare_first(&mut radio, &dir, &stop).await;
        assert!(
            matches!(result, Err(Error::Stopped(Signal::Interrupt))),
            "it was stopped: {result:?}"
        );
        assert!(fake.memory() == ready_radio(), "the radio is as it was");
        assert!(!State::path(dir.path()).exists(), "no state");
        fake.calm();
        let read = radio.read_settings().await;
        assert!(read.is_ok(), "the stop is not for the next call: {read:?}");
    }

    /// The first write turns WLAN off for the long session that follows.
    #[tokio::test]
    async fn a_stop_while_wlan_is_turned_off_leaves_it_on() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let stop = Stop::default();
        fake.expect(Event::CtrlC(HeaderCommand::Write, stop.clone()));
        let result = prepare_first(&mut radio, &dir, &stop).await;
        assert!(
            matches!(result, Err(Error::Stopped(Signal::Interrupt))),
            "it was stopped: {result:?}"
        );
        assert_eq!(fake.sessions(), 2, "the second one turns WLAN on again");
        assert!(fake.memory() == ready_radio(), "the radio is as it was");
        assert!(!State::path(dir.path()).exists(), "no state");
    }

    #[tokio::test]
    async fn a_radio_with_wlan_on_needs_these_sessions() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let _plan = check(&mut radio, &config(&dir)).await.unwrap();
        let checked = fake.sessions();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        let installed = fake.sessions();
        let _changes = restore(&mut radio, &mut state, dir.path()).await.unwrap();
        let sessions = [checked, installed - checked, fake.sessions() - installed];
        assert_eq!(sessions, [1, 2, 2], "a check, an install and a restore");
        assert!(fake.memory() == ready_radio(), "the radio is as it was");
    }

    #[tokio::test]
    async fn a_stop_after_the_first_write_comes_too_late_for_the_call() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let stop = Stop::default();
        let written = payload(8000)[..16].to_owned();
        fake.expect(Event::CtrlCAtText(written, stop.clone()));
        let (mut state, _changes) = prepare_first(&mut radio, &dir, &stop).await.unwrap();
        assert!(stop.check().is_err(), "the stop came");
        let slot = state.url.slot;
        assert_eq!(fake.url(slot), payload(8000), "the call has its result");
        fake.calm();
        let _changes = restore(&mut radio, &mut state, dir.path()).await.unwrap();
        assert_eq!(fake.url(slot), URL, "the stop is not for the next call");
    }

    #[tokio::test(start_paused = true)]
    async fn a_radio_that_falls_silent_in_a_session_takes_its_url_after_a_power_cycle() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        fake.expect(Event::MuteInProgrammingMode);
        let result = restore(&mut radio, &mut state, dir.path()).await;
        assert!(
            matches!(&result, Err(Error::Radio(error)) if error.needs_power_cycle()),
            "another attempt has no use: {result:?}"
        );
        assert_eq!(fake.opened_when_stuck(), 0, "the call ends at once");
        assert_eq!(state.url.payload, Some(payload(8000)), "it is still there");
        fake.power_cycle();
        let _changes = restore(&mut radio, &mut state, dir.path()).await.unwrap();
        assert_eq!(fake.url(state.url.slot), URL, "the original URL");
    }

    #[tokio::test(start_paused = true)]
    async fn a_port_in_use_begins_no_session_and_needs_no_power_cycle() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        fake.expect(Event::PortInUse(usize::MAX));
        let result = restore(&mut radio, &mut state, dir.path()).await;
        assert!(
            matches!(&result, Err(Error::Radio(error)) if !error.needs_power_cycle()),
            "another attempt can work: {result:?}"
        );
        assert_eq!(fake.sessions(), 2, "the sessions of the install only");
    }

    #[test]
    fn a_later_install_replaces_an_original_url_that_runs_commands() {
        let dir = tempdir().unwrap();
        let mut memory = ready_radio();
        let (mut first, _notes) = apply(&dir, &mut memory, 8000, None).unwrap();
        first.url.original = COMMAND_URL.to_owned();
        let (second, notes) = apply(&dir, &mut memory, 9000, Some(first)).unwrap();
        assert_eq!(second.url.original, factory_url(), "the factory URL");
        assert!(
            matches!(notes.as_slice(), [note] if note.contains(COMMAND_URL)),
            "the user is told: {notes:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_original_url_that_runs_commands_is_an_error_without_a_payload_left() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        state.url.original = COMMAND_URL.to_owned();
        let result = restore(&mut radio, &mut state, dir.path()).await;
        assert!(
            matches!(&result, Err(Error::Url(text)) if text.contains(COMMAND_URL)),
            "the user is told: {result:?}"
        );
        assert_eq!(fake.url(state.url.slot), factory_url(), "the factory URL");
        assert_eq!(state.url.payload, None, "nothing is left to restore");
        let saved = State::load(&State::path(dir.path())).unwrap();
        assert_eq!(saved, state, "the state says so, too");
    }

    /// Store `url` in the place of the payload of `state`, without the installer.
    async fn store_by_hand(radio: &mut TmD750<FakeRadio>, dir: &TempDir, state: &State, url: &str) {
        let change = state.url.slot.change(url).unwrap();
        let change = change.allow_shell_commands();
        let backup = dir.path().join("by-hand.d750");
        let _report = radio.change_settings(&backup, [change]).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_url_that_is_not_from_an_install_stays() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        store_by_hand(&mut radio, &dir, &state, URL_BY_HAND).await;
        let changes = restore(&mut radio, &mut state, dir.path()).await.unwrap();
        assert_eq!(fake.url(state.url.slot), URL_BY_HAND, "it is still there");
        assert_eq!(changes.backup, None, "nothing was written");
        assert!(
            matches!(changes.notes.as_slice(), [note] if note.contains(URL_BY_HAND)),
            "the user is told: {changes:?}"
        );
        assert_eq!(state.url.payload, None, "nothing is left to restore");
        assert_eq!(state.url.original, URL_BY_HAND, "as at a later install");
        let saved = State::load(&State::path(dir.path())).unwrap();
        assert_eq!(saved, state, "the state says so, too");
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_left_of_a_payload_is_replaced() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        let cut_off = format!("{}{}", &payload(8000)[..16], &URL[16..]);
        store_by_hand(&mut radio, &dir, &state, &cut_off).await;
        let _changes = restore(&mut radio, &mut state, dir.path()).await.unwrap();
        assert_eq!(fake.url(state.url.slot), URL, "the original URL");
    }

    #[tokio::test(start_paused = true)]
    async fn a_restore_leaves_another_radio_alone() {
        let dir = tempdir().unwrap();
        let fake = FakeRadio::holding(ready_radio());
        let mut radio = fake.connect();
        let prepared = prepare_first(&mut radio, &dir, &Stop::default()).await;
        let (mut state, _changes) = prepared.unwrap();
        let known = state.radio.serial_number.replace("B7654321".to_owned());
        assert_eq!(known.as_deref(), Some("A1234567"), "which radio it is");
        let (before, sessions) = (state.clone(), fake.sessions());
        let result = restore(&mut radio, &mut state, dir.path()).await;
        assert!(
            matches!(result, Err(Error::OtherRadio(_))),
            "it has another serial number: {result:?}"
        );
        assert_eq!(fake.sessions(), sessions, "it did not stop receiving");
        assert_eq!(state, before, "the payload is still on record");
    }

    #[test]
    fn the_url_in_use_is_replaced_and_the_saved_state_puts_it_back() {
        let dir = tempdir().unwrap();
        let mut memory = radio_with([(Setting::ActiveProfile, "PM1")]);
        let in_pm1 = [
            (Setting::ReflectorHostsUrl2, URL),
            (Setting::ReflectorHostsUrlSelect, "2"),
        ];
        change(&mut memory, in_pm1);
        let (state, _notes) = apply(&dir, &mut memory, 8000, None).unwrap();

        let in_use = slot(Profile::Pm1, 2);
        assert_eq!(url(&memory, in_use), payload(8000), "PM1 selects URL 2");
        for (profile, number) in [(Profile::Pm1, 1), (Profile::PmOff, 1), (Profile::PmOff, 2)] {
            let other = url(&memory, slot(profile, number));
            assert!(!is_payload(&other), "{profile} {number} is left alone");
        }
        let saved = State::load(&State::path(dir.path())).unwrap();
        assert_eq!(saved, state, "the state is saved");
        assert_eq!(saved.url.slot, in_use, "it names the URL");
        assert_eq!(saved.backup_files, ["backup.d750"], "it names the backup");
        memory
            .change_settings([saved.url.put_back().unwrap()])
            .unwrap();
        assert_eq!(url(&memory, in_use), URL, "the original URL");
    }

    #[test]
    fn a_blocker_ends_it_before_anything_is_changed() {
        let dir = tempdir().unwrap();
        let mut memory = ready_radio();
        change(&mut memory, [(Setting::DvGatewayMode, "Direct Mode")]);
        let before = memory.clone();
        let result = apply(&dir, &mut memory, 8000, None);
        assert!(
            matches!(&result, Err(Error::NotReady { blockers }) if blockers.len() == 1),
            "Menu 650 blocks: {result:?}"
        );
        assert!(memory == before, "the memory is as it was");
        assert!(!State::path(dir.path()).exists(), "no state");
    }

    #[test]
    fn a_later_install_keeps_the_original_url() {
        let dir = tempdir().unwrap();
        let mut memory = ready_radio();
        let (first, _notes) = apply(&dir, &mut memory, 8000, None).unwrap();
        let (second, notes) = apply(&dir, &mut memory, 9000, Some(first)).unwrap();
        assert_eq!(second.url.original, URL, "not the first payload");
        assert_eq!(second.url.payload, Some(payload(9000)), "payload");
        assert_eq!(notes, Vec::<String>::new(), "nothing to say");
    }

    #[test]
    fn the_factory_url_replaces_a_payload_that_no_state_knows() {
        let mut memory = ready_radio();
        let _first = apply(&tempdir().unwrap(), &mut memory, 8000, None).unwrap();
        let dir = tempdir().unwrap();
        let (state, notes) = apply(&dir, &mut memory, 9000, None).unwrap();
        assert_eq!(state.url.original, factory_url(), "the factory URL");
        assert!(
            matches!(notes.as_slice(), [note] if note.contains("factory URL")),
            "the user is told: {notes:?}"
        );
    }

    #[test]
    fn a_payload_left_in_another_profile_is_taken_out() {
        let dir = tempdir().unwrap();
        let mut memory = ready_radio();
        let (first, _notes) = apply(&dir, &mut memory, 8000, None).unwrap();
        change(&mut memory, [(Setting::ActiveProfile, "PM1")]);
        change(
            &mut memory,
            [(Setting::ReflectorHostsUrl, "https://pm1.example/")],
        );
        let (second, _notes) = apply(&dir, &mut memory, 9000, Some(first)).unwrap();
        assert_eq!(url(&memory, slot(Profile::PmOff, 1)), URL, "PM Off");
        assert_eq!(url(&memory, slot(Profile::Pm1, 1)), payload(9000), "PM1");
        assert_eq!(second.url.original, "https://pm1.example/", "original");
    }

    #[test]
    fn nothing_is_prepared_without_a_way_back() {
        let dir = tempdir().unwrap();
        let state_path = State::path(dir.path());
        fs::create_dir(&state_path).unwrap();
        let result = apply(&dir, &mut ready_radio(), 8000, None);
        assert!(
            matches!(&result, Err(Error::IoPath { path, .. }) if *path == state_path),
            "the state cannot be saved: {result:?}"
        );
    }

    #[test]
    fn a_state_is_put_back_only_when_the_call_changed_it() {
        let dir = tempdir().unwrap();
        let path = State::path(dir.path());
        let (first, _notes) = apply(&dir, &mut ready_radio(), 8000, None).unwrap();
        let before = fs::read_to_string(&path).unwrap() + "\n";
        fs::write(&path, &before).unwrap();
        put_state_back(&path, Some(&first));
        let after = fs::read_to_string(&path).unwrap();
        assert_eq!(after, before, "an unchanged file is not written again");

        let mut memory = ready_radio();
        let _second = apply(&dir, &mut memory, 9000, Some(first.clone())).unwrap();
        put_state_back(&path, Some(&first));
        assert_eq!(State::load(&path).unwrap(), first, "the earlier state");
        put_state_back(&path, None);
        assert!(!path.exists(), "there was no state");
        put_state_back(&path, None);
    }
}
