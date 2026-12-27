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
  original URL is restored. The loop is bounded to 300 iterations, runs in a
  private temporary directory with `umask 077`, and cannot block
  `ircddbgatewayd` forever.
- **Only active while the temporary URL is set.** After the URL restore and
  restart, the radio no longer contacts your computer. If you use
  `--keep-url`, the radio contacts your computer whenever `ircddbgatewayd`
  starts until you run `restore-url`.
- **Server contents.** The installer's HTTP server serves the XLX host file,
  the command loop, the bundle, the manifest, the public key, and the generated
  `dropbear.service`, `10-dropbear.conf`, `armhf.conf`, `passwd` and
  `SHA256SUMS` files. It does not serve your private key or arbitrary files
  from your computer. The `/out` handler keeps the last 1 MiB so a large body
  still preserves its trailing exit marker.

## The temporary URL

The installer saves the radio's original XLX reflector hosts URL, writes the
temporary payload into the primary field and the three copies, and restores
the original bytes after SSH works. The original bytes are kept in the state
file and in the `.d750` backup.

While the temporary URL is in place, the radio runs the commands served by
your computer. If the install is interrupted, the radio may keep contacting
your computer until you run `tmd750-linux restore-url` or restore the URL from
the radio menu. The URL field is 96 printable ASCII bytes; the installer
checks the payload length before writing.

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
  its own verification, so it does not change your personal `~/.ssh/known_hosts`.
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
  the server, the unit, the drop-in and the installed key, and restores the
  radio's files.

## What is stored on your computer

The state directory (by default the platform data directory) contains:

- the `state.json` file with the radio identity, key path, SSH port, public
  key, original URL bytes, injected payload, installed and added file lists,
  backup file list, p19 backup directory path, original `/etc/passwd` text and
  host key fingerprint;
- the `.d750` backups saved by each MCP write;
- a dedicated `known_hosts` file.

The state directory is created with mode 700 on Unix, and `state.json` and its
unique temporary file are written with mode 600. The p19 file backups are kept
on the radio under `/etc/dropbear.backup-<timestamp>-<pid>-<counter>/`, not in
the state directory. The default key path is outside the state directory. Keep
the state directory private to your user account; it contains the original URL
bytes, the original `/etc/passwd` text and paths.

## No firmware or keys in the repository

The repository contains no Kenwood firmware image and no firmware key. The
`bundle/` directory holds third-party open-source binaries and a test host key
only: Debian armhf Dropbear 2022.83, libxcrypt 4.4.33, libtomcrypt 1.18.2,
libtommath 1.2.0, GMP 6.2.1, zlib 1.3.2 and glibc 2.37. Their sizes, SHA-256
hashes, versions and licenses are recorded in `bundle/manifest.json`, and the
license texts are in `bundle/LICENSES/`. The binary embeds the bundle and
verifies the hashes.

The `kenwood` submodule contains source code only. The firmware files used by
the ignored emulator tests are kept outside the repository and supplied
through environment variables. This separation keeps firmware images and
firmware keys out of the repository, which also limits DMCA exposure: the
firmware and keys remain with their owner, while the repository holds the
installer, its documentation and third-party open-source binaries.

## Uninstall and key removal

`tmd750-linux uninstall` removes the SSH server and the installed public key
from the radio, restores `/etc/passwd`, `/etc/profile.d/ex5240-head.sh` and the
URL, and stops Dropbear last. It saves the cleanup state before restoring the
URL and removes the dedicated `known_hosts` file in the state directory when
SSH cleanup succeeds. Your private key stays on your computer. To remove it as
well, delete the private and public key files yourself.
