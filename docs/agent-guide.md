# Agent guide

Playbook for agents helping a user get persistent SSH access to the Linux
system in a Kenwood TM-D750 operation panel, and for diagnosing and recovering
from failures. For the human-facing version of the same material, see
`docs/getting-started.md`, `docs/troubleshooting.md`, and `docs/recovery.md`.

The [Verified on table](../README.md#verified-on) records live runs of versions
0.1, 0.2.0 and 0.3.0 on firmware 1.03, on a previously modified radio; the
independent USB configuration reads are in
[Testing](testing.md#independent-usb-backup). No live run on v1.02 is recorded.
See [Testing](testing.md) for automated results and the gaps. Report only
observed output and label inferences.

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
radio IP, the exact `ssh` command, the host key fingerprint, whether the
original URL is back, the verification result, and the backup and state paths.
When SSH works, but the URL is not back or the reboot is not verified, it prints
all this and exits 1. Do not kill the installer to end it: one Ctrl-C or
`SIGTERM` makes it put the URL back first, which can take some seconds.

Useful options: `--laptop-ip`, `--radio-ip`, `--port`, `--identity`,
`--probe-url`, `--http-port`, `--ssh-port`, `--state-dir`, `--timeout`,
`--no-reboot`, `--keep-url`, `--host-key <generate|bundle>`, `--callsign`,
`--gateway-callsign`, `--repeater-server`, `--wlan-ssid`, `--wlan-password`,
`--wlan-security` and `--check`. Global options: `--config <PATH>` and
`-v`/`--verbose`. `install --check` prints the planned changes and blockers and
exits 0 only when the radio is ready. It makes none of the changes, but the
radio starts again.

## Preflight

Check these before running the installer, or let the installer check them:

1. **Firmware.** `1.02` or `1.03` with type `K,2,1`; see `docs/firmware.md`.
2. **DV Gateway Mode.** Menu 650 must be `Off`.
3. **WLAN.** Have the user turn Menu 710 off when it is on; the installer turns
   it on. With WLAN on, a radio stopped answering in 2 of 27 reads of its
   memory. Nothing is written then; the radio has to be turned off and on.
4. **Wi-Fi network.** Menu 711 holds a network that the radio joins by itself,
   or the user supplies `--wlan-ssid` and the password. A stale Wi-Fi password
   is a known cause of a timeout; supply fresh credentials. Do not ask for the
   password: have the user put it in `TMD750_LINUX_WLAN_PASSWORD`, as in
   [Configuration](configuration.md#supply-d-star-and-wlan-settings), and run
   the installer in that shell.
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
   number selected in the profile in use. The radio starts again. When WLAN is
   on, a session of about a second turns it off before, with a restart of its
   own, and the long one turns it on again.
3. **Wait for the radio.** The HTTP server records the peer address of the
   first `/x` or `/p` request as the radio's IP. The default timeout is 120
   seconds (`--timeout`). On timeout the installer restores the URL and says
   what to check: WLAN and its password, the network, the laptop IP, and the
   firewall.
4. **Root command channel.** The radio fetches `/p` and runs the command loop:
   fetch `/cmd`, run it with `/bin/sh`, append an exit marker, post the output
   to `/out`, repeat. The installer sends one command at a time and checks the
   exit marker.
5. **Install on p19.** Verifies root, `/etc/version` or `/etc/os-release`,
   the `/etc` overlay with `upperdir=/mnt/upper`, free space, and the `wget`
   post mode. Saves `/etc/passwd` and `/etc/profile.d/ex5240-head.sh` in the
   state on the laptop, as they were before the first install. Downloads the
   bundle into `/etc/dropbear/`, verifies its SHA-256 sums, and checks that
   Dropbear runs with its libraries. Provides the host key as `--host-key` says.
   Writes the public key to `/etc/dropbear/home/.ssh/authorized_keys` (600,
   directory 700) and edits root's home in `/etc/passwd` to
   `/etc/dropbear/home`. Copies `/etc/shadow` and `/etc/ld.so.cache` to p19 only
   if p19 has none. Puts a guard against a second panel program in front of
   `/etc/profile.d/ex5240-head.sh`. Writes the unit, the wants symlink, the
   drop-in, and `armhf.conf`, restarts Dropbear, and checks that it runs. Then
   verifies SSH from the laptop with the key (`id; uname -a`, expect
   `uid=0(root)`), records and prints the host key fingerprint, and sends
   `__quit__` to end the command loop. The state is saved after each mutating
   step.
   [Architecture](architecture.md#install-state-machine) has the details.
6. **Restore the URL.** A second programming session writes the original URL
   back to the profile and number that the state names, after a short one that
   turns WLAN off. The radio starts again after each.
   After a failure it tries once more, unless the radio has to be turned off and
   on first. If the URL is still not back, it skips the reboot and says what is
   left to do.
7. **Reboot verification.** Unless `--no-reboot`, waits for SSH, notes which run
   of Dropbear answers (main PID, start time, boot ID), runs `systemctl reboot`,
   and waits until another run answers on the verified target, the last IP, the
   ARP table by the radio's WLAN MAC (refreshed while waiting), `--radio-ip`, or
   mDNS `stm32mp1-ex5240.local`. Each wait lasts at least 10 minutes (600
   seconds), or longer with a larger `--timeout`. The QuickBoot shutdown does
   not happen every time; the radio may restart on its own or stay off. If it
   stays off, the user presses the power button once the microphone LEDs turn
   off. The installer prints this instruction. With `--no-reboot`, the user
   power-cycles the radio later and runs `status`.
8. **Final output.** Private key path, radio IP, exact `ssh` command, host key
   fingerprint, whether the URL is back, verification result, backup and state
   paths, and the uninstall command.

If a step after the URL write fails, or after Ctrl-C, the installer restores the
URL, keeps the state and backups, and exits with an error. If the URL is not
back, it prints the steps that are left. A second Ctrl-C ends it at once,
without the restore.

A second `install` keeps the record of the original URL, `/etc/passwd`, and
panel profile. It restarts Dropbear, updates the bundle, key, unit, and
drop-in, refreshes the `known_hosts` entry, and does not overwrite the private
key. On another radio, it keeps the state of the first one in `radio-<MAC>` in
the state directory. The state records the key path and SSH port; `status` and
`uninstall` use them unless overridden.

## Diagnosis decision tree

Start with:

```sh
tmd750-linux status
tmd750-linux config
```

`status` checks the key, tries SSH for up to 15 seconds, and prints the
`systemctl is-active dropbear.service` state (`active`, `inactive`, `failed`,
`activating` and so on), `id`, and `uname` when reachable. Then it identifies
the radio on USB and says whether the original URL is back. It reads the URL
from the radio, which then starts again, only when the state names a payload.
It uses the key path and SSH port recorded in the state unless overridden. It
tries only `--radio-ip` when that is given, or else the addresses that the ARP
table has for the recorded MAC and then the recorded IP. It does not try SSH
when no install is recorded. It exits 0 only when the radio is found and SSH
succeeds; otherwise it prints the report and exits 1.

`config` prints a comment in place of a set Wi-Fi password. Do not print the
configuration file itself: it can hold the password.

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
- On timeout the installer restores the URL. Run `install` again after fixing
  the network.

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

- An install that exits 1 with `Original URL restored: no` has set up SSH, and
  only the URL is left to do.
- `tmd750-linux restore-url` writes the original URL of the state back; see
  [below](#restore-the-url-from-the-laptop). It says so when that is done
  already.
- Without a state file, or for another URL, see
  [Recovery](recovery.md#restore-the-reflector-hosts-url).
- `--keep-url` leaves the injected URL in the radio on purpose; restore it
  later with `restore-url`.

### IP changed after reboot

- The installer reads the WLAN MAC from `/sys/class/net/wlan0/address` before
  reboot and tries the verified target, the last IP, the ARP table by MAC
  (refreshed while waiting), `--radio-ip`, and mDNS `stm32mp1-ex5240.local`.
  The verified address is used in the state, summary and printed SSH command.
- `status` and `uninstall` find the address by the recorded MAC when the ARP
  table of the computer has it. Otherwise look in the router's DHCP table or
  with `arp -a` / `ip neigh`, then pass `--radio-ip <IP>`.
- SSH directly: `ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip>`.

### p19 not mounted or full

- The installer checks `/proc/mounts` for the `/etc` overlay with
  `upperdir=/mnt/upper` and checks `df -k /mnt` or `/etc`. If p19 is not
  mounted, it stops and reports it; reboot and retry.
- p19 is 50 MiB; the bundle is about 2.65 MB. Free space by removing the
  [backups of earlier versions](recovery.md#backups-of-earlier-versions), by
  their full names.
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
- CI tests the core logic on Windows; the recorded runs with a radio were made
  on macOS. Windows support is best effort.

## Recovery procedures

Exact commands depend on the radio's IP and key path. Use `<radio-ip>` and
`~/.ssh/tmd750-linux_ed25519` as placeholders.

### Restore the URL from the laptop

Have the user turn the radio off and on and WLAN (Menu 710) off first.

```sh
tmd750-linux restore-url
# or, with a config file or explicit port:
tmd750-linux --config ~/.config/tmd750-linux/config.toml restore-url --port /dev/cu.usbmodemXXXX
```

### Install again

```sh
tmd750-linux install
tmd750-linux install --laptop-ip <LAN-IP> --radio-ip <radio-ip>
```

An existing private key is reused. The installer restarts Dropbear, applies a
changed `--ssh-port` or `--host-key` mode, refreshes the dedicated `known_hosts`
entry, and keeps the record of the original files. Do not delete the state
directory before it.

### Uninstall

```sh
tmd750-linux uninstall
tmd750-linux uninstall --radio-ip <radio-ip>
```

`uninstall` removes the installed files over SSH and takes the installer's edits
out of `/etc/passwd` and `/etc/profile.d/ex5240-head.sh`. Then it restores the
URL when the state names a payload; without one, the radio does not have to be
on USB. When SSH does not answer within 15 seconds, it still restores the URL,
keeps the record of the installed files, and exits 1: run it again when SSH
works.

It prints what it did and what stays: the settings that an install can change,
the backups, the private key, and the state. Tell the user about these.
[Recovery](recovery.md#uninstall) has the details.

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

If `/etc/passwd` is damaged, write it again from `original_passwd` in
[`state.json`](recovery.md#the-original-files). Dropbear finds the key only when
root's home there is `/etc/dropbear/home`. Then restore the URL from the laptop
with `tmd750-linux restore-url`.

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
- Run `tmd750-linux install` again. It adds the guard, or replaces the one of an
  earlier version. Reboot if two instances are already running. `uninstall`
  takes the guard out.

### State and backups

The installer keeps `state.json` and `.d750` backups of the radio's settings in
the state directory on the laptop (`state_dir`), and nothing on the radio. The
state records the `.d750` backup paths, the original URL, `/etc/passwd` and
panel profile, and the added files. A `before-install-*.d750` holds Wi-Fi
passwords: never post one.

`/etc/dropbear.backup-*` on the radio is from version 0.2.0 or earlier. Do not
restore from it: only the one from before the first install has the files
without the installer's edits.

### e2fsck checks

Check p19 read-only first, with `e2fsck -fn <p19-partition>`; see
[Recovery](recovery.md#checking-p19-with-e2fsck). Run a repair only when the
partition is not mounted.

## Configuration

`tmd750-linux config --print-default` prints the example configuration.
`tmd750-linux config` with no flags prints the effective configuration, without
the Wi-Fi password, and the resolved config path, state directory and identity.
Create a config with `tmd750-linux config --init`.

Example for supplying D-STAR and WLAN settings, with the password in
`TMD750_LINUX_WLAN_PASSWORD`:

```toml
callsign = "N0CALL A"
gateway_callsign = "N0CALL B"
repeater_server = "dstargateway.org"
wlan_ssid = "MyNetwork"
wlan_security = "wpa2-wpa3"
```

Use `--config <PATH>` to select a file, and `-v` to print HTTP requests
(method, path, peer, status) and commands. CLI options override the config
file, and the config file is validated after overrides are applied. See
[Configuration](configuration.md) for every key and for
[common setups](configuration.md#common-custom-setups).

## Verification

After install:

```sh
ssh -i ~/.ssh/tmd750-linux_ed25519 root@<radio-ip> 'id; uname -a'
tmd750-linux status
```

Expect `uid=0(root)` and the radio's kernel. `status` reports the identity,
whether the URL matches the original, the key path, SSH reachability, the
Dropbear service state, and the state path.

Reboot verification is part of `install` unless `--no-reboot` is passed. To
verify manually, power-cycle the radio, wait for it to associate with Wi-Fi,
and run the `ssh` command again. If the IP changed, use `--radio-ip` or the
router's DHCP table.

## Working on the repository

- [Testing](testing.md): the test commands, their environment variables, the
  podman container, and the live checklist. The default tests need no radio and
  no firmware.
- [Contributing](../CONTRIBUTING.md): the checks, commit conventions, the
  `kenwood` submodule pin, bundle updates, and the release process.

Never add Kenwood firmware images or firmware keys to the repository.
