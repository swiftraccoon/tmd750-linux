# Disclaimer

This page is the full disclaimer for `tmd750-linux`. The root
[README](../README.md) has the short version.

## Independent project, no affiliation or endorsement

This is an independent, community project. It is **not affiliated with,
authorized by, endorsed by, sponsored by, approved by, tested by, or supported
by** Kenwood, JVCKENWOOD Corporation, Kenwood USA Corporation, or any of their
affiliates. It is not an official Kenwood product or service. Kenwood has not
reviewed this repository, the installer, or the Dropbear bundle, and has not
approved them for use with the TM-D750. Kenwood support may not know about
this tool, may not help you troubleshoot it, and may ask you to reset the
radio or reinstall firmware, which can remove the modifications. For help with
this tool, open an issue in this repository. Kenwood does not support it. This
is a volunteer project; support and updates are best effort.

RT Systems, Inc. is not affiliated with this project and has not endorsed it.
RT Systems software is not used by this installer. The Dropbear bundle is
third-party open-source software; its licenses are in `bundle/LICENSES/`. This
project is not responsible for Kenwood firmware, Kenwood's MCP-D750 software,
or any other third-party software or hardware.

"Kenwood", "JVCKENWOOD", "TM-D750", and related names and logos are trademarks
or registered trademarks of JVCKENWOOD Corporation or its affiliates. "RT
Systems" is a trademark of RT Systems, Inc. All other trademarks are the
property of their respective owners. These names are used only to identify
the radio and the software this project works with; their use does not imply
any affiliation or endorsement.

## Use at your own risk

**You install and use this software at your own risk.** The installer modifies
the radio's Linux system. It writes to the persistent p19 partition, adds
files under `/etc` (including `/etc/dropbear/`, a systemd unit, a WLAN
drop-in, and library parity files), writes `/etc/passwd` and `/etc/shadow` on
p19 if p19 has none, changes D-STAR, WLAN and USB settings over USB, and
replaces the reflector hosts URL for the time of the install. The installer
reboots the radio. It does not rewrite the
firmware image, but it relies on observed, undocumented behavior of the
radio's firmware and Linux system. If the install is interrupted, the URL may
remain changed; `tmd750-linux restore-url` can restore it if the radio is
still reachable. The `restore-url` and `uninstall` commands cannot help if the
radio no longer boots or responds.

**Bricking is possible.** A failure during the install, a power loss, a USB
disconnect, a wrong or unsupported firmware version, an unexpected radio
state, a future firmware change, or a problem with the radio's p19 partition
could leave the radio unable to boot, unable to communicate over USB or
Wi-Fi, or otherwise unusable. Recovery may require a serial console, eMMC
access, or service from Kenwood. The [Recovery](recovery.md) guide may help,
but it may not recover every bricked radio. The authors cannot recover your
radio for you.

The installer saves the original URL and `.d750` backups on your computer and
copies of the existing p19 files under
`/etc/dropbear.backup-<timestamp>-<pid>-<counter>/` on the radio, and it
restores the URL when it finishes. No backup is a guarantee, and the on-radio
p19 copies are lost if p19 is reformatted or damaged. You should save your own
copy of the radio's settings and memories before you install, for example with
Kenwood's MCP-D750 or a `.d750` export, and keep the installer's backups until
you are satisfied that the radio works.

A live installer run is recorded for v1.03, and none for v1.02. The automated
tests cover the host, the emulator, and the v1.03 systemd/Dropbear boot test,
but they are not a guarantee that the installer will work on every radio,
firmware version, USB adapter, operating system, or network. See
[Testing](testing.md) and [Verified on](../README.md#verified-on).

## We are not responsible for bricking or other damage

The software and documentation are provided "as is", without warranty of any
kind, express or implied, including but not limited to the warranties of
merchantability, fitness for a particular purpose, title, and
non-infringement. To the maximum extent permitted by applicable law, the
authors, maintainers, and contributors are not liable for any claim, damage,
or other liability, whether in an action of contract, tort, or otherwise,
arising from, out of, or in connection with the software, the installation,
or the use of the radio, including but not limited to:

- bricking, boot failure, boot loops, or an unbootable radio;
- corrupted, lost, or changed settings, memories, channels, D-Star or APRS
  configuration, WLAN credentials, or other data;
- lost SSH access, a broken p19 overlay, or a failed or interrupted firmware
  update;
- hardware damage, loss of use, loss of data, loss of warranty coverage, or
  repair costs;
- any direct, indirect, incidental, special, consequential, or punitive
  damages, even if the authors were advised of the possibility of such
  damages.

Some jurisdictions do not allow the exclusion of certain warranties or
damages, so some of the above may not apply to you. To the maximum extent
permitted by law, the authors' total aggregate liability shall not exceed the
amount you paid for this software, which may be zero. If any part of this
disclaimer is found unenforceable, the remaining parts remain in effect.

This is a plain-language summary. The GPL-2.0-or-later license in
[LICENSE](../LICENSE) also disclaims warranties. It is not legal advice;
consult your own counsel if you need legal certainty.

## Kenwood may not help if your radio is bricked

Kenwood has not endorsed this tool, and its warranty policy for third-party
software is not under this project's control. Kenwood may treat third-party
software as a reason to refuse warranty service, and policies can change.

If this tool bricks your radio, Kenwood may refuse warranty service, even if
the radio is still under warranty, may charge for the repair, may say the
damage was caused by third-party software, or may not be able to recover the
radio. Ask Kenwood in writing whether your radio is covered before you install
if warranty coverage matters to you. Do not assume that because the installer
does not rewrite the firmware image, Kenwood will treat the radio as
unmodified. The p19 overlay and the settings are changes to the radio.

## Other things you are responsible for

- **Your key and your network.** The installer enables root SSH access to the
  radio. Anyone who obtains your private key may be able to log in as root.
  Protect your private key and the radio's network. If you lose the private
  key, you may lose SSH access to the radio. See [Security](security.md).
- **Your radio's firmware and configuration.** Use a supported TM-D750 on
  firmware 1.02 or 1.03. A different model, firmware version, or configuration
  may not work. A future firmware update, factory reset, or Kenwood repair may
  remove or overwrite the p19 overlay and the SSH access.
- **Your local rules.** You are responsible for complying with the radio
  regulations and any warranty, service, or import rules that apply to you.
- **Acceptance.** By downloading, building, installing, or using this software,
  you accept these risks and the terms of the GPL-2.0-or-later license. If you
  do not accept them, do not install the software.

## License

GPL-2.0-or-later. See [LICENSE](../LICENSE). The bundled third-party components
keep their own licenses in `bundle/LICENSES/`.
