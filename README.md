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

1. [Install the tool](docs/getting-started.md#step-1-install-the-tool).
2. [Back up your settings](docs/getting-started.md#back-up-your-settings).
3. Turn WLAN (Menu 710) off when it is on; the installer turns it on. With WLAN
   on, the radio sometimes stops answering while its memory is read. Nothing is
   written then: turn the radio off and on, and run the command again.
4. Run the installer:

   ```sh
   tmd750-linux install
   ```

The installer finds the radio on USB, generates an SSH key on your computer
and installs Dropbear (a small SSH server) and your public key on the radio.
It turns WLAN on, has the panel update its reflector list, sets the USB function
to `COM+AF In/Out`, and fills in the D-STAR settings that hold nothing.
[These settings](docs/configuration.md#radio-settings) stay after an uninstall.
By default it restores the original reflector hosts URL, reboots the radio and
checks SSH. The radio starts again five times, or four when its WLAN was off.
Ctrl-C stops the installer; it puts the original URL back first.

`tmd750-linux install --check` prints the planned changes and what blocks an
install. It makes none of the changes, but the radio starts again.

The following example illustrates the format of a success message.

```text
SSH access is ready.
  Private key: /Users/you/.ssh/tmd750-linux_ed25519
  Radio:       root@192.168.1.42
  Command:     ssh -i /Users/you/.ssh/tmd750-linux_ed25519 root@192.168.1.42
  Host key:    SHA256:...
  Original URL restored: yes
  Verified after reboot: yes
  Backups:     /Users/you/Library/Application Support/tmd750-linux/backups
  State:       /Users/you/Library/Application Support/tmd750-linux/state.json
  Uninstall:   tmd750-linux uninstall
```

Addresses and paths vary. The private key stays on your computer and is never
overwritten. The exit code is 0 only when the URL is restored and the reboot is
verified, or when you turned these steps off.

### What you get

- A private SSH key on your computer at `~/.ssh/tmd750-linux_ed25519` (or a
  path you choose with `--identity`).
- Your public key installed on the radio for root login.
- Dropbear and its libraries on the persistent p19 partition, started after
  every boot.
- A guarded panel profile so an interactive SSH login does not start a second
  `ex5240-Head_main` process.
- The exact `ssh` command, the host key fingerprint, and backups and a state
  file for `status`, `restore-url` and `uninstall`.

### Requirements

- Read the [Disclaimer](#disclaimer). You install at your own risk.
- A Kenwood TM-D750 on firmware 1.02 or 1.03.
- The radio and your computer on the same LAN: a network in Menu 711 that the
  radio joins by itself, or its name and password for `--wlan-ssid` and
  `--wlan-password`.
- Menu 650 (DV Gateway Mode) Off.
- A USB-C cable to the radio's main unit (the panel USB-C port also works).
- macOS, Linux or Windows with an `ssh` client; Rust 1.99 or newer only when
  building from source. Linux release binaries need glibc 2.35 or newer.

The installer writes the p19 overlay, changes D-STAR, WLAN and USB settings, and
replaces the reflector hosts URL for the time of the install. It does not
rewrite the firmware image. See [How it works](docs/how-it-works.md) for the
details.

## Documentation

Start with [Getting started](docs/getting-started.md) if this is your first
time. The full index is in [docs/README.md](docs/README.md).

| Document | What it covers |
| --- | --- |
| [Getting started](docs/getting-started.md) | Step-by-step setup for a first install, verification and uninstall |
| [How it works](docs/how-it-works.md) | The URL command injection, root command channel, p19 overlay, Dropbear bundle, WLAN drop-in and URL restore |
| [Configuration](docs/configuration.md) | Every setting, default, CLI flag, environment variable and precedence rule |
| [Troubleshooting](docs/troubleshooting.md) | Common problems and fixes, from USB detection to SSH login |
| [Recovery](docs/recovery.md) | Restoring the URL, serial console, the original files, `e2fsck`, firmware slots and manual removal |
| [Firmware](docs/firmware.md) | Firmware 1.02 and 1.03 differences, p19 persistence and verification status |
| [Security](docs/security.md) | The root command channel, temporary URL, SSH keys, host key and licensing |
| [FAQ](docs/faq.md) | Short answers to common questions |
| [Disclaimer](docs/disclaimer.md) | Full affiliation, risk, bricking, warranty and liability terms |

Developer and contributor documents: [Architecture](docs/architecture.md),
[Testing](docs/testing.md), [Agent guide](docs/agent-guide.md),
[AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Verified on

The live runs below were made on firmware 1.03. No live run on 1.02 is
recorded.

| Date | Radio | Firmware | Host OS | Check | Result |
| --- | --- | --- | --- | --- | --- |
| 2026-12-26 | TM-D750, previously modified | 1.03 | macOS 27.3 (Apple silicon) | Live `tmd750-linux install` and `status` | Install exited 0 and verified SSH after reboot; status reported SSH ok, Dropbear active, and the original URL restored. |
| 2026-12-28 | TM-D750, previously modified | 1.03 | macOS 27.3 (Apple silicon) | Live `tmd750-linux install` and `status`, version 0.2.0 | Install exited 0 and verified SSH after reboot; the version 1 state migrated to version 2; status reported SSH ok, Dropbear active, and the original URL restored. |
| 2027-01-01 | TM-D750, previously modified | 1.03 | macOS 27.3 (Apple silicon) | Live `tmd750-linux install --check`, `install` and `status`, over an install of version 0.2.0, with a build that still made a backup on p19 | All exited 0, and SSH was verified after the reboot. The radio started again five times. The new guard replaced the old one, one panel program runs, and the original URL is restored. The radio's settings and channels are as before. |
| 2027-01-01 | TM-D750, previously modified | 1.03 | macOS 27.3 (Apple silicon) | Live `tmd750-linux uninstall`, `install` after it, `install` ended by Ctrl-C, `restore-url`, `install` over an existing install, and `status`, with the code of version 0.3.0 | `uninstall` gave both edited files their original contents. Both complete installs exited 0 and verified SSH after the reboot, in about 200 seconds. Ctrl-C ended with exit code 130 and the original URL back. |

The independent USB backup check and the uninstall detail are in
[Testing](docs/testing.md).

What the installer does with the radio's memory was also tried with the main
unit's firmware 1.02 and 1.03 in the emulator, and the p19 overlay, Dropbear and
SSH with the panel's Linux system of 1.03. See [Testing](docs/testing.md) for
the results and the live checklist.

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

The binary is `target/release/tmd750-linux`. Cargo can also fetch, build and
install it in one step:

```sh
cargo install --locked --git https://github.com/swiftraccoon/tmd750-linux tmd750-linux
```

Release binaries for macOS, Linux and Windows are attached to GitHub Releases.
Each archive includes `LICENSE`, `LICENSES/` for the bundled Dropbear
components, and `BUNDLE-README.md`.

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
