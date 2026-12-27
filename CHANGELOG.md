# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project
uses [Semantic Versioning](https://semver.org/).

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
