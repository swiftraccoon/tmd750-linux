# Documentation

This directory holds the user, operator and contributor documentation for
`tmd750-linux`. The root [README](../README.md) is the short version.

## Start here

| Document | Read it when |
| --- | --- |
| [Getting started](getting-started.md) | You want to install SSH access on your radio for the first time |
| [How it works](how-it-works.md) | You want to understand what the installer does to the radio and why |
| [Configuration](configuration.md) | You need to change the laptop IP, ports, key path, state directory or other defaults |
| [Troubleshooting](troubleshooting.md) | The install or SSH login did not work and you need to find out why |
| [Recovery](recovery.md) | You need to undo a change, restore the URL or recover the radio without SSH |
| [Firmware](firmware.md) | You want to know how firmware 1.02 and 1.03 differ and what is verified |
| [Security](security.md) | You want to know what access the installer creates and what it exposes on the network |
| [FAQ](faq.md) | You have a short question about behavior, requirements or limits |
| [Disclaimer](disclaimer.md) | You want the full affiliation, risk, bricking, warranty and liability terms, including the Kenwood warranty caveat |

## Contributor documents

| Document | Contents |
| --- | --- |
| [Architecture](architecture.md) | Module layout, data flow and design decisions |
| [Testing](testing.md) | Unit, integration and ignored emulator tests, and the live verification checklist |
| [Agent guide](agent-guide.md) | Task-oriented guidance for coding agents working in this repository |
| [AGENTS.md](../AGENTS.md) | Repository rules, checks and conventions for agents |
| [CONTRIBUTING.md](../CONTRIBUTING.md) | How to propose changes, commit style and release process |

## Conventions used in these documents

- Commands are shown in code blocks. Replace placeholders such as
  `192.168.1.42` and `/path/to/key` with your own values.
- `tmd750-linux` means the installed binary. When running from a source
  checkout, use `cargo run --` in its place.
- "The radio" means the TM-D750 main unit and its panel Linux system. "The
  laptop" means the computer running the installer.
- "p19" means the radio's persistent 50 MiB ext4 partition, mounted at `/mnt`
  with the `/etc` overlay upper directory at `/mnt/upper`.
- "MCP" means the radio's memory control protocol used over USB to read and
  write settings pages. The radio does not receive during such a programming
  session, and starts again after it.

## Related files

- [bundle/manifest.json](../bundle/manifest.json): bundle file names, sizes,
  SHA-256 hashes, modes, licenses, and the Dropbear version.
- [LICENSE](../LICENSE): GPL-2.0-or-later.
