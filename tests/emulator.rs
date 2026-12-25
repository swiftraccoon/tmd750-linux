//! The URL page write and restore against the main unit's own firmware.
//!
//! The firmware is not part of this repository. `TMD750_V102_RELEASE` names a
//! decrypted 1.02 release, raw or gzip-compressed. To repeat the test on 1.03,
//! set `TMD750_V103_ZIP`, `TMD750_V103_KEY` and `TMD750_V103_PREFIX_MASK` as
//! well.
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
    use std::net::Ipv4Addr;
    use std::path::PathBuf;
    use std::time::Duration;

    use kenwood_tmd750::{Identity, Radio, UsbRadio};
    use kenwood_transport::Transport as _;
    use tmd750_emu::radio::{EmulatedRadio, Port};
    use tmd750_fw::firmware::PrefixMask;
    use tmd750_fw::release::{FirmwareFile, FirmwareKey, Part};
    use tmd750_linux::radio::{
        read_url, read_url_pages, restore_url, restore_url_pages, write_url, write_url_pages,
    };
    use tmd750_linux::url::build_payload;

    type Failure = Box<dyn std::error::Error + Send + Sync>;
    type TestResult = Result<(), Failure>;

    const TEST_IP: Ipv4Addr = Ipv4Addr::new(192, 168, 88, 15);
    const TEST_PORT: u16 = 8000;
    /// From the end of a programming session until the ports have vanished.
    const PORTS_VANISH: Duration = Duration::from_secs(1);

    fn env_path(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).map(PathBuf::from)
    }

    async fn open(
        emulated: &EmulatedRadio,
    ) -> Result<Radio<tmd750_emu::radio::Connection>, Failure> {
        let mut radio = Radio::new(emulated.connect(Port::PanelUsb).await?);
        let _identity = radio.identify().await?;
        Ok(radio)
    }

    /// Close the connection to the radio.
    async fn close(radio: Radio<tmd750_emu::radio::Connection>) -> TestResult {
        let mut connection = radio.into_transport();
        connection.close().await?;
        Ok(())
    }

    async fn restart(
        emulated: &EmulatedRadio,
    ) -> Result<Radio<tmd750_emu::radio::Connection>, Failure> {
        tokio::time::sleep(PORTS_VANISH).await;
        open(emulated).await
    }

    /// Write `payload` to the primary page and all three copies, verify them in
    /// a second session, restore the originals and verify them in a fourth.
    async fn write_verify_and_restore(emulated: &EmulatedRadio, payload: &str) -> TestResult {
        // Session 1: read the original fields and write the payload to all pages.
        let mut radio = open(emulated).await?;
        let original = write_url_pages(&mut radio, payload).await?;
        close(radio).await?;

        // Session 2: verify the payload in the primary field and all three copies.
        let mut radio = restart(emulated).await?;
        let written = read_url_pages(&mut radio).await?;
        close(radio).await?;
        assert_eq!(
            written.primary, payload,
            "the second session reads the payload in the primary field"
        );
        assert_eq!(
            written.copies,
            [payload.to_owned(), payload.to_owned(), payload.to_owned()],
            "the second session reads the payload in all three copies"
        );

        // Session 3: restore the original fields.
        let mut radio = restart(emulated).await?;
        restore_url_pages(&mut radio, &original.primary, &original.copies).await?;
        close(radio).await?;

        // Session 4: verify the original primary field and all three copies are back.
        let mut radio = restart(emulated).await?;
        let restored = read_url_pages(&mut radio).await?;
        close(radio).await?;
        tokio::time::sleep(PORTS_VANISH).await;
        assert_eq!(
            restored, original,
            "the original primary field and all three copies are restored"
        );
        Ok(())
    }

    async fn identity(emulated: &EmulatedRadio) -> Result<Identity, Failure> {
        let radio = open(emulated).await?;
        let identity = radio.identity().cloned().ok_or("no identity")?;
        close(radio).await?;
        Ok(identity)
    }

    async fn exercise(emulated: &EmulatedRadio) -> TestResult {
        let identity = identity(emulated).await?;
        if !identity.is_write_target() {
            return Err(format!("firmware {identity} is not a write target").into());
        }
        let payload = build_payload(None, TEST_IP, TEST_PORT)?;
        write_verify_and_restore(emulated, &payload).await
    }

    #[tokio::test]
    #[ignore = "requires TMD750_V102_RELEASE"]
    async fn url_page_write_and_restore_on_v102() -> TestResult {
        let Some(path) = env_path("TMD750_V102_RELEASE") else {
            eprintln!("skipping: set TMD750_V102_RELEASE to the v1.02 firmware release");
            return Ok(());
        };
        let deck = FirmwareFile::open(&path)?.read_part(Part::Deck)?;
        let emulated = EmulatedRadio::power_on(&deck)?;
        exercise(&emulated).await?;
        let _storage = emulated.power_off()?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires TMD750_V102_RELEASE and TMD750_V103_ZIP with TMD750_V103_KEY and TMD750_V103_PREFIX_MASK"]
    async fn url_page_write_and_restore_on_v103() -> TestResult {
        let Some(release_path) = env_path("TMD750_V102_RELEASE") else {
            eprintln!("skipping: set TMD750_V102_RELEASE to the v1.02 firmware release");
            return Ok(());
        };
        let Some(zip_path) = env_path("TMD750_V103_ZIP") else {
            eprintln!("skipping: set TMD750_V103_ZIP to the v1.03 update archive");
            return Ok(());
        };
        let (Ok(key), Ok(mask)) = (
            std::env::var("TMD750_V103_KEY"),
            std::env::var("TMD750_V103_PREFIX_MASK"),
        ) else {
            eprintln!("skipping: set TMD750_V103_KEY and TMD750_V103_PREFIX_MASK");
            return Ok(());
        };
        let key: FirmwareKey = key.parse()?;
        let mask: PrefixMask = mask.parse()?;

        // The v1.02 release is only a sanity check that the test setup is complete.
        let _release = FirmwareFile::open(&release_path)?;
        let mut archive = FirmwareFile::open(&zip_path)?;
        if archive.is_locked() {
            archive.unlock(mask, key)?;
        }
        let deck = archive.read_part(Part::Deck)?;
        let emulated = EmulatedRadio::power_on(&deck)?;
        exercise(&emulated).await?;
        let _storage = emulated.power_off()?;
        Ok(())
    }

    /// Write URL through the installer's USB path, verify it, restore it and
    /// verify the restore in the same way the installer does.
    async fn installer_radio_flow(deck: &[u8]) -> TestResult {
        let emulated = EmulatedRadio::power_on(deck)?;
        let mut ready = emulated.connect(Port::PanelUsb).await?;
        ready.close().await?;
        let mut radio = UsbRadio::find_with(emulated.host())?;
        let payload = build_payload(None, TEST_IP, TEST_PORT)?;
        let dir = tempfile::tempdir()?;
        let write_backup = dir.path().join("write.d750");
        let report = write_url(&mut radio, &payload, &write_backup).await?;
        let written = read_url(&mut radio).await?;
        assert_eq!(
            written.primary, payload,
            "the installer reads the payload in the primary field"
        );
        assert_eq!(
            written.copies,
            [payload.clone(), payload.clone(), payload.clone()],
            "the installer reads the payload in all three copies"
        );
        let restore_backup = dir.path().join("restore.d750");
        let _restore_report = restore_url(
            &mut radio,
            &report.value.original_primary_field,
            &report.value.original_copies,
            &restore_backup,
        )
        .await?;
        let restored = read_url(&mut radio).await?;
        assert_eq!(
            restored.primary, report.value.original_primary_field,
            "the installer restores the original primary field"
        );
        assert_eq!(
            restored.copies, report.value.original_copies,
            "the installer restores the original copies"
        );
        let _storage = emulated.power_off()?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires TMD750_V102_RELEASE"]
    async fn installer_radio_flow_on_v102() -> TestResult {
        let Some(path) = env_path("TMD750_V102_RELEASE") else {
            eprintln!("skipping: set TMD750_V102_RELEASE to the v1.02 firmware release");
            return Ok(());
        };
        let deck = FirmwareFile::open(&path)?.read_part(Part::Deck)?;
        installer_radio_flow(&deck).await
    }

    #[tokio::test]
    #[ignore = "requires TMD750_V102_RELEASE and TMD750_V103_ZIP with TMD750_V103_KEY and TMD750_V103_PREFIX_MASK"]
    async fn installer_radio_flow_on_v103() -> TestResult {
        let Some(release_path) = env_path("TMD750_V102_RELEASE") else {
            eprintln!("skipping: set TMD750_V102_RELEASE to the v1.02 firmware release");
            return Ok(());
        };
        let Some(zip_path) = env_path("TMD750_V103_ZIP") else {
            eprintln!("skipping: set TMD750_V103_ZIP to the v1.03 update archive");
            return Ok(());
        };
        let (Ok(key), Ok(mask)) = (
            std::env::var("TMD750_V103_KEY"),
            std::env::var("TMD750_V103_PREFIX_MASK"),
        ) else {
            eprintln!("skipping: set TMD750_V103_KEY and TMD750_V103_PREFIX_MASK");
            return Ok(());
        };
        let key: FirmwareKey = key.parse()?;
        let mask: PrefixMask = mask.parse()?;
        let _release = FirmwareFile::open(&release_path)?;
        let mut archive = FirmwareFile::open(&zip_path)?;
        if archive.is_locked() {
            archive.unlock(mask, key)?;
        }
        let deck = archive.read_part(Part::Deck)?;
        installer_radio_flow(&deck).await
    }
}
