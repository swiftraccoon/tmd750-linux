# Dropbear bundle

This directory contains the proven ARM hard-float Dropbear runtime that the
installer copies to the radio. It is a self-contained set of third-party
open-source binaries and libraries plus a test host key.

## Provenance

All runtime binaries and libraries were copied from the verified p19 / v102
root filesystem of the TM-D750 update image. The host key was extracted from
the verified p19 image at `/upper/dropbear/dropbear_ed25519_host_key` with
`debugfs`. The bundle contains no Kenwood firmware image and no Kenwood
firmware key.

## Contents

- `dropbear`: Dropbear SSH server 2022.83 (ARM EABI5 hard-float).
- `dropbear_ed25519_host_key`: Dropbear-format Ed25519 test host key (83 bytes).
- `lib/`: the shared libraries Dropbear needs, plus the glibc loader and
  compatibility symlinks.
- `manifest.json`: sizes, SHA-256 digests, modes, licenses, and symlinks.
- `LICENSES/`: license and copyright texts for every bundled component.

## Verification

The Rust crate verifies every file in `manifest.json` against its size and
SHA-256 digest at build or run time. To check by hand:

```sh
cd bundle
sha256sum dropbear dropbear_ed25519_host_key lib/libcrypt.so.1 \
  lib/libtomcrypt.so.1.0.1 lib/libtommath.so.1.2.0 lib/libgmp.so.10.4.1 \
  lib/libz.so.1.3.2 lib/libc.so.6 lib/ld-linux-armhf.so.3
```

## Licenses

Dropbear is MIT-like; LibTomCrypt is public domain or WTFPL-2; LibTomMath is
Unlicense; GMP is LGPL-3.0-or-later or GPL-2.0-or-later; libxcrypt and glibc
are LGPL-2.1-or-later; zlib is the Zlib license. See `LICENSES/` for the
texts. The host key is a test key generated for this project and is not
secret.
