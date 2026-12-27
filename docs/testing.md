# Testing

The default tests need no radio or firmware files. The live installer result
is in [Verified on](../README.md#verified-on); the independent USB backup is
below. See [Remaining gaps](#remaining-gaps) for the live verification status
and untested behavior.

## Current results

| Test | Firmware | Result |
| --- | --- | --- |
| Unit and integration tests | host | Pass |
| Emulator URL write, read-back and restore | 1.02 | Pass |
| Emulator URL write, read-back and restore | 1.03 | Pass |
| Emulator installer radio flow (`write_url`, `read_url`, `restore_url`) | 1.02 | Pass (96.69 s) |
| Emulator installer radio flow (`write_url`, `read_url`, `restore_url`) | 1.03 | Pass (87.98 s) |
| p19 overlay from the repository bundle | host | Pass |
| Kenwood `panel_update` v1.03 systemd, Dropbear and SSH boot | 1.03 | Pass (75.00 s, podman) |
| Live `tmd750-linux install`, `status`, `uninstall` cleanup, `restore-url` | 1.03 | Install, status, and `restore-url` passed; uninstall cleanup passed; uninstall URL restore hit an MCP timeout while the radio was restarting (the URL was already original) |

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

- `url`: payload length and printable ASCII, primary page bytes (offset 1, NUL
  padding, other bytes preserved), copies, `--probe-url` scheme and quoting,
  shared field validation.
- `overlay`: passwd edit (factory, already edited, missing root, extra lines),
  panel profile guard (factory, idempotent, CRLF, indentation, missing launch
  line, `sh -n`), unit and drop-in exact contents, path table, mode constants,
  permissions, `KillMode=process`, backup stamps.
- `bundle`: manifest matches the embedded files and hashes, every file
  present, symlink targets and collisions, manifest JSON errors.
- `server`: fake radio HTTP client fetches `/x`, `/p`, `/cmd`, posts `/out`,
  downloads the bundle and key, sends `__quit__`; long-poll timeout; exit
  marker parsing; peer IP capture; verbose request logging; bounded request
  log; large `/out` tail; command state, timeout, quit, and shutdown handling.
- `key`: generate and load ed25519, public key line, file and directory modes,
  existing key permission correction, encrypted key rejection, comment
  sanitization, relative path resolution, no overwrite.
- `ssh`: SSH command construction and `known_hosts` quoting, user/global
  config isolation, boot ID validation, host key fingerprint matching for
  ports, hashed entries and multiple keys, ARP parsing for macOS, Linux, and
  Windows, MAC and IP discovery fallbacks, timeout formatting.
- `state`: state JSON round-trip, version check before full parse, field
  validation, unique temporary files, private directory and file modes,
  original URL page bytes, backups, SSH port, per-install reset.
- `config`: defaults, TOML load and save, overrides, validation after
  overrides, resolution, explicit identity and port tracking, probe URL
  validation, round-trippable TOML.
- `shell`: command script with `--post-file` and `--post-data` fallback, fake
  `wget` execution, private temporary directory, exit marker parsing and CRLF.
- `install`: settings preflight, state reset, reboot change logic, scripts,
  panel profile backup and restore, backup and restore behavior.
- `tests/cli.rs`: clap parsing, help, exit codes, config round-trip, scoped
  environment variables.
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
| `TMD750_V103_ZIP` | Path to a v1.03 update archive |
| `TMD750_V103_KEY` | v1.03 firmware key as hexadecimal digits |
| `TMD750_V103_PREFIX_MASK` | v1.03 prefix mask as hexadecimal digits |

The tests use `tmd750-emu`'s `EmulatedRadio` to run the main unit firmware.
`url_page_write_and_restore_on_v102` and
`url_page_write_and_restore_on_v103` call `radio::write_url_pages` to write
the payload to the primary page and all three copies, read them back in a
second session with `radio::read_url_pages`, restore the originals with
`radio::restore_url_pages`, and verify the primary field and copies in a
fourth session. Both firmware versions must report a write-target identity.

`installer_radio_flow_on_v102` and `installer_radio_flow_on_v103` cover the
installer radio layer on the v1.02 and v1.03 deck images. They find the
emulated radio with `UsbRadio::find_with`, then drive `write_url`, `read_url`
and `restore_url` through `UsbRadio<EmulatedHost>`, using `.d750` backup files
in a temporary directory and checking the primary field and all three copies.
They do not drive the installer's HTTP command channel or SSH. No single
emulator test drives the entire HTTP command-channel/SSH installer end to end;
the kenwood `panel_update` test below covers the panel Linux boot, systemd,
Dropbear and SSH separately.

v1.02:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
  cargo test --release --features emulator --test emulator -- --ignored
```

v1.02 and v1.03:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_V103_KEY=<hex> TMD750_V103_PREFIX_MASK=<hex> \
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
  -e TMD750_DROPBEAR_BUNDLE=/work/bundle \
  -w /work rust:1.99.1-bookworm \
  sh -c 'apt-get update && apt-get install -y bubblewrap qemu-user-static e2fsprogs openssh-client util-linux procps && cargo test --release --test systemd -- --ignored'
```

For the kenwood `panel_update` test, replace the final command with:

```sh
cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu --test panel_update -- --ignored
```

The container needs the Rust toolchain and the repository with its `kenwood`
submodule checked out. The firmware directory is mounted read-only.

## Live verification checklist

Record installer runs in the [Verified on table](../README.md#verified-on)
with the date, radio, prior modifications, firmware, host OS, check and
observed result. Keep independent reads and restores in this document.

### v1.02

1. `tmd750-linux install`; verify the identity, D-STAR/WLAN/USB settings
   preflight, URL write, `/p` request, root shell, bundle download,
   `dropbear -V`, `ld-linux --list`, and SSH login. Verify the printed host key
   fingerprint matches `ssh-keyscan -t ed25519 <ip> | ssh-keygen -lf -`.
2. Verify the URL field is restored (`0x51901` and the copies).
3. Verify `systemctl is-active dropbear.service`, `/proc/<pid>/exe`, and the
   loaded libraries.
4. Reboot with `systemctl reboot` and with a power cycle; verify SSH both
   times. After `systemctl reboot`, wait for the microphone LEDs to turn off;
   if the radio stays off, press the power button; the installer waits at
   least 600 seconds (10 minutes) for SSH. Verify the restart check rejects a
   still-running pre-reboot radio and accepts a changed Dropbear main PID or
   an observed down and up transition. QuickBoot resume preserves
   `/proc/sys/kernel/random/boot_id` and uptime but resets PIDs, so the
   installer uses the Dropbear main PID to detect the restart.
5. Verify the radio's settings, WLAN, D-STAR, USB, and display still work.
6. Verify `status`, `uninstall`, `install` again (idempotency), and
   `restore-url`. Verify `status` exits 1 when the radio is missing or SSH
   fails and reports `inactive` when Dropbear is stopped, `uninstall` prints
   the removed paths and passwd result, saves cleanup state before URL
   restore, removes the state `known_hosts` only when SSH cleanup succeeds,
   and stops Dropbear last. Verify a reinstall refreshes the `known_hosts`
   entry, applies a changed `--ssh-port`, applies a switch between
   `--host-key generate` and `--host-key bundle`, and prints the new
   fingerprint.
7. Verify the serial console and the host-file injection as recovery paths.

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
   Run `uninstall` and verify `/etc/profile.d/ex5240-head.sh` is restored from
   the p19 backup.

## Remaining gaps

- **Recorded live installer run.** A dated v1.03 live run is recorded in the
  [Verified on table](../README.md#verified-on); v1.02 live confirmation is
  pending.
- **Full installer end to end in the emulator.** No single emulator test
  drives the entire HTTP command-channel/SSH installer end to end.
  `tests/emulator.rs` covers the radio layer (`write_url`, `read_url`,
  `restore_url`), and the kenwood `panel_update` test covers the panel Linux
  boot, systemd, Dropbear and SSH separately.
- **Physical v1.03 `FV` and `TY`.** `kenwood-tmd750` admits firmware `1.02`
  and `1.03` with type `K,2,1`; the v1.03 deck image in the emulator reports
  a write-target identity and the URL write, read-back and restore pass. Live
  confirmation on v1.03: the radio reports `1.03` and `K,2,1`; v1.02 live
  confirmation is pending. If another string is reported, add it to
  `WRITE_TARGETS` in the `kenwood` repository.
- **v1.03 injection and MCP page write.** The v1.03 analysis says the URL
  field is still `0x51901` and the main unit's MCP image is preserved; the
  emulator test confirms the page write on the v1.03 deck image. Live
  confirmation on v1.03: the installer wrote the URL, the radio contacted the
  laptop, and the original URL was restored. v1.02 live confirmation is
  pending.
- **v1.03 busybox `wget --post-file`.** The installer checks that `wget`
  supports `--post-file` or `--post-data`, and the `/p` script falls back to
  `--post-data`. Live confirmation on v1.03: the command channel ran commands
  and posted output.
- **v1.03 `systemctl reboot` and QuickBoot.** Live confirmation on v1.03:
  QuickBoot resume preserves the kernel boot ID and uptime, resets PIDs, and
  restarts Dropbear; the installer uses the Dropbear main PID to detect the
  restart. The QuickBoot shutdown does not occur every time and can stay in
  progress for several minutes. The radio may stay off; if it does, press the
  power button after the microphone LEDs turn off. v1.02 live confirmation is
  pending.
- **Windows hardware.** CI tests the core logic on Windows; USB hardware and
  emulator tests run on macOS and Linux. Windows support is best effort.
- **Panel port only.** The library prefers the main unit and handles settle.
  The panel port was confirmed live on v1.03; main-unit live verification is
  pending.
- **Radio settings after install.** Verify settings, WLAN, D-STAR, USB, and
  display on live hardware.

See `docs/agent-guide.md` for the diagnosis and recovery playbook and
`docs/architecture.md` for the module and protocol details.
