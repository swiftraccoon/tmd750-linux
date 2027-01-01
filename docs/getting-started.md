# Getting started

This guide installs persistent SSH access on a Kenwood TM-D750. You need a
computer, a USB-C cable and the radio on your Wi-Fi network. No prior Linux
experience is required.

The installer does the work in one command. It finds the radio, stores a
temporary URL in it, uses that URL to run a short setup script as root,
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
- A USB-C cable that carries data (not a charge-only cable) to the radio's
  main unit. The panel USB-C port also works, but the main unit is preferred.
- A computer running macOS, Linux or Windows 10/11. An `ssh` client is needed
  to verify the login; macOS, Linux and Windows 10/11 include one.
- Rust 1.99 or newer only if you build the tool from source.

You do not need internet access on the radio. By default the radio talks only
to your computer over your local network. With firmware 1.02, an install
probably empties the radio's reflector lists until it downloads them from the
internet again; this was not tried.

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
are built on Ubuntu 22.04 and need glibc 2.35 or newer. The archive contains
`LICENSE`, `LICENSES/` for the bundled Dropbear components, and
`BUNDLE-README.md`.

**Install with Cargo.** If you have Rust 1.99 or newer:

```sh
cargo install --locked --git https://github.com/swiftraccoon/tmd750-linux tmd750-linux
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

The radio needs a network in Menu 711 that it joins by itself. Set it up at the
radio, or give its name and password to the installer in
[step 5](#step-5-run-the-installer).

Then turn WLAN (Menu 710) off when it is on; the installer turns it on. With
WLAN on, the radio sometimes stops answering while its memory is read. Nothing
is written then: turn the radio off and on, and run the command again.

If your network has a guest mode or client isolation, turn it off for these
two devices, or put both on the same normal network.

## Step 3: D-STAR settings

Set DV Gateway Mode (Menu 650) to `Off`. The installer does the rest: it turns
the automatic download of the reflector list on, and fills in D-STAR settings
that hold nothing. [Radio settings](configuration.md#radio-settings) lists what
it sets and how to choose the values yourself.

## Step 4: Connect the radio to your computer

Connect a USB-C data cable between the radio's main unit and your computer.
Turn the radio on. The installer finds the radio automatically; if you have
more than one serial device, pass the port with `--port`.

The panel USB-C port also works. The radio takes some seconds longer to settle
there.

## Step 5: Run the installer

```sh
tmd750-linux install
```

When Menu 711 has no network that the radio joins by itself, name one. In Bash
and Zsh, `read` takes its password without showing it:

```sh
IFS= read -rs TMD750_LINUX_WLAN_PASSWORD
export TMD750_LINUX_WLAN_PASSWORD
tmd750-linux install --wlan-ssid MyNetwork
unset TMD750_LINUX_WLAN_PASSWORD
```

In PowerShell, use `$env:TMD750_LINUX_WLAN_PASSWORD = Read-Host` before the
install and `Remove-Item Env:TMD750_LINUX_WLAN_PASSWORD` after it. The option
`--wlan-password` takes the password too, but then the history of the shell
keeps it, and other users of the computer can see it in the list of processes.

If your computer has more than one network interface (for example Wi-Fi plus
Ethernet, or a VPN), choose the address the radio can reach:

```sh
tmd750-linux install --laptop-ip 192.168.1.10
```

The installer prints each step as it runs. Use `-v` to see the HTTP requests
and commands exchanged with the radio. An explicit `--radio-ip` is tried as an
SSH candidate, and for `status` and `uninstall` it takes precedence over the
address recorded in the state file.

To preview the install:

```sh
tmd750-linux install --check
```

It prints the planned changes and what blocks the install, and exits 0 only when
nothing does. It makes none of the changes, but the radio starts again.

### What happens during the install

1. **Prepare the computer.** The installer finds your LAN IPv4 address, loads or
   generates your SSH key, and starts a small HTTP server on a free port.
2. **Store the settings and a temporary URL.** It finds the radio on USB, prints
   its model, firmware version and radio type, and reads its settings. If
   anything blocks the install, it lists all of that and stops without writing.
   Otherwise it saves a backup and the original reflector hosts URL on your
   computer. Then it writes the settings and, in place of the original URL, a
   short one that points at your computer. The radio stops receiving for about
   half a minute and starts again. When WLAN is on, the installer turns it off
   for this, and the radio starts again once more before.
3. **Wait for the radio.** After the restart, the radio's panel program
   downloads the XLX hosts file from your computer; `ircddbgatewayd` also uses
   the same URL field. The installer records the radio's IP address from that
   request. If none comes within 120 seconds (`--timeout`), it lists
   [what to check](troubleshooting.md#the-radio-did-not-contact-the-laptop).
4. **Open the root command channel.** The temporary URL also downloads a small
   script that fetches commands from your computer, runs them as root and
   posts the output back. The installer uses this channel for the remaining
   steps.
5. **Install on p19.** The installer checks that `/etc` is on the persistent
   p19 overlay, saves the two files that it edits on your computer, downloads
   the Dropbear bundle and its libraries into `/etc/dropbear`, installs your
   public key, edits root's home in `/etc/passwd`, writes the systemd unit and
   the WLAN drop-in, and restarts Dropbear. With the default
   `--host-key generate` it removes an existing bundled host key so
   `dropbear -R` creates a unique key (a unique generated key is preserved
   across reinstalls); with `--host-key bundle` it overwrites the host key with
   the bundled key.
6. **Verify SSH.** It refreshes the dedicated `known_hosts` entry, logs in
   from your computer with your private key, checks that the session is root,
   and records and prints the host key fingerprint.
7. **Restore the URL.** It writes the original reflector hosts URL back. The
   radio stops receiving for about half a minute and starts again. If that
   fails, SSH works all the same: the installer skips the reboot, prints the
   `ssh` command and how to put the URL back, and exits with 1.
8. **Verify after reboot.** It waits for SSH, notes which run of Dropbear
   answers, reboots the radio over SSH, and waits until another run answers. It
   looks for the radio at its last address, in the ARP table, at `--radio-ip`
   and by its mDNS name, for at least 10 minutes each time. The QuickBoot
   shutdown can take several minutes and the radio may stay off; then press the
   power button after the microphone LEDs turn off.
9. **Print the result.** It prints your key path, the radio's IP address, the
   exact `ssh` command, the host key fingerprint, whether the URL is restored
   and the reboot verified, and the backup location. It exits with 1 when one of
   these two is still open.

The radio starts again five times: twice for the settings and the temporary URL,
twice to restore the original URL, and for the final reboot verification. The
first of each two turns WLAN off for the work that follows, and is left out when
WLAN is off already. `--keep-url` saves two of them and `--no-reboot` one. All
but the last restart are quick. If you will not be at the radio for the last
one, use `--no-reboot`, turn the radio off and on later, and run
`tmd750-linux status`.

If a step before the first SSH login fails, or you press Ctrl-C, the installer
puts the original URL back, keeps the state and the backups, and ends. When the
URL cannot be put back, it prints
[what is left to do](recovery.md#restore-the-reflector-hosts-url). A second
Ctrl-C ends the program at once.

You can run `tmd750-linux install` again. It reuses your key, keeps its record
of the original URL and files, updates the installed files, and restarts
Dropbear, so a changed `--ssh-port` or `--host-key` takes effect. The state
records the key path and SSH port, so `status` and `uninstall` use them unless
you override them with flags, environment variables or the configuration file.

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

The installer already reboots the radio and verifies SSH by default. This step
is for a restart of your own, for example after `--no-reboot`.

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

`status` checks your key, tries SSH for up to 15 seconds, reports the Dropbear
service state, finds the radio on USB, and says whether the original reflector
hosts URL is back. It exits 0 only when the radio is found and SSH succeeds. If
it does not find the radio's IP address, pass `--radio-ip` or see
[Troubleshooting](troubleshooting.md#the-radio-ip-address-changed).

## Step 8: Uninstall

To remove SSH access, with the radio on and in your network:

```sh
tmd750-linux uninstall
```

Copy what you have put into root's home to your computer first. It stays on the
radio, but only the serial console reaches it then.

The uninstaller removes Dropbear, your public key and the other installed files,
and takes its edits out of `/etc/passwd` and the panel profile. Then it restores
the original URL over USB, unless that is done already. When it cannot log in,
it still restores the URL, keeps its record of the installed files and exits
with 1; run it again once SSH works.

It prints what it removed and what stays: the settings that the installer
[changed](configuration.md#radio-settings), the backups, your private key and
the state. [Recovery](recovery.md#uninstall) has the details.

If the URL was not restored (for example after an interrupted install), run:

```sh
tmd750-linux restore-url
```

See [Recovery](recovery.md) for manual removal and recovery without SSH.

## If something goes wrong

Start with [Troubleshooting](troubleshooting.md). The most common causes are a
wrong Wi-Fi password in Menu 711, the wrong laptop IP address, a firewall
blocking the HTTP port, and the radio being on a different subnet from the
computer.
