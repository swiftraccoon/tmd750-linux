//! USB discovery, identification and reflector URL memory writes.
//!
//! The installer changes the reflector hosts URL field in the radio's memory to
//! point at the local HTTP server, then restores the original field and its
//! three copies after the install. The primary field lives at offset 1 of page
//! `0x51900`; the copies live in the region
//! `kenwood_tmd750::regions::REFLECTOR_HOSTS_URL_COPIES`.
//!
//! The raw programming-session helpers enter and exit MCP and restart the
//! radio. Callers that reuse the same [`UsbRadio`] for commands should let the
//! radio settle or use a session helper that settles before connecting.

use std::path::{Path, PathBuf};
use std::time::Duration;

use kenwood_tmd750::radio::McpSession;
use kenwood_tmd750::types::{Address, Page};
use kenwood_tmd750::{
    ControlHost, DvGatewayMode, Identity, McpCompareExchangeReport, PageReplacement, Radio,
    UsbRadio,
};
use kenwood_transport::Transport;

use crate::error::{Error, Result};
use crate::url;

/// Time allowed for closing the radio port.
const CLOSE_BUDGET: Duration = Duration::from_secs(2);

/// The identity, DV Gateway Mode and USB port of the connected radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioIdentity {
    /// The model, firmware and type reported by the radio.
    pub identity: Identity,
    /// The DV Gateway Mode (Menu 650) reported by the radio.
    pub gateway: DvGatewayMode,
    /// The USB port in use.
    pub port: String,
}

/// The original reflector hosts URL values read before a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlWriteValue {
    /// The identity of the radio that was written.
    pub identity: Identity,
    /// The original primary field text.
    pub original_primary_field: String,
    /// The original three copy texts.
    pub original_copies: [String; 3],
}

/// What a reflector hosts URL write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlWriteReport {
    /// The original values and the radio identity.
    pub value: UrlWriteValue,
    /// The `.d750` backup file.
    pub backup_file: PathBuf,
}

/// What a reflector hosts URL restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlRestoreReport {
    /// The `.d750` backup file.
    pub backup_file: PathBuf,
}

/// The current reflector hosts URL field and its three copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlState {
    /// The primary field text.
    pub primary: String,
    /// The three copy texts.
    pub copies: [String; 3],
}

/// Find the radio on USB, or select the port named by `port`.
///
/// # Errors
///
/// Returns [`Error::Find`] when no radio is found, when several radios are
/// connected and `port` is `None`, when the port list cannot be read, or when
/// `port` is not a TM-D750 port.
pub fn find(port: Option<&str>) -> Result<UsbRadio> {
    let radio = match port {
        Some(port) => UsbRadio::at(port)?,
        None => UsbRadio::find()?,
    };
    Ok(radio)
}

/// Read the radio identity and DV Gateway Mode, then close the connection.
///
/// # Errors
///
/// Returns [`Error::UsbRadio`] when the port does not open or the radio does
/// not answer, [`Error::Radio`] when a command fails, [`Error::Message`] when
/// the radio did not report its identity, and [`Error::Transport`] or
/// [`Error::Message`] when closing the port fails or times out.
pub async fn identify<H: ControlHost>(radio: &mut UsbRadio<H>) -> Result<RadioIdentity> {
    let mut connection = connect_when_ready(radio).await?;
    let port = radio.port().to_owned();
    let result = async {
        let identity = connection
            .identity()
            .cloned()
            .ok_or_else(|| Error::Message("the radio did not report its identity".to_owned()))?;
        let gateway = connection.get_dv_gateway_mode().await?;
        Ok(RadioIdentity {
            identity,
            gateway,
            port,
        })
    }
    .await;
    close_after(connection, result).await
}

/// Check that the radio is a supported write target.
///
/// # Errors
///
/// Returns [`Error::UnsupportedRadio`] with the supported targets and the
/// observed identity when the radio is not in
/// [`WRITE_TARGETS`](kenwood_tmd750::WRITE_TARGETS).
pub fn check_write_target(identity: &Identity) -> Result<()> {
    if identity.is_write_target() {
        return Ok(());
    }
    let targets = kenwood_tmd750::WRITE_TARGETS
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Err(Error::UnsupportedRadio(format!(
        "writes support only {targets}; the radio reports {identity}"
    )))
}

/// Time allowed for the radio to answer after a restart.
const READY_BUDGET: Duration = Duration::from_secs(60);

/// Delay between connection attempts while the radio starts.
const READY_RETRY: Duration = Duration::from_secs(2);

/// Connect and identify the radio, retrying while the panel port starts.
///
/// The panel's USB port can be present before its Linux system answers CAT.
/// `UsbRadio::connect` waits for the port to settle, but a panel that is still
/// starting can time out on `ID`. Retrying until the radio answers keeps the
/// following programming session from entering MCP too early.
async fn connect_when_ready<H: ControlHost>(
    radio: &mut UsbRadio<H>,
) -> Result<Radio<H::Connection>> {
    let started = std::time::Instant::now();
    loop {
        match radio.connect().await {
            Ok(connection) => return Ok(connection),
            Err(error) if should_retry_connect(&error) && started.elapsed() < READY_BUDGET => {
                tokio::time::sleep(READY_RETRY).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether a failed connection can succeed once the radio has started.
const fn should_retry_connect(error: &kenwood_tmd750::UsbRadioError) -> bool {
    matches!(
        error.failure(),
        kenwood_tmd750::usb::Failure::PortUnsteady(_)
            | kenwood_tmd750::usb::Failure::Radio(
                kenwood_tmd750::Error::Timeout { .. } | kenwood_tmd750::Error::Transport(_)
            )
    )
}

/// Check that the radio is a supported write target and has DV Gateway Mode off.
///
/// The check runs before the `.d750` backup so an unsupported radio or an
/// active gateway does not restart the radio or create a backup.
async fn precheck_radio<H: ControlHost>(radio: &mut UsbRadio<H>) -> Result<()> {
    let mut connection = connect_when_ready(radio).await?;
    let result = async {
        let identity = connection
            .identity()
            .cloned()
            .ok_or_else(|| Error::Message("the radio did not report its identity".to_owned()))?;
        check_write_target(&identity)?;
        ensure_gateway_off_radio(&mut connection).await
    }
    .await;
    close_after(connection, result).await
}

/// Check that DV Gateway Mode is off before entering programming mode.
async fn ensure_gateway_off_radio<T: Transport>(radio: &mut Radio<T>) -> Result<()> {
    let gateway = radio.get_dv_gateway_mode().await?;
    if gateway != DvGatewayMode::Off {
        return Err(Error::Radio(kenwood_tmd750::Error::GatewayNotOff {
            observed: gateway,
        }));
    }
    Ok(())
}

/// Write `payload` to the primary reflector hosts URL field and its three
/// copies, saving a `.d750` backup at `backup_path`.
///
/// The radio is checked for a supported write target and DV Gateway Mode off
/// before the backup is made. The radio restarts when the programming session
/// exits; the caller waits for the radio to contact the HTTP server.
///
/// # Errors
///
/// Returns [`Error::UsbRadio`] when the backup or the connection fails,
/// [`Error::UnsupportedRadio`] when the radio is not a supported write target,
/// [`Error::Radio`] when the radio refuses a command or DV Gateway Mode is not
/// off, [`Error::Message`] when the identity or URL field cannot be read, and
/// [`Error::Transport`] or [`Error::Message`] when closing the port fails or
/// times out.
pub async fn write_url<H: ControlHost>(
    radio: &mut UsbRadio<H>,
    payload: &str,
    backup_path: &Path,
) -> Result<UrlWriteReport> {
    precheck_radio(radio).await?;
    let _backup = radio.back_up(backup_path).await?;
    let mut connection = connect_when_ready(radio).await?;
    let identity = connection
        .identity()
        .cloned()
        .ok_or_else(|| Error::Message("the radio did not report its identity".to_owned()))?;
    check_write_target(&identity)?;
    let result = write_url_pages(&mut connection, payload).await;
    let original = close_after(connection, result).await?;
    Ok(UrlWriteReport {
        value: UrlWriteValue {
            identity,
            original_primary_field: original.primary,
            original_copies: original.copies,
        },
        backup_file: backup_path.to_path_buf(),
    })
}

/// Restore the original reflector hosts URL field and its three copies, saving
/// a `.d750` backup at `backup_path`.
///
/// The radio is checked for a supported write target and DV Gateway Mode off
/// before the backup is made. The radio restarts when the programming session
/// exits.
///
/// # Errors
///
/// Returns [`Error::UsbRadio`] when the backup or the connection fails,
/// [`Error::UnsupportedRadio`] when the radio is not a supported write target,
/// [`Error::Radio`] when the radio refuses a command or DV Gateway Mode is not
/// off, [`Error::Message`] when the URL field cannot be read or verified, and
/// [`Error::Transport`] or [`Error::Message`] when closing the port fails or
/// times out.
pub async fn restore_url<H: ControlHost>(
    radio: &mut UsbRadio<H>,
    original_primary_field: &str,
    original_copies: &[String; 3],
    backup_path: &Path,
) -> Result<UrlRestoreReport> {
    precheck_radio(radio).await?;
    let _backup = radio.back_up(backup_path).await?;
    let mut connection = connect_when_ready(radio).await?;
    let identity = connection
        .identity()
        .cloned()
        .ok_or_else(|| Error::Message("the radio did not report its identity".to_owned()))?;
    check_write_target(&identity)?;
    let result = restore_url_pages(&mut connection, original_primary_field, original_copies).await;
    close_after(connection, result).await?;
    Ok(UrlRestoreReport {
        backup_file: backup_path.to_path_buf(),
    })
}

/// Read the primary reflector hosts URL field and its three copies.
///
/// The radio restarts when the programming session exits.
///
/// # Errors
///
/// Returns [`Error::UsbRadio`] when the connection fails, [`Error::Radio`] when
/// the radio refuses a command, [`Error::Message`] when the URL field or copies
/// cannot be read, and [`Error::Transport`] or [`Error::Message`] when closing
/// the port fails or times out.
pub async fn read_url<H: ControlHost>(radio: &mut UsbRadio<H>) -> Result<UrlState> {
    let mut connection = connect_when_ready(radio).await?;
    let result = read_url_pages(&mut connection).await;
    close_after(connection, result).await
}

/// Read the primary reflector hosts URL field and its three copies from a
/// programming session.
///
/// The radio restarts when the programming session exits.
///
/// # Errors
///
/// Returns [`Error::Radio`] when the radio refuses a command and
/// [`Error::Message`] when the URL field or copies cannot be read.
pub async fn read_url_pages<T: Transport>(radio: &mut Radio<T>) -> Result<UrlState> {
    let mut session = radio.enter_mcp().await?;
    let result = read_url_pages_in_session(&mut session).await;
    finish_session(session, result).await
}

/// Write `payload` to the primary reflector hosts URL field and its three
/// copies in a programming session, and return the original values.
///
/// DV Gateway Mode must be off. The radio restarts when the programming session
/// exits. If exiting programming mode fails after an error, the original error
/// is returned and the radio may need a power cycle.
///
/// # Errors
///
/// Returns [`Error::Radio`] when the radio refuses a command or DV Gateway Mode
/// is not off, and [`Error::Message`] when the URL field or copies cannot be
/// read or verified.
pub async fn write_url_pages<T: Transport>(
    radio: &mut Radio<T>,
    payload: &str,
) -> Result<UrlState> {
    ensure_gateway_off_radio(radio).await?;
    let mut session = radio.enter_mcp().await?;
    let result = write_url_pages_in_session(&mut session, payload).await;
    finish_session(session, result).await
}

/// Restore the original reflector hosts URL field and its three copies in a
/// programming session.
///
/// DV Gateway Mode must be off. The radio restarts when the programming session
/// exits. If exiting programming mode fails after an error, the original error
/// is returned and the radio may need a power cycle.
///
/// # Errors
///
/// Returns [`Error::Radio`] when the radio refuses a command or DV Gateway Mode
/// is not off, and [`Error::Message`] when the URL field or copies cannot be
/// read or verified.
pub async fn restore_url_pages<T: Transport>(
    radio: &mut Radio<T>,
    original_primary_field: &str,
    original_copies: &[String; 3],
) -> Result<()> {
    ensure_gateway_off_radio(radio).await?;
    let mut session = radio.enter_mcp().await?;
    let result =
        restore_url_pages_in_session(&mut session, original_primary_field, original_copies).await;
    finish_session(session, result).await
}

/// Close `connection` and return `result`, or the close error when `result` is
/// `Ok`.
async fn close_after<T: Transport, R>(connection: Radio<T>, result: Result<R>) -> Result<R> {
    let closed = close_transport(connection).await;
    match result {
        Ok(value) => {
            closed?;
            Ok(value)
        }
        Err(error) => {
            drop(closed);
            Err(error)
        }
    }
}

/// Close the transport within [`CLOSE_BUDGET`].
async fn close_transport<T: Transport>(connection: Radio<T>) -> Result<()> {
    tokio::time::timeout(CLOSE_BUDGET, connection.into_transport().close())
        .await
        .map_or_else(
            |_| {
                Err(Error::Message(
                    "timed out closing the radio port".to_owned(),
                ))
            },
            |result| result.map_err(Error::from),
        )
}

/// End the programming session and return `result`, or the exit error when
/// `result` is `Ok`.
///
/// When `result` is an error, an exit error is discarded so the original
/// failure is preserved; the radio may need a power cycle.
async fn finish_session<T: Transport, R>(
    session: McpSession<'_, T>,
    result: Result<R>,
) -> Result<R> {
    match result {
        Ok(value) => {
            session.exit().await?;
            Ok(value)
        }
        Err(error) => {
            drop(session.exit().await);
            Err(error)
        }
    }
}

/// The primary URL page and the three copy pages.
fn url_pages() -> Result<[Page; 4]> {
    let [copy0, copy1, copy2] = url::COPY_PAGE_ADDRESSES;
    Ok([
        url_page(url::PRIMARY_PAGE_ADDRESS, url::PRIMARY_PAGE_LEN)?,
        url_page(copy0, url::COPY_PAGE_LEN)?,
        url_page(copy1, url::COPY_PAGE_LEN)?,
        url_page(copy2, url::COPY_PAGE_LEN)?,
    ])
}

/// Build the page for one URL page address and length.
fn url_page(address: u32, len: usize) -> Result<Page> {
    let address = Address::new(address).map_err(kenwood_tmd750::Error::from)?;
    let page = Page::new(address, len).map_err(kenwood_tmd750::Error::from)?;
    Ok(page)
}

/// Read the primary page and the three copy pages.
async fn read_url_pages_raw<T: Transport>(
    session: &mut McpSession<'_, T>,
) -> Result<([Page; 4], [Vec<u8>; 4])> {
    let pages = url_pages()?;
    let mut data = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for (page, slot) in pages.iter().zip(data.iter_mut()) {
        *slot = session.read_page(*page).await?;
    }
    Ok((pages, data))
}

/// Extract the primary field and the three copy fields from the page bytes.
fn url_state_from_pages(pages: &[Vec<u8>; 4]) -> Result<UrlState> {
    let [primary, copy0, copy1, copy2] = pages;
    Ok(UrlState {
        primary: url::primary_field(primary)?,
        copies: [
            url::copy_field(copy0)?,
            url::copy_field(copy1)?,
            url::copy_field(copy2)?,
        ],
    })
}

/// Build the page replacements for the four URL pages.
fn build_replacements(
    pages: &[Page; 4],
    original: &[Vec<u8>; 4],
    fields: [&str; 4],
) -> Result<Vec<PageReplacement>> {
    let mut replacements = Vec::with_capacity(pages.len());
    for ((page, original), field) in pages.iter().zip(original).zip(fields) {
        let mut replacement = original.clone();
        url::apply_payload_to_page(&mut replacement, field)?;
        let replacement = PageReplacement::new(*page, original, &replacement)
            .map_err(kenwood_tmd750::Error::from)?;
        replacements.push(replacement);
    }
    Ok(replacements)
}

/// Check that every URL page was verified or was already unchanged.
fn verify_replacements(report: &McpCompareExchangeReport, pages: &[Page; 4]) -> Result<()> {
    for page in pages {
        if !report.verified_pages.contains(page) && !report.unchanged_pages.contains(page) {
            return Err(Error::Message(format!(
                "URL page {:#x} was not verified",
                page.address().as_u32()
            )));
        }
    }
    Ok(())
}

/// Read the primary field and the three copy fields in a session.
async fn read_url_pages_in_session<T: Transport>(
    session: &mut McpSession<'_, T>,
) -> Result<UrlState> {
    let (_pages, data) = read_url_pages_raw(session).await?;
    url_state_from_pages(&data)
}

/// Write the payload to all four URL pages in a session.
async fn write_url_pages_in_session<T: Transport>(
    session: &mut McpSession<'_, T>,
    payload: &str,
) -> Result<UrlState> {
    let (pages, original) = read_url_pages_raw(session).await?;
    let state = url_state_from_pages(&original)?;
    let replacements = build_replacements(&pages, &original, [payload; 4])?;
    let report = session
        .compare_exchange_pages(&replacements, |_| Ok(()), |_| {})
        .await?;
    verify_replacements(&report, &pages)?;
    Ok(state)
}

/// Restore the original fields to all four URL pages in a session.
async fn restore_url_pages_in_session<T: Transport>(
    session: &mut McpSession<'_, T>,
    original_primary_field: &str,
    original_copies: &[String; 3],
) -> Result<()> {
    let (pages, original) = read_url_pages_raw(session).await?;
    let [copy0, copy1, copy2] = original_copies;
    let fields = [
        original_primary_field,
        copy0.as_str(),
        copy1.as_str(),
        copy2.as_str(),
    ];
    let replacements = build_replacements(&pages, &original, fields)?;
    let report = session
        .compare_exchange_pages(&replacements, |_| Ok(()), |_| {})
        .await?;
    verify_replacements(&report, &pages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kenwood_tmd750::types::{FirmwareIdentity, RadioModel, RadioType};

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn identity(firmware: &str) -> std::result::Result<Identity, Box<dyn std::error::Error>> {
        Ok(Identity {
            model: RadioModel::TmD750,
            firmware: FirmwareIdentity::new(firmware)?,
            radio_type: RadioType::new("K,2,1")?,
        })
    }

    #[test]
    fn firmware_1_02_and_1_03_are_admitted() -> TestResult {
        for firmware in ["1.02", "1.03"] {
            let identity = identity(firmware)?;
            assert!(
                check_write_target(&identity).is_ok(),
                "{firmware} is admitted"
            );
        }
        Ok(())
    }

    #[test]
    fn firmware_1_00_is_refused() -> TestResult {
        let identity = identity("1.00")?;
        let error = check_write_target(&identity).expect_err("1.00 is refused");
        assert!(
            matches!(&error, Error::UnsupportedRadio(_)),
            "unsupported radio error: {error}"
        );
        assert!(
            error.to_string().contains("1.00"),
            "message names the radio: {error}"
        );
        Ok(())
    }

    #[test]
    fn wrong_radio_type_is_refused() -> TestResult {
        let identity = Identity {
            model: RadioModel::TmD750,
            firmware: FirmwareIdentity::new("1.02")?,
            radio_type: RadioType::new("K,3,1")?,
        };
        let error = check_write_target(&identity).expect_err("wrong radio type is refused");
        assert!(
            matches!(&error, Error::UnsupportedRadio(_)),
            "unsupported radio error: {error}"
        );
        Ok(())
    }

    #[test]
    fn url_pages_have_the_expected_addresses_and_lengths() -> TestResult {
        let pages = url_pages()?;
        let addresses: Vec<u32> = pages.iter().map(|page| page.address().as_u32()).collect();
        assert_eq!(
            addresses,
            vec![0x51900, 0x51a00, 0x51b00, 0x51c00],
            "URL page addresses"
        );
        for page in &pages {
            assert_eq!(page.len(), 256, "URL page length");
        }
        Ok(())
    }

    #[test]
    fn url_state_reads_all_four_fields() -> TestResult {
        let mut pages = [
            vec![0_u8; 256],
            vec![0_u8; 256],
            vec![0_u8; 256],
            vec![0_u8; 256],
        ];
        for (index, page) in pages.iter_mut().enumerate() {
            let field = format!("field-{index}");
            url::apply_payload_to_page(page, &field)?;
        }
        let state = url_state_from_pages(&pages)?;
        assert_eq!(state.primary, "field-0", "primary field");
        assert_eq!(
            state.copies,
            ["field-1", "field-2", "field-3"],
            "copy fields"
        );
        Ok(())
    }

    #[test]
    fn build_replacements_covers_every_page() -> TestResult {
        let pages = url_pages()?;
        let original = [
            vec![0_u8; 256],
            vec![0_u8; 256],
            vec![0_u8; 256],
            vec![0_u8; 256],
        ];
        let replacements = build_replacements(&pages, &original, ["a", "b", "c", "d"])?;
        assert_eq!(replacements.len(), 4, "one replacement per page");
        Ok(())
    }

    #[test]
    fn verify_replacements_reports_a_missing_page() -> TestResult {
        let pages = url_pages()?;
        let report = McpCompareExchangeReport {
            compared_pages: Vec::new(),
            verified_pages: vec![pages[0], pages[1]],
            unchanged_pages: vec![pages[2]],
        };
        let error = verify_replacements(&report, &pages).expect_err("page 4 is missing");
        assert!(
            error.to_string().contains("0x51c00"),
            "missing page address is named: {error}"
        );
        let report = McpCompareExchangeReport {
            compared_pages: Vec::new(),
            verified_pages: vec![pages[0], pages[1]],
            unchanged_pages: vec![pages[2], pages[3]],
        };
        assert!(
            verify_replacements(&report, &pages).is_ok(),
            "all pages verified or unchanged"
        );
        Ok(())
    }
}
