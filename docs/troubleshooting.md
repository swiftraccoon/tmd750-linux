# Troubleshooting

This page lists common problems and how to fix them. Run the installer with
`-v` to see the HTTP requests and commands exchanged with the radio.

Exit code `0` means success, `1` a failure and `2` a usage error. `install` also
exits with `1` when SSH works, but the original URL is not back or the reboot is
not verified. Ctrl-C gives `130`, `SIGTERM` `143` and `SIGHUP` `129`.

If you need to undo a change or recover the radio without SSH, see
[Recovery](recovery.md).

## Quick checks

```sh
tmd750-linux status
```

`status` checks your key, tries SSH for up to 15 seconds, and reports the
Dropbear service state (`active`, `inactive`, `failed`, `activating` or another
systemd state) when reachable. Then it finds the radio on USB and says whether
the original reflector hosts URL is back. It uses the key path and SSH port
recorded in the state file unless you override them, and does not try SSH when
the state names no installed file. It exits 0 only when the radio is found and
SSH succeeds; otherwise it prints the report and exits 1. While the state file
says that the temporary URL may still be in the radio, `status` reads the
radio's memory, and the radio starts again.

To preview what the installer would change:

```sh
tmd750-linux install --check
```

It prints the planned changes and every blocker, and exits 0 only when the radio
is ready. It makes none of the changes, but the radio starts again.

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
- **ModemManager on Linux.** It opens the panel port each time the radio starts,
  to see whether it is a modem, and can hold it for some 20 seconds. By its
  documentation, this line in a file in `/etc/udev/rules.d` prevents that; it
  was not tested with the radio:

  ```text
  ATTRS{idVendor}=="2166", ENV{ID_MM_DEVICE_IGNORE}="1"
  ```
- **Wrong port selected.** List the serial ports and pass the right one:

  ```sh
  tmd750-linux install --port /dev/cu.usbmodem1234
  ```

  On Linux the port is usually `/dev/ttyACM0` or `/dev/ttyUSB0`; on Windows it
  is `COM3`, `COM4` and so on.
- **Panel port only.** See [Panel port only](#panel-port-only).
- **USB hub or extension cable.** Connect the radio directly to the computer.

## The radio stops answering

**Symptom:** While the radio's memory is read, the installer ends with an error
that says `turn the radio off and on`. Some minutes later the radio may switch
itself off.

**Fix:** Turn the radio off and on. Turn WLAN off (Menu 710) and run the command
again; `install` turns WLAN on. While the error says `nothing was changed`,
nothing was written to the radio. If the installer had stored the temporary URL
before, run `tmd750-linux restore-url` instead.

**Cause:** Not known. It was seen in 2 of 27 reads while WLAN was on, and in
none of about 175 while it was off.

## The installer reports blockers

**Symptom:** The installer says that the radio is not ready for install, and
lists why. Nothing was written.

**Fixes:**

- **Menu 650 (DV Gateway Mode) is not `Off`.** Set it to `Off` at the radio.
- **Menu 711 (WLAN) has no usable access point, or its network needs a
  password.** Supply `--wlan-ssid` and `--wlan-password`, or set up a network at
  the radio. See [Wi-Fi network](configuration.md#wi-fi-network).
- **The access point list is full.** Clear a slot in Menu 711.
- **A callsign, password or server is refused.**
  [Radio settings](configuration.md#radio-settings) says what the radio takes.
- **The reflector hosts URL could not be put back.** It is empty, or the radio's
  shell can run a part of it, because it has a sign such as `;`, `&` or a space.
  Store a plain URL first, as in
  [Recovery](recovery.md#restore-the-reflector-hosts-url).
- **The firmware is not supported.** See
  [Unsupported firmware](#unsupported-firmware).

Then run `tmd750-linux install` again.

## Wi-Fi is not associated or the password is stale

**Symptom:** The installer writes the URL and then times out waiting for the
radio to contact your computer.

**Causes and fixes:**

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

**Symptom:** After writing the URL, the installer says that the radio did not
download from its address, and lists what to check.

**Causes and fixes:**

1. Check Wi-Fi (Menu 710 On and Menu 711 associated) and that the radio and
   computer are on the same LAN. A stale Wi-Fi password is a known cause;
   supply fresh credentials with `--wlan-ssid` and `--wlan-password`.
2. Check your firewall and the laptop IP address as described above. The
   installer prints the address and the port that the radio has to reach.
3. Power-cycle the radio and rerun `tmd750-linux install`.
4. Try a fixed HTTP port with `--http-port 8080` and allow it in the firewall.
5. If the radio's firmware or network requires HTTPS for the first URL, pass a
   short trusted HTTPS URL with `--probe-url`. It must start with `http://` or
   `https://`, and the whole payload must stay at most 96 bytes.

The installer then restores the original URL. If that fails too, see
[The URL was not restored](#the-url-was-not-restored).

## Unsupported firmware

**Symptom:** The installer prints the radio identity and says that an install
does not support it.

**Fix:** The installer supports firmware 1.02 and 1.03 with type `K,2,1`.
Compare that with the identity line and with [Firmware](firmware.md), and update
the radio. If your radio reports another version or type after an update, please
report the identity line.

## p19 is not mounted or is full

**Symptom:** The installer stops after the root command channel opens and
reports that `/etc` is not on the expected overlay or that p19 has too little
free space.

**Causes and fixes:**

- The installer checks that `/etc` is an overlay with `upperdir=/mnt/upper`.
  If p19 is not mounted, the panel program did not mount it or p19 is damaged.
  Power-cycle the radio and retry. If it persists, see
  [Recovery](recovery.md#checking-p19-with-e2fsck).
- p19 is 50 MiB and the bundle is about 2.65 MB. Check free space over SSH or
  the serial console with `df -k /mnt`, and remove the
  [backups of earlier versions](recovery.md#backups-of-earlier-versions).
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

**Fix:** Run `tmd750-linux install` again. It adds a guard that looks for the
panel program, or replaces the one of an earlier version, and verifies the
script with `sh -n`. `uninstall` takes the guard out again.

Verify after the install and reboot:

```sh
ps -ef | grep "[e]x5240-Head_main"
sh -n /etc/profile.d/ex5240-head.sh
```

There should be one `ex5240-Head_main` process. If two are already running,
reboot after applying the guard. To take the guard out manually, see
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
  key file is missing, run `tmd750-linux install` again; it writes both.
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
seconds (10 minutes) for SSH after a reboot for this reason. It accepts only
[another run of Dropbear](how-it-works.md#how-a-restart-is-recognized) as a
restart. If you will not be at the radio, use `--no-reboot`, power-cycle it
yourself later, and run `tmd750-linux status`.

If the time runs out, the summary says `Verified after reboot: no`, and the exit
code is 1. The install itself is complete then: wait until the radio is on and
run `tmd750-linux status`.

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

**Symptom:** The installer warns that it could not restore the URL, says
`Original URL restored: no` in its summary and exits with 1. Or a second Ctrl-C,
a crash or a power loss ended it. SSH can work all the same.

**Fix:** Turn the radio off and on, turn WLAN (Menu 710) off, connect the radio
by USB and run:

```sh
tmd750-linux restore-url
```

Then turn WLAN on again. The installer prints the command with the `--state-dir`
and `--port` that it needs. If the state file is missing, see
[Recovery](recovery.md#restore-the-reflector-hosts-url).

## The radio IP address changed

**Symptom:** The printed `ssh` command times out or connects to the wrong
device after a reboot or a DHCP lease change.

**Causes and fixes:**

- `status` and `uninstall` look for the radio by its WLAN MAC address in the ARP
  table of your computer, then at the address in the state file. The table has
  only devices that the computer has exchanged packets with.
- Find the radio's address in your router's DHCP client list and pass it:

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

**Fix:** The installer supports the panel port. It takes some seconds longer to
settle there after each start of the radio. Connect directly without a hub, and
pass `--port` if the automatic choice picks the wrong device. The main unit port
is preferred when both are available.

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
  tests Windows; the recorded runs with a radio were made on macOS.

## Still stuck

Collect the output of `tmd750-linux -v install` (or `status`), the radio
identity line, the firmware version and your host system. Then read
[Recovery](recovery.md) for ways to restore the radio without SSH.
