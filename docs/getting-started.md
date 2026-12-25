# Getting started

This guide installs persistent SSH access on a Kenwood TM-D750. You need a
computer, a USB-C cable and the radio on your Wi-Fi network. No prior Linux
experience is required.

The installer does the work in one command. It finds the radio, sets up a
temporary URL on the radio, uses that URL to run a short setup script as root,
installs an SSH server, restores the radio's original URL, reboots the radio,
and checks that SSH works after the reboot. The QuickBoot shutdown can take
several minutes and the radio may stay off; if it does, press the power button
after the microphone LEDs turn off. The installer prints this instruction and
waits at least 10 minutes (600 seconds) for SSH. Use `--no-reboot` if you will
not be at the radio.

## What you need

- A Kenwood TM-D750 on firmware 1.02 or 1.03. See [Firmware](firmware.md) for
  how to check the version.
- An independent copy of your [settings and memories](#back-up-your-settings).
- The radio and the computer on the same LAN and able to reach each other.
  The installer forces WLAN on (Menu 710), uses an existing usable network in
  Menu 711, or adds or updates one from supplied WLAN values.
- Menu 650 (DV Gateway Mode) Off; Direct Mode and Terminal Mode are blockers.
  The installer fills in missing or invalid D-STAR and USB settings, forces
  Menu 664, 710 and 980 to their required values, and preserves other valid
  values. Supplied D-STAR values replace existing valid values.
- A USB-C cable that carries data (not a charge-only cable) to the radio's
  main unit. The panel USB-C port also works, but the main unit is preferred.
- A computer running macOS, Linux or Windows 10/11. An `ssh` client is needed
  to verify the login; macOS, Linux and Windows 10/11 include one.
- Rust 1.99 or newer only if you build the tool from source.

You do not need internet access on the radio. By default the radio talks only
to your computer over your local network.

## Back up your settings

Read the [disclaimer](disclaimer.md) and save your settings and memories
before changing them. Use Kenwood's MCP-D750 or export the configuration to a
microSD card with Menu 800. Copy the file to a private folder on your
computer. Keep each backup under a separate name and record the radio,
firmware, date, time and which change the backup precedes.

Open the saved copy in your programming software and check a few familiar
channels and settings without writing to the radio. Keep the original file.
An export protects programming data only. It cannot recover a damaged
system partition. See [Choosing a backup](recovery.md#choosing-a-backup).

## Step 1: Install the tool

Choose one of these methods.

**Download a release binary.** Open the
[releases page](https://github.com/swiftraccoon/tmd750-linux/releases),
download the archive for your system, unpack it and put `tmd750-linux` (or
`tmd750-linux.exe` on Windows) somewhere on your `PATH`. The Linux archives
are built on Ubuntu 22.04 and need glibc 2.35 or newer and `libudev.so.1`
(package `libudev1` on Debian and Ubuntu). The archive contains `LICENSE`,
`LICENSES/` for the bundled Dropbear components, and `BUNDLE-README.md`.

**Install with Cargo.** If you have Rust 1.99 or newer:

```sh
cargo install --git https://github.com/swiftraccoon/tmd750-linux
```

**Build from source.**

```sh
git clone --recursive https://github.com/swiftraccoon/tmd750-linux.git
cd tmd750-linux
cargo build --release
```

The binary is `target/release/tmd750-linux`. The `--recursive` flag fetches
the `kenwood` submodule, which the build needs.

Check that the tool runs:

```sh
tmd750-linux --help
```

## Step 2: Wi-Fi on the radio (Menu 710 and Menu 711)

The installer turns WLAN on in Menu 710 and uses an existing enabled, usable
network in Menu 711 when you do not supply credentials. If you supply
`--wlan-ssid` and `--wlan-password` (or the matching configuration or
environment values), the installer updates the matching SSID or the first
empty slot and enables it.

If Menu 711 has no usable network and you supply no credentials, the installer
reports a blocker and writes nothing. A non-open network (`wpa2`, `wpa2-wpa3`
or `wpa3`) requires a non-empty password; a missing password is a blocker, and
an existing non-open network with an empty password is not usable. If you
prefer to set up Wi-Fi on the radio first, open Menu 710 and turn WLAN on, then
open Menu 711 and connect it to the same Wi-Fi network as your computer.
Confirm that the radio has an IP address on that network.

The radio uses its stored Wi-Fi profile when it restarts during the install.
If the stored password is stale or the radio is not associated, the installer
will time out waiting for the radio to contact your computer. Supply fresh
credentials with `--wlan-ssid` and `--wlan-password`, or re-enter the Wi-Fi
password in Menu 711.

If your network has a guest mode or client isolation, turn it off for these
two devices, or put both on the same normal network.

## Step 3: D-STAR and USB settings

The panel program only fetches the reflector hosts URL when its D-STAR and
network settings are ready. The installer fills in missing or invalid values,
forces Menu 664, 710 and 980 to their required values, and preserves other
valid values. Supplied `--callsign`, `--gateway-callsign` and
`--repeater-server` values replace existing valid values. Callsigns are 1 to 7
uppercase ASCII letters and digits, padded with spaces to seven characters; the
MY callsign may omit the eighth-character suffix, and a suffix must be A-Z
except G, I and S. A supplied gateway callsign suffix must differ from the MY
callsign suffix.

| Menu | Setting | Installer behavior |
| --- | --- | --- |
| 650 | DV Gateway Mode | Must be `Off`; `Direct Mode` and `Terminal Mode` are blockers |
| 651 | DV Gateway My Callsign | Default `N0CALL A` when missing or invalid; 1 to 7 uppercase ASCII letters and digits padded with spaces to seven characters, optional eighth-character suffix A-Z except G, I and S; `--callsign` replaces the existing value |
| 660 | Gateway Callsign | Derived from the MY callsign with a different suffix (`N0CALL B` for the default) when missing or invalid; 1 to 7 uppercase ASCII letters and digits padded with spaces to seven characters, eighth-character suffix A-Z except G, I and S and must differ from the MY callsign suffix; `--gateway-callsign` replaces the existing value |
| 661 | Gateway RPT Server | Default `dstargateway.org` when missing or invalid; `--repeater-server` replaces the existing value |
| 662 | Gateway Type | `Global` if unrecognized |
| 664 | Reflector Hosts | Forced to `Auto Update` |
| 710 | WLAN | Forced to `On` |
| 711 | Access Point List | Existing usable network, or add or update from supplied WLAN values |
| 980 | USB Function | Forced to `COM+AF In/Out` |
| 986 | DV Gateway Interface | `USB (Panel)` if unrecognized |

Menu 650 must be Off for the programming-mode writes. The installer reads all
settings after identifying the radio, collects every blocker, and prints them
together. If any blocker remains it writes nothing. Run
`tmd750-linux install --check` to print the planned changes and blockers
without writing to the radio; it reads settings in programming mode, so the
radio restarts.

## Step 4: Connect the radio to your computer

Connect a USB-C data cable between the radio's main unit and your computer.
Turn the radio on. The installer finds the radio automatically; if you have
more than one serial device, pass the port with `--port`.

The panel USB-C port also works. If you use the panel port, the radio may
take a moment to settle before the installer can talk to it.

## Step 5: Run the installer

```sh
tmd750-linux install
```

If your computer has more than one network interface (for example Wi-Fi plus
Ethernet, or a VPN), choose the address the radio can reach:

```sh
tmd750-linux install --laptop-ip 192.168.1.10
```

The installer prints each step as it runs. Use `-v` to see the HTTP requests
and commands exchanged with the radio. An explicit `--radio-ip` is tried as an
SSH candidate, and for `status` and `uninstall` it takes precedence over the
address recorded in the state file.

To preview the install without writing to the radio:

```sh
tmd750-linux install --check
```

`--check` reads the radio's settings in programming mode, prints the planned
changes and any blockers, and exits 0 only when the radio is ready. It does not
write the URL, settings, or p19 files, but the radio restarts after the
programming-mode read.

### What happens during the install

1. **Identify the radio.** The installer reads the model, firmware version and
   radio type over USB and prints them. It checks that the firmware is a
   supported write target, reads the D-STAR, WLAN, Reflector Hosts and USB
   settings, and plans the changes. It collects all blockers and stops without
   writing if any remain. Otherwise it applies D-STAR and WLAN settings:
   supplied values replace existing valid values, defaults fill missing or
   invalid values, Menu 664, 710 and 980 are forced to their required values,
   and Menu 711 is updated when WLAN values are supplied.
2. **Prepare the computer.** It finds your LAN IPv4 address, starts a small
   HTTP server on a free port, and loads or generates your SSH key.
3. **Write a temporary URL.** It saves the radio's current XLX reflector hosts
   URL, then writes a short URL that points at your computer. The radio
   restarts.
4. **Wait for the radio.** After the restart, the radio's panel program
   downloads the XLX hosts file from your computer; `ircddbgatewayd` also uses
   the same URL field. The installer records the radio's IP address from that
   request.
5. **Open the root command channel.** The temporary URL also downloads a small
   script that fetches commands from your computer, runs them as root and
   posts the output back. The installer uses this channel for the remaining
   steps.
6. **Install on p19.** The installer checks that `/etc` is on the persistent
   p19 overlay, backs up existing files under
   `/etc/dropbear.backup-<timestamp>-<pid>-<counter>/` on the radio, downloads the Dropbear
   bundle and its libraries into `/etc/dropbear`, installs your public key,
   edits root's home in `/etc/passwd`, writes the systemd unit and the WLAN
   drop-in, and restarts Dropbear. With the default `--host-key generate` it
   removes an existing bundled host key so `dropbear -R` creates a unique key
   (a unique generated key is preserved across reinstalls); with
   `--host-key bundle` it overwrites the host key with the bundled key.
7. **Verify SSH.** It refreshes the dedicated `known_hosts` entry, logs in
   from your computer with your private key, checks that the session is root,
   and records and prints the host key fingerprint.
8. **Restore the URL.** It writes the original XLX URL bytes back and reads
   them back to confirm. The radio restarts.
9. **Verify after reboot.** It waits at least 600 seconds (10 minutes) for
   SSH, records the Dropbear main PID, reboots the radio over SSH, and waits
   at least 600 seconds (10 minutes) for SSH to come back on the verified
   target, the last IP, the ARP table, `--radio-ip` or mDNS. The QuickBoot
   shutdown can stay in progress for several minutes; the radio may stay off,
   so press the power button after the microphone LEDs turn off. The installer
   prints this instruction. It accepts a changed Dropbear PID or an observed
   down and up transition; QuickBoot resume preserves the kernel boot ID and
   uptime but resets PIDs, so the PID is the restart marker. With `--no-reboot`
   it skips this step and prints the SSH command. After a verified reboot it
   logs in again with `id; uname -a`, checks for root, and uses the verified
   address in the summary and SSH command.
10. **Print the result.** It prints your key path, the radio's IP address, the
    exact `ssh` command, the host key fingerprint, the verification result and
    the backup location.

The radio restarts up to three times: after the temporary URL is written,
after the original URL is restored, and for the final reboot verification.
The first two restarts are quick. The final reboot waits through the QuickBoot
shutdown, which can stay in progress for several minutes; the radio may stay
off, so press the power button after the microphone LEDs turn off. The
installer prints when it is waiting and waits at least 10 minutes (600 seconds)
for SSH. If you will not be at the radio, use `--no-reboot`, power-cycle it
yourself later after the microphone LEDs turn off, and run
`tmd750-linux status`.

If a step fails after the temporary URL is written, the installer tries to
restore the original URL, keeps the state and backups, and prints what to do
next. You can rerun `tmd750-linux install` safely; it reuses your key,
restarts Dropbear, applies a changed `--ssh-port` or `--host-key` mode,
refreshes the dedicated `known_hosts` entry, and updates the installed files.
The state records the key path and SSH port, so `status` and `uninstall` use
them unless you override them with flags, environment variables or the
configuration file.

## Step 6: Log in over SSH

When the install succeeds, copy the printed command:

```sh
ssh -i ~/.ssh/tmd750-linux_ed25519 root@192.168.1.42
```

The first connection asks whether to trust the radio's host key. The
installer prints the host key fingerprint so you can compare it. Type `yes`
to save the key in your `known_hosts` file.

You should get a root shell on the radio:

```sh
id
# uid=0(root) gid=0(root) groups=0(root)
uname -a
```

The private key is at `~/.ssh/tmd750-linux_ed25519` by default. It is created
if missing and never overwritten. To use a different key, pass
`--identity /path/to/key` to the installer.

## Step 7: Verify after a reboot

The installer already reboots the radio and verifies SSH by default. The
radio's QuickBoot shutdown can stay in progress for several minutes. Sometimes
the radio restarts on its own and SSH comes back; sometimes it stays off, so
if it does not restart, press the power button after the microphone LEDs turn
off. The installer prints when it is waiting
and waits at least 10 minutes (600 seconds) for SSH. If you will not be at the
radio, use `--no-reboot`, power-cycle it yourself later, and run
`tmd750-linux status`.

The display unit screen powers off with no LEDs, but if the microphone is
plugged in, its LEDs stay lit and light the keys. Only when the microphone
LEDs turn off has the unit actually powered down. Wait for them to turn off
before pressing the power button. To be certain the server starts on a cold
boot, turn the radio off and on with its power switch, wait for it to finish
starting, then run the `ssh` command again.

You can also check the install from your computer:

```sh
tmd750-linux status
```

`status` identifies the radio over USB, reads the XLX URL field and compares
it with the original, checks your key, tries SSH, and reports the Dropbear
service state (`active`, `inactive`, `failed`, `activating` and so on). It
uses the key path and SSH port recorded in the state unless overridden. It
exits 0 only when the radio is found and SSH succeeds; otherwise it prints the
report and exits 1. If the radio's IP address changed, pass `--radio-ip` or
see [Troubleshooting](troubleshooting.md#the-radio-ip-address-changed).

To skip the automatic reboot verification during install, use `--no-reboot`
and power-cycle the radio yourself after the microphone LEDs turn off.

## Step 8: Uninstall

To remove SSH access and restore the radio's files:

```sh
tmd750-linux uninstall
```

The uninstaller removes the installed files, unit, drop-in and wants link,
restores `/etc/passwd` from the backup, removes files it added, restores the
URL if it is still the temporary one, and stops Dropbear last so the SSH
session running the cleanup is not killed early. It prints the removed paths
and whether passwd was restored. It removes the dedicated `known_hosts` file
in the state directory when SSH cleanup succeeds, so the next install accepts
the radio's host key. It saves the cleanup state before restoring the URL, so a
failed URL restore does not lose the cleanup result. Your
private key stays on your computer. On a radio that was already modified
before the installer ran, the saved `/etc/passwd` is the already-edited file,
so root's home stays `/etc/dropbear/home`; the pre-install `armhf.conf`, if
any, is in the `/etc/dropbear.backup-*` directory on the radio.

If the URL was not restored (for example after an interrupted install), run:

```sh
tmd750-linux restore-url
```

See [Recovery](recovery.md) for manual removal and recovery without SSH.

## If something goes wrong

Start with [Troubleshooting](troubleshooting.md). The most common causes are
Wi-Fi not associated (Menu 710 and Menu 711), no usable Menu 711 network and
no credentials supplied, the wrong laptop IP address, a firewall blocking the
HTTP port, DV Gateway Mode not being `Off` (Menu 650), and the radio being on a
different subnet from the computer. Run `tmd750-linux install --check` to see
the planned changes and blockers before writing; it restarts the radio after
reading settings in programming mode.
