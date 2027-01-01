# Security

This page describes what access the installer creates, what it exposes on your
network, and what it stores. The short version: the install uses a short-lived
root command channel over your local network, then leaves an SSH server on the
radio that accepts the installed public key. The private key stays on your
computer.

## Trust model

The installer assumes:

- You control the computer running the installer and the USB connection to
  the radio.
- The radio and the computer are on a trusted local network during the
  install.
- Physical access to the radio (USB, serial console and menu) is
  root-equivalent. Anyone with the radio and a USB cable can rewrite settings
  through MCP.

## The root command channel

During the install, the radio's panel program `ex5240-Head_main` and
`ircddbgatewayd` download from the temporary URL and run the command loop at
`/p` as root. The loop fetches commands from your computer over plain HTTP and
posts the output back.

Properties:

- **Unauthenticated and unencrypted.** The channel is HTTP on your LAN. A
  device that can observe or intercept traffic between the radio and the
  computer, or answer for the computer's IP, could see or supply commands.
  This is acceptable on a trusted home or lab LAN.
- **Short-lived.** The installer sends `__quit__` when it is done, and the
  original URL is restored, also after a failed step or Ctrl-C. The loop is
  bounded to 300 iterations, runs in a private temporary directory with
  `umask 077`, and cannot block `ircddbgatewayd` forever.
- **Only active while the temporary URL is set.** After the URL restore and
  restart, the radio no longer contacts your computer. If you use
  `--keep-url`, the radio contacts your computer whenever it downloads the
  reflector list, until you run `restore-url`.
- **Server contents.** The installer's HTTP server serves the XLX host file,
  the command loop, the bundle, the manifest, the public key, and the generated
  `dropbear.service`, `10-dropbear.conf`, `armhf.conf`, `passwd` and
  `SHA256SUMS` files. It does not serve your private key or arbitrary files
  from your computer. The `/out` handler keeps the last 1 MiB so a large body
  still preserves its trailing exit marker.

## The temporary URL

The installer saves the radio's original reflector hosts URL, writes the
temporary payload in its place, and restores the original after SSH works. The
original URL is kept in the state file and in the `.d750` backup.

While the temporary URL is in place, the radio runs as root what the computer at
that address serves. The URL stays there when the restore fails, or when a
second Ctrl-C, a crash or a power loss ends the installer before it. The
installer then exits with an error; run `tmd750-linux restore-url` as in
[Recovery](recovery.md#restore-the-reflector-hosts-url).

The installer writes no other URL of which the radio's shell would run a part.
If the one in use is of that kind, for example with a `;` in it, the install is
blocked.

## The SSH key

- The installer creates an ed25519 key with the `ssh-key` crate in OpenSSH
  private key format if the chosen key path does not exist. It never
  overwrites an existing key.
- The default private key is `~/.ssh/tmd750-linux_ed25519` with mode `600` on
  Unix. An existing private key that is group- or world-readable is corrected
  to `600`. Passphrase-protected keys are rejected because the installer runs
  `ssh` in batch mode. The public key is `~/.ssh/tmd750-linux_ed25519.pub`; a
  generated public key has the comment `tmd750-linux`. An existing `.pub` file
  is kept but is not authoritative.
- Only the public key is installed on the radio, at
  `/etc/dropbear/home/.ssh/authorized_keys` and
  `/etc/dropbear/authorized_keys` (mode `600`).
- Root's home is changed in `/etc/passwd` to `/etc/dropbear/home` so Dropbear
  finds the key on p19.
- The factory root password is empty and the installer does not set one. Key
  login is the intended path. If you set a root password, Dropbear can also
  accept it; review the password if you do not want password login.
- The private key stays on your computer. Anyone who obtains it can log in as
  root on the radio while Dropbear is running. Protect it like any SSH key.

## The host key

- By default (`--host-key generate`), the installer removes the bundled host
  key when the radio has it, so `dropbear -R` generates a unique ed25519 host
  key at `/etc/dropbear/dropbear_ed25519_host_key`. A generated key is
  preserved across reinstalls.
- The installer records the host key fingerprint in the state file and prints
  it. The first `ssh` connection asks you to confirm the new host key; compare
  the fingerprint before typing `yes`.
- With `--host-key bundle`, the installer uses the host key shipped in
  `bundle/dropbear_ed25519_host_key`, overwriting a different key on the radio.
  Every radio installed this way has the same host key. Use it only when you
  want a known, stable host key, for example in tests.
- The installer uses a dedicated `known_hosts` file in the state directory for
  its own verification, so it does not change your `~/.ssh/known_hosts`.
  It isolates `ssh` from user and global configuration (`-F /dev/null` and an
  empty global known-hosts file), refreshes that entry before verification on
  each install, and accepts a changed host key. The path is quoted for
  OpenSSH, so state directories with spaces work; `%` is escaped as `%%`.
  OpenSSH still expands `${VAR}` and a leading `~` in the path.

## Network exposure

Dropbear listens on the radio's network interfaces on port 22 by default, or
the port chosen with `--ssh-port`. It accepts root login with the installed
public key. The radio's firewall and your router determine who can reach it.

Recommendations:

- Keep the radio on a trusted LAN, or restrict port 22 (or your chosen port)
  at the router.
- Use `--ssh-port` if your network has a policy against port 22.
- Run `tmd750-linux uninstall` if you no longer need SSH access. It removes
  the server, the unit, the drop-in and the installed key.

## What is stored on your computer

The state directory (by default the platform data directory) contains:

- the `state.json` file with the radio's identity, serial number, IP and MAC
  address, key path, SSH port, public key, original and temporary URL,
  `other_lists_backup`, `backup_files`, installed and added file lists,
  `/etc/passwd` and the panel profile from before the first install, and host
  key fingerprint;
- `.d750` backups of the radio's settings from before each write.
  `before-install-*.d750` also holds the Wi-Fi networks of the radio with their
  passwords;
- a dedicated `known_hosts` file;
- a directory `radio-<MAC>` with the state of an earlier radio, after an install
  on another one.

The state directory is created with mode 700 on Unix, and `state.json`, its
unique temporary file and the backups are written with mode 600. The default key
path is outside the state directory. Keep the state directory private to your
user account, and do not share a backup.

A configuration file can hold the Wi-Fi password. `config --init` creates the
file with mode 600 on Unix, and `config` says only that a password is set. The
[environment variable](configuration.md#supply-d-star-and-wlan-settings)
`TMD750_LINUX_WLAN_PASSWORD` keeps it out of the file, the shell history and the
process list.

## No firmware or keys in the repository

The repository contains no Kenwood firmware image and no firmware key. The
`bundle/` directory holds third-party open-source binaries and a test host key
only: Debian armhf Dropbear 2022.83, libxcrypt 4.4.33, libtomcrypt 1.18.2,
libtommath 1.2.0, GMP 6.2.1, zlib 1.3.2 and glibc 2.37. Their sizes, SHA-256
hashes, modes and licenses are recorded in `bundle/manifest.json` with the
Dropbear version, and the license texts are in `bundle/LICENSES/`. The binary
embeds the bundle and verifies the hashes.

The `kenwood` submodule contains source code only. The firmware files used by
the ignored emulator tests are kept outside the repository and supplied
through environment variables. This separation keeps firmware images and
firmware keys out of the repository, which also limits DMCA exposure: the
firmware and keys remain with their owner, while the repository holds the
installer, its documentation and third-party open-source binaries.

## Uninstall and key removal

`tmd750-linux uninstall` removes the SSH server and the installed public key
from the radio, takes the installer's edits out of `/etc/passwd` and
`/etc/profile.d/ex5240-head.sh`, and restores the URL. It exits with 1 when it
could not log in; the server and the key are then still on the radio.

It names the [backups of earlier
versions](recovery.md#backups-of-earlier-versions) on p19 and leaves them there.
They have a copy of `/etc/shadow` and, after a second install, of
`/etc/dropbear` with the host key. Remove them yourself.

Your private key stays on your computer. To remove it as well, delete the
private and public key files yourself.
