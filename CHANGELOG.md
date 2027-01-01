# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project
uses [Semantic Versioning](https://semver.org/).

## [0.3.0] - 2027-01-01

### Added

- Ctrl-C ends every wait, and so do `SIGTERM` and `SIGHUP` on Unix. `install`
  then puts the original URL back before it ends. A second Ctrl-C ends the
  program at once. The exit code is 130, 143 or 129.
- When the radio can still hold the temporary URL at the end of a command, the
  command says how to put the original one back.
- When the radio does not contact the computer, `install` says what to check:
  WLAN and its password, the network, `--laptop-ip` and the firewall.
- `uninstall` says what stays: the settings that an install can change, the
  backups, the private key and the state.

### Changed

- `install` exits with 1 when SSH works, but the original URL could not be
  restored. It prints how to log in and what is left to do, and does not reboot
  the radio. Version 0.2.0 ended with an error without the login data.
- `install` refuses to replace a reflector hosts URL that it would not put back:
  an empty one, and one of which the radio's shell can run a part. When a state
  of version 0.1.1 names one of the second kind as the original, the factory URL
  takes its place, and the command ends with an error that names the original.
- `restore-url` and `uninstall` write the original URL only over a temporary
  one. Another one, which the user has stored since the install, stays and
  counts as the original one.
- `state.json` holds the serial number of the radio. `restore-url` and
  `uninstall` do not write the URL to a radio with another one.
- `status` and `uninstall` wait about 15 seconds for SSH instead of 10 minutes
  or more. They do not try it when no install is recorded, and look for the
  radio by its MAC address first. `status` tries SSH before it looks for the
  radio on USB.
- `install` makes no backup on the radio. Each one added up to 2.65 MB to p19,
  which has 50 MiB, and an install stops when that is full. The two files of the
  firmware that `install` edits, `/etc/passwd` and the panel profile, are saved
  in `state.json` on the computer before the first change on p19. Nothing uses
  the directories of earlier versions, `/etc/dropbear.backup-*`.
  `uninstall` names them and leaves them there, and
  [Recovery](docs/recovery.md#backups-of-earlier-versions) says how to remove
  them.
- In `state.json`, `original_head_profile` takes the place of `p19_backup_dir`.
  A file of an earlier version still loads.
- `uninstall` takes the installer's edits out of `/etc/passwd` and the panel
  profile instead of copying the files from a backup. It names a copy of
  `/etc/shadow` or `/etc/ld.so.cache` that no install has recorded as added, and
  does not restore the `dropbear.service` link of an earlier install.
- `uninstall` changes nothing when it reaches a radio with another MAC address
  than the recorded one, unless `--radio-ip` is given.
- While WLAN is on, a command that writes has a programming session of about a
  second before its own, in which WLAN goes off, because the panel program can
  crash in a long session. The next one turns it on again first. An `install`
  has four sessions instead of two.
- The guard in the panel profile ends the whole script once a panel program has
  started, also when that one has ended since. Before, an interactive SSH login
  still ran the rest of the script. `install` replaces the guard of an earlier
  version, and `uninstall` takes out either.
- The `kenwood` submodule is pinned at commit
  `a47b682d784a556ebc1b4607e78de62bedd300f2`.
- `config` does not print the Wi-Fi password. `config --init` creates the file
  with mode 600 on Unix.

### Fixed

- `install` works on a radio that has no SSH host key, as before a first install
  or after an uninstall. Dropbear makes the key for the first login, but the
  installer waited for the key before it logged in, and gave up after 10 minutes
  or more.
- `install` sends the reboot command again when it did not reach the radio.
  Before, it waited 10 minutes or more for a restart that did not come.
- `install` and `uninstall` store their changes with `sync` before they go on.
  The radio cuts the power of the panel whenever it starts again. A restart
  seconds after the changes could lose them, and Dropbear did not start.
- `uninstall` leaves files in root's home, `/etc/dropbear/home`, that are not
  from an install, and names the directory. It removed them before.
- A failed download ends an install. Before, the install went on with the file
  of an earlier one, and the state could name another SSH port than the one in
  use.
- The state names the installed files before they are written. After a first
  install that was cut off, `uninstall` said that it was complete, although
  files were still on the radio.
- An error in the configuration file gives the line and column of the mistake
  without the text of the line, which can hold the Wi-Fi password.
- A second install keeps what the first one recorded about the original files.
  Earlier versions recorded their own edits as the originals. `uninstall` then
  left root's home at the removed `/etc/dropbear/home`, and the guard in the
  panel profile.
- An install on another radio keeps the state of the first one, in
  `radio-<MAC>` in the state directory.
- A temporary URL that was stored by hand is recognized as one, so it is not
  taken for the original.
- `Verified after reboot: yes` needs another run of Dropbear than before the
  reboot. One failed SSH attempt was enough before.
- The documented `cargo install` command names the package. Without that, cargo
  finds several packages with binaries and stops.
- `docs/recovery.md` does not tell to write an image of p19 back while it is
  mounted, which can damage the file system, or to remove `/etc/shadow` itself,
  which hides the factory file.
- `tiny_http` is 0.12.2, without the two vulnerabilities that version 0.12.0 has
  in its handling of headers and of `Transfer-Encoding`.
- Clippy reports no errors for Windows.

## [0.2.0] - 2026-12-28

### Changed

- `install` stores the settings, the Wi-Fi network and the temporary URL in one
  programming session, and restores the URL in a second one. Version 0.1.1
  needed four to six sessions, and the radio starts again after each.
- `install` loads or generates the SSH key and starts the HTTP server before it
  looks for the radio.
- `restore-url` and `uninstall` do not need the radio on USB when the original
  URL is back already. `status` reads the radio's memory only when it is not.
- The state file has version 2, which names the profile and the number of the
  replaced URL. Files of version 1 are read. Version 0.1.1 cannot read a file of
  version 2.
- The backups are named `before-install-*.d750` and `before-restore-*.d750`.
- The `kenwood` submodule is pinned at commit
  `53406db529f73dcc41e872519683f5dbc8654e74`.

### Fixed

- The temporary URL replaces the one that the radio uses: the selected URL (1 or
  2) of the profile in use. Version 0.1.1 always replaced URL 1 of PM Off, which
  has no effect on a radio that uses another one.
- The URLs of three other host lists of the radio are left alone. Version 0.1.1
  wrote the temporary URL there too, where it has no effect.
- A temporary URL that is still in the radio is not taken for the original one.
  When no state file knows the original, the factory URL counts as it.
- A version 1 state file that saved a payload as the original URL keeps that
  payload to restore, and names the backup of the other host lists by file name.
- When the radio already holds the plan and payload, the saved state no longer
  names a backup file that was not written.

## [0.1.1] - 2026-12-27

### Fixed

- Guard `/etc/profile.d/ex5240-head.sh` so an interactive SSH login does not
  start a second `ex5240-Head_main` process, which printed panel startup logs
  and blocked panel key presses. The installer backs up and restores the
  original script.

## [0.1.0] - 2026-12-26

### Added

- One-command USB installer for persistent SSH access to the Kenwood TM-D750
  operation panel Linux, for firmware 1.02 and 1.03.
- USB/MCP reflector hosts URL write and restore, with automatic backup and
  `restore-url`.
- Local HTTP command channel with an HTTPS fallback (`--probe-url`).
- Persistent p19 overlay with Dropbear 2022.83, host key, libraries,
  `dropbear.service`, and the WLAN auto-start drop-in.
- SSH key generation and installation; existing keys are reused and never
  overwritten.
- `install`, `status`, `uninstall`, `restore-url`, and `config` commands.
- Configuration file and environment overrides with sane defaults.
- D-STAR, WLAN, Reflector Hosts and USB settings check and automatic
  configuration before the URL write, with all blockers reported together.
- Automatic D-STAR and WLAN configuration: supplied D-STAR and WLAN values
  replace existing valid values, defaults fill missing or invalid values,
  Menu 664, 710 and 980 are forced to their required values, and Menu 711
  access points are added or updated.
- `install --check` preview of planned changes and blockers without writing to
  the radio; it reads settings in programming mode, so the radio restarts.
- `callsign`, `gateway_callsign`, `repeater_server`, `wlan_ssid`,
  `wlan_password` and `wlan_security` configuration keys, CLI flags and
  environment variables.
- Embedded Dropbear bundle with manifest and license notices.
- Human, agent, and contributor documentation.
- CI checks and a tagged release workflow for macOS, Linux, and Windows.

### Changed

- The installer collects all blockers together (including Menu 650 Direct Mode
  or Terminal Mode, no usable Menu 711 network without credentials, and a full
  access point list when adding a new SSID) and writes nothing if any remain.
