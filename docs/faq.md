# FAQ

## What does `tmd750-linux` do?

It gives you root SSH access to the Kenwood TM-D750's Linux panel system. It
installs a Dropbear SSH server and your public key on the radio's persistent
p19 partition, guards the panel profile so an interactive SSH login does not
start a second panel program, and checks SSH after a reboot. It also changes
[some settings](configuration.md#radio-settings), WLAN among them. By default it
restores the original reflector hosts URL.

## Which firmware versions are supported?

Firmware 1.02 and 1.03. See [Firmware](firmware.md) for the differences and
the verification status.

## Has it been tested?

What the installer does with the radio's memory was tried with the main unit's
firmware 1.02 and 1.03 in the emulator, and Dropbear and SSH with the panel's
Linux system of 1.03. The [Verified on table](../README.md#verified-on) records
a live run of version 0.1 on firmware 1.03. See [Testing](testing.md) for the
results and the gaps.

## Do I need internet access on the radio?

No. By default the radio talks only to your computer over your local network.
The installer serves a tiny XLX host file and the setup script from a local
HTTP server.

## Does the installer modify the firmware?

No. It writes the p19 overlay and settings of the radio. It does not write a
firmware image or any other flash partition.

## Is the change permanent?

The SSH server, its libraries, your public key, the systemd unit, the WLAN
drop-in and the panel profile guard live on p19, which survives reboots and the
v1.03 firmware update. Run `tmd750-linux uninstall` to remove them and restore
the original panel profile.

## Why does interactive SSH show panel logs or stop the panel keys?

The factory `/etc/profile.d/ex5240-head.sh` starts `ex5240-Head_main` on every
login shell. An interactive SSH login therefore starts a second panel program
that competes with the real one. The installer wraps the launch in a
running-instance check, so interactive SSH does not start a second instance.
Rerun `tmd750-linux install` with the updated binary to apply the guard;
`uninstall` restores the original script.

## Will the radio reboot during the install?

Yes, three times: after the settings and the temporary URL are written, after
the original URL is restored, and for the final reboot verification. The final
reboot uses QuickBoot: shutdown can take several minutes, the radio may restart
on its own or stay off, and if it stays off, press the power button after the
microphone LEDs turn off. The installer waits at least 10 minutes (600 seconds)
for SSH. Use `--no-reboot` to skip the final reboot and power-cycle the radio
yourself.

## What do I need on the radio?

The radio and computer on the same LAN, a network in Menu 711 that the radio
joins by itself (or its name and password for the installer), DV Gateway Mode
(Menu 650) set to `Off`, and a USB-C data cable connecting the radio to the
computer. Turn WLAN (Menu 710) off before you run the installer;
[Getting started](getting-started.md#step-2-wi-fi-on-the-radio-menu-710-and-menu-711)
says why.

## Which USB-C port should I use?

The main unit port is preferred. The panel USB-C port also works, but the radio
takes some seconds longer to settle there. See
[Getting started](getting-started.md#step-4-connect-the-radio-to-your-computer).

## Where is my SSH key?

By default the private key is `~/.ssh/tmd750-linux_ed25519` and the public key
is `~/.ssh/tmd750-linux_ed25519.pub`. The installer creates the key if it is
missing and never overwrites it. Use `--identity` to choose another path.

## Can I use an existing SSH key?

Yes:

```sh
tmd750-linux install --identity ~/.ssh/my_radio_key
```

The installer installs the matching public key and prints the command with
`-i`.

## Why does SSH ask about the host key on first connect?

The radio generates a new host key on first start, so your computer has not
seen it before. The installer prints the fingerprint; compare it and type
`yes`. A reinstall refreshes the dedicated `known_hosts` entry, so a changed
host key is accepted. See [Security](security.md#the-host-key).

## What is the state directory for?

It stores the state file, `.d750` backups of the radio's settings, and a
dedicated `known_hosts` file. `status`, `restore-url` and `uninstall` use it.
The p19 file backups are kept on the radio under
`/etc/dropbear.backup-<timestamp>-<pid>-<counter>/`, and the state records
that path. Keep the directory private: a backup can hold your Wi-Fi password.
The default is the platform data directory; see
[Configuration](configuration.md#file-locations).

## Does the radio keep contacting my computer after the install?

No. The installer restores the original reflector hosts URL, so normal
radio operation resumes. With `--keep-url` the radio keeps contacting your
computer whenever it downloads the reflector list, until you run
`tmd750-linux restore-url`.

## What if the install fails halfway?

The installer tries to restore the original URL, keeps the state and backups,
and prints the failing step and recovery commands. Rerun
`tmd750-linux install`; it reuses your key and updates the installed files. If
the URL is still temporary, run `tmd750-linux restore-url`. See
[Recovery](recovery.md).

## Can I change the SSH port?

Yes:

```sh
tmd750-linux install --ssh-port 2222
```

The Dropbear unit listens on 2222 and the printed command uses `-p 2222`.
Rerun `install --ssh-port 2222` to update an existing install; the installer
restarts Dropbear so the configured port takes effect.

## Can I choose the HTTP port?

Yes: `--http-port 8080`. The default `0` picks a free port. If you choose a
fixed port, allow inbound TCP on it through your firewall.

## Does it work on Windows?

Yes, best effort. The core logic is cross-platform and CI tests Windows. Use
PowerShell and allow the installer through Windows Defender Firewall. See the
Windows notes in [Troubleshooting](troubleshooting.md#windows-notes).

## What happens if my laptop's IP address changes?

Nothing after the install, because the temporary URL is restored. If you
reinstall later, pass the current address with `--laptop-ip` or let the
installer pick the default route address.

## What happens if the radio's IP address changes?

Use the new address with `ssh` and `status --radio-ip`. For `status` and
`uninstall`, an explicit `--radio-ip` takes precedence over the address
recorded in the state file; `install` also tries it as an SSH candidate. The
installer also looks up the radio by its WLAN MAC in the ARP table and by the
mDNS name `stm32mp1-ex5240.local` after a reboot, and uses the verified
address in the summary and SSH command. Reserve a DHCP lease to keep the
address stable.

## Is the local HTTP channel secure?

It is plain HTTP on your LAN, unauthenticated, and exists only during the
install. That is fine on a trusted home or lab network. See
[Security](security.md#the-root-command-channel).

## What is Dropbear, and why is it in a bundle?

Dropbear is a small SSH server. Firmware 1.03 has no Dropbear and lacks some
libraries it needs, so the installer carries a tested Debian armhf Dropbear
2022.83 runtime with its libraries and writes it to p19. The systemd unit
loads the libraries from the bundle with `LD_LIBRARY_PATH`.

## Are there firmware images or keys in the repository?

No. The repository contains no Kenwood firmware image and no firmware key. The
bundle is third-party open-source software with hashes and licenses recorded
in `bundle/`.

## How do I uninstall?

Connect the radio by USB and run:

```sh
tmd750-linux uninstall
```

It removes the installed files, restores `/etc/passwd` and the URL, prints the
removed paths and passwd result, removes the state `known_hosts` file when SSH
cleanup succeeds, and stops Dropbear last. It saves the cleanup state before
restoring the URL. Your private key stays on your computer. Manual steps are
in [Recovery](recovery.md#uninstall). On a radio that was already modified
before the installer ran, the saved passwd is the already-edited file, so
root's home stays `/etc/dropbear/home`; the pre-install `armhf.conf`, if any,
is in the `/etc/dropbear.backup-*` directory on the radio.

## Can I recover the radio without SSH?

Yes. Use `tmd750-linux restore-url` over USB, the serial console or the
host-file injection trick. See [Recovery](recovery.md).

## Does it void the warranty?

This is an independent project, not affiliated with or endorsed by Kenwood or
RT Systems. The installer writes the p19 overlay and settings of the radio;
`uninstall` removes the files and leaves the settings, apart from the reflector
hosts URL. Kenwood may refuse warranty service if third-party
software bricks the radio, even under warranty. Kenwood has stated that using
third-party software does not by itself void the warranty; the issue was a
radio bricked by that software. Check with Kenwood if warranty coverage
matters to you. See [Disclaimer](disclaimer.md).

## Where can I get help?

Read [Troubleshooting](troubleshooting.md) and [Recovery](recovery.md). When
reporting a problem, include the output of `tmd750-linux -v install` (or
`status`), the radio identity line, the firmware version and your host system.
