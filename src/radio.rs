//! What the installer does with the radio, in at most one programming session a
//! call.
//!
//! The radio stops receiving for a session, which reads its memory in about half
//! a minute, and starts again afterwards. The library saves a backup before it
//! writes, and checks what it wrote.
//!
//! All calls but [`find`] take a radio on any [`ControlHost`], so that the tests
//! make the same calls to the radio's firmware in an emulator.

use std::fs;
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
use crate::url::{UrlSlot, factory_url, is_payload};

/// How long [`find`] waits for a radio that was just turned on.
const READY_TIMEOUT: Duration = Duration::from_secs(60);

/// What a call changed in the radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// What the user should know, a line each.
    pub notes: Vec<String>,
    /// The file with what the radio held before. `None` when it held all of it
    /// already.
    pub backup: Option<PathBuf>,
}

impl Changes {
    /// The notes, and where the backup is.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.notes.clone();
        lines.push(self.backup.as_ref().map_or_else(
            || "The radio held all of it already, so nothing was written".to_owned(),
            |file| format!("Backup: {}", file.display()),
        ));
        lines
    }
}

/// Find the radio on USB, or at `port`, and wait until it answers.
///
/// # Errors
///
/// Returns [`Error::Find`] when it is not connected, and [`Error::Radio`] when it
/// does not answer.
pub async fn find(port: Option<&str>) -> Result<(TmD750, Identity)> {
    let mut radio = port.map_or_else(TmD750::find, TmD750::at)?;
    let identity = radio.wait_until_ready(READY_TIMEOUT).await?;
    Ok((radio, identity))
}

/// Read what an install with `config` would change. Nothing is written.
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

/// Put the original URL of `state` back, and save that it is.
///
/// # Errors
///
/// Returns [`Error::Value`] when the radio does not take the URL, [`Error::Radio`]
/// when the call failed, and the errors of [`State::save`].
pub async fn restore<H: ControlHost>(
    radio: &mut TmD750<H>,
    state: &mut State,
    state_dir: &Path,
) -> Result<Changes> {
    let backup = new_backup(state_dir, "restore")?;
    let report = radio
        .change_settings(&backup, [state.url.put_back()?])
        .await?;
    let mut notes = texts_of(report.changed());
    let backup = report.backup_file().map(Path::to_owned);
    if let Some(others) = state.other_lists_backup.take() {
        notes.push(format!(
            "Three other host lists may still hold the text of version 0.1.1, which has no effect there. Their old URLs are in {others}"
        ));
    }
    state.url.payload = None;
    let saved = backup.iter().map(|file| file.display().to_string());
    state.backup_files.extend(saved);
    state.save(&State::path(state_dir))?;
    Ok(Changes { notes, backup })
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

/// What [`prepare`] works with while the radio waits.
struct Preparation {
    config: ResolvedConfig,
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
            Some(url) if url.slot == slot => url.original.clone(),
            _ => {
                notes.push(format!(
                    "The {slot} was the text of an install that no state file knows. The factory URL counts as the original one."
                ));
                factory_url().to_owned()
            }
        };
        let holds_payload = |slot: UrlSlot| slot.read(&settings).is_ok_and(|url| is_payload(&url));
        if let Some(url) = known.filter(|url| url.slot != slot && holds_payload(url.slot)) {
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
    use kenwood_tmd750::{Profile, Setting};
    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::config::Config;
    use crate::plan::tests::{READY, change, radio_with, resolved};

    const URL: &str = "https://example.com/hosts.txt";

    /// A payload for the server at `port`.
    fn payload(port: u16) -> String {
        crate::url::build_payload(None, [192, 0, 2, 1].into(), port).unwrap()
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
        let config = Config {
            state_dir: Some(dir.path().to_owned()),
            ..Config::default()
        };
        let preparation = Preparation {
            config: resolved(config),
            key: SshKey {
                private_path: PathBuf::from("/tmp/key"),
                public_path: PathBuf::from("/tmp/key.pub"),
                public_key: "ssh-ed25519 AAAA".to_owned(),
                fingerprint: "SHA256:key".to_owned(),
            },
            payload: payload(port),
            previous,
            backup: PathBuf::from("backup.d750"),
        };
        preparation.apply(memory)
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
        fs::remove_dir(&state_path).unwrap();

        let result = apply(&dir, &mut radio_with(READY), 8000, None);
        assert!(result.is_err(), "the radio takes no empty URL: {result:?}");
        assert!(!state_path.exists(), "no state");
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
