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
v1.03 firmware update. Run `tmd750-linux uninstall` to remove them.

## Why does interactive SSH show panel logs or stop the panel keys?

The factory `/etc/profile.d/ex5240-head.sh` starts `ex5240-Head_main` on every
login shell. An interactive SSH login therefore starts a second panel program
that competes with the real one. The installer puts a
[guard](how-it-works.md#the-panel-profile-guard) in front of that script, which
ends it once a panel program has started. Run `tmd750-linux install` again to
replace the guard of an earlier version; `uninstall` takes it out.

## Will the radio reboot during the install?

Yes, five times, or four when WLAN is off before:
[What happens during the install](getting-started.md#what-happens-during-the-install)
says when. The final reboot uses QuickBoot: shutdown can take several minutes,
the radio may restart on its own or stay off, and if it stays off, press the
power button after the microphone LEDs turn off. The installer waits at least 10
minutes (600 seconds) for SSH. Use `--no-reboot` to skip the final reboot and
power-cycle the radio yourself.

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

Each radio generates a host key of its own. The installer keeps it in a
`known_hosts` file of its own, so your `~/.ssh/known_hosts` does not have it.
The installer prints the fingerprint; compare it and type `yes`. A reinstall
refreshes the dedicated `known_hosts` entry, so a changed host key is accepted.
See [Security](security.md#the-host-key).

## What is the state directory for?

It stores the state file, `.d750` backups of the radio's settings, and a
dedicated `known_hosts` file. `status`, `restore-url` and `uninstall` use it.
The state has the original URL and the
[original files](recovery.md#the-original-files) of the radio. Keep the
directory private: a backup can hold your Wi-Fi password.
The default is the platform data directory; see
[Configuration](configuration.md#file-locations).

## Does the radio keep contacting my computer after the install?

No. The installer restores the original reflector hosts URL, so normal
radio operation resumes. With `--keep-url` the radio keeps contacting your
computer whenever it downloads the reflector list, until you run
`tmd750-linux restore-url`.

## What if the install fails halfway?

The installer says which step failed, restores the original URL, and prints
where the state and backups are. Run `tmd750-linux install` again when the cause
is mended. If the URL could not be restored, it prints what is left to do; see
[Recovery](recovery.md#restore-the-reflector-hosts-url).

## Can I stop the installer?

Yes, with Ctrl-C. It finishes a change that has begun, restores the original URL
and ends. That can take some seconds. A second Ctrl-C ends it at once and leaves
the temporary URL in the radio; it then says how to restore the original one.

## Can I install a second time?

Yes, for example to update the installed files or to change the SSH port. The
installer keeps its record of the original URL and files, so `uninstall` still
works. Do not delete the state directory. See
[How it works](how-it-works.md#a-second-install).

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

Use the other address with `ssh`. `status` and `uninstall` look for the radio by
its WLAN MAC address in the ARP table of your computer, then at the address in
the state file; with `--radio-ip` they try only that one. After a reboot, the
installer also tries the mDNS name `stm32mp1-ex5240.local`. Reserve a DHCP lease
to keep the address stable.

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

It removes the installed files, takes its edits out of `/etc/passwd` and the
panel profile, restores the URL, and prints what it did and what stays: some
settings, the backups, your private key and the state. When it cannot log in, it
exits with 1; run it again once SSH works. Details and manual steps are in
[Recovery](recovery.md#uninstall).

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
