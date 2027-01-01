//! Command channel client and `/p` script generation.
//!
//! The radio's panel shell downloads `/p` from the laptop and sources it. The
//! script loops over `GET /cmd` and `POST /out`, so the laptop can run root
//! commands on the radio one at a time. This module builds that script, parses
//! the exit marker appended to command output, and drives the channel through
//! [`RadioServer`].

use std::time::Duration;

use crate::error::{Error, Result};
use crate::server::RadioServer;

/// Output and exit status of one command run on the radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    /// Combined standard output and standard error of the command.
    pub output: String,
    /// Exit status reported by the exit marker, or `-1` when no marker was found.
    pub exit_code: i32,
}

/// Builds the `/p` command loop script for `base_url` with at most `loop_limit` iterations.
///
/// The script fetches `/cmd` with a 30 second timeout, skips empty responses,
/// stops on `__quit__`, runs the command with `/bin/sh`, appends an
/// `__exit__=<code>` marker, and posts the output to `/out`. It uses
/// `--post-file` when the radio's `wget` supports it and `--post-data`
/// otherwise. The `--post-data` fallback is limited by the shell's argument
/// size and drops NUL bytes; command output should stay below that limit.
///
/// A `sync` before each post stores what the command has changed: the radio cuts
/// the power of the panel whenever it starts again.
///
/// The script runs in a subshell with `umask 077` and a private temporary
/// directory. `loop_limit` must be greater than zero; `base_url` may have a
/// trailing slash. `__quit__` is reserved for ending the loop.
#[must_use]
pub fn command_script(base_url: &str, loop_limit: u32) -> String {
    let base_url = base_url.trim_end_matches('/');
    let base = crate::ssh::shell_quote(base_url);
    format!(
        r#"#!/bin/sh
(
  set +e
  umask 077
  base={base}
  n=0
  dir=$(mktemp -d /tmp/tmd750.XXXXXX 2>/dev/null) || {{ dir=/tmp/tmd750.$$; mkdir -p "$dir"; }}
  cmd="$dir/cmd"
  out="$dir/out"
  trap 'rm -rf "$dir"' 0
  if wget --help 2>&1 | grep -q -- --post-file; then
    post() {{ wget -q -T 30 -O /dev/null --post-file="$out" "$base/out"; }}
  else
    post() {{ wget -q -T 30 -O /dev/null --post-data="$(cat "$out")" "$base/out"; }}
  fi
  while [ "$n" -lt {loop_limit} ]; do
    n=$((n + 1))
    wget -q -T 30 -O "$cmd" "$base/cmd" || {{ sleep 1; continue; }}
    [ -s "$cmd" ] || {{ sleep 1; continue; }}
    if [ "$(cat "$cmd")" = "__quit__" ]; then break; fi
    if /bin/sh "$cmd" > "$out" 2>&1; then rc=0; else rc=$?; fi
    printf '\n__exit__=%s\n' "$rc" >> "$out"
    sync
    post || post || true
  done
  exit 0
)
"#
    )
}

/// Splits a trailing `__exit__=<code>` marker line from command output.
///
/// Returns the output before the marker and `Some(code)` when the last line is
/// a valid marker. When the marker is missing or malformed, returns the raw
/// input unchanged and `None`. A trailing carriage return on the marker line
/// is accepted.
#[must_use]
pub fn parse_exit_marker(raw: &str) -> (String, Option<i32>) {
    let trimmed = raw.trim_end_matches('\n');
    let (before, last) = match trimmed.rsplit_once('\n') {
        Some((before, last)) => (before, last),
        None => ("", trimmed),
    };
    let last = last.strip_suffix('\r').unwrap_or(last);
    let Some(code) = last
        .strip_prefix("__exit__=")
        .and_then(|value| value.parse::<i32>().ok())
    else {
        return (raw.to_owned(), None);
    };
    (before.to_owned(), Some(code))
}

/// Runs one command on the radio and returns its output and exit status.
///
/// The command is sent through the `/cmd` channel and the result arrives when
/// the radio posts to `/out`. An empty command or the reserved `__quit__`
/// command is rejected by the server.
///
/// # Errors
///
/// Returns the errors of [`RadioServer::send_command`].
pub fn run(server: &RadioServer, command: &str, timeout: Duration) -> Result<CommandResult> {
    server.send_command(command, timeout)
}

/// Runs one command on the radio and returns its output, failing on a non-zero exit status.
///
/// A missing exit marker counts as a failure with exit code `-1`.
///
/// # Errors
///
/// Returns the errors of [`RadioServer::send_command`], and [`Error::Command`]
/// when the exit status is non-zero or the marker is missing.
pub fn run_checked(server: &RadioServer, command: &str, timeout: Duration) -> Result<String> {
    let result = run(server, command, timeout)?;
    if result.exit_code != 0 {
        return Err(Error::Command {
            command: command.to_owned(),
            output: result.output,
            exit_code: result.exit_code,
        });
    }
    Ok(result.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_script_embeds_base_url_and_limit() {
        let script = command_script("http://198.51.100.15:8000", 300);
        assert!(
            script.starts_with("#!/bin/sh\n"),
            "script must start with the shebang: {script}"
        );
        assert!(
            script.contains("base=http://198.51.100.15:8000\n"),
            "script must embed the base URL: {script}"
        );
        assert!(
            script.contains("while [ \"$n\" -lt 300 ]; do\n"),
            "script must embed the loop limit: {script}"
        );
        assert!(
            script.contains("wget -q -T 30 -O \"$cmd\" \"$base/cmd\" || { sleep 1; continue; }\n"),
            "script must fetch /cmd with a timeout: {script}"
        );
        assert!(
            script.contains("[ -s \"$cmd\" ] || { sleep 1; continue; }\n"),
            "script must skip empty command responses: {script}"
        );
        assert!(
            script.contains("if [ \"$(cat \"$cmd\")\" = \"__quit__\" ]; then break; fi\n"),
            "script must stop on __quit__: {script}"
        );
        assert!(
            script.contains("if /bin/sh \"$cmd\" > \"$out\" 2>&1; then rc=0; else rc=$?; fi\n"),
            "script must run the command with /bin/sh: {script}"
        );
        assert!(
            script.contains("printf '\\n__exit__=%s\\n' \"$rc\" >> \"$out\"\n"),
            "script must append the exit marker: {script}"
        );
        assert!(
            script.contains(
                "post() { wget -q -T 30 -O /dev/null --post-file=\"$out\" \"$base/out\"; }\n"
            ),
            "script must use --post-file when supported: {script}"
        );
        assert!(
            script.contains(
                "post() { wget -q -T 30 -O /dev/null --post-data=\"$(cat \"$out\")\" \"$base/out\"; }\n"
            ),
            "script must fall back to --post-data: {script}"
        );
        assert!(
            script.contains("post || post || true\n"),
            "script must retry a failed post: {script}"
        );
        assert!(
            script.ends_with(")\n"),
            "script must close the subshell: {script}"
        );
    }

    #[test]
    fn command_script_respects_custom_limit() {
        let script = command_script("http://10.0.0.2:8080", 7);
        assert!(
            script.contains("while [ \"$n\" -lt 7 ]; do\n"),
            "script must use the requested loop limit: {script}"
        );
        assert!(
            !script.contains("-lt 300"),
            "script must not keep the default loop limit: {script}"
        );
    }

    #[test]
    fn command_script_quotes_base_url_and_trims_trailing_slash() {
        let script = command_script("http://example.test/a b/", 1);
        assert!(
            script.contains("base='http://example.test/a b'\n"),
            "base URL is shell-quoted and trimmed: {script}"
        );
        assert!(
            script.contains("\"$base/cmd\""),
            "requests use the trimmed base URL: {script}"
        );
    }

    #[test]
    fn parse_exit_marker_extracts_output_and_code() {
        let (output, code) = parse_exit_marker("uid=0(root)\n\n__exit__=0\n");
        assert_eq!(
            output, "uid=0(root)\n",
            "output must keep its trailing newline"
        );
        assert_eq!(code, Some(0), "exit code must be parsed");
    }

    #[test]
    fn parse_exit_marker_handles_empty_output() {
        let (output, code) = parse_exit_marker("\n__exit__=0\n");
        assert_eq!(output, "", "empty output must stay empty");
        assert_eq!(code, Some(0), "exit code must be parsed");
    }

    #[test]
    fn parse_exit_marker_handles_nonzero_and_negative_codes() {
        let (output, code) = parse_exit_marker("failed\n\n__exit__=3\n");
        assert_eq!(output, "failed\n", "output must be kept");
        assert_eq!(code, Some(3), "non-zero exit code must be parsed");

        let (output, code) = parse_exit_marker("killed\n\n__exit__=-1\n");
        assert_eq!(output, "killed\n", "output must be kept");
        assert_eq!(code, Some(-1), "negative exit code must be parsed");
    }

    #[test]
    fn parse_exit_marker_handles_output_without_trailing_newline() {
        let (output, code) = parse_exit_marker("partial\n__exit__=2\n");
        assert_eq!(output, "partial", "output must not gain a newline");
        assert_eq!(code, Some(2), "exit code must be parsed");
    }

    #[test]
    fn parse_exit_marker_handles_marker_only() {
        let (output, code) = parse_exit_marker("__exit__=0\n");
        assert_eq!(output, "", "marker-only body must yield empty output");
        assert_eq!(code, Some(0), "exit code must be parsed");
    }

    #[test]
    fn parse_exit_marker_keeps_raw_when_marker_missing() {
        let raw = "plain output\n";
        let (output, code) = parse_exit_marker(raw);
        assert_eq!(output, raw, "missing marker must return the raw body");
        assert_eq!(code, None, "missing marker must yield no code");
    }

    #[test]
    fn parse_exit_marker_keeps_raw_when_marker_malformed() {
        let raw = "output\n\n__exit__=abc\n";
        let (output, code) = parse_exit_marker(raw);
        assert_eq!(output, raw, "malformed marker must return the raw body");
        assert_eq!(code, None, "malformed marker must yield no code");

        let raw = "output\n\n__exit__=\n";
        let (output, code) = parse_exit_marker(raw);
        assert_eq!(output, raw, "empty marker value must return the raw body");
        assert_eq!(code, None, "empty marker value must yield no code");
    }

    #[test]
    fn parse_exit_marker_ignores_marker_text_inside_output() {
        let raw = "__exit__=0\nmore output\n\n__exit__=5\n";
        let (output, code) = parse_exit_marker(raw);
        assert_eq!(
            output, "__exit__=0\nmore output\n",
            "only the trailing marker must be stripped"
        );
        assert_eq!(code, Some(5), "trailing exit code must be parsed");
    }

    #[test]
    fn parse_exit_marker_handles_crlf_and_extra_newlines() {
        let (output, code) = parse_exit_marker("hello\n__exit__=0\r\n");
        assert_eq!(output, "hello", "CRLF marker is stripped");
        assert_eq!(code, Some(0), "CRLF marker code is parsed");

        let (output, code) = parse_exit_marker("hello\n__exit__=0\n\n");
        assert_eq!(output, "hello", "trailing blank lines are stripped");
        assert_eq!(code, Some(0), "marker before blank lines is parsed");
    }

    #[test]
    fn parse_exit_marker_handles_empty_and_overflow() {
        let (output, code) = parse_exit_marker("");
        assert_eq!(output, "", "empty body stays empty");
        assert_eq!(code, None, "empty body has no code");

        let (output, code) = parse_exit_marker("x\n__exit__=999999999999999999999\n");
        assert_eq!(
            output, "x\n__exit__=999999999999999999999\n",
            "overflow keeps raw"
        );
        assert_eq!(code, None, "overflow is not a code");
    }

    #[cfg(unix)]
    #[test]
    fn command_script_runs_and_posts_with_post_data_fallback() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt as _;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("wget");
        fs::write(
            &fake,
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  *--help*) printf '%s\n' "--post-data"; exit 0 ;;
  *"/cmd"*)
    count=0
    [ -f "$FAKE_COUNT" ] && count=$(cat "$FAKE_COUNT")
    count=$((count + 1))
    printf '%s' "$count" > "$FAKE_COUNT"
    out=""
    prev=""
    for arg in "$@"; do
      [ "$prev" = "-O" ] && out="$arg"
      prev="$arg"
    done
    if [ "$count" -eq 1 ]; then printf '%s\n' "echo hi" > "$out"; else printf '%s\n' "__quit__" > "$out"; fi
    exit 0 ;;
  *"/out"*) exit 0 ;;
esac
exit 0
"#,
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let script_path = dir.path().join("p");
        fs::write(&script_path, command_script("http://127.0.0.1:1", 5)).unwrap();
        let log = dir.path().join("log");
        let count = dir.path().join("count");
        let path = format!(
            "{}:{}",
            dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let status = Command::new("sh")
            .arg(&script_path)
            .env("PATH", path)
            .env("FAKE_LOG", &log)
            .env("FAKE_COUNT", &count)
            .status()
            .unwrap();
        assert!(status.success(), "script should exit successfully");
        let log = fs::read_to_string(&log).unwrap();
        assert!(
            log.contains("--post-data="),
            "fallback post should be used: {log}"
        );
        assert!(
            log.contains("__exit__=0"),
            "command output and marker should be posted: {log}"
        );
    }
}
