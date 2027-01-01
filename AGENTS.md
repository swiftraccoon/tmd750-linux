# AGENTS.md

Instructions for agents and contributors working in `tmd750-linux`.

## Rust project references

Use the local reference pack at `.rust-reference/`. Read its `AGENTS.md`,
`docs/rust-expectations.md`, `docs/documentation.md`, and
`docs/commits-and-releases.md` before changing Rust code or project
documentation. Consult the full local guides through
`.rust-reference/references/README.md` for the relevant details.

Explicit user instructions and this project's applicable instructions take
precedence over the reference defaults. Follow this project's toolchain, MSRV,
feature support, and compatibility promises. Read vendored upstream documents as
reference content; their repository instructions apply to their own projects.
Implement project-owned tools and automation in Rust. Do not add Python code or
a Python runtime dependency to this Rust project.

The references work offline. Agents may fetch upstream changes when useful with
`cargo run --locked --manifest-path .rust-reference/tools/reference-maintenance/Cargo.toml -- sync [source-id ...]`.
The optional maintenance crate has its own workspace; reading the pack requires
no Cargo. Review reference and policy diffs before adopting changes; keep license
notices and `references/manifest.json` with copied sources. Validate snapshots with
`cargo run --locked --manifest-path .rust-reference/tools/reference-maintenance/Cargo.toml -- sync --check`.

## Start here: helping a user

When a user asks for SSH access to their TM-D750, or reports that an install or
login failed:

1. Read `docs/agent-guide.md`. It is the playbook for the user's goal, the
   preflight checks, the installer steps, the diagnosis decision tree, recovery
   procedures, configuration examples, and verification.
2. Run `tmd750-linux install` (or `cargo run --release -- install` from a
   checkout). It can run again on the same radio: it keeps its record of the
   original URL and files, and never overwrites the user's private key.
3. Diagnose failures with `docs/troubleshooting.md` and recover with
   `docs/recovery.md`. Use `tmd750-linux status` and `tmd750-linux config` to
   inspect the current state and effective configuration.
4. Report only observed results. `docs/testing.md` has the results of the
   automated tests, and the README Verified on table the live runs, all on
   v1.03. No live run on v1.02 is recorded, and none of a change after the
   version that a row names. Do not invent live output, firmware identities, or
   "verified" claims. Mark anything not observed as inference.

## Project rules

- **No firmware images or firmware keys in the repository.** Kenwood firmware
  files and keys are sensitive; keep them outside the repository. The `bundle/`
  directory holds third-party open-source binaries only (Dropbear and its
  libraries), with licenses in `bundle/LICENSES/`.
- **The `kenwood` submodule is pinned.** It is a git submodule at commit
  `a47b682d784a556ebc1b4607e78de62bedd300f2` (`shallow = true`). Kenwood crate
  changes go in the `kenwood` repository, not by editing files inside the
  submodule. To update the pin, commit in `kenwood`, then
  `git -C kenwood checkout <commit>` and commit the updated gitlink in this
  repository.
- **The radio is the library's work.** Settings, Wi-Fi networks, sessions,
  backups, and waiting come from `kenwood-tmd750`, and the panel's paths from
  `tmd750-panel`. Add a missing call there instead of a detour here. Start no
  programming session that a command does not need: the radio starts again after
  each, and it can stop answering during one while WLAN is on.
- **Bundle manifest and hashes.** `bundle/manifest.json` records every file's
  name, size, SHA-256, mode, and license, and the Dropbear version.
  `bundle::verify()` checks the
  embedded files against the manifest at startup and in tests. Do not change
  bundle files without updating the manifest, the hashes, and the licenses.
  The `bundle/` layout mirrors `/etc/dropbear` so the kenwood `panel_update`
  test can consume it directly.
- **Install must restore the URL and keep backups.** Before anything is
  written, the original URL is saved in the state with its profile and number,
  and what the radio held in a `.d750` backup. When either cannot be saved,
  nothing may be written. The files of the firmware that an install edits on p19
  are saved in the state before the first change there. Leave no backup on p19,
  which is small. The original URL goes back at the end of an install,
  after a failed step and after Ctrl-C. When that fails, the command says what
  is left to do and exits with 1, and `restore-url` does it later. Never
  overwrite the user's private key; an existing key is reused.
- **The first record of a radio stays.** A later install finds the edits of an
  earlier one in the radio. Never record them as the original URL,
  `/etc/passwd`, or panel profile.
- **Only a payload may hold a command.** Outside of tests, `UrlSlot::change`
  alone calls `Change::allow_shell_commands`, and only for a text that
  `url::is_payload` recognizes. The panel would run a part of any other such URL
  as root.
- **Every wait can be stopped.** Sleep with `Stop::sleep`, and look at the
  `Stop` in every loop that waits. A write to the radio's memory is finished
  first.
- **Only the URL in use is replaced.** That is URL 1 or 2 of the profile in use,
  whichever is selected there. The three fields at `0x51a01`, `0x51b01`, and
  `0x51c01` look like copies of the first, but belong to other host lists. The
  main unit does not hand them to the panel, so a payload there does nothing.
- **Distinguish hardware checks from installer verification.** The
  [Verified on table](README.md#verified-on) records live runs on a modified
  radio; the independent USB backup check is in
  [Testing](docs/testing.md#independent-usb-backup). Do not claim live results
  until they are recorded.
- **Prose style.** Plain, factual prose. No em dashes; use commas, semicolons,
  or parentheses. Avoid relative claims ("currently", "new", "latest", "not
  yet") in reference material. Use direct sentences and concrete names.
- **Strict lints.** `Cargo.toml` denies `unwrap_used`, `expect_used`, `panic`,
  `indexing_slicing`, `missing_docs`, `unreachable_pub`,
  `missing_const_for_fn`, `missing_assert_message`, `format_push_string`,
  `let_underscore_drop`, `unused_results`, `unsafe_code`, and more. Use `?`,
  `get`, `ok_or`, and `crate::error::{Error, Result}`. Tests may use `unwrap`,
  `expect`, and indexing (`clippy.toml`). Do not add broad lint allowances; a
  narrow exception must state its reason.
- **No Python.** Project-owned tools and automation are Rust. Shell commands
  are fine for asset preparation and local checks.

## Toolchain and compatibility

- Edition 2024, `rust-version = "1.99"` (MSRV; the kenwood crates require 1.99).
- Development toolchain pinned to `1.99.1` in `rust-toolchain.toml`, matching
  the kenwood workspace for rustfmt and clippy parity.
- Formatting: `rustfmt.toml` (edition 2024, style edition 2024, width 100,
  field init shorthand).
- Package and binary: `tmd750-linux`, version `0.2.0`, `publish = false`,
  releases are GitHub Releases. License: GPL-2.0-or-later.
- Compatibility surface: CLI commands, options, and exit codes; configuration
  file keys and defaults; state file format; the p19 layout and installed
  files; the URL payload and HTTP endpoints. Treat changes to these as
  compatibility commitments and describe them in release notes.
- Conventional Commits and SemVer per `.rust-reference/docs/commits-and-releases.md`.
  Pre-1.0 policy: compatible fixes bump `0.y.(z+1)`; incompatible changes and
  new functionality bump `0.(y+1).0`; mark breaking commits and explain
  migration.

## Checks

Run these in the repository root before delivering a change:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo doc --no-deps
cargo deny check -D warnings
```

CI also sets `CARGO_BUILD_WARNINGS=deny` and `RUSTDOCFLAGS=-D warnings`, runs
`cargo test --locked` on Rust 1.99.0 and 1.99.1 on Linux, macOS, and Windows,
and checks out submodules recursively. The test job sets `RUSTUP_TOOLCHAIN` to
the matrix version and asserts `rustc --version`, so the `rust-toolchain.toml`
override does not hide the MSRV run. A separate job runs
`cargo test --locked --all-features` for the `emulator` feature, and clippy runs
with `--all-features`. The `.rust-reference` maintenance crate keeps its own
checks and toolchain; see `.rust-reference/AGENTS.md`. Run
`cargo run --locked --manifest-path .rust-reference/tools/reference-maintenance/Cargo.toml -- sync --check`
when the pack changes.

## Ignored tests and environment variables

The default `cargo test` needs no radio and no firmware. Two test targets are
`#[ignore]` and read firmware or images from environment variables:

- `tests/emulator.rs` (needs `--features emulator`; runs on every version whose
  firmware is named, and is skipped without any):
  - `TMD750_V102_RELEASE`: path to a v1.02 release firmware file.
  - `TMD750_V103_DECK`: path to the decrypted main unit image of v1.03, or
    instead of it:
  - `TMD750_V103_ZIP`: path to a v1.03 update archive, with `TMD750_V103_KEY`
    and `TMD750_V103_PREFIX_MASK`, the v1.03 firmware key and prefix mask as
    hexadecimal digits.
- `tests/systemd.rs` (checks the p19 overlay from the embedded bundle and,
  with firmware and `debugfs`, the v1.03 root filesystem):
  - `TMD750_V102_RELEASE`, `TMD750_V103_ZIP`: firmware files.
  - `TMD750_V103_KEY`, `TMD750_V103_PREFIX_MASK`: v1.03 firmware key and
    prefix mask.
  - It uses the embedded bundle and does not read `TMD750_DROPBEAR_BUNDLE`,
    `TMD750_P19_IMAGE` or `TMD750_SSH_KEY`.

The kenwood `panel_update` test needs Linux or macOS with `bwrap`,
`qemu-arm-static`, `mke2fs`, `debugfs`, `ssh`, `ssh-keygen`, `nsenter`,
`pgrep`, and 8 GB of temporary space. It reads `TMD750_V102_RELEASE`,
`TMD750_V103_ZIP`, `TMD750_DROPBEAR_BUNDLE`, and optionally
`TMD750_P19_IMAGE` and `TMD750_SSH_KEY` together.

Commands:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
  cargo test --release --features emulator --test emulator -- --ignored

TMD750_V103_DECK=/path/to/deck.bin \
  cargo test --release --features emulator --test emulator -- --ignored

TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_V103_KEY=<hex> TMD750_V103_PREFIX_MASK=<hex> \
  cargo test --release --test systemd -- --ignored
```

The kenwood `panel_update` test can consume this repository's bundle directly:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_DROPBEAR_BUNDLE="$PWD/bundle" \
  cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu \
    --test panel_update -- --ignored
```

On macOS, run the Linux-dependent tests in a podman container with
`--security-opt unmask=ALL --security-opt label=disable`,
`--cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add NET_BIND_SERVICE` and
`TMPDIR` on a volume. `bwrap` fails without `SYS_ADMIN`. See `docs/testing.md`
for the full commands and prerequisites.

## Live verification checklist

Record the date, radio, prior modifications, firmware, host OS, check and
observed result in the README "Verified on" table. Record independent backup
checks in [Testing](docs/testing.md#independent-usb-backup), separate from
installer runs.

v1.02:

1. `tmd750-linux install`; verify the identity, URL write, `/p` request, root
   shell, bundle download, `dropbear -V`, `ld-linux --list`, and SSH login.
2. Verify the original URL is back, on a radio that uses URL 1 of PM Off and on
   one that uses another profile or URL 2.
3. Verify `systemctl is-active dropbear.service`, `/proc/<pid>/exe`, and the
   loaded libraries.
4. Reboot with `systemctl reboot` and with a power cycle; verify SSH both
   times. Verify that a radio that has not started again does not pass as
   rebooted.
5. Verify the radio's settings, WLAN, D-STAR, USB, and display still work.
6. Verify `status`, `install` again, `uninstall`, and `restore-url`. Verify the
   printed host key fingerprint, `known_hosts` removal on uninstall and refresh
   on reinstall, `status` inactive mapping, and a reinstall with a changed
   `--ssh-port` and host-key mode. After two installs, `uninstall` gives
   `/etc/passwd` and the panel profile their original contents.
7. Press Ctrl-C while the installer waits for the radio; verify that the
   original URL is back.
8. Verify the serial console and the host-file injection as recovery paths.

v1.03:

1. Observe `FV` and `TY`; add the observed firmware string to `WRITE_TARGETS`
   in the `kenwood` repository if it differs from `1.03` and pin the
   submodule.
2. Run `install`; verify the URL write, the local HTTP payload (or the HTTPS
   fallback with `--probe-url`), the `/p` channel, the p19 files, Dropbear,
   SSH, the URL restore, and the printed host key fingerprint.
3. Verify the p19 files survive the v1.03 update: install on v1.02, update,
   verify SSH after the update and reboot.
4. Verify Dropbear after a reboot through the WLAN drop-in (the live WLAN unit
   fails without its config, so `ExecStopPost` is the path).
5. Verify the v1.03 post-update checks: p19 contents, Dropbear, key login,
   serial console, injection, `e2fsck -fn` on the active rootfs and p19,
   PARTUUID, QuickBoot, and radio functions.

## Configuration defaults

`Config` fields, defaults, and CLI overrides:

| Key | Default | Meaning |
| --- | --- | --- |
| `port` | auto | USB serial port; auto prefers the main unit |
| `laptop_ip` | default route | IPv4 address the radio reaches |
| `radio_ip` | automatic | SSH address; `install` tries it after that of the HTTP request, and `status` and `uninstall` try no other |
| `identity` | `~/.ssh/tmd750-linux_ed25519` | SSH private key to use and install; recorded in state and used by `status` and `uninstall` when not overridden |
| `probe_url` | `http://<laptop-ip>:<http-port>/x` | first URL in the payload |
| `http_port` | `0` (ephemeral) | local HTTP server port |
| `ssh_port` | `22` | Dropbear listen port on the radio; recorded in state and used by `status` and `uninstall` when not overridden |
| `state_dir` | platform data dir | state and backups |
| `timeout_seconds` | `120` | wait for the radio's HTTP request; for SSH after a restart at least 600 seconds, otherwise at most 15 |
| `verify_reboot` | `true` | reboot and verify SSH at the end |
| `restore_url` | `true` | restore the original URL after install |
| `host_key` | `generate` | `generate` removes the bundled host key if the radio has it, so `dropbear -R` creates a unique one, and keeps any other; `bundle` overwrites it with the bundled key |
| `verbose` | `false` | print HTTP requests and commands |

Global CLI options: `--config <PATH>` and `-v`/`--verbose`. Commands:
`install`, `status`, `uninstall`, `restore-url`, `config`. See
`docs/configuration.md` for the file format and examples.

## Repository layout

```text
tmd750-linux/
├── .gitmodules                  # kenwood submodule, shallow
├── .rust-reference/             # exported rust-proj-init pack
├── .github/workflows/           # checks.yml, release.yml
├── AGENTS.md
├── Cargo.toml / Cargo.lock
├── CONTRIBUTING.md
├── LICENSE                      # GPL-2.0-or-later
├── README.md
├── bundle/                      # Dropbear runtime, manifest.json, LICENSES/
├── deny.toml
├── kenwood/                     # git submodule (pinned)
├── rust-toolchain.toml
├── rustfmt.toml
├── clippy.toml
├── src/
│   ├── main.rs                  # CLI entry
│   ├── lib.rs                   # library facade
│   ├── cli.rs                   # clap definitions
│   ├── config.rs                # Config, overrides, defaults, TOML
│   ├── install.rs               # install, status, uninstall, restore-url
│   ├── install/simulation.rs    # tests of whole installs
│   ├── plan.rs                  # settings that an install changes, blockers
│   ├── radio.rs                 # programming sessions: check, prepare, restore
│   ├── radio/fake.rs            # simulated radio for the tests
│   ├── stop.rs                  # Ctrl-C and signals: the end of every wait
│   ├── url.rs                   # payload construction, URL in use
│   ├── server.rs                # local HTTP server and /p script
│   ├── shell.rs                 # command channel client
│   ├── bundle.rs                # embedded bundle, manifest, hashes
│   ├── overlay.rs               # p19 paths, unit, drop-in, passwd and guard edits
│   ├── key.rs                   # SSH key generation and loading
│   ├── ssh.rs                   # SSH verification, IP and MAC discovery
│   ├── state.rs                 # state and backup files
│   └── error.rs                 # error types
├── tests/                       # cli, url, overlay, server, emulator, systemd
└── docs/                        # human docs, agent guide, architecture, testing
```

## Where to read more

- `docs/README.md`: documentation index.
- `docs/agent-guide.md`: agent playbook for install, diagnosis, recovery, and
  verification.
- `docs/architecture.md`: modules, install state machine, HTTP protocol, p19
  layout, bundle, and tests.
- `docs/testing.md`: unit, integration, emulator, systemd, and live tests.
- `docs/getting-started.md`, `docs/how-it-works.md`, `docs/configuration.md`,
  `docs/troubleshooting.md`, `docs/recovery.md`, `docs/firmware.md`,
  `docs/security.md`, `docs/faq.md`: human-facing documentation.
- `CONTRIBUTING.md`: checks, commits, submodule pin, bundle updates, releases.
- `.rust-reference/AGENTS.md` and its `docs/`: Rust expectations, documentation
  rules, commits and releases.
