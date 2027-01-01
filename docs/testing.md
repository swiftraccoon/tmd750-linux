# Testing

The default tests need no radio or firmware files. The live installer result
is in [Verified on](../README.md#verified-on); the independent USB backup is
below. See [Remaining gaps](#remaining-gaps) for the live verification status
and untested behavior.

## Current results

| Test | Firmware | Result |
| --- | --- | --- |
| Unit and integration tests | host | Pass |
| [Emulator tests](#emulator-test) of `check`, `prepare`, `restore` and `read_url` | 1.02 | Pass (41.28 s) |
| [Emulator tests](#emulator-test) of `check`, `prepare`, `restore` and `read_url` | 1.03 | Pass (36.53 s) |
| p19 overlay from the repository bundle | host | Pass |
| Kenwood `panel_update` v1.03 systemd, Dropbear and SSH boot | 1.03 | Pass (75.00 s, podman) |
| Live `tmd750-linux install`, `status`, `uninstall` cleanup, `restore-url` | 1.03 | Install, status, and `restore-url` passed; uninstall cleanup passed; uninstall URL restore hit an MCP timeout while the radio was restarting (the URL was already original) |
| Live `tmd750-linux install` and `status`, version 0.2.0 | 1.03 | Install exited 0 and verified SSH after reboot; the version 1 state migrated to version 2; status reported SSH ok, Dropbear active, and the original URL restored |
| Live `tmd750-linux install --check`, `install`, `status`, over an install of version 0.2.0, with a build that still made a backup on p19 | 1.03 | All exited 0, and SSH was verified after the reboot. One panel program runs, Dropbear is active, and the original URL is back. The radio's settings and channels are as before. |
| Live `tmd750-linux uninstall`, `install` after it, `install` ended by Ctrl-C while the radio held the temporary URL, `restore-url`, `install` over an existing install, and `status` after each, with the code of version 0.3.0 | 1.03 | `uninstall` exited 0 and gave `/etc/passwd` and the panel profile the contents of the firmware; `status` exited 1 after it. The complete installs exited 0 and verified SSH after the reboot, in 198 and 182 seconds. Ctrl-C ended with exit code 130 and the original URL back. One panel program runs. The radio's memory is as before, except that the frequency of band B moved by one tuning step during one install. |

The `panel_update` run used this repository's `bundle/` and a synthetic p19
overlay built from it.

## Independent USB backup

On 2026-12-25, `tmd750-repl` 0.1.0 read the standard configuration twice
from a previously modified TM-D750 running firmware 1.03. Both reads
captured the same 1,138 pages (289,962 bytes). The radio acknowledged the
end of programming mode and answered the identity check after each read.

The two `.d750` exports matched byte for byte. The utility reopened each
export and found the same decoded settings as in its source report. In each
393,472-byte file, the exporter filled 25 unread regions (103,248 bytes)
with `0xFF`. Keep the original reports. Matching exports alone cannot
establish that those regions match the radio.

The test involved no settings writes or imports. It did not exercise the
`tmd750-linux` installer, its automatic backups or its recovery behavior.

## Unit and integration tests

Run the default suite from the repository root:

```sh
cargo test
cargo test --locked
```

CI runs `cargo test --locked` on Rust 1.99.0 (MSRV) and 1.99.1 on Linux, macOS,
and Windows, with submodules checked out recursively. The test job sets
`RUSTUP_TOOLCHAIN` to the matrix version and asserts `rustc --version`, so the
`rust-toolchain.toml` override does not hide the MSRV run. A separate job runs
`cargo test --locked --all-features` to compile and test the `emulator`
feature, and clippy runs with `--all-features`.

Coverage:

- `url`: payload length and printable ASCII, `--probe-url` scheme and quoting,
  recognizing every payload, also the one of the recovery guide, which URL may
  hold commands, and `UrlSlot` serialization.
- `plan`: the changes on an empty and on a ready radio, callsigns, Wi-Fi
  networks, and every blocker, also a URL that could not be put back.
- `radio`: which URL counts as the original, the URL in use by profile and
  number, the factory URL, the saved state, nothing changed with a blocker or
  when the state cannot be saved, the earlier state put back, an original URL
  that holds commands, a URL stored by hand, another radio, a stop before and
  after the first write, a radio that falls silent, a port in use.
- `overlay`: passwd edit (factory, already edited, missing root, extra lines),
  panel profile guard (factory, idempotent, CRLF, indentation, missing launch
  line, `sh -n`, the guard of earlier versions), taking both out again, unit and
  drop-in exact contents, path table, mode constants, permissions,
  `KillMode=process`, which file counts as the original.
- `bundle`: manifest matches the embedded files and hashes, every file
  present, symlink targets and collisions, manifest JSON errors.
- `server`: fake radio HTTP client fetches `/x`, `/p`, `/cmd`, posts `/out`,
  downloads the bundle and key, sends `__quit__`; long-poll timeout; exit
  marker parsing; peer IP capture; verbose request logging; bounded request
  log; large `/out` tail; command state, timeout, stop, quit, and shutdown
  handling.
- `key`: generate and load ed25519, public key line, file and directory modes,
  existing key permission correction, encrypted key rejection, comment
  sanitization, relative path resolution, no overwrite.
- `ssh`: SSH command construction and `known_hosts` quoting, user/global
  config isolation, the order of the hosts and the error after a wait, a stop
  during each wait, which run of Dropbear answers, host key fingerprint matching
  for ports, hashed entries and multiple keys, ARP parsing for macOS, Linux, and
  Windows, timeout formatting.
- `state`: state JSON round-trip, version check before full parse, reading
  version 1 and a file of 0.2.0, field validation, unique temporary files,
  private directory and file modes, backups, SSH port, what a later install
  keeps, another radio.
- `config`: defaults, TOML load and save, overrides, validation after
  overrides, resolution, explicit identity and port tracking, probe URL
  validation, round-trippable TOML, no password in the output.
- `shell`: command script with `--post-file` and `--post-data` fallback, fake
  `wget` execution, private temporary directory, exit marker parsing and CRLF.
- `stop`: each blocking wait ends on a stop; the first signal counts.
- `install`: scripts, what an uninstall removes and names, the least wait after
  a restart, which address, key and port count.
- `install::simulation`: whole installs and uninstalls, on Unix only. A
  simulated radio takes the changes. The shell of the computer runs its payload,
  the command loop and the scripts of the installer in a temporary directory;
  small scripts stand for `systemctl`, `wget` and `ssh`. The tests cover when
  the original files are saved, a second install, an install over version 0.1.1
  or without a state file, a backup of an earlier version, a full p19, a failed
  download, files of the user in root's home, another radio, a failed URL
  restore, a stop during each wait, and an uninstall without SSH. They compare
  all files of the panel before an install and after an uninstall, and need
  `curl`.
- `tests/cli.rs`: clap parsing, help, exit codes, config round-trip, scoped
  environment variables, no password in an error, `restore-url` and `uninstall`
  without a radio when the URL is back. With a script as `ssh`, on Unix only:
  signals, the short SSH waits, and the address that the ARP table has.
- `tests/url.rs`, `tests/overlay.rs`, `tests/server.rs`: integration coverage
  of the same contracts through the public library surface.

## Emulator test

`tests/emulator.rs` is `#[ignore]` and needs firmware files and the `emulator`
feature. The feature enables `tmd750-emu/unicorn`, which runs the main unit
firmware on the host.

Environment variables:

| Variable | Meaning |
| --- | --- |
| `TMD750_V102_RELEASE` | Path to a v1.02 release firmware file |
| `TMD750_V103_DECK` | Path to the decrypted main unit image of v1.03 |
| `TMD750_V103_ZIP` | In place of the image: path to a v1.03 update archive |
| `TMD750_V103_KEY` | For the archive: v1.03 firmware key as hexadecimal digits |
| `TMD750_V103_PREFIX_MASK` | For the archive: v1.03 prefix mask as hexadecimal digits |

Each test runs on every version whose firmware is named, and passes with a
`skipped` line when none is.

The tests turn on a factory-new radio in `tmd750-emu`'s `EmulatedRadio` and call
`radio::check`, `prepare`, `restore` and `read_url`, which are the functions
that the commands use:

- A factory-new radio is prepared and restored. The whole memory of settings and
  networks is compared: after `prepare` it differs from before in the plan and
  the payload only, after `restore` in the plan only. `check` and `prepare`
  start the radio once, and `restore` twice, because WLAN is on then.
- The same with PM1 in use and URL 2 selected there.
- With Menu 650 on, or without a network, nothing is written, and no state or
  backup is left.
- A payload in the radio is not taken for the original URL, with and without a
  state file.
- A state file of version 1 puts its URL back.
- When the library cannot save its backup, nothing is written, and the earlier
  state file comes back.

They do not drive the installer's HTTP command channel or SSH; the kenwood
`panel_update` test below covers the panel Linux boot, systemd, Dropbear and
SSH.

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_DECK=/path/to/deck.bin \
  cargo test --release --features emulator --test emulator -- --ignored
```

The firmware files and keys stay outside the repository.

## Kenwood `panel_update` test

The `kenwood` submodule's `tmd750-emu/tests/panel_update.rs` boots v1.03
systemd with a p19 upper tree, starts Dropbear through the WLAN restart, and
verifies a real SSH key login. The repository's `bundle/` mirrors
`/etc/dropbear` so the test can consume it directly with
`TMD750_DROPBEAR_BUNDLE="$PWD/bundle"`.

Prerequisites (Linux, or macOS with podman):

- `bwrap` 0.11 or later
- `qemu-arm-static`
- `mke2fs` and `debugfs` (e2fsprogs)
- `ssh` and `ssh-keygen` (openssh-client)
- `nsenter` (util-linux)
- `pgrep` (procps)
- 8 GB free in the temporary directory

Environment variables:

| Variable | Meaning |
| --- | --- |
| `TMD750_V102_RELEASE` | Path to a v1.02 release firmware file |
| `TMD750_V103_ZIP` | Path to a v1.03 update archive |
| `TMD750_DROPBEAR_BUNDLE` | Directory with `dropbear`, `lib/...`, and optionally `dropbear_ed25519_host_key`; use `$PWD/bundle` |
| `TMD750_P19_IMAGE` | Optional live p19 image; set with `TMD750_SSH_KEY` |
| `TMD750_SSH_KEY` | Optional private key whose public key is in the image's `authorized_keys` |

Run it from the repository root:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_DROPBEAR_BUNDLE="$PWD/bundle" \
  cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu \
    --test panel_update -- --ignored
```

Or from the `kenwood` checkout:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_DROPBEAR_BUNDLE=/path/to/tmd750-linux/bundle \
  cargo test --release -p tmd750-emu --test panel_update -- --ignored
```

With a live p19 image and its key:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_DROPBEAR_BUNDLE="$PWD/bundle" \
TMD750_P19_IMAGE=/path/to/p19.img \
TMD750_SSH_KEY=/path/to/tmd750-linux_ed25519 \
  cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu \
    --test panel_update -- --ignored
```

The test's `check_p19_and_v103` asserts
`/upper/dropbear/dropbear_ed25519_host_key` is present and that
`/upper/profile.d/ex5240-head.sh` contains the panel profile guard. The bundle
carries a host key for this test; with `host_key = "generate"` the installer
removes an existing bundled host key before first start so `dropbear -R`
generates a unique key per radio, and with `host_key = "bundle"` it keeps the
bundled key.

The repository's `tests/systemd.rs` checks the p19 overlay built from the
embedded bundle, including the guarded panel profile, and, with firmware, that
the v1.03 root filesystem lacks Dropbear and `libcrypt.so.1`. The full v1.03
systemd, Dropbear and SSH boot is the kenwood `panel_update` test above.
`tests/systemd.rs` is `#[ignore]` and needs no `bwrap`, `qemu-arm-static` or
`nsenter`; the v1.03 root filesystem check needs `debugfs`. It reads
`TMD750_V102_RELEASE`, `TMD750_V103_ZIP`, `TMD750_V103_KEY` and
`TMD750_V103_PREFIX_MASK`; it uses the embedded bundle and does not read
`TMD750_DROPBEAR_BUNDLE`, `TMD750_P19_IMAGE` or
`TMD750_SSH_KEY`:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_V103_KEY=<hex> TMD750_V103_PREFIX_MASK=<hex> \
  cargo test --release --test systemd -- --ignored
```

### Podman container on macOS

On macOS, run the Linux-dependent tests in a Linux container. `bwrap` needs
`--security-opt unmask=ALL --security-opt label=disable` and the capabilities
`SYS_ADMIN`, `NET_ADMIN` and `NET_BIND_SERVICE` on `podman run`; without
`SYS_ADMIN` it fails with `Creating new namespace failed: Operation not
permitted`. `TMPDIR` must name a directory on a volume:

```sh
podman run --rm -it \
  --security-opt unmask=ALL --security-opt label=disable \
  --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add NET_BIND_SERVICE \
  -v "$PWD:/work" -v /path/to/firmware:/firmware:ro \
  -e TMPDIR=/tmp \
  -e TMD750_V102_RELEASE=/firmware/release.bin.gz \
  -e TMD750_V103_ZIP=/firmware/TM-D750_V103.zip \
  -e TMD750_V103_KEY=<hex> \
  -e TMD750_V103_PREFIX_MASK=<hex> \
  -e TMD750_DROPBEAR_BUNDLE=/work/bundle \
  -w /work rust:1.99.1-bookworm \
  sh -c 'apt-get update && apt-get install -y bubblewrap qemu-user-static e2fsprogs openssh-client util-linux procps && cargo test --release --test systemd -- --ignored'
```

For the kenwood `panel_update` test, replace the final command with:

```sh
cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu --test panel_update -- --ignored
```

The container needs the Rust toolchain and the repository with its `kenwood`
submodule checked out. The firmware directory is mounted read-only. If the
podman machine does not share the host path, copy the repository and the
firmware into the container with `podman cp`.

## Live verification checklist

Record installer runs in the [Verified on table](../README.md#verified-on)
with the date, radio, prior modifications, firmware, host OS, check and
observed result. Keep independent reads and restores in this document.

### v1.02

1. `tmd750-linux install`; verify the identity, the printed changes, the URL
   write, `/p` request, root shell, bundle download, `dropbear -V`,
   `ld-linux --list`, and SSH login. Verify the printed host key
   fingerprint matches `ssh-keyscan -t ed25519 <ip> | ssh-keygen -lf -`.
2. Verify the original URL is back, on a radio that uses URL 1 of PM Off and on
   one that uses another profile or URL 2.
3. Verify `systemctl is-active dropbear.service`, `/proc/<pid>/exe`, and the
   loaded libraries.
4. Reboot with `systemctl reboot` and with a power cycle; verify SSH both
   times. After `systemctl reboot`, wait for the microphone LEDs to turn off;
   if the radio stays off, press the power button; the installer waits at
   least 600 seconds (10 minutes) for SSH. Verify that it does not take a
   still-running radio for a restarted one, and accepts
   [another run of Dropbear](how-it-works.md#how-a-restart-is-recognized).
5. Verify the radio's settings, WLAN, D-STAR, USB, and display still work, and
   that the radio still has its reflector lists.
6. Verify `status`, `install` again, `uninstall`, and `restore-url`. Verify
   `status` exits 1 when the radio is missing or SSH fails and reports
   `inactive` when Dropbear is stopped. Verify the second install refreshes the
   `known_hosts` entry, applies a changed `--ssh-port`, applies a switch between
   `--host-key generate` and `--host-key bundle`, prints the new fingerprint,
   keeps `original_passwd`, `original_head_profile` and the original URL in the
   state file, and adds no directory to `/etc` on the radio.
7. Verify that `uninstall` after the second install gives root's home and
   `/etc/profile.d/ex5240-head.sh` their original contents, names the removed
   files and what stays, removes the state `known_hosts` only when SSH cleanup
   succeeds, and stops Dropbear last.
8. Press Ctrl-C while the installer waits for the radio; verify the original URL
   is back.
9. Verify the serial console and the host-file injection as recovery paths.

### v1.03

1. Observe `FV` and `TY`; add the observed firmware string to `WRITE_TARGETS`
   in the `kenwood` repository if needed, update the kenwood tests and docs,
   commit, and pin the submodule.
2. Run `install`; verify the URL write, the local HTTP payload (or the HTTPS
   fallback with `--probe-url`), the `/p` channel, the p19 files, Dropbear,
   SSH, the URL restore, and the printed host key fingerprint against
   `ssh-keyscan -t ed25519 <ip> | ssh-keygen -lf -`. Verify a reinstall with a
   changed `--ssh-port` restarts Dropbear on the configured port and refreshes
   the state `known_hosts` entry.
3. Verify the p19 files survive the v1.03 update: install on v1.02, update,
   verify SSH after the update and reboot.
4. Verify Dropbear after a reboot through the WLAN drop-in (the live WLAN
   unit fails without its config, so `ExecStopPost` is the path). After the
   QuickBoot shutdown, wait for the microphone LEDs to turn off; the radio may
   restart on its own or stay off, in which case press the power button.
   Verify Dropbear and SSH return; the installer waits at least 600 seconds
   (10 minutes) for SSH.
5. Verify the v1.03 post-update checks: p19 contents, Dropbear, key login,
   serial console, injection, `e2fsck -fn` on the active rootfs and p19,
   PARTUUID, QuickBoot, and radio functions.
6. Open an interactive SSH session and verify that
   `ps -ef | grep "[e]x5240-Head_main"` shows one process, the session has no
   panel startup spam, and the panel keys respond while the session is open.
   Run `uninstall` and verify the guard is out of
   `/etc/profile.d/ex5240-head.sh`.

## Remaining gaps

- **Live runs.** The recorded runs were made on v1.03, at the panel port or the
  main unit's port, with URL 1 of PM Off in use. They are in the
  [Verified on table](../README.md#verified-on) and in
  [Current results](#current-results). They confirmed the identity `1.03` and
  `K,2,1`, the command channel, `wget --post-file` or its fallback, SSH, and
  that QuickBoot resume preserves the kernel boot ID and uptime, resets PIDs,
  and restarts Dropbear. No live run is recorded for v1.02, for another profile,
  or for URL 2.
- **Which URL the panel downloads.** The main unit hands it URL 1 or 2,
  whichever is selected: tried in the emulator with URL 1 of PM Off and URL 2 of
  PM1. That the panel then downloads it was seen live with URL 1 of PM Off.
- **Full installer end to end in the emulator.** `tests/emulator.rs` covers what
  the installer does with the main unit, and the kenwood `panel_update` test the
  panel Linux boot, systemd, Dropbear and SSH. No test joins them.
  `install::simulation` runs whole installs, but with neither firmware: the
  panel's shell, `wget`, systemd and Dropbear are stand-ins there.
- **No live run.** A failed URL restore after SSH works was tried with
  `install::simulation` only.
- **Hosts.** The recorded runs with a radio were made on macOS. CI tests the
  core logic on Linux and Windows; Windows support is best effort.
- **Radio settings after install.** Verify settings, WLAN, D-STAR, USB, and
  display on live hardware.

See `docs/agent-guide.md` for the diagnosis and recovery playbook and
`docs/architecture.md` for the module and protocol details.
