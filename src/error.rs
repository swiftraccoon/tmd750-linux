//! Error and result types for the crate.
//!
//! [`Error`] collects the failures of the command, the radio, the SSH key, the
//! bundle, the state files, the local HTTP server and the configuration. Every
//! fallible public function returns [`Result`].

use std::path::PathBuf;

/// The error type of the crate.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// An I/O operation failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A file operation failed, with the path and action.
    #[error("{action} {}: {source}", path.display())]
    IoPath {
        /// The action that failed, for example `could not read`.
        action: String,
        /// The path of the file or directory.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// JSON could not be read or written.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// JSON could not be read or written, with the path and action.
    #[error("{action} {}: {source}", path.display())]
    JsonPath {
        /// The action that failed, for example `could not parse`.
        action: String,
        /// The path of the JSON file.
        path: PathBuf,
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
    /// TOML could not be read.
    #[error(transparent)]
    Toml(#[from] Box<toml::de::Error>),
    /// TOML could not be read, with the path and action.
    #[error("{action} {}: {source}", path.display())]
    TomlPath {
        /// The action that failed, for example `could not parse`.
        action: String,
        /// The path of the TOML file.
        path: PathBuf,
        /// The underlying TOML error.
        #[source]
        source: Box<toml::de::Error>,
    },
    /// TOML could not be written.
    #[error(transparent)]
    TomlSerialize(#[from] toml::ser::Error),
    /// A call to the radio failed. The message says whether anything was written,
    /// where the backup is and what to do next.
    #[error(transparent)]
    Radio(#[from] kenwood_tmd750::TmD750Error),
    /// No TM-D750 was found on USB, or the port is not one of a TM-D750.
    #[error(transparent)]
    Find(#[from] kenwood_tmd750::tm_d750::FindError),
    /// The radio needs something that only the user can decide. Nothing was
    /// written.
    #[error("the radio is not ready for install, and nothing was written:\n- {}", blockers.join("\n- "))]
    NotReady {
        /// What to do before the next install, one line each.
        blockers: Vec<String>,
    },
    /// The settings that the radio holds could not be read.
    #[error(transparent)]
    Settings(#[from] kenwood_tmd750::settings::SettingsError),
    /// The Wi-Fi networks of the radio could not be read or stored.
    #[error(transparent)]
    Networks(#[from] kenwood_tmd750::memory::AccessPointError),
    /// The changes to the settings do not go together.
    #[error(transparent)]
    Changes(#[from] kenwood_tmd750::settings::PlanError),
    /// A setting does not accept a value.
    #[error(transparent)]
    Value(#[from] kenwood_tmd750::settings::InvalidValue),
    /// An SSH key could not be parsed or encoded.
    #[error(transparent)]
    SshKey(#[from] ssh_key::Error),
    /// A general message.
    #[error("{0}")]
    Message(String),
    /// A command run on the radio failed.
    #[error("{}", command_message(command, *exit_code, output))]
    Command {
        /// The command that ran.
        command: String,
        /// The output of the command.
        output: String,
        /// The exit code of the command, or `-1` when no marker was found.
        exit_code: i32,
    },
    /// An SSH operation failed.
    #[error("{0}")]
    Ssh(String),
    /// An SSH command failed.
    #[error("{}", ssh_command_message(target, command, *exit_code, output))]
    SshCommand {
        /// The SSH target, for example `root@192.168.1.42`.
        target: String,
        /// The command that ran.
        command: String,
        /// The exit code, or `None` when the process ended by signal.
        exit_code: Option<i32>,
        /// The combined output of the command.
        output: String,
    },
    /// An SSH key file operation or validation failed.
    #[error("{0}")]
    Key(String),
    /// The embedded bundle is invalid or incomplete.
    #[error("{0}")]
    Bundle(String),
    /// The embedded bundle manifest is invalid JSON.
    #[error("invalid bundle manifest: {source}")]
    BundleJson {
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
    /// The installer state is invalid or cannot be used.
    #[error("{0}")]
    State(String),
    /// The configuration is invalid.
    #[error("{0}")]
    Config(String),
    /// The local HTTP server failed.
    #[error("{0}")]
    Server(String),
    /// A URL payload or field is invalid.
    #[error("{0}")]
    Url(String),
    /// An overlay file or edit is invalid.
    #[error("{0}")]
    Overlay(String),
}

/// The result type of the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<toml::de::Error> for Error {
    fn from(error: toml::de::Error) -> Self {
        Self::Toml(Box::new(error))
    }
}

/// Format a command failure with bounded, single-line text.
fn command_message(command: &str, exit_code: i32, output: &str) -> String {
    let mut message = format!(
        "`{}` failed with exit code {exit_code}",
        display_text(command, 200)
    );
    if !output.is_empty() {
        message.push_str(": ");
        message.push_str(&display_text(output, 512));
    }
    message
}

/// Format an SSH command failure with the target and bounded output.
fn ssh_command_message(
    target: &str,
    command: &str,
    exit_code: Option<i32>,
    output: &str,
) -> String {
    let code = exit_code.map_or_else(|| "signal".to_owned(), |code| code.to_string());
    let mut message = format!(
        "`{}` failed on {target} with exit code {code}",
        display_text(command, 200)
    );
    if !output.is_empty() {
        message.push_str(": ");
        message.push_str(&display_text(output, 512));
    }
    message
}

/// Sanitize control characters and truncate text for error messages.
fn display_text(text: &str, max_chars: usize) -> String {
    let mut output = String::new();
    let mut truncated = false;
    for (count, character) in text.chars().enumerate() {
        if count >= max_chars {
            truncated = true;
            break;
        }
        match character {
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            other if other.is_control() => output.push('?'),
            other => output.push(other),
        }
    }
    if truncated {
        output.push_str("...");
    }
    output
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::*;

    #[test]
    fn command_message_truncates_and_sanitizes() {
        let long = "x".repeat(600);
        let message = command_message("echo\nhi", 2, &long);
        assert!(
            message.contains("echo\\nhi"),
            "command is one line: {message}"
        );
        assert!(message.ends_with("..."), "output is truncated: {message}");
        assert!(message.len() < 600, "message is bounded: {}", message.len());
    }

    #[test]
    fn command_message_omits_empty_output() {
        let message = command_message("false", 1, "");
        assert_eq!(
            message, "`false` failed with exit code 1",
            "empty output has no colon"
        );
    }

    #[test]
    fn ssh_command_message_includes_target_and_command() {
        let message =
            ssh_command_message("root@192.168.1.42", "id", Some(255), "Permission denied\n");
        assert!(
            message.contains("root@192.168.1.42"),
            "target is named: {message}"
        );
        assert!(message.contains("`id`"), "command is named: {message}");
        assert!(
            message.contains("exit code 255"),
            "exit code is named: {message}"
        );
        assert!(
            message.contains("Permission denied\\n"),
            "output is sanitized: {message}"
        );
    }

    #[test]
    fn io_path_preserves_source() {
        let error = Error::IoPath {
            action: "could not read".to_owned(),
            path: PathBuf::from("/tmp/x"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        };
        let text = error.to_string();
        assert!(
            text.contains("could not read /tmp/x"),
            "path context: {text}"
        );
        assert!(error.source().is_some(), "source is preserved");
    }
}
