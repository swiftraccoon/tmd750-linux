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
| XLX URL field | `0x51901` | `0x51901` (from the v1.03 analysis) |
| XLX downloader | `ex5240-Head_main` runs `curl` with the URL unquoted; `ircddbgatewayd` also builds `wget -q -O <temp> <URL>` | Same paths; the v1.03 panel program changes the `curl` User-Agent and adds retry/WLAN checks |
| URL command injection | Proven in live experiments | Proven in live experiments; the installer wrote the URL and the radio contacted the laptop |
| p19 | Persists | Persists; the updater does not write p19 |
| `WRITE_TARGETS` in `kenwood-tmd750` | `1.02` with type `K,2,1` | `1.03` with type `K,2,1` (the physical radio reports `1.03` and `K,2,1`) |
| Root authorized key | `/etc/dropbear/home/.ssh/authorized_keys` on p19 | Same; the p6 `/home/root/.ssh` is replaced by the update |
| Auto-start | WLAN drop-in on p19 | Same; the panel program mounts p19 and restarts WLAN |

The panel program only fetches the XLX hosts URL when the D-STAR and WLAN
settings are ready. The installer reads Menu 650 (Off), 651 (MY callsign), 660
(Gateway Callsign), 661 (Gateway RPT Server), 662 (Gateway Type), 664 (Auto
Update), 710 (WLAN On), 711 (access point), 980 (COM+AF In/Out) and 986 (DV
Gateway Interface) before writing the URL. It preserves other valid values,
fills in missing or invalid values with defaults, replaces existing valid
D-STAR values when supplied, and forces Menu 664 to
`Auto Update`, Menu 710 to `On` and Menu 980 to `COM+AF In/Out`. Menu 650
accepts `Off`, `Direct Mode` and `Terminal Mode`; `Off` is required, and
`Direct Mode` and `Terminal Mode` are blockers. All blockers are collected and
printed together, and nothing is written if any remain.

The v1.03 root filesystem has no Dropbear, no `libcrypt.so.1`, no
`libtomcrypt`, no `libtommath` and no `/usr/lib/arm-linux-gnueabihf`. It has
`libcrypt.so.2`, the factory `libgmp.so.10.4.1` (281,444 bytes),
`libz.so.1.3.2`, `/lib/libc.so.6` and `/lib/ld-linux-armhf.so.3`. The bundle
therefore carries Dropbear 2022.83 with its own libraries, and the unit sets
`LD_LIBRARY_PATH=/etc/dropbear/lib`. On v1.02 the bundle is also used, so both
firmware versions run the same tested runtime.

## The `WRITE_TARGETS` change

The `kenwood-tmd750` crate admits firmware 1.02 and 1.03 with radio type
`K,2,1` as write targets:

```rust
pub const WRITE_TARGETS: &[WriteTarget] = &[
    WriteTarget { firmware: "1.02", radio_type: "K,2,1" },
    WriteTarget { firmware: "1.03", radio_type: "K,2,1" },
];
```

The MCP page write and `UsbRadio::change_memory` check this list and return
`UnsupportedWriteTarget` for any other firmware string. Identification itself
accepts any 1 to 8 printable ASCII firmware string, so `identify` works on
any firmware.

The v1.03 deck image in the emulator reports a write-target identity and the
URL write, read-back and restore pass. The physical radio reports `1.03` and
`K,2,1`; v1.02 live confirmation is pending. If another string is reported
(for example the deck version `1.01`), add that string with `K,2,1` to
`WRITE_TARGETS` in the kenwood repository, update its tests and documentation,
commit, and pin the `kenwood` submodule in this repository to that commit.

The v1.03 analysis says the URL field is `0x51901` and the main unit's MCP
image is preserved; the emulator test confirms the page write on the v1.03
deck image. The live v1.03 installer wrote the URL, the radio contacted the
laptop, and the original URL was restored; v1.02 live confirmation is pending.

## p19 persistence

The v1.03 updater writes p3/p4, p6/p7, p8/p9, p11, p12, p16/p17, p10 and p1.
It does not write p19. p19 is a 50 MiB ext4 partition mounted at `/mnt`, with
the `/etc` overlay upper directory at `/mnt/upper`.

The installer writes p19, the MCP URL field and the D-STAR and WLAN settings it
changes. Everything that must survive a reboot and a firmware update
lives on p19:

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

Live verification of the installer on v1.03 is recorded in the
[Verified on table](../README.md#verified-on); v1.02 live verification is
pending.

Automated tests pass:

- the unit and integration tests;
- the emulator URL write, read-back and restore on the v1.02 release and the
  v1.03 deck image;
- the installer radio-flow emulator tests on v1.02 and v1.03;
- the p19 overlay from the repository bundle;
- the v1.03 systemd, Dropbear and SSH boot test (kenwood `panel_update`) with
  this repository's bundle.

**v1.02.** The URL write and the command channel were proven in earlier radio
experiments. The full installer flow (identity, URL write, command channel,
bundle install, SSH login, URL restore, reboot verification, `status`,
`uninstall`, idempotent reinstall) awaits a live run.

**v1.03.** The v1.03 deck image in the emulator reports a write-target
identity and the URL write, read-back and restore pass; the v1.03 systemd,
Dropbear and SSH boot test passes with this repository's bundle. The live
v1.03 run recorded in [Testing](testing.md#current-results) ran `install`
(exit 0, with SSH verified after reboot), `status` (SSH ok and Dropbear
active), `uninstall` cleanup, and `restore-url`. It confirmed the physical
radio's `1.03` and `K,2,1` identity, the URL write and restore, the `/p`
command channel, the p19 files, Dropbear and SSH. The uninstall URL restore hit
an MCP timeout while the radio was restarting; the URL was already the
original.

The [Verified on table](../README.md#verified-on) records the live installer
and status results.

## No firmware in the repository

No Kenwood firmware image and no firmware key are stored in this repository.
The `bundle/` directory holds third-party open-source binaries and a test host
key only. The ignored emulator tests take firmware files through environment
variables such as `TMD750_V102_RELEASE` and `TMD750_V103_ZIP`; see
[Testing](testing.md).
