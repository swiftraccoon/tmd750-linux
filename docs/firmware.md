# Firmware

`tmd750-linux` supports Kenwood TM-D750 firmware 1.02 and 1.03. The installer
prints the radio's model, firmware version and radio type when it identifies
the radio over USB. You can also check the version in the radio's menu.

## Firmware 1.02 and 1.03

| Item | v1.02 | v1.03 |
| --- | --- | --- |
| Root filesystem Dropbear and libraries | Present (`/usr/sbin/dropbear`, `/usr/lib/arm-linux-gnueabihf/*`) | Absent; only `libcrypt.so.2`, the factory GMP and `libz.so.1.3.2` |
| Dropbear runtime used by the installer | Bundle on p19 | Bundle on p19 (required) |
| `/lib/libc.so.6` and `/lib/ld-linux-armhf.so.3` | Present (glibc 2.37) | Present (same hashes) |
| Reflector hosts URL | URL 1 or 2 of the profile in use, as its number says | Same (URL 1 of PM Off and URL 2 of PM1 tried in the emulator) |
| XLX downloader | `ex5240-Head_main` runs `curl` with the URL unquoted; `ircddbgatewayd` also builds `wget -q -O <temp> <URL>` | Same paths; the v1.03 panel program changes the `curl` User-Agent and adds retry/WLAN checks |
| URL command injection | Proven in live experiments | Proven in live experiments; the installer wrote the URL and the radio contacted the laptop |
| p19 | Persists | Persists; the updater does not write p19 |
| `WRITE_TARGETS` in `kenwood-tmd750` | `1.02` with type `K,2,1` | `1.03` with type `K,2,1` (the physical radio reports `1.03` and `K,2,1`) |
| Root authorized key | `/etc/dropbear/home/.ssh/authorized_keys` on p19 | Same; the p6 `/home/root/.ssh` is replaced by the update |
| Auto-start | WLAN drop-in on p19 | Same; the panel program mounts p19 and restarts WLAN |

The v1.03 root filesystem has no Dropbear, no `libcrypt.so.1`, no
`libtomcrypt`, no `libtommath` and no `/usr/lib/arm-linux-gnueabihf`. It has
`libcrypt.so.2`, the factory `libgmp.so.10.4.1` (281,444 bytes),
`libz.so.1.3.2`, `/lib/libc.so.6` and `/lib/ld-linux-armhf.so.3`. The bundle
therefore carries Dropbear 2022.83 with its own libraries, and the unit sets
`LD_LIBRARY_PATH=/etc/dropbear/lib`. On v1.02 the bundle is also used, so both
firmware versions run the same tested runtime.

## Supported radios

`kenwood_tmd750::radio::WRITE_TARGETS` lists the radios that the library writes
to: firmware 1.02 and 1.03, each with radio type `K,2,1`. For any other,
`install` is refused and `install --check` reports a blocker; the identity line
and `status` work with all of them. A physical radio with 1.03 reports `1.03`
and `K,2,1`. A radio that reports another version or type needs an entry in
`WRITE_TARGETS` of the `kenwood` repository, with its tests, and then a new pin
of the submodule here.

## p19 persistence

The v1.03 updater writes p3/p4, p6/p7, p8/p9, p11, p12, p16/p17, p10 and p1.
It does not write p19. p19 is a 50 MiB ext4 partition mounted at `/mnt`, with
the `/etc` overlay upper directory at `/mnt/upper`.

Everything that must survive a reboot and a firmware update lives on p19:

- `/etc/dropbear/` with Dropbear, its libraries, the authorized keys and the
  generated host key;
- `/etc/passwd` with root's home changed to `/etc/dropbear/home`;
- `/etc/shadow` if p19 did not have one;
- `/etc/systemd/system/dropbear.service` and its wants symlink;
- `/etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf`;
- `/etc/ld.so.conf.d/armhf.conf` and `/etc/ld.so.cache` for parity.

The v1.03 update replaces p6, which holds `/home/root/.ssh` on v1.02. That is
why the authorized key is on p19 and why root's home is changed in the p19
passwd. An existing p19 shadow is left alone, so a password you set survives.

The v1.03 updater formats p19 automatically if its ext4 filesystem is bad or
the mount times out. That erases the SSH install but leaves the radio
working; rerun the installer after the update. The main unit writes its boot
record after the panel switches, so avoid power loss during the update.

## Verification status

[Testing](testing.md#current-results) has the results of the automated tests on
both versions. On a radio:

**v1.02.** The URL write and the command channel were proven in earlier radio
experiments. No live run of the full installer is recorded.

**v1.03.** The [Verified on table](../README.md#verified-on) records live runs
of version 0.1 and the two-session migration build: `install` (exit 0, with SSH
verified after reboot) and `status` (SSH ok and Dropbear active). The migration
run also confirmed that a version 1 state file loads as version 2 and that the
original URL is restored. [Testing](testing.md#current-results) records the
`uninstall` cleanup and `restore-url` details. They confirmed the physical
radio's `1.03` and `K,2,1` identity, the URL write and restore, the `/p` command
channel, the p19 files, Dropbear and SSH. The uninstall URL restore hit an MCP
timeout while the radio was restarting; the URL was already the original.

## No firmware in the repository

No Kenwood firmware image and no firmware key are stored in this repository.
The `bundle/` directory holds third-party open-source binaries and a test host
key only. The ignored emulator tests take firmware files through environment
variables such as `TMD750_V102_RELEASE` and `TMD750_V103_ZIP`; see
[Testing](testing.md).
