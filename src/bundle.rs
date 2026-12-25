//! Embedded Dropbear bundle for the radio's persistent overlay.
//!
//! The bundle contains the Dropbear server, its ARM hard-float libraries, and
//! a test host key. The files are embedded at compile time and checked against
//! `bundle/manifest.json` at runtime.

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// Path of the test host key inside the bundle.
pub(crate) const HOST_KEY_PATH: &str = "dropbear_ed25519_host_key";

/// One embedded bundle file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleFile {
    /// Path relative to the bundle root, for example `lib/libc.so.6`.
    pub path: &'static str,
    /// File contents.
    pub bytes: &'static [u8],
    /// Unix permission bits, for example `0o755`.
    pub mode: u32,
    /// License name recorded in the manifest.
    pub license: &'static str,
}

/// Embedded bundle files in manifest order.
pub const FILES: &[BundleFile] = &[
    BundleFile {
        path: "dropbear",
        bytes: include_bytes!("../bundle/dropbear"),
        mode: 0o755,
        license: "Dropbear (MIT-like)",
    },
    BundleFile {
        path: "dropbear_ed25519_host_key",
        bytes: include_bytes!("../bundle/dropbear_ed25519_host_key"),
        mode: 0o600,
        license: "Test host key (Dropbear format)",
    },
    BundleFile {
        path: "lib/libcrypt.so.1",
        bytes: include_bytes!("../bundle/lib/libcrypt.so.1"),
        mode: 0o644,
        license: "libxcrypt (LGPL-2.1-or-later)",
    },
    BundleFile {
        path: "lib/libtomcrypt.so.1.0.1",
        bytes: include_bytes!("../bundle/lib/libtomcrypt.so.1.0.1"),
        mode: 0o644,
        license: "LibTomCrypt (public domain or WTFPL-2)",
    },
    BundleFile {
        path: "lib/libtommath.so.1.2.0",
        bytes: include_bytes!("../bundle/lib/libtommath.so.1.2.0"),
        mode: 0o644,
        license: "LibTomMath (Unlicense)",
    },
    BundleFile {
        path: "lib/libgmp.so.10.4.1",
        bytes: include_bytes!("../bundle/lib/libgmp.so.10.4.1"),
        mode: 0o644,
        license: "GMP (LGPL-3.0-or-later or GPL-2.0-or-later)",
    },
    BundleFile {
        path: "lib/libz.so.1.3.2",
        bytes: include_bytes!("../bundle/lib/libz.so.1.3.2"),
        mode: 0o755,
        license: "zlib (Zlib)",
    },
    BundleFile {
        path: "lib/libc.so.6",
        bytes: include_bytes!("../bundle/lib/libc.so.6"),
        mode: 0o755,
        license: "glibc (LGPL-2.1-or-later)",
    },
    BundleFile {
        path: "lib/ld-linux-armhf.so.3",
        bytes: include_bytes!("../bundle/lib/ld-linux-armhf.so.3"),
        mode: 0o755,
        license: "glibc (LGPL-2.1-or-later)",
    },
];

/// Embedded bundle symlinks as `(path, target)` pairs.
///
/// Each target is a file name in the same directory as the link.
pub const SYMLINKS: &[(&str, &str)] = &[
    ("lib/libtomcrypt.so.1", "libtomcrypt.so.1.0.1"),
    ("lib/libtommath.so.1", "libtommath.so.1.2.0"),
    ("lib/libgmp.so.10", "libgmp.so.10.4.1"),
    ("lib/libz.so.1", "libz.so.1.3.2"),
];

/// Bundle manifest JSON.
pub const MANIFEST: &str = include_str!("../bundle/manifest.json");

/// Manifest file entry.
#[derive(Debug, Deserialize)]
struct ManifestFile {
    path: String,
    size: u64,
    sha256: String,
    mode: String,
    license: String,
}

/// Manifest symlink entry.
#[derive(Debug, Deserialize)]
struct ManifestSymlink {
    path: String,
    target: String,
}

/// Bundle manifest.
#[derive(Debug, Deserialize)]
struct Manifest {
    version: u32,
    dropbear_version: String,
    files: Vec<ManifestFile>,
    symlinks: Vec<ManifestSymlink>,
}

/// Verify the embedded bundle against its manifest.
///
/// Checks the manifest version, every file's path, size, SHA-256, mode, and
/// license, and every symlink's path and target.
///
/// # Errors
///
/// Returns an error if the manifest is invalid or if any embedded file or
/// symlink differs from the manifest.
#[expect(
    clippy::too_many_lines,
    reason = "the manifest, file, and symlink checks stay in one verification pass"
)]
pub fn verify() -> Result<()> {
    let manifest: Manifest =
        serde_json::from_str(MANIFEST).map_err(|source| Error::BundleJson { source })?;
    if manifest.version != 1 {
        return Err(Error::Bundle(format!(
            "unsupported bundle manifest version {}",
            manifest.version
        )));
    }
    if manifest.dropbear_version.is_empty() {
        return Err(Error::Bundle(
            "bundle manifest has no Dropbear version".to_string(),
        ));
    }
    if manifest.files.len() != FILES.len() {
        return Err(Error::Bundle(format!(
            "bundle manifest lists {} files, embedded bundle has {}",
            manifest.files.len(),
            FILES.len()
        )));
    }
    for entry in &manifest.files {
        let path = entry.path.as_str();
        let Some(file) = file(path) else {
            return Err(Error::Bundle(format!(
                "manifest file {path} is not embedded"
            )));
        };
        if u64::try_from(file.bytes.len()).ok() != Some(entry.size) {
            return Err(Error::Bundle(format!(
                "{path}: embedded size {} does not match manifest {}",
                file.bytes.len(),
                entry.size
            )));
        }
        let digest = sha256_hex(file.bytes);
        if digest != entry.sha256 {
            return Err(Error::Bundle(format!(
                "{path}: sha256 {digest} does not match manifest {}",
                entry.sha256
            )));
        }
        let mode = format!("{:04o}", file.mode);
        if mode != entry.mode {
            return Err(Error::Bundle(format!(
                "{path}: mode {mode} does not match manifest {}",
                entry.mode
            )));
        }
        if file.license != entry.license {
            return Err(Error::Bundle(format!(
                "{path}: license {} does not match manifest {}",
                file.license, entry.license
            )));
        }
    }
    for file in FILES {
        if !manifest
            .files
            .iter()
            .any(|entry| entry.path.as_str() == file.path)
        {
            return Err(Error::Bundle(format!(
                "embedded file {} is missing from manifest",
                file.path
            )));
        }
    }
    if manifest.symlinks.len() != SYMLINKS.len() {
        return Err(Error::Bundle(format!(
            "bundle manifest lists {} symlinks, embedded bundle has {}",
            manifest.symlinks.len(),
            SYMLINKS.len()
        )));
    }
    for entry in &manifest.symlinks {
        let path = entry.path.as_str();
        let Some(target) = symlink_target(path) else {
            return Err(Error::Bundle(format!(
                "manifest symlink {path} is not embedded"
            )));
        };
        if target != entry.target {
            return Err(Error::Bundle(format!(
                "{path}: symlink target {target} does not match manifest {}",
                entry.target
            )));
        }
    }
    for &(path, target) in SYMLINKS {
        validate_symlink(path, target)?;
        if !manifest
            .symlinks
            .iter()
            .any(|entry| entry.path.as_str() == path && entry.target.as_str() == target)
        {
            return Err(Error::Bundle(format!(
                "embedded symlink {path} is missing from manifest"
            )));
        }
    }
    Ok(())
}

/// Check that a symlink target is a bare filename that names an embedded file
/// in the same directory, and that the link path does not collide with a file.
fn validate_symlink(path: &str, target: &str) -> Result<()> {
    if target.is_empty() || target == ".." || target.contains('/') || target.contains('\\') {
        return Err(Error::Bundle(format!(
            "{path}: symlink target {target} is not a bare filename"
        )));
    }
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    let resolved = if parent.is_empty() {
        target.to_owned()
    } else {
        format!("{parent}/{target}")
    };
    if file(&resolved).is_none() {
        return Err(Error::Bundle(format!(
            "{path}: symlink target {target} is not an embedded file"
        )));
    }
    if file(path).is_some() {
        return Err(Error::Bundle(format!(
            "{path}: symlink path collides with an embedded file"
        )));
    }
    Ok(())
}

/// Return an embedded bundle file by its bundle-relative path.
#[must_use]
pub fn file(path: &str) -> Option<&'static BundleFile> {
    FILES.iter().find(|file| file.path == path)
}

/// Return the symlink target for a bundle-relative symlink path.
fn symlink_target(path: &str) -> Option<&'static str> {
    SYMLINKS
        .iter()
        .find_map(|&(link, target)| (link == path).then_some(target))
}

/// Return SHA-256 checksum lines in `sha256sum` format.
///
/// Each line is `<sha256>  <path>\n`, sorted by path. The test host key is
/// included only when `include_host_key` is true.
#[must_use]
pub fn checksums(include_host_key: bool) -> String {
    let mut files: Vec<&BundleFile> = FILES
        .iter()
        .filter(|file| include_host_key || file.path != HOST_KEY_PATH)
        .collect();
    files.sort_by_key(|file| file.path);
    let mut output = String::new();
    for file in files {
        output.push_str(&sha256_hex(file.bytes));
        output.push_str("  ");
        output.push_str(file.path);
        output.push('\n');
    }
    output
}

/// Return the bundle manifest JSON.
#[must_use]
pub const fn manifest() -> &'static str {
    MANIFEST
}

/// Compute a lowercase hexadecimal SHA-256 digest.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for &byte in &digest {
        for nibble in [byte >> 4, byte & 0x0f] {
            if let Some(ch) = char::from_digit(u32::from(nibble), 16) {
                hex.push(ch);
            }
        }
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_embedded_bundle() {
        verify().unwrap();
    }

    #[test]
    fn finds_embedded_files() {
        let dropbear = file("dropbear").unwrap();
        assert_eq!(dropbear.path, "dropbear", "dropbear path should match");
        assert_eq!(dropbear.mode, 0o755, "dropbear should be executable");
        assert!(file("lib/libc.so.6").is_some(), "libc should be embedded");
        assert!(
            file("dropbear_ed25519_host_key").is_some(),
            "host key should be embedded"
        );
        assert!(file("missing").is_none(), "unknown path should be None");
    }

    #[test]
    fn manifest_is_json() {
        let text = manifest();
        assert!(
            text.contains("\"dropbear_version\""),
            "manifest should record the Dropbear version"
        );
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            parsed["version"].as_u64(),
            Some(1),
            "manifest version should be 1"
        );
    }

    #[test]
    fn checksums_cover_all_files_and_skip_host_key() {
        let all = checksums(true);
        let without = checksums(false);
        let all_lines: Vec<&str> = all.lines().collect();

        assert_eq!(
            all_lines.len(),
            FILES.len(),
            "all checksums should cover every file"
        );
        assert_eq!(
            without.lines().count(),
            FILES.len() - 1,
            "host key should be skipped"
        );
        assert!(
            all.contains("  dropbear_ed25519_host_key\n"),
            "host key should be listed when requested"
        );
        assert!(
            !without.contains("dropbear_ed25519_host_key"),
            "host key should be omitted when not requested"
        );
        assert!(all.contains("  dropbear\n"), "dropbear should be listed");

        let expected = format!(
            "{}  dropbear\n",
            sha256_hex(file("dropbear").unwrap().bytes)
        );
        assert!(
            all.contains(&expected),
            "dropbear checksum should match its embedded bytes"
        );

        let mut paths = Vec::new();
        for line in &all_lines {
            let (hash, path) = line.split_once("  ").unwrap();
            assert_eq!(hash.len(), 64, "hash should be 64 hex characters");
            assert!(
                hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "hash should be hexadecimal"
            );
            assert!(file(path).is_some(), "checksum path should be embedded");
            paths.push(path);
        }
        let mut sorted = paths.clone();
        sorted.sort_unstable();
        assert_eq!(paths, sorted, "checksum lines should be sorted by path");
    }

    #[test]
    fn symlink_validation_rejects_bad_targets_and_collisions() {
        assert!(
            validate_symlink("lib/libtomcrypt.so.1", "libtomcrypt.so.1.0.1").is_ok(),
            "a bare target in the same directory is valid"
        );
        assert!(
            matches!(
                validate_symlink("lib/bad", "../libtomcrypt.so.1.0.1"),
                Err(Error::Bundle(_))
            ),
            "a path target is rejected"
        );
        assert!(
            matches!(
                validate_symlink("lib/bad", "missing.so"),
                Err(Error::Bundle(_))
            ),
            "a missing target is rejected"
        );
        assert!(
            matches!(
                validate_symlink("dropbear", "dropbear"),
                Err(Error::Bundle(_))
            ),
            "a link path that collides with a file is rejected"
        );
    }

    #[test]
    fn symlink_targets_match_manifest() {
        assert_eq!(
            symlink_target("lib/libtomcrypt.so.1"),
            Some("libtomcrypt.so.1.0.1"),
            "libtomcrypt symlink target should match"
        );
        assert_eq!(
            symlink_target("lib/libz.so.1"),
            Some("libz.so.1.3.2"),
            "libz symlink target should match"
        );
        assert_eq!(
            symlink_target("lib/missing.so"),
            None,
            "unknown symlink should return None"
        );
    }
}
