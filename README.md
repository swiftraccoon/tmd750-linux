# tmd750-linux

[![checks](https://github.com/swiftraccoon/tmd750-linux/actions/workflows/checks.yml/badge.svg)](https://github.com/swiftraccoon/tmd750-linux/actions/workflows/checks.yml)
[![license: GPL-2.0-or-later](https://img.shields.io/badge/license-GPL--2.0--or--later-blue.svg)](LICENSE)
[![rust: 1.99+](https://img.shields.io/badge/rust-1.99%2B-orange.svg)](rust-toolchain.toml)
[![release](https://img.shields.io/github/v/release/swiftraccoon/tmd750-linux)](https://github.com/swiftraccoon/tmd750-linux/releases/latest)

Persistent SSH access to the Kenwood TM-D750's Linux system, on firmware 1.02
and 1.03.

Connect the radio's USB-C port to your computer, run one command, and log in
as root over SSH. The SSH server, your public key and the configuration live
on the radio's persistent p19 partition, so they survive reboots and the
v1.03 firmware update.

> **Independent project. Not affiliated with or endorsed by Kenwood or RT
> Systems. Use at your own risk; bricking is possible and Kenwood may not
> cover it under warranty.** Read the [Disclaimer](#disclaimer) before you
> install.

## Quick start

[Back up your settings](docs/getting-started.md#back-up-your-settings)
before making changes. See [Verified on](#verified-on) for the live installer
result.

```sh
tmd750-linux install
```

The installer finds the radio on USB, generates an SSH key on your computer
and installs Dropbear (a small SSH server) and your public key on the radio.
It also fills in missing or invalid D-STAR and WLAN settings; supplied D-STAR
and WLAN values replace existing valid values, and defaults apply only when
the radio has no valid value. By default it restores the original XLX reflector
hosts URL, reboots the radio and checks SSH. It does not undo other changes you
made during setup. Run `tmd750-linux install --check` to preview the planned
changes and blockers without writing to the radio; it reads settings in
programming mode, so the radio restarts.

The following example illustrates the format of a success message.

```text
SSH access is ready.
  Private key: /Users/you/.ssh/tmd750-linux_ed25519
  Radio:       root@192.168.1.42
  Command:     ssh -i ~/.ssh/tmd750-linux_ed25519 root@192.168.1.42
  Host key:    SHA256:...
  Verified after reboot: yes
  Backups:     ~/Library/Application Support/tmd750-linux/...
```

Addresses and paths vary. The private key stays on your computer and is never
overwritten.

### What you get

- A private SSH key on your computer at `~/.ssh/tmd750-linux_ed25519` (or a
  path you choose with `--identity`).
- Your public key installed on the radio for root login.
- Dropbear and its libraries on the persistent p19 partition, started after
  every boot.
- A guarded panel profile so an interactive SSH login does not start a second
  `ex5240-Head_main` process.
- D-STAR and WLAN settings applied: values supplied with `--callsign`,
  `--gateway-callsign`, `--repeater-server`, `--wlan-ssid`, `--wlan-password`
  and `--wlan-security` replace existing valid values, and defaults fill
  missing or invalid values.
- The exact `ssh` command, the host key fingerprint, the original XLX URL
  restored, and backups and a state file for `status`, `restore-url` and
  `uninstall`.

### Requirements

- Read the [Disclaimer](#disclaimer). You install at your own risk.
- A Kenwood TM-D750 on firmware 1.02 or 1.03.
- The radio and your computer on the same LAN. The installer forces WLAN on
  (Menu 710), uses an existing usable network in Menu 711, or adds or updates
  one from supplied WLAN values.
- Menu 650 (DV Gateway Mode) Off; Direct Mode and Terminal Mode are blockers.
  The installer fills in missing or invalid D-STAR and USB settings (Menu 651,
  660, 661, 662 and 986), forces Menu 664 to `Auto Update`, Menu 710 to `On`
  and Menu 980 to `COM+AF In/Out`, and preserves other valid values. Supplied
  D-STAR values replace existing valid values. It reports all blockers
  together and writes nothing if any blocker remains.
- A USB-C cable to the radio's main unit (the panel USB-C port also works).
- macOS, Linux or Windows with an `ssh` client; Rust 1.99 or newer only when
  building from source. Linux release binaries need glibc 2.35 or newer and
  `libudev.so.1` (`libudev1` on Debian and Ubuntu).

The installer writes the p19 overlay, applies D-STAR and WLAN settings, and
temporarily rewrites the XLX reflector hosts URL field,
then restores it. It does not rewrite the firmware image. See
[How it works](docs/how-it-works.md) for the details.

## Documentation

Start with [Getting started](docs/getting-started.md) if this is your first
time. The full index is in [docs/README.md](docs/README.md).

| Document | What it covers |
| --- | --- |
| [Getting started](docs/getting-started.md) | Step-by-step setup for a first install, verification and uninstall |
| [How it works](docs/how-it-works.md) | The URL command injection, root command channel, p19 overlay, Dropbear bundle, WLAN drop-in and URL restore |
| [Configuration](docs/configuration.md) | Every setting, default, CLI flag, environment variable and precedence rule |
| [Troubleshooting](docs/troubleshooting.md) | Common problems and fixes, from USB detection to SSH login |
| [Recovery](docs/recovery.md) | Restoring the URL, serial console, p19 backups, `e2fsck`, firmware slots and manual removal |
| [Firmware](docs/firmware.md) | Firmware 1.02 and 1.03 differences, p19 persistence and verification status |
| [Security](docs/security.md) | The root command channel, temporary URL, SSH keys, host key and licensing |
| [FAQ](docs/faq.md) | Short answers to common questions |
| [Disclaimer](docs/disclaimer.md) | Full affiliation, risk, bricking, warranty and liability terms |

Developer and contributor documents: [Architecture](docs/architecture.md),
[Testing](docs/testing.md), [Agent guide](docs/agent-guide.md),
[AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Verified on

A live installer run on firmware 1.03 is recorded below; v1.02 live
confirmation is pending.

| Date | Radio | Firmware | Host OS | Check | Result |
| --- | --- | --- | --- | --- | --- |
| 2026-12-26 | TM-D750, previously modified | 1.03 | macOS 27.3 (Apple silicon) | Live `tmd750-linux install` and `status` | Install exited 0 and verified SSH after reboot; status reported SSH ok, Dropbear active, and the original URL restored. |

The independent USB backup check and the uninstall detail are in
[Testing](docs/testing.md).

Automated tests passed, including the unit and integration tests, the
emulator URL write, read-back and restore on firmware 1.02 and 1.03, the
installer radio-flow emulator tests on 1.02 and 1.03, the p19 overlay, and
the v1.03 systemd, Dropbear and SSH boot test with this repository's bundle.
See [Testing](docs/testing.md) for the full results and the live checklist.

## What is in the repository

| Path | Contents |
| --- | --- |
| `src/` | The installer library and CLI (`tmd750-linux`) |
| `bundle/` | The embedded Dropbear 2022.83 runtime, its libraries, manifest and third-party licenses |
| `kenwood/` | Git submodule with the `kenwood-tmd750`, `tmd750-panel` and test crates |
| `docs/` | User, operator and contributor documentation |
| `tests/` | Unit, integration and ignored emulator tests |
| `.rust-reference/` | Exported Rust project reference pack |
| `.github/workflows/` | Continuous integration and release workflows |

No Kenwood firmware image and no firmware key are stored in this repository.
The `bundle/` directory contains third-party open-source binaries and a test
host key only. See [Testing](docs/testing.md) for the firmware files used by
the ignored emulator tests.

## Building from source

```sh
git clone --recursive https://github.com/swiftraccoon/tmd750-linux.git
cd tmd750-linux
cargo build --release
```

The binary is `target/release/tmd750-linux`. You can also install it with
`cargo install --git https://github.com/swiftraccoon/tmd750-linux`. Release
binaries for macOS, Linux and Windows are attached to GitHub Releases. Each
archive includes `LICENSE`, `LICENSES/` for the bundled Dropbear components,
and `BUNDLE-README.md`.

## Disclaimer

This is an independent, community project. It is not affiliated with,
authorized by, endorsed by, sponsored by, approved by, tested by, or supported
by Kenwood, JVCKENWOOD Corporation, Kenwood USA Corporation, or any of their
affiliates, and it is not an official Kenwood product or service. RT Systems,
Inc. is also not affiliated with this project.

**Use at your own risk.** The installer modifies the radio's Linux system.
Bricking is possible, and Kenwood may refuse warranty service or charge for
repairs if your radio is bricked, even if it is still under warranty. The
authors and contributors are not responsible or liable for bricking, damage,
lost settings, lost warranty coverage, or any other loss. See
[Verified on](#verified-on) for the installer verification status.

Read [docs/disclaimer.md](docs/disclaimer.md) for the full disclaimer,
liability terms and trademark notice.

## License

GPL-2.0-or-later. See [LICENSE](LICENSE). The bundled third-party components
keep their own licenses in `bundle/LICENSES/`. The software is provided "as
is", without warranty; see [Disclaimer](#disclaimer).
