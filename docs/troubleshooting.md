# Troubleshooting

This page lists common problems and how to fix them. Run the installer with
`-v` to see the HTTP requests and commands exchanged with the radio. Exit code
`0` means success, `1` means a failure and `2` means a usage error.

If you need to undo a change or recover the radio without SSH, see
[Recovery](recovery.md).

## Quick checks

```sh
tmd750-linux status
```

`status` identifies the radio over USB, reads the XLX URL field and compares
it with the original, checks your key, tries SSH, and reports the Dropbear
service state (`active`, `inactive`, `failed`, `activating` or another
systemd state) when reachable. It needs the radio connected by USB and, for
the SSH checks, on the network. It uses the key path and SSH port recorded in
the state file unless you override them. It exits 0 only when the radio is
found and SSH succeeds; otherwise it prints the report and exits 1.

To preview what the installer would change without writing to the radio:

```sh
tmd750-linux install --check
```

It reads the radio's settings in programming mode, prints the planned changes
and every blocker, and exits 0 only when the radio is ready. It writes nothing,
but the radio restarts after the programming-mode read.

## The radio is not found on USB

**Symptom:** The installer stops before writing anything and says it cannot
find the radio.

**Causes and fixes:**

- **Charge-only cable or bad port.** Use a USB-C data cable and try another
  USB port on the computer.
- **Radio is off or still starting.** Turn the radio on and wait for it to
  finish booting.
- **Another program holds the serial port.** Close radio programming tools,
  terminal programs and other serial monitors, then rerun.
- **Wrong port selected.** List the serial ports and pass the right one:

  ```sh
  tmd750-linux install --port /dev/cu.usbmodem1234
  ```

  On Linux the port is usually `/dev/ttyACM0` or `/dev/ttyUSB0`; on Windows it
  is `COM3`, `COM4` and so on.
- **Panel port only.** See [Panel port only](#panel-port-only).
- **USB hub or extension cable.** Connect the radio directly to the computer.

## Wi-Fi is not associated or the password is stale

**Symptom:** The installer reports a Menu 711 blocker, or it writes the URL
and then times out waiting for the radio to contact your computer.

**Causes and fixes:**

- Run `tmd750-linux install --check` to see the planned WLAN changes and
  blockers; it reads settings in programming mode, so the radio restarts.
- The installer forces WLAN on in Menu 710 and uses an existing enabled, usable
  network in Menu 711 when you supply no WLAN values. `--wlan-ssid` alone
  updates or enables an existing matching SSID; adding to the first empty slot
  needs a password for non-open security or `--wlan-security open`.
  `--wlan-password` or `--wlan-security` alone updates the first usable
  network. The `wlan_security` default `wpa2-wpa3` applies only to a new slot.
- If Menu 711 has no usable network and you supply no credentials, the
  installer reports a blocker and writes nothing. A full access point list is a
  blocker only when adding a new network whose SSID is not already present.
  A non-open network (`wpa2`, `wpa2-wpa3` or `wpa3`) requires a non-empty
  password; a missing password is a blocker, and an existing non-open network
  with an empty password is not usable. Clear a slot in Menu 711 or supply
  credentials.
- Open Menu 710 and confirm WLAN is On. Open Menu 711 and confirm the radio is
  connected to the same Wi-Fi network as your computer. Re-enter the Wi-Fi
  password if it may have changed.
- Confirm the radio has an IP address on that network. The radio's IP address
  is often visible in the menu or on your router's client list.
- If your router has a guest network or client isolation, put the radio and
  computer on the same normal network.
- The radio does not need internet access. It only needs to reach your
  computer on the local network.
- After fixing Wi-Fi, power-cycle the radio and rerun `tmd750-linux install`.
  The installer restores the original URL on timeout, but a power cycle makes
  sure the radio starts cleanly.

## Laptop IP, firewall or subnet

**Symptom:** The radio is on Wi-Fi but never reaches the HTTP server, or the
installer chose an address the radio cannot reach.

**Causes and fixes:**

- **Wrong interface.** If the computer has Wi-Fi and Ethernet, a VPN, or
  several network adapters, the default route address may not be the one the
  radio can reach. Pass the right address:

  ```sh
  tmd750-linux install --laptop-ip 192.168.1.10
  ```

  Find it with `ipconfig getifaddr en0` on macOS, `ip -4 addr` on Linux, or
  `ipconfig` on Windows.
- **Different subnet.** The radio and computer must be on the same LAN and
  subnet, for example both `192.168.1.x`. A router that puts wireless clients
  on a separate subnet from wired clients will block the connection.
- **Firewall.** Allow inbound TCP connections to the installer on your
  computer. The installer prints the port it chose. If your firewall asks,
  allow the connection. To use a known port, pass `--http-port 8080` and allow
  TCP 8080.
- **VPN.** A VPN can capture the default route and hide the LAN address. Pass
  `--laptop-ip` with the LAN address, or disconnect the VPN during install.
- **Access point isolation.** Some access points block wireless clients from
  talking to each other. Disable client isolation for the radio and computer.

## The radio did not contact the laptop

**Symptom:** The installer prints a timeout after writing the URL.

**Causes and fixes:**

1. Check Wi-Fi (Menu 710 On and Menu 711 associated) and that the radio and
   computer are on the same LAN. A stale Wi-Fi password is a known cause;
   supply fresh credentials with `--wlan-ssid` and `--wlan-password`.
2. Check your firewall and the laptop IP address as described above.
3. Check that DV Gateway Mode (Menu 650) is off.
4. Run `tmd750-linux install --check` to confirm the D-STAR and USB settings
   are ready. The installer fills in missing or invalid values for Menu 651,
   660, 661, 662 and 986, forces Menu 664 to `Auto Update`, Menu 710 to `On`
   and Menu 980 to `COM+AF In/Out`, and preserves other valid values.
5. Power-cycle the radio and rerun `tmd750-linux install`.
6. Try a fixed HTTP port with `--http-port 8080` and allow it in the firewall.
7. If the radio's firmware or network requires HTTPS for the first URL, pass a
   short trusted HTTPS URL with `--probe-url`. It must start with `http://` or
   `https://`, and the whole payload must stay at most 96 bytes.

On timeout the installer restores the original URL as a best effort. If the
restore also fails, run `tmd750-linux restore-url` while the radio is on USB.

## DV Gateway Mode is on

**Symptom:** The installer reports a Menu 650 blocker and writes nothing.

**Fix:** Set DV Gateway Mode to `Off` in Menu 650, then rerun
`tmd750-linux install`. The radio refuses programming-mode writes in
`Direct Mode` and `Terminal Mode`. `install --check` reports this blocker
without writing; the radio restarts after the programming-mode read.

## D-STAR or WLAN settings are not ready

**Symptom:** The installer reports blockers before writing the URL, or the
radio never contacts the laptop.

**Causes and fixes:**

- **Menu 650 DV Gateway Mode is `Direct Mode` or `Terminal Mode`.** Set it to
  `Off`. Both are blockers because programming-mode writes require Off.
- **Menu 711 has no usable network and no credentials were supplied.** An
  existing non-open network with an empty password is not usable. Supply
  `--wlan-ssid` and `--wlan-password` (and optionally `--wlan-security`), or
  configure a network in Menu 711.
- **Menu 711 access point list is full.** This is a blocker only when adding a
  new network whose SSID is not already present. Clear a slot in Menu 711,
  then rerun the installer.
- **A D-STAR or USB setting is missing or invalid.** The installer fills in
  Menu 651 `N0CALL A`, Menu 660 `N0CALL B` (derived from the MY callsign with
  a different suffix), Menu 661 `dstargateway.org`, Menu 662 `Global` and Menu
  986 `USB (Panel)`, forces Menu 664 to `Auto Update`, Menu 710 to `On` and
  Menu 980 to `COM+AF In/Out`, and preserves other valid values. Supplied
  `--callsign`, `--gateway-callsign` and `--repeater-server` values replace
  existing valid values. Callsigns are 1 to 7 uppercase ASCII letters and
  digits, padded with spaces to seven characters; the MY callsign may omit the
  eighth-character suffix, and a suffix must be A-Z except G, I and S. A
  supplied gateway callsign suffix must differ from the MY callsign suffix; an
  equal suffix is a blocker. WLAN values update Menu 711 as described above.
- Run `tmd750-linux install --check` to see the planned changes and every
  blocker together. The installer writes nothing if any blocker remains; the
  radio restarts after the programming-mode read.
- After fixing the blocker, rerun `tmd750-linux install`.

## Unsupported firmware

**Symptom:** The installer prints the radio identity and says the firmware is
not a supported write target.

**Causes and fixes:**

- The installer supports firmware 1.02 and 1.03. Check the version printed in
  the identity line and compare it with [Firmware](firmware.md).
- The firmware string must match a write target known to the bundled
  `kenwood-tmd750` crate. Firmware 1.02 and 1.03 with type `K,2,1` are
  admitted. The emulator URL write, read-back and restore tests and the
  installer radio-flow tests pass on v1.02 and v1.03.
- The live v1.03 installer and status checks passed; v1.02 live verification
  is pending. If your radio reports another string (for example the deck
  version `1.01`), the installer prints the observed identity so it can be
  reported and added to `WRITE_TARGETS`.
- Update the radio to a supported firmware version and retry.

## p19 is not mounted or is full

**Symptom:** The installer stops after the root command channel opens and
reports that `/etc` is not on the expected overlay or that p19 has too little
free space.

**Causes and fixes:**

- The installer checks that `/etc` is an overlay with `upperdir=/mnt/upper`.
  If p19 is not mounted, the panel program did not mount it or p19 is damaged.
  Power-cycle the radio and retry. If it persists, see
  [Recovery](recovery.md#p19-backups-and-restore).
- p19 is 50 MiB and the bundle is about 2.65 MB. Check free space from the
  command channel or serial console with `df -k /mnt` and remove old backups
  under `/etc/dropbear.backup-*` if needed.
- A damaged p19 ext4 filesystem can fail to mount. The v1.03 updater
  auto-formats p19 on a bad ext4 or timeout, which erases the SSH install.
  Reinstall after the update, or check the filesystem with `e2fsck` as
  described in [Recovery](recovery.md#checking-p19-with-e2fsck).

## Panel keys stop responding or interactive SSH shows panel startup spam

**Symptom:** An interactive SSH session prints repeated `ex5240-Head_main`
startup lines, and the radio stops responding to panel key presses while the
session is open.

**Cause:** `/etc/profile` sources `/etc/profile.d/ex5240-head.sh` for every
login shell. The factory script starts a second `ex5240-Head_main` on the SSH
pty; it competes with the panel program for the panel hardware.

**Fix:** Rerun `tmd750-linux install` with the updated binary. It wraps the
launch line in a running-instance check, verifies the script with `sh -n`, and
restores the original on `uninstall`. If the guard is already present, the
installer leaves it alone.

Verify after the install and reboot:

```sh
ps -ef | grep "[e]x5240-Head_main"
sh -n /etc/profile.d/ex5240-head.sh
```

There should be one `ex5240-Head_main` process. If two are already running,
reboot after applying the guard. To restore the original script manually, copy
`ex5240-head.sh` from the p19 backup directory as described in
[Recovery](recovery.md#panel-profile-guard).

## SSH permission denied

**Symptom:** The install finishes but `ssh` prints `Permission denied
(publickey)`.

**Causes and fixes:**

- **Wrong key.** Use the key the installer printed, or pass the same
  `--identity` you used during install:

  ```sh
  ssh -i ~/.ssh/tmd750-linux_ed25519 root@192.168.1.42
  ```

- **Key permissions.** On macOS and Linux the private key must not be readable
  by others. The installer corrects an existing key to mode 600; you can also
  run:

  ```sh
  chmod 600 ~/.ssh/tmd750-linux_ed25519
  ```

- **Encrypted key.** The installer runs `ssh` in batch mode and rejects a
  passphrase-protected private key. Use an unencrypted key or load the key into
  `ssh-agent` and use a separate unencrypted installer key.

- **Root home or authorized keys.** The installer writes the key to
  `/etc/dropbear/home/.ssh/authorized_keys` and sets root's home in
  `/etc/passwd` to `/etc/dropbear/home`. If `/etc/passwd` was changed or the
  key file is missing, rerun `tmd750-linux install`; it is idempotent and
  rewrites the key and passwd entry.
- **Wrong port.** If you installed with `--ssh-port`, connect with `-p`:

  ```sh
  ssh -p 2222 -i ~/.ssh/tmd750-linux_ed25519 root@192.168.1.42
  ```

  Rerunning `install --ssh-port 2222` restarts Dropbear and applies the port.
  `status` and `uninstall` use the recorded port unless overridden.

- **Host key changed.** A reinstall refreshes the dedicated `known_hosts` entry
  in the state directory, so a new radio host key is accepted. The installer
  isolates `ssh` from your user and global configuration. If your own
  `~/.ssh/known_hosts` has the old key, remove the old entry or compare the
  printed fingerprint. The printed command is a manual login command; it omits
  the installer's `-o` options.

- **Dropbear is not running.** See the next section.
- **A different radio answered.** If your router gave the radio's old IP
  address to another device, you may be connecting to the wrong host. Check
  the radio's current IP.

## The radio takes a long time to shut down

**Symptom:** The display unit screen is off with no LEDs, but the radio has
not powered down yet. A reboot or power cycle can appear to hang.

**Cause:** The TM-D750 uses QuickBoot. Its shutdown does not happen every
time, and when it does it can stay in progress for several minutes while it
flushes the filesystem.

**How to tell it is off:** If the microphone is plugged in, its LEDs stay lit
and light the keys after the display unit screen goes dark. Only when the
microphone LEDs turn off has the unit actually powered down. Wait for them to
turn off before powering it back on.

After the shutdown the radio may restart on its own and SSH may come back, or
it may stay off. If it stays off, press the power button once the microphone
LEDs turn off. The installer prints this instruction and waits at least 600
seconds (10 minutes) for SSH after a reboot for this reason. QuickBoot resume
can also preserve the kernel boot ID and uptime; the installer uses the
Dropbear main PID as the restart marker and accepts an observed down and up
transition. If you will not be at the radio, use `--no-reboot`, power-cycle it
yourself later, and run `tmd750-linux status`.

## Dropbear is not running after a reboot

**Symptom:** SSH worked during install but refuses connections after a reboot
or power cycle.

**Causes and fixes:**

- **The WLAN drop-in did not start it.** The unit lives on p19, which systemd
  reads after the panel program mounts it. The drop-in
  `/etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf` starts
  `dropbear.service` when the panel program restarts the WLAN service. Rerun
  `tmd750-linux install` to rewrite the drop-in and unit; a reinstall restarts
  Dropbear and refreshes the dedicated `known_hosts` entry.
- **p19 was not mounted.** If `/etc` is not on the p19 overlay, the unit and
  drop-in are not visible. Power-cycle the radio and check again. If p19 is
  damaged, see [Recovery](recovery.md).
- **The radio has not finished booting.** Wait for the radio to finish
  starting, then retry.
- **Check the state.** Run `tmd750-linux status`; it reports whether Dropbear
  is active. If the radio is reachable over SSH, run
  `systemctl status dropbear.service` and `systemctl is-active
  dropbear.service`.
- **Manual start.** With the root command channel open (for example during a
  `--keep-url` install or from the serial console), run
  `systemctl daemon-reload; systemctl start dropbear.service`.

## The URL was not restored

**Symptom:** The radio's XLX reflector hosts URL still points at your
computer, or the installer reports that the restore failed.

**Fix:** Connect the radio by USB and run:

```sh
tmd750-linux restore-url
```

This writes the original primary page bytes and the three copies from the
state file back to the radio and reads them back. If the state file is
missing, restore the URL manually from the radio menu or from a `.d750`
backup; see [Recovery](recovery.md#restore-the-xlx-url). The p19 file backups
are on the radio under `/etc/dropbear.backup-*`, not in the state directory.

## The radio IP address changed

**Symptom:** The printed `ssh` command times out or connects to the wrong
device after a reboot or a DHCP lease change.

**Causes and fixes:**

- Find the radio's current address in your router's DHCP client list, or by
  its WLAN MAC address in the ARP table.
- Pass the new address:

  ```sh
  tmd750-linux status --radio-ip 192.168.1.57
  ssh -i ~/.ssh/tmd750-linux_ed25519 root@192.168.1.57
  ```

  An explicit `--radio-ip` takes precedence over the address recorded in the
  state file for `status` and `uninstall`; `install` also tries it as an SSH
  candidate.

- The installer also tries the ARP table by the radio's WLAN MAC and the mDNS
  name `stm32mp1-ex5240.local` after a reboot, refreshing ARP while it waits,
  and uses the verified address in the summary and SSH command. If neither
  resolves, use `--radio-ip`.
- Reserve a fixed lease for the radio in your router so the address stays
  stable.

## Panel port only

**Symptom:** Only the panel USB-C port is reachable.

**Fix:** The installer supports the panel port. It may take a moment to
settle and can re-enumerate during the write. Connect directly without a hub,
wait a few seconds after plugging in, and pass `--port` if the automatic
choice picks the wrong device. The main unit port is preferred when both are
available.

## Windows notes

- Use PowerShell. Windows 10 and 11 include the `ssh` client.
- The release binary is `tmd750-linux.exe`. Add its folder to `PATH` or run it
  by full path.
- Allow the installer through Windows Defender Firewall when prompted, or add
  an inbound rule for the printed HTTP port.
- If `ssh` rejects the private key because of permissions, restrict the key
  file to your user account with `icacls`, or use a key in your user profile.
- Serial ports are named `COM3`, `COM4` and so on. Pass `--port COM3` if the
  automatic choice fails.
- Windows support is best effort. The core logic is cross-platform and CI
  tests Windows; hardware tests run on macOS and Linux.

## Still stuck

Collect the output of `tmd750-linux -v install` (or `status`), the radio
identity line, the firmware version and your host system. Then read
[Recovery](recovery.md) for ways to restore the radio without SSH.
