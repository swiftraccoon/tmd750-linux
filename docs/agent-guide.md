# Agent guide

Playbook for agents helping a user get persistent SSH access to the Linux
system in a Kenwood TM-D750 operation panel, and for diagnosing and recovering
from failures. For the human-facing version of the same material, see
`docs/getting-started.md`, `docs/troubleshooting.md`, and `docs/recovery.md`.

The [Verified on table](../README.md#verified-on) records a live run of version
0.1 on firmware 1.03, on a previously modified radio; the independent USB
configuration reads are in [Testing](testing.md#independent-usb-backup). No live
run on v1.02 is recorded. See [Testing](testing.md) for automated results and
the gaps. Report only observed output and label inferences.

## The user's goal

The user wants a root shell on the radio's panel Linux that survives reboots
and the v1.03 firmware update. The user connects the radio's USB-C port to a
computer, runs one command, and gets:

- a private SSH key on the computer (generated if missing, never overwritten),
- the public key installed on the radio,
- a Dropbear SSH server on the radio's persistent `/etc` overlay (p19),
- the exact `ssh` command to log in as root.

The radio must be on firmware 1.02 or 1.03 and on the same LAN as the computer.
The USB-C cable goes to the main unit; the panel port also works but is slower
to settle.

## One-command install

From a checkout:

```sh
cargo run --release -- install
```

From a release binary:

```sh
tmd750-linux install
```

The installer prints numbered steps and ends with the private key path, the
radio IP, the exact `ssh` command, the host key fingerprint, the verification
result, and the backup and state paths. A successful install with a failed
reboot verification exits 1 and still prints the manual `ssh` command.

Useful options: `--laptop-ip`, `--radio-ip`, `--port`, `--identity`,
`--probe-url`, `--http-port`, `--ssh-port`, `--state-dir`, `--timeout`,
`--no-reboot`, `--keep-url`, `--host-key <generate|bundle>`, `--callsign`,
`--gateway-callsign`, `--repeater-server`, `--wlan-ssid`, `--wlan-password`,
`--wlan-security` and `--check`. Global options: `--config <PATH>` and
`-v`/`--verbose`. `install --check` prints the planned changes and blockers and
exits 0 only when the radio is ready. It writes nothing, but the radio starts
again.

## Preflight

Check these before running the installer, or let the installer check them:

1. **Firmware.** `1.02` or `1.03` with type `K,2,1`; see `docs/firmware.md`.
2. **DV Gateway Mode.** Menu 650 must be `Off`.
3. **WLAN.** Have the user turn Menu 710 off when it is on; the installer turns
   it on. With WLAN on, a radio stopped answering in 2 of 27 reads of its
   memory. Nothing is written then; the radio has to be turned off and on.
4. **Wi-Fi network.** Menu 711 holds a network that the radio joins by itself,
   or the user supplies `--wlan-ssid` and `--wlan-password`. A stale Wi-Fi
   password is a known cause of a timeout; supply fresh credentials.
5. **Other settings.** The installer sets them;
   [Radio settings](configuration.md#radio-settings) lists them, with the values
   that they take.
6. **USB.** Connect the USB-C cable to the main unit. If only the panel port is
   connected, the library waits for settle and re-enumeration; `--port`
   overrides the automatic choice.
7. **Laptop LAN address.** The installer picks the address from the default
   route. Use `--laptop-ip` when the computer has several interfaces or the
   default route is not the LAN the radio uses.
8. **Firewall.** Allow inbound TCP on the ephemeral HTTP port (or the
   `--http-port` value) from the radio's LAN address. The installer prints the
   chosen IP and port.
9. **SSH client.** The system `ssh` is used for verification. If it is
   missing, the install fails when it tries to verify SSH.
10. **Free space on p19.** The bundle is about 2.65 MB; p19 is 50 MiB. The
    installer checks `/proc/mounts` and `df` before writing.

## What the installer does

1. **Preflight.** Loads existing state if present, finds the laptop LAN IPv4,
   loads or generates the ed25519 key (default `~/.ssh/tmd750-linux_ed25519`),
   binds the HTTP server to `0.0.0.0:0` (or `--http-port`), and builds the
   payload URL of at most 96 printable ASCII bytes. Then finds the radio on USB,
   preferring the main unit, and prints its model, firmware, and type.
2. **Store the settings and the URL.** One programming session of about half a
   minute, in which the radio does not receive. Reads the settings and Wi-Fi
   networks and plans the changes. If there are blockers, prints all of them and
   writes nothing. Otherwise saves the original URL in the state and what it
   read in `backups/before-install-*.d750`, writes the settings and the payload,
   and reads them back. The payload goes to the URL that the radio uses: the
   number selected in the profile in use. The radio starts again.
3. **Wait for the radio.** The HTTP server records the peer address of the
   first `/x` or `/p` request as the radio's IP. The default timeout is 120
   seconds (`--timeout`). On timeout the installer restores the URL (best
   effort), keeps the state and backups, and prints troubleshooting steps.
4. **Root command channel.** The radio fetches `/p` and runs the command loop:
   fetch `/cmd`, run it with `/bin/sh`, append an exit marker, post the output
   to `/out`, repeat. The installer sends one command at a time and checks the
   exit marker.
5. **Install on p19.** Verifies root, `/etc/version` or `/etc/os-release`,
   the `/etc` overlay with `upperdir=/mnt/upper`, and free space. Checks that
   `wget` supports `--post-file` or `--post-data`; the `/p`
   script uses `--post-file` when supported and `--post-data` otherwise. Backs
   up existing p19 files (`/etc/passwd`, `/etc/dropbear`, the unit, the wants
   link, the drop-in, `armhf.conf`, `ld.so.cache`, `/etc/shadow`,
   `/etc/profile.d/ex5240-head.sh`) under
   `/etc/dropbear.backup-<timestamp>-<pid>-<counter>/` on the radio and
   records that path in the state. Downloads the bundle into
   `/etc/dropbear/...` through temporary files, sets modes, creates the
   symlinks, verifies SHA-256 against the manifest, and checks
   `LD_LIBRARY_PATH=/etc/dropbear/lib /etc/dropbear/dropbear -V` and
   `ld-linux-armhf.so.3 --list`. With `--host-key generate` removes an existing
   bundled host key (a unique generated key is preserved); with
   `--host-key bundle` overwrites it with the bundled key. Writes the public
   key to `/etc/dropbear/home/.ssh/authorized_keys` and
   `/etc/dropbear/authorized_keys` (600, directories 700). Edits only the
   home field of the `root:` line in `/etc/passwd` to `/etc/dropbear/home`,
   writes atomically, and verifies the root line. Copies `/etc/shadow` and
   `/etc/ld.so.cache` to p19 only if p19 has none. Guards the
   `ex5240-Head_main` launch in `/etc/profile.d/ex5240-head.sh`, verifies it
   with `sh -n`, and reads it back. Writes the unit, the wants symlink, the
   drop-in, and `armhf.conf`. Restarts Dropbear with `systemctl daemon-reload`,
   stops the service, kills any remaining `dropbear` process, and starts
   `dropbear.service` so a changed port or host key takes effect, checks
   `is-active`, the host key, and the `MainPID` process. The unit sets
   `KillMode=process`. Removes the dedicated
   `known_hosts` file, verifies SSH from the laptop with the generated key
   (`id; uname -a`, expect `uid=0(root)`), and records and prints the host key
   fingerprint. Sends `__quit__` to end the command loop. The state is saved
   after each mutating step.
6. **Restore the URL.** A second programming session writes the original URL
   back to the profile and number that the state names. The radio starts again.
7. **Reboot verification.** Unless `--no-reboot`, waits at least 10 minutes
   (600 seconds) for SSH, records the Dropbear main PID
   (`systemctl show -p MainPID --value dropbear.service`) over SSH, runs
   `systemctl reboot`, and waits at least 10 minutes (600 seconds) for SSH on
   the verified target, the last IP, the ARP table by the radio's WLAN MAC
   (refreshed while waiting), `--radio-ip`, and mDNS
   `stm32mp1-ex5240.local`. A larger `--timeout` extends the wait. The
   QuickBoot shutdown does not happen every time; the radio may restart on
   its own or stay off. If it stays off, the user presses the power button
   once the microphone LEDs turn off. The installer prints this instruction.
   It accepts a changed Dropbear PID or an observed down and up transition.
   The radio uses QuickBoot resume, which preserves the kernel boot ID and
   uptime but resets PIDs. It verifies `id; uname -a` again,
   checks for root, and uses the verified address in the state, summary,
   `InstallReport` and printed SSH command. With `--no-reboot`, the user
   power-cycles the radio later and runs `status`; a state-save failure after
   a successful reboot is a warning, not a failed reboot.
8. **Final output.** Private key path, radio IP, exact `ssh` command, host key
   fingerprint, verification result, backup and state paths, and the uninstall
   command.

If any step after the URL write fails, the installer attempts to restore the
URL, keeps the state and backups, and prints the failing step and recovery
commands. Rerunning `install` is idempotent: it restarts Dropbear, updates the
bundle, key, unit, and drop-in, refreshes the `known_hosts` entry, keeps
existing state and backups, and does not overwrite the private key. The state
records the key path and SSH port; `status` and `uninstall` use them unless
overridden.

## Diagnosis decision tree

Start with:

```sh
tmd750-linux status
tmd750-linux config
```

`status` identifies the radio, says whether the original URL is back, checks the
key, tries SSH, and prints the `systemctl is-active dropbear.service` state
(`active`, `inactive`, `failed`, `activating` and so on), `id`, and `uname` when
reachable. It reads the URL from the radio, which then starts again, only when
the state names a payload. It uses the key path and SSH port recorded in the
state unless overridden. An explicit `--radio-ip` takes precedence over the
state IP; when no IP is known, it falls back to the ARP table by the recorded
MAC. It exits 0 only when the radio is found and SSH succeeds; otherwise it
prints the report and exits 1.

### Radio not found on USB

- Check the cable is in the main unit's USB-C port and the radio is powered.
- Try the panel port and `--port <PATH>`.
- On Linux, check `ls /dev/ttyACM* /dev/ttyUSB*` and permissions (dialout
  group). On macOS, check `/dev/cu.usbmodem*`. On Windows, check Device Manager
  for the COM port and pass `--port COM<N>`.

### The radio stops answering

- The error says `turn the radio off and on`. Send the radio nothing more until
  the user has done that, and turned WLAN (Menu 710) off.
- `nothing was changed` in the error means what it says: run the command again.
- If the payload was stored before, for example when the restore at the end of
  an install failed like this, run `tmd750-linux restore-url`.

### The installer reports blockers

- The message lists all of them, and nothing was written. See
  [Troubleshooting](troubleshooting.md#the-installer-reports-blockers).
- Firmware other than 1.02 and 1.03, or a type other than `K,2,1`: compare the
  printed identity with `docs/firmware.md`, which says how support is added.

### Wi-Fi

- Confirm the radio is associated with the same LAN as the computer.
- Confirm the radio has an IP in the same subnet (the router's DHCP table).
- Supply fresh credentials with `--wlan-ssid` and `--wlan-password` if the
  stored password is stale.

### Laptop IP or firewall

- The installer prints the chosen laptop IP and HTTP port. Confirm the radio
  can reach it: from another LAN host, `curl http://<laptop-ip>:<port>/x`
  should return the minimal XLX host file.
- If the default route is not the LAN the radio uses, pass `--laptop-ip
  <LAN-IP>`.
- Allow inbound TCP on that port in the host firewall (macOS Application
  Firewall prompt, `ufw allow <port>/tcp`, Windows Defender Firewall).
- Guest Wi-Fi or AP isolation blocks client-to-client traffic; use the same
  SSID/VLAN without isolation.

### No `/p` request (timeout waiting for the radio)

- The radio restarts after the MCP write and answers about 10 to 13 seconds
  after exit; WLAN association adds time. Wait for the timeout.
- Check the first URL is reachable: the default is
  `http://<laptop-ip>:<port>/x`, served by the installer. If the radio's
  `wget` requires HTTPS, pass `--probe-url <short HTTPS URL>` (the payload
  length check covers both).
- Power-cycle the radio and watch the installer output with `-v`, which logs
  HTTP requests and commands.
- The `/p` script uses `wget --post-file` when supported and `--post-data`
  otherwise; the installer checks that the radio's `wget` supports one of
  them. The `--post-data` form is limited by the shell argument size and drops
  NUL bytes, so very large command output should stay below that limit. The
  loop is bounded by iterations, not wall-clock time, and runs commands in a
  private temporary directory with `umask 077`.
- On timeout the installer restores the URL best effort. Rerun `install`
  after fixing the network.

### SSH denied (permission denied)

- Confirm the key: `ls -l ~/.ssh/tmd750-linux_ed25519*` and use `--identity`
  if the key is elsewhere.
- On the radio (command channel or console), check
  `/etc/dropbear/home/.ssh/authorized_keys` is 600, the directory is 700, and
  the file contains the public key line.
- Check `/etc/passwd` root's home is `/etc/dropbear/home`; the p19 passwd
  overrides the rootfs. `/etc/dropbear/authorized_keys` is parity and is not
  read for root.
- Check `/etc/shadow` on p19: an existing p19 shadow is left alone; the factory
  root password is empty and key login works.
- Check the host key and `known_hosts`: the tool uses a dedicated `known_hosts`
  in the state directory, quotes its path for OpenSSH, and refreshes the entry
  before verification on each install, so a reinstall accepts a changed host
  key. The printed `ssh` command prompts once and the installer prints the
  fingerprint.
- On Windows, `ssh` may reject a key with open permissions; restrict the key
  file ACL to the current user.

### Dropbear not running

- Over SSH or the command channel: `systemctl is-active dropbear.service`,
  `systemctl status dropbear.service`, `ps | grep dropbear`.
- Check `/etc` is the p19 overlay: `grep ' /etc ' /proc/mounts` shows
  `upperdir=/mnt/upper`. If p19 is not mounted, the panel program mounts it
  late; reboot and check again.
- Check the unit and drop-in exist on p19:
  `/etc/systemd/system/dropbear.service`,
  `/etc/systemd/system/multi-user.target.wants/dropbear.service`,
  `/etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf`.
- The panel program restarts `wpa_supplicant@wlan0.service` after mounting
  p19; the drop-in's `ExecStopPost` starts Dropbear when the live WLAN unit
  fails without its config.
- Start it manually: `systemctl daemon-reload; systemctl start
  dropbear.service`.
- Check the binary runs: `LD_LIBRARY_PATH=/etc/dropbear/lib
  /etc/dropbear/dropbear -V` should print `Dropbear v2022.83`.
  `LD_LIBRARY_PATH=/etc/dropbear/lib /lib/ld-linux-armhf.so.3 --list
  /etc/dropbear/dropbear` should resolve every library.

### URL not restored

- `tmd750-linux restore-url` writes the original URL of the state back. It says
  so when that is done already.
- Without a state file, or for another URL, see
  [Recovery](recovery.md#restore-the-reflector-hosts-url).
- `--keep-url` leaves the injected URL in the radio on purpose; restore it
  later with `restore-url`.

### IP changed after reboot

- The installer reads the WLAN MAC from `/sys/class/net/wlan0/address` before
  reboot and tries the verified target, the last IP, the ARP table by MAC
  (refreshed while waiting), `--radio-ip`, and mDNS `stm32mp1-ex5240.local`.
  The verified address is used in the state, summary and printed SSH command.
- Find the new address in the router's DHCP table or with `arp -a` /
  `ip neigh`, then pass `--radio-ip <IP>` to `install`, `status`, or
  `uninstall`. For `status` and `uninstall`, an explicit `--radio-ip` overrides
  the recorded state IP; `install` also tries it as an SSH candidate.
- SSH directly: `ssh -i ~/.ssh/tmd750-linux_ed25519 root@<new-ip>`.

### p19 not mounted or full

- The installer checks `/proc/mounts` for the `/etc` overlay with
  `upperdir=/mnt/upper` and checks `df -k /mnt` or `/etc`. If p19 is not
  mounted, it stops and reports it; reboot and retry.
- p19 is 50 MiB; the bundle is about 2.65 MB. Free space by removing old
  `/etc/dropbear.backup-*` directories or unused files on p19.
- The v1.03 update auto-formats p19 on a bad ext4 or timeout; check with
  `e2fsck -fn` on the p19 partition from a console.

### Panel port only

- The panel port needs settle and re-enumerates when the radio starts; the
  library waits for both. The main unit is preferred when both are connected.
- Pass `--port <PATH>` if auto-detection picks the wrong port.
- Prefer the main unit's USB-C port for the install.

### Windows

- Install the USB serial driver and note the COM port; pass `--port COM<N>`.
- Use Windows OpenSSH (`ssh` in `System32\OpenSSH`). If `ssh` rejects the
  private key permissions, restrict the key file ACL to the current user.
- ARP parsing supports the Windows `arp -a` format.
- CI tests the core logic on Windows; hardware and emulator tests run on
  macOS and Linux. Windows support is best effort.

## Recovery procedures

Exact commands depend on the radio's IP and key path. Use `<radio-ip>` and
`~/.ssh/tmd750-linux_ed25519` as placeholders.

### Restore the URL from the laptop

```sh
tmd750-linux restore-url
# or, with a config file or explicit port:
tmd750-linux --config ~/.config/tmd750-linux/config.toml restore-url --port /dev/cu.usbmodemXXXX
```

### Restore the URL and check state

```sh
tmd750-linux status
tmd750-linux status --radio-ip <radio-ip>
```

### Reinstall (idempotent)

```sh
tmd750-linux install
tmd750-linux install --laptop-ip <LAN-IP> --radio-ip <radio-ip>
```

The private key is never overwritten; an existing key is reused. A reinstall
restarts Dropbear, applies a changed `--ssh-port` or `--host-key` mode,
refreshes the dedicated `known_hosts` entry, and tries an explicit `--radio-ip`
as an SSH candidate.

### Uninstall

```sh
tmd750-linux uninstall
tmd750-linux uninstall --radio-ip <radio-ip>
```

`uninstall` removes the installed files, unit, drop-in, and wants link,
restores `/etc/passwd` and `/etc/profile.d/ex5240-head.sh` from the backup,
removes optional files if they were added, and stops Dropbear last with
`systemctl --no-block stop` so the SSH session running the cleanup finishes.
Then it restores the URL when the state names a payload; without one, the radio
does not have to be on USB. It prints the removed paths and whether passwd was
restored, and removes the dedicated `known_hosts` file in the state directory
when SSH cleanup succeeds. It saves the cleanup state before restoring the URL,
so a failed URL restore does not lose the cleanup result. On a radio that was
already modified before the installer ran, the saved passwd is the
already-edited file, so root's home stays `/etc/dropbear/home`; the pre-install
`armhf.conf`, if any, is in the `/etc/dropbear.backup-*` directory on the radio.
The private key stays on the computer. `status` and `uninstall` use the recorded
key path and SSH port unless overridden.

### SSH login and service checks

```sh
ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip>
ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip> 'systemctl is-active dropbear.service'
ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip> 'grep " /etc " /proc/mounts; df -k /mnt'
ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip> 'LD_LIBRARY_PATH=/etc/dropbear/lib /etc/dropbear/dropbear -V'
```

### Serial console

When SSH and the command channel are both unavailable, use the panel serial
console documented in `docs/recovery.md`. Log in as root and run:

```sh
grep ' /etc ' /proc/mounts
ls -l /etc/dropbear /etc/systemd/system/dropbear.service
cat /etc/passwd
systemctl daemon-reload
systemctl start dropbear.service
systemctl is-active dropbear.service
```

Restore the backed-up passwd from the radio's backup directory:

```sh
ls -d /etc/dropbear.backup-*
cp /etc/dropbear.backup-<timestamp>-<pid>-<counter>/passwd /etc/passwd
```

Then restore the URL from the laptop with `tmd750-linux restore-url`.

### Host-file injection

The injected URL is the recovery channel. With `--keep-url` the URL stays in
the radio, so a power-cycle makes the radio contact the laptop again. Serve
the command channel by running `tmd750-linux install` (it writes the URL and
waits) or use a short-lived local server that serves `/x`, `/p`, `/cmd`, and
`/out` as described in `docs/architecture.md`. Send `__quit__` to end the
command loop when done.

### Panel keys stop responding or interactive SSH shows panel startup spam

- Check for two panel programs: `ps -ef | grep "[e]x5240-Head_main"`.
- Check the guard in `/etc/profile.d/ex5240-head.sh` and run
  `sh -n /etc/profile.d/ex5240-head.sh`.
- Rerun `tmd750-linux install` with the updated binary to add the guard; it
  leaves an existing guard alone. Reboot if two instances are already running.
- Restore the original script from the p19 backup directory if needed.

### p19 backup

The installer keeps `state.json` and `.d750` backups of the radio's settings in
the state directory on the laptop (`state_dir`), and the p19 file backups under
`/etc/dropbear.backup-<timestamp>-<pid>-<counter>/` on the radio. The state
records the p19 backup directory path, the `.d750` backup paths, the original
URL, the original passwd, and the added files. A `before-install-*.d750` holds
Wi-Fi passwords: never post one. Restore a file from the radio backup:

```sh
cp /etc/dropbear.backup-<timestamp>-<pid>-<counter>/<file> /etc/<file>
```

On the laptop, inspect the state with `tmd750-linux status` and the state
directory printed by the installer. `uninstall` uses the state to restore
`/etc/passwd` and remove only the files the installer added. The p19 copies
are lost if p19 is reformatted or damaged.

### e2fsck checks

From a console or SSH, check the active rootfs and p19 read-only first:

```sh
e2fsck -fn <p19-partition>
```

Run a repair only when the radio is not mounting the partition.

## Configuration examples

`tmd750-linux config --print-default` prints the example configuration.
`tmd750-linux config` with no flags prints the effective configuration and the
resolved config path, state directory and identity. Create a config with
`tmd750-linux config --init`.

Example for a multi-homed laptop with a fixed HTTP port and a custom key:

```toml
laptop_ip = "192.168.1.10"
http_port = 8080
identity = "/Users/you/.ssh/tmd750-linux_ed25519"
timeout_seconds = 180
```

Example for a radio with a fixed address and a bundle host key:

```toml
radio_ip = "192.168.1.42"
ssh_port = 22
host_key = "bundle"
verify_reboot = true
```

Example for a first install without reboot verification:

```toml
verify_reboot = false
restore_url = true
```

Example for supplying D-STAR and WLAN settings:

```toml
callsign = "N0CALL A"
gateway_callsign = "N0CALL B"
repeater_server = "dstargateway.org"
wlan_ssid = "MyNetwork"
wlan_password = "my password"
wlan_security = "wpa2-wpa3"
```

Use `--config <PATH>` to select a file, and `-v` to print HTTP requests
(method, path, peer, status) and commands. CLI options override the config
file, and the config file is validated after overrides are applied. See
`docs/configuration.md` for every key.

## Verification

After install:

```sh
ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip> 'id; uname -a'
tmd750-linux status
```

Expect `uid=0(root)` and the radio's kernel. `status` reports the identity,
whether the URL matches the original, the key path, SSH reachability, the
Dropbear service state, and the state path.

Reboot verification is part of `install` unless `--no-reboot` is passed. The
QuickBoot shutdown does not happen every time; the radio may restart on its
own or stay off. If it stays off, wait for the microphone LEDs to turn off,
then press the power button. The installer prints this instruction, records
the Dropbear main PID (`systemctl show -p MainPID --value dropbear.service`)
before reboot, and waits at least 10 minutes (600 seconds) for SSH. It
accepts a changed Dropbear PID or an observed down and up transition. To
verify manually, power-cycle the radio, wait for it to associate with Wi-Fi,
and run the `ssh` command again. If the IP changed, use `--radio-ip` or the
router's DHCP table.

## Testing commands

Default tests need no radio and no firmware:

```sh
cargo test
cargo test --locked
```

Emulator test (needs firmware and `--features emulator`; makes the installer's
own calls to the radio, `check`, `prepare` and `restore`, with the main unit's
firmware; [Testing](testing.md#emulator-test) has the variables for v1.03):

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
  cargo test --release --features emulator --test emulator -- --ignored
```

The kenwood `panel_update` test covers the panel Linux boot, systemd, Dropbear
and SSH. No test drives the whole installer end to end.

Systemd test (checks the p19 overlay from the embedded bundle and, with
firmware and `debugfs`, the v1.03 root filesystem; it reads
`TMD750_V102_RELEASE`, `TMD750_V103_ZIP`, `TMD750_V103_KEY` and
`TMD750_V103_PREFIX_MASK`):

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_V103_KEY=<hex> TMD750_V103_PREFIX_MASK=<hex> \
  cargo test --release --test systemd -- --ignored
```

The kenwood `panel_update` test needs Linux or macOS with `bwrap`,
`qemu-arm-static`, `mke2fs`, `debugfs`, `ssh`, `ssh-keygen`, `nsenter`,
`pgrep`, and 8 GB temporary space.

Kenwood `panel_update` test with this repository's bundle:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_DROPBEAR_BUNDLE="$PWD/bundle" \
  cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu \
    --test panel_update -- --ignored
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

Podman container on macOS: run the Linux-dependent tests in a Linux container
with the firmware directory mounted and `TMPDIR` on a volume. `bwrap` needs
`--cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add NET_BIND_SERVICE` in
addition to the security options; without `SYS_ADMIN` it fails with
`Creating new namespace failed: Operation not permitted`. If the podman machine
does not share the host path, copy the repository and firmware into the
container with `podman cp`:

```sh
podman run --rm -it \
  --security-opt unmask=ALL --security-opt label=disable \
  --cap-add SYS_ADMIN --cap-add NET_ADMIN --cap-add NET_BIND_SERVICE \
  -v "$PWD:/work" -v /path/to/firmware:/firmware:ro \
  -e TMPDIR=/tmp -e TMD750_V102_RELEASE=/firmware/release.bin.gz \
  -e TMD750_V103_ZIP=/firmware/TM-D750_V103.zip \
  -e TMD750_V103_KEY=<hex> -e TMD750_V103_PREFIX_MASK=<hex> \
  -e TMD750_DROPBEAR_BUNDLE=/work/bundle \
  -w /work rust:1.99.1-bookworm \
  sh -c 'apt-get update && apt-get install -y bubblewrap qemu-user-static e2fsprogs openssh-client util-linux procps && cargo test --release --test systemd -- --ignored'
```

See `docs/testing.md` for the full prerequisites and the live checklist.

## Submodule, bundle, and release updates

### Update the kenwood submodule pin

```sh
cd kenwood
git fetch
git checkout <new-commit>
cd ..
git add kenwood
git commit -m "build: pin kenwood to <short-commit>"
```

Kenwood crate changes go in the `kenwood` repository, not inside the
submodule. After a pin update, run the checks.

### Update the bundle

1. Replace the files under `bundle/` (layout mirrors `/etc/dropbear`).
2. Update `bundle/manifest.json` with names, sizes, SHA-256, modes, licenses,
   and the Dropbear version.
3. Update `bundle/LICENSES/` for any changed third-party component.
4. Run `cargo test` (the bundle tests verify the embedded files and hashes)
   and the kenwood `panel_update` test with `TMD750_DROPBEAR_BUNDLE="$PWD/bundle"`.
5. Commit the bundle, manifest, and licenses together.

Never add Kenwood firmware images or firmware keys to the repository.

### Release process

1. Ensure the checks pass on Rust 1.99.0 and 1.99.1.
2. Update the version in `Cargo.toml` and `Cargo.lock` per SemVer and the
   pre-1.0 policy.
3. Update release notes and the README "Verified on" table with installer
   results; keep independent backup checks in `docs/testing.md`.
4. Tag `v<version>` and push the tag. The release workflow builds macOS
   (arm64, x86_64), Linux (x86_64, aarch64), and Windows (x86_64) binaries and
   uploads them with SHA-256 checksums to the GitHub Release. Linux binaries
   are built on Ubuntu 22.04 (glibc 2.35) and need `libudev.so.1` at runtime.
   Every archive includes `LICENSE`, `LICENSES/` (from `bundle/LICENSES/`),
   and `BUNDLE-README.md`.
5. `cargo install --git https://github.com/swiftraccoon/tmd750-linux` is the
   fallback.

See `CONTRIBUTING.md` for the commit conventions and checks.
