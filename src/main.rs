//! The `tmd750-linux` command.
//!
//! Parses the command line, takes over the signals that end a program, builds a
//! single-threaded tokio runtime with the I/O and time drivers and runs
//! [`tmd750_linux::cli::run`]. The exit code is 0 for success, 1 for a failure
//! or an install with something left to do, 2 for a wrong command line, and 128
//! plus the number of the signal after one.

use clap::Parser as _;
use cli_console::{Exit, aeprintln, finish};
use tmd750_linux::Stop;
use tmd750_linux::cli::{Cli, run};

// These packages do their work in the library. Naming them here satisfies the
// `unused_crate_dependencies` lint for the binary target.
use kenwood_tmd750 as _;
use rand_core as _;
use serde as _;
use serde_json as _;
use sha2 as _;
use ssh_key as _;
use thiserror as _;
use time as _;
use tiny_http as _;
use tmd750_panel as _;
use toml as _;

// The dev-dependencies are used by integration tests; the binary's own unit
// test target sees them too and must name them.
#[cfg(test)]
use kenwood_transport as _;
#[cfg(test)]
use tempfile as _;
#[cfg(test)]
use tmd750_emu as _;
#[cfg(test)]
use tmd750_fw as _;

/// Run the command line and return the exit code.
fn main() -> Exit {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = error.exit_code();
            if let Err(print_error) = error.print() {
                aeprintln!("Error: could not print the command line message: {print_error}");
                return Exit::Failure;
            }
            return if code == 0 {
                Exit::Success
            } else {
                Exit::Usage
            };
        }
    };
    let stop = match Stop::on_signals() {
        Ok(stop) => stop,
        Err(error) => {
            aeprintln!("Error: could not listen for signals: {error}");
            return Exit::Failure;
        }
    };
    let runtime = match build_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            aeprintln!("Error: could not start the async runtime: {error}");
            return Exit::Failure;
        }
    };
    let exit = finish(runtime.block_on(run(cli, &stop)));
    if let Some(text) = stop.left_to_do() {
        aeprintln!("{text}");
    }
    exit
}

/// Build the single-threaded runtime used by the command.
fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn runtime_enables_io_and_time_drivers() {
        let runtime = build_runtime().unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            drop(listener);
            tokio::time::sleep(Duration::from_millis(1)).await;
        });
    }
}
