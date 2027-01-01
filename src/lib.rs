//! Persistent SSH access to the Linux system in the Kenwood TM-D750 operation
//! panel.
//!
//! The crate implements the installer behind the `tmd750-linux` command. It
//! stores a temporary reflector hosts URL in the radio over USB, serves a
//! Dropbear bundle and a root command channel over HTTP, installs Dropbear and
//! an SSH key on the persistent p19 overlay, restores the URL, and verifies SSH
//! access before and after a reboot. The library `kenwood-tmd750` reads and
//! writes the radio.
//!
//! Firmware 1.02 and 1.03 are supported. The repository contains no firmware
//! image and no firmware key.
//!
//! # Modules
//!
//! | Module | Purpose |
//! |---|---|
//! | [`bundle`] | Embedded Dropbear bundle, manifest and SHA-256 checksums |
//! | [`cli`] | Command-line arguments, overrides and dispatch |
//! | [`config`] | Configuration file, defaults and overrides |
//! | [`error`] | Error and result types |
//! | [`install`](mod@install) | Install, status, uninstall and URL restore flows |
//! | [`key`] | SSH key loading and generation |
//! | [`overlay`] | p19 overlay paths, files and edits |
//! | [`plan`] | The radio settings and the Wi-Fi network that an install needs |
//! | [`radio`] | The programming sessions: check, prepare, restore and read |
//! | [`server`] | Local HTTP server for the radio |
//! | [`shell`] | Root command channel over HTTP |
//! | [`ssh`] | SSH commands, verification and address discovery |
//! | [`state`] | Installer state and backup records |
//! | [`stop`] | Ending a command early, for example with Ctrl-C |
//! | [`url`] | Reflector URL payload, and where the radio keeps the URL |
//!
//! # Quick start
//!
//! ```text
//! tmd750-linux install
//! ```
//!
//! The command prints the private key path, the radio's address and the exact
//! `ssh` command to log in as root.
//!
//! # Library use
//!
//! The public flows are `async` and require a Tokio runtime with the I/O and
//! time drivers enabled. [`main`](crate::cli::run) owns the runtime for the
//! command; library callers supply their own, and a [`Stop`] with which another
//! thread can end a flow early.
//!
//! ```no_run
//! use tmd750_linux::{Config, Stop, install};
//!
//! # async fn example() -> Result<(), tmd750_linux::Error> {
//! let loaded = Config::load(None)?;
//! let resolved = loaded.config.resolve(loaded.path)?;
//! let report = install(&resolved, &Stop::default()).await?;
//! println!("{}", report.ssh_command);
//! # Ok(())
//! # }
//! ```
//!
//! # Features
//!
//! * `emulator` enables `tmd750-emu/unicorn` for the ignored emulator tests.

// The dev-dependencies are used by integration tests and emulator tests; the
// library's own unit test target sees them too and must name them.
#[cfg(test)]
use tmd750_emu as _;
#[cfg(test)]
use tmd750_fw as _;

pub mod bundle;
pub mod cli;
pub mod config;
pub mod error;
pub mod install;
pub mod key;
pub mod overlay;
pub mod plan;
pub mod radio;
pub mod server;
pub mod shell;
pub mod ssh;
pub mod state;
pub mod stop;
pub mod url;

pub use config::{
    Config, ConfigOverrides, HostKeyMode, LoadedConfig, ResolvedConfig, WlanSecurity,
};
pub use error::{Error, Result};
pub use install::{
    InstallReport, RestoreReport, StatusReport, UninstallReport, check, install, restore_url,
    status, uninstall,
};
pub use stop::Stop;
