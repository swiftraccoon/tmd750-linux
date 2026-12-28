# Recovery

This page covers restoring the reflector hosts URL, removing installed files
and recovering from failures. Restoring the URL leaves other settings
unchanged. [Uninstall](#uninstall) has limits on previously modified radios.
Neither `restore-url` nor `uninstall` returns the radio to factory condition.

## Quick reference

| Situation | First action |
| --- | --- |
| Radio stops answering while its memory is read | Turn it off and on, and WLAN (Menu 710) off; then run the command again |
| URL points at the laptop | `tmd750-linux restore-url` |
| Want to remove SSH access | `tmd750-linux uninstall` |
| SSH fails after a reboot | Wait for the microphone LEDs to turn off, press power if needed, then run `tmd750-linux status` |
| Radio unreachable on the network | Serial console or host-file injection |
| p19 damaged or full | Check with `e2fsck`, restore from backup |
| Firmware update failed | Boot the v1.02 slot |
| Lost the SSH key | Rerun `tmd750-linux install` with a new key |

After a reboot or power cycle, QuickBoot shutdown can take several minutes and
the radio may stay off. Wait for the microphone LEDs to turn off, then press
the power button if the radio stays off. The installer waits at least 600
seconds (10 minutes) for SSH after a reboot.

## Choosing a backup

Use the backup made on the **same radio** immediately before the change you
want to undo. Check the firmware, date and time against your records. A
backup folder can contain files from several sessions. Restoring the oldest
file can undo unrelated changes. A later file may already contain the
unwanted change.

Keep the original file intact. Inspect a copy offline and compare known
channels and settings. If you cannot identify the right backup, avoid
writing it to the radio. A full import can replace unrelated settings.
An export generated from a partial read can contain `0xFF`
[filler bytes](testing.md#independent-usb-backup) in unread regions.

## Restore the reflector hosts URL

The installer saves the original URL before it writes the temporary one. It
restores it at the end of an install, and tries to when a step fails.

**With the tool (preferred).** Connect the radio by USB and run:

```sh
tmd750-linux restore-url
```

The command puts the URL that `state.json` names back into the profile it was
taken from, and saves what the radio held in `backups/before-restore-*.d750`.
The radio starts again. When the URL is back already, the command says so and
does not need the radio. Use `--state-dir` if you installed with a custom state
directory, and `--port` if the USB port is not found automatically.

**Without the state file.** Run `tmd750-linux install` again. It recognizes the
temporary URL and restores the factory one at the end:

```text
https://www.kenwood.com/jp/products/amateur/mobile/image/xlx_hostfile.txt
```

The radio's menus have no entry for the URL. For another one, use `tmd750-repl`
from the [`kenwood`](https://github.com/swiftraccoon/kenwood) repository. There
the setting is `Reflector Hosts URL`, or `Reflector Hosts URL 2` when
`Reflector Hosts URL Number` is 2; the program takes the profile in use.

**From a `.d750` backup.** The `backups` folder in the state directory can
hold several `.d750` files. The `before-install-*.d750` of the first install
holds the original URL; a `before-restore-*.d750` holds the temporary one.
Importing a whole file changes other settings too; see
[Choosing a backup](#choosing-a-backup).

**Check the result.** `tmd750-linux status` says whether the URL matches the
original.

## Host-file injection recovery

The installer's root command channel comes from the radio's own XLX host
download. You can use it by hand when SSH does not work, as long as the radio
answers on USB, is on Wi-Fi and can reach a computer or server.

1. Start a small HTTP server on a computer on the same LAN. Serve a minimal
   XLX host file (for example `XLX001,127.0.0.1`), a script at `/p`, and a
   command at `/cmd`.
2. Choose a payload that fits in 96 bytes, for example:

   ```text
   http://192.168.1.10:8000/x;wget -qO /tmp/p http://192.168.1.10:8000/p;. /tmp/p
   ```

   Turn WLAN (Menu 710) off. Make a backup with `tmd750-repl`, and store the
   payload as the [URL in use](#restore-the-reflector-hosts-url). A URL with a
   `;` needs `--allow-shell-commands`:

   ```sh
   tmd750-repl --port PORT mcp backup --output backup-01
   tmd750-repl --port PORT \
     mcp settings apply --backup backup-01/report.json --apply \
     --allow-shell-commands "Reflector Hosts URL=PAYLOAD"
   ```

3. Turn WLAN on. Restart the radio or restart `ircddbgatewayd` so it downloads
   the host file. A radio restart follows the QuickBoot behavior described
   above. The `;` chain fetches and sources `/p` as root.
4. Use the script to run the commands you need, such as
   `systemctl status dropbear.service`, `cat /etc/passwd`,
   `e2fsck -fn` or copying files from a backup.
5. When you are done, turn WLAN off again and restore the original URL with a
   new backup. `tmd750-linux restore-url` does not know a URL that you stored by
   hand. The first backup has the original one:

   ```sh
   tmd750-repl mcp settings show \
     --backup backup-01/report.json "Reflector Hosts URL"
   tmd750-repl --port PORT mcp backup --output backup-02
   tmd750-repl --port PORT \
     mcp settings apply --backup backup-02/report.json --apply \
     "Reflector Hosts URL=ORIGINAL-URL"
   ```

This is the same mechanism the installer uses; see
[How it works](how-it-works.md#the-temporary-url-and-command-injection). The
script runs in the foreground of the shell that `ircddbgatewayd` started, so
end it when you are done to let `ircddbgatewayd` continue.

A related option is `tmd750-linux install --keep-url`. It leaves the
temporary URL in the radio, so the next start makes the radio contact the
laptop again. Run `tmd750-linux restore-url` when you are done.

## Serial console recovery

The radio's panel Linux exposes a serial console. The connector and settings
are described in Kenwood's service documentation. Use it when the network or
SSH is unavailable.

From the serial console you can log in as root and inspect or repair the
system:

```sh
cat /proc/mounts                 # check /etc overlay and /mnt (p19)
df -k /mnt                       # free space on p19
cat /etc/passwd                  # check root's home
ls -la /etc/dropbear             # check the bundle and key
systemctl status dropbear.service
systemctl start dropbear.service
journalctl -u dropbear.service -n 50
```

Typical repairs:

- **Dropbear not starting:** check that `/etc/dropbear/dropbear` exists and is
  executable, run
  `LD_LIBRARY_PATH=/etc/dropbear/lib /etc/dropbear/dropbear -V`, and check
  the unit and drop-in files.
- **Root home wrong:** edit `/etc/passwd` so the `root:` line ends with
  `/etc/dropbear/home`, or restore the backup.
- **URL wrong:** run `tmd750-linux restore-url` over USB.
- **p19 damaged:** see the next sections.

The serial console is root-equivalent access. Anyone with physical access to
the radio and the console can log in; see [Security](security.md).

## p19 backups and restore

The installer keeps backups in two places:

- **On your computer:** the state directory holds `state.json`, the `backups`
  folder with `.d750` backups of the radio's settings, and the dedicated
  `known_hosts` file. It does not hold copies of the p19 files.
- **On the radio:** before writing, the installer saves the existing p19 files
  (`/etc/passwd`, `/etc/shadow`, existing `/etc/dropbear` files, the unit, the
  wants symlink, the drop-in, `armhf.conf`, `ld.so.cache` and
  `/etc/profile.d/ex5240-head.sh`) under
  `/etc/dropbear.backup-<timestamp>-<pid>-<counter>/` on p19. The state
  records that path in `p19_backup_dir`. If p19 is reformatted or damaged,
  these copies are lost.

To restore individual files from the serial console, copy them back from the
backup directory:

```sh
ls -la /etc/dropbear.backup-*
cp /etc/dropbear.backup-<timestamp>-<pid>-<counter>/passwd /etc/passwd
```

To take a full p19 image for safekeeping, find the p19 partition with
`cat /proc/partitions` and copy it from the serial console:

```sh
dd if=/dev/<p19-partition> of=/tmp/p19.img bs=1M
```

Copy `/tmp/p19.img` off the radio (for example with `scp` over SSH or a USB
stick). To restore an image, write it back to the same partition and reboot.
Only write to the partition you identified as p19.

If p19 is full, remove old `/etc/dropbear.backup-*` directories or unused
files, then rerun the installer.

## Panel profile guard

The installer wraps the `ex5240-Head_main` launch in
`/etc/profile.d/ex5240-head.sh` so an interactive SSH login does not start a
second panel program. The original file is saved in the p19 backup directory
as `ex5240-head.sh`. To restore it manually:

```sh
cp -a /etc/dropbear.backup-<timestamp>-<pid>-<counter>/ex5240-head.sh /etc/profile.d/ex5240-head.sh
chmod 755 /etc/profile.d/ex5240-head.sh
```

To apply the guard manually when the installer is unavailable, back up the
script and replace the launch line with:

```sh
if ! ps -ef | grep -q "[e]x5240-Head_main"; then
    /usr/bin/ex5240-Head_main -diSTM0 &
fi
```

Check the script with `sh -n /etc/profile.d/ex5240-head.sh` and verify that
`ps -ef | grep "[e]x5240-Head_main"` shows one process. Reboot if two
instances are already running.

## Checking p19 with e2fsck

If p19 fails to mount or the radio reports filesystem errors, check it
read-only from the serial console:

```sh
cat /proc/partitions
e2fsck -fn /dev/<p19-partition>
```

`-n` answers no to all questions and does not modify the filesystem, so it is
safe to run on a mounted or unmounted partition. Run the same check on the
active rootfs partition if you suspect broader corruption. To repair, unmount
p19 first (or boot a state where it is not mounted) and run `e2fsck -f` on the
partition.

The v1.03 firmware updater formats p19 automatically if its ext4 filesystem is
bad or the mount times out. That erases the SSH install but leaves the radio
working. Reinstall after the update; the installer refreshes the dedicated
`known_hosts` entry, so a new radio host key is accepted.

## Firmware slots and the v1.02 slot

The radio stores two firmware versions, v1.02 and v1.03. If a v1.03 update
fails or the radio does not start correctly after an update, the v1.02 slot
remains available. Follow the radio's firmware update or recovery procedure to
boot the v1.02 slot.

Switching slots does not touch p19, so an SSH install on p19 remains in place
across the switch. The URL field lives in the MCP image and is also preserved.
After booting v1.02, SSH should work as before; if not, rerun
`tmd750-linux install`. A reinstall restarts Dropbear and refreshes the
`known_hosts` entry.

The v1.03 updater writes several partitions (p3/p4, p6/p7, p8/p9, p11, p12,
p16/p17, p10 and p1) but not p19. The main unit writes its boot record after
the panel switches; avoid power loss during the update. See
[Firmware](firmware.md) for details.

## Uninstall

**With the tool.** Connect the radio by USB unless the original URL is back
already, and run:

```sh
tmd750-linux uninstall
```

The uninstaller removes the installed files, unit, drop-in and wants link,
restores `/etc/passwd` and `/etc/profile.d/ex5240-head.sh` from the saved
originals, removes `armhf.conf` and the files it added (`/etc/shadow`,
`ld.so.cache`), and stops Dropbear last. Stopping Dropbear last lets the SSH
session running the cleanup finish before the service cgroup is stopped. Then
it restores the original URL, unless that is done already. It saves the cleanup
state before that, so a failed URL restore does not lose the cleanup result.
The command prints the removed paths and whether passwd was restored. Your
private key stays on your computer. The dedicated `known_hosts` file in the
state directory is removed when SSH cleanup succeeds, so the next install
accepts a new host key.

On a radio that was already modified before the installer ran, the saved
`/etc/passwd` is the already-edited file; `uninstall` restores that, so root's
home stays `/etc/dropbear/home`, and prints a note about it. The pre-install
`armhf.conf`, if any, is in the `/etc/dropbear.backup-*` directory on the
radio; `uninstall` removes the installed `armhf.conf` and does not restore the
backup automatically. Shadow and `ld.so.cache` restores preserve their modes,
and a pre-existing wants symlink is restored from the backup.

`status` and `uninstall` use the key path and SSH port recorded in the state
file. Pass `--identity`, `--ssh-port`, `--radio-ip`, `--state-dir` or `--port`,
or set the matching environment variable or configuration file value, to
override them. An explicit `--radio-ip` takes precedence over the address
recorded in the state file.

**Manual removal.** If the tool cannot reach the radio, remove the changes
from the serial console or an SSH session:

```sh
rm -f /etc/systemd/system/dropbear.service
rm -f /etc/systemd/system/multi-user.target.wants/dropbear.service
rm -f /etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf
rm -rf /etc/dropbear
cp /etc/dropbear.backup-<timestamp>-<pid>-<counter>/passwd /etc/passwd
cp /etc/dropbear.backup-<timestamp>-<pid>-<counter>/ex5240-head.sh /etc/profile.d/ex5240-head.sh
chmod 755 /etc/profile.d/ex5240-head.sh
rm -f /etc/ld.so.conf.d/armhf.conf
systemctl daemon-reload
systemctl --no-block stop dropbear.service
```

Run the removals and passwd restore before stopping Dropbear. Stopping
Dropbear from an SSH session that runs under its service cgroup can kill the
shell before the remaining commands run; `--no-block` lets the command return
before the session is torn down. Remove `/etc/shadow` and `/etc/ld.so.cache`
only if the installer added them and the backups show they were not present
before. Restore the reflector hosts URL as described above. Reboot the radio
when done.

## Lost or changed SSH key

The private key is never stored on the radio, only the public key. If you lose
the private key, generate a new one by rerunning the installer with a new
path:

```sh
tmd750-linux install --identity ~/.ssh/tmd750-linux_ed25519_new
```

The installer installs the new public key and prints the new `ssh` command.
The old public key is replaced in `authorized_keys`. If you want to keep both
keys, add the old public key line to
`/etc/dropbear/home/.ssh/authorized_keys` over SSH or the serial console.

## Last resort: reinstall the firmware

If the radio does not boot normally, reinstall the firmware using Kenwood's
update procedure. The v1.03 update does not write p19, so the SSH install may
survive; if p19 was reformatted, rerun `tmd750-linux install` after the radio
boots. No firmware image is included in this repository; obtain it from
Kenwood.
