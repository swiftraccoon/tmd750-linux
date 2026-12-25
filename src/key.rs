//! SSH key generation and loading.
//!
//! The installer uses one Ed25519 key pair per computer. The private key is
//! created only when it is missing and is never overwritten. The public key is
//! installed on the radio as an `authorized_keys` line.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use rand_core::OsRng;
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey};

use crate::error::{Error, Result};

/// Default comment appended to the public key when the key has none.
const DEFAULT_COMMENT: &str = "tmd750-linux";

/// An SSH key pair on the local computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKey {
    /// Absolute path to the private key in OpenSSH format.
    pub private_path: PathBuf,
    /// Path to the public key file (`<private_path>.pub`).
    pub public_path: PathBuf,
    /// Public key as an `authorized_keys` line without a trailing newline.
    pub public_key: String,
    /// SHA-256 fingerprint of the public key, for example `SHA256:...`.
    pub fingerprint: String,
}

/// Load an existing SSH key pair or generate a new Ed25519 key pair.
///
/// The private key at `path` is resolved to an absolute path. It is created
/// with mode 600 on Unix when it is missing; an existing key is never
/// overwritten. On Unix, an existing private key that is group- or
/// world-readable is changed to mode 600. Passphrase-protected keys are
/// rejected because the installer runs `ssh` in batch mode.
///
/// The public key file at `<path>.pub` is created with mode 644 on Unix when
/// it is missing. An existing file is kept as written and is not authoritative:
/// the installer uses the public key derived from the private key. A `.pub`
/// path that exists but is not a file is an error.
///
/// # Errors
///
/// Returns [`Error::Key`] if the parent directory cannot be created, the key
/// files cannot be read or written, an existing private key is not a valid
/// unencrypted OpenSSH private key, or the public key path is not a file.
pub fn load_or_generate(path: &Path) -> Result<SshKey> {
    let private_path = absolute_path(path)?;
    let public_path = public_key_path(&private_path);
    ensure_parent(&private_path)?;

    let private_key = match fs::read(&private_path) {
        Ok(mut bytes) => {
            let parsed = PrivateKey::from_openssh(bytes.as_slice()).map_err(|error| {
                Error::Key(format!(
                    "could not parse private key {}: {error}",
                    private_path.display()
                ))
            });
            bytes.fill(0);
            let key = parsed?;
            if key.is_encrypted() {
                return Err(Error::Key(format!(
                    "private key {} is passphrase-protected; use an unencrypted key",
                    private_path.display()
                )));
            }
            ensure_private_mode(&private_path)?;
            key
        }
        Err(error) if error.kind() == ErrorKind::NotFound => generate_private_key(&private_path)?,
        Err(error) => {
            return Err(Error::Key(format!(
                "could not read private key {}: {error}",
                private_path.display()
            )));
        }
    };

    let public_key = authorized_key_line(private_key.public_key())?;
    let fingerprint = private_key
        .public_key()
        .fingerprint(HashAlg::Sha256)
        .to_string();
    write_public_if_missing(&public_path, &public_key)?;

    Ok(SshKey {
        private_path,
        public_path,
        public_key,
        fingerprint,
    })
}

/// Resolve a key path to an absolute path without resolving symlinks.
fn absolute_path(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|error| {
        Error::Key(format!(
            "could not resolve key path {}: {error}",
            path.display()
        ))
    })
}

/// Return the public key path for a private key path.
fn public_key_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".pub");
    PathBuf::from(name)
}

/// Create the parent directory of `path` when it is not empty.
fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            let mut builder = DirBuilder::new();
            let _ = builder.recursive(true).mode(0o700);
            builder.create(parent).map_err(|error| {
                Error::Key(format!(
                    "could not create key directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        #[cfg(not(unix))]
        {
            fs::create_dir_all(parent).map_err(|error| {
                Error::Key(format!(
                    "could not create key directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
    }
    Ok(())
}

/// Generate an Ed25519 private key and write it without overwriting.
fn generate_private_key(path: &Path) -> Result<PrivateKey> {
    let mut rng = OsRng;
    let key = PrivateKey::random(&mut rng, Algorithm::Ed25519)
        .map_err(|error| Error::Key(format!("could not generate an SSH key: {error}")))?;
    let encoded = key
        .to_openssh(LineEnding::LF)
        .map_err(|error| Error::Key(format!("could not encode the SSH key: {error}")))?;
    match write_new_private(path, encoded.as_bytes()) {
        Ok(()) => Ok(key),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let mut bytes = fs::read(path).map_err(|error| {
                Error::Key(format!(
                    "could not read private key {}: {error}",
                    path.display()
                ))
            })?;
            let parsed = PrivateKey::from_openssh(bytes.as_slice()).map_err(|error| {
                Error::Key(format!(
                    "could not parse private key {}: {error}",
                    path.display()
                ))
            });
            bytes.fill(0);
            let key = parsed?;
            if key.is_encrypted() {
                return Err(Error::Key(format!(
                    "private key {} is passphrase-protected; use an unencrypted key",
                    path.display()
                )));
            }
            ensure_private_mode(path)?;
            Ok(key)
        }
        Err(error) => Err(Error::Key(format!(
            "could not write private key {}: {error}",
            path.display()
        ))),
    }
}

/// Write a new private key file with mode 600 on Unix.
fn write_new_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    let _ = options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _ = options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(contents)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        drop(file);
        drop(fs::remove_file(path));
    }
    result
}

/// Write the public key file when it does not exist yet.
fn write_public_if_missing(path: &Path, line: &str) -> Result<()> {
    let mut contents = String::with_capacity(line.len() + 1);
    contents.push_str(line);
    contents.push('\n');

    let mut options = OpenOptions::new();
    let _ = options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _ = options.mode(0o644);
    }
    match options.open(path) {
        Ok(mut file) => {
            let result = (|| -> std::io::Result<()> {
                file.write_all(contents.as_bytes())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    file.set_permissions(fs::Permissions::from_mode(0o644))?;
                }
                file.sync_all()?;
                Ok(())
            })();
            if let Err(error) = result {
                drop(file);
                drop(fs::remove_file(path));
                return Err(Error::Key(format!(
                    "could not write public key {}: {error}",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => Ok(()),
            Ok(_) => Err(Error::Key(format!(
                "public key path {} exists but is not a file",
                path.display()
            ))),
            Err(metadata_error) => Err(Error::Key(format!(
                "could not inspect public key {}: {metadata_error}",
                path.display()
            ))),
        },
        Err(error) => Err(Error::Key(format!(
            "could not write public key {}: {error}",
            path.display()
        ))),
    }
}

/// Ensure an existing private key is not group- or world-readable on Unix.
#[cfg(unix)]
fn ensure_private_mode(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = fs::metadata(path).map_err(|error| {
        Error::Key(format!(
            "could not read private key metadata {}: {error}",
            path.display()
        ))
    })?;
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| {
            Error::Key(format!(
                "could not set permissions on private key {}: {error}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

/// Ensure an existing private key is not group- or world-readable on Unix.
#[cfg(not(unix))]
fn ensure_private_mode(_path: &Path) -> Result<()> {
    Ok(())
}

/// Format a public key as an `authorized_keys` line.
fn authorized_key_line(public_key: &PublicKey) -> Result<String> {
    let openssh = public_key.to_openssh()?;
    let mut fields = openssh.splitn(3, ' ');
    let key_type = fields
        .next()
        .ok_or_else(|| Error::Key("public key has no type".to_owned()))?;
    let key_data = fields
        .next()
        .ok_or_else(|| Error::Key("public key has no data".to_owned()))?;
    let comment = public_key.comment();
    let comment = if comment.trim().is_empty() || comment.chars().any(char::is_control) {
        DEFAULT_COMMENT
    } else {
        comment.trim()
    };
    let mut line = String::with_capacity(key_type.len() + key_data.len() + comment.len() + 2);
    line.push_str(key_type);
    line.push(' ');
    line.push_str(key_data);
    line.push(' ');
    line.push_str(comment);
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_key_pair_with_expected_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys").join("tmd750_ed25519");
        let key = load_or_generate(&path).unwrap();

        assert_eq!(key.private_path, path, "private path should match input");
        assert_eq!(
            key.public_path,
            dir.path().join("keys").join("tmd750_ed25519.pub"),
            "public path should append .pub"
        );
        assert!(
            key.public_key.starts_with("ssh-ed25519 "),
            "public key should be an Ed25519 authorized_keys line"
        );
        assert!(
            key.public_key.ends_with(" tmd750-linux"),
            "public key should carry the default comment"
        );
        assert!(
            !key.public_key.ends_with('\n'),
            "public key line should not end with a newline"
        );
        assert!(
            key.fingerprint.starts_with("SHA256:"),
            "fingerprint should use SHA-256"
        );

        let private_text = fs::read_to_string(&key.private_path).unwrap();
        assert!(
            private_text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"),
            "private key should be in OpenSSH format"
        );
        let public_text = fs::read_to_string(&key.public_path).unwrap();
        assert_eq!(
            public_text,
            format!("{}\n", key.public_key),
            "public key file should contain the authorized_keys line"
        );
    }

    #[test]
    fn loads_existing_key_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tmd750_ed25519");
        let first = load_or_generate(&path).unwrap();
        let private_before = fs::read(&first.private_path).unwrap();
        let public_before = fs::read(&first.public_path).unwrap();

        let second = load_or_generate(&path).unwrap();

        assert_eq!(second, first, "reloading should return the same key");
        assert_eq!(
            fs::read(&second.private_path).unwrap(),
            private_before,
            "private key must not be overwritten"
        );
        assert_eq!(
            fs::read(&second.public_path).unwrap(),
            public_before,
            "public key must not be overwritten"
        );
    }

    #[test]
    fn creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a").join("b").join("id_ed25519");
        let key = load_or_generate(&path).unwrap();

        assert!(key.private_path.exists(), "private key should exist");
        assert!(key.public_path.exists(), "public key should exist");
    }

    #[cfg(unix)]
    #[test]
    fn sets_unix_permissions_and_private_parent_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys").join("tmd750_ed25519");
        let key = load_or_generate(&path).unwrap();

        let private_mode = fs::metadata(&key.private_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let public_mode = fs::metadata(&key.public_path).unwrap().permissions().mode() & 0o777;
        let parent_mode = fs::metadata(key.private_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(private_mode, 0o600, "private key mode should be 600");
        assert_eq!(public_mode, 0o644, "public key mode should be 644");
        assert_eq!(parent_mode, 0o700, "key directory mode should be 700");
    }

    #[cfg(unix)]
    #[test]
    fn corrects_existing_private_key_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tmd750_ed25519");
        let key = load_or_generate(&path).unwrap();
        fs::set_permissions(&key.private_path, fs::Permissions::from_mode(0o644)).unwrap();

        let loaded = load_or_generate(&path).unwrap();
        let mode = fs::metadata(&loaded.private_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "existing private key mode should be corrected");
    }

    #[test]
    fn rejects_invalid_existing_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken_ed25519");
        fs::write(&path, "not a key").unwrap();

        let result = load_or_generate(&path);

        assert!(
            matches!(result, Err(Error::Key(_))),
            "invalid private key should be a key error: {result:?}"
        );
        assert!(
            !dir.path().join("broken_ed25519.pub").exists(),
            "no public key should be created for an invalid private key"
        );
    }

    #[test]
    fn rejects_encrypted_existing_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("encrypted_ed25519");
        fs::write(
            &path,
            "-----BEGIN OPENSSH PRIVATE KEY-----\n\
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABBPQ31+Dd\n\
HBfQXXwNVbVq6iAAAAIAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIPvgui4YYOkH76LP\n\
cpl1fYwNzV2VqDLOJAD4WKdh6aQXAAAAkGROfl5YoRI+vPBMDYXKngP/IOAQQXZkNWSwyB\n\
oqngqNr1aGTwM5NVPUkrkzmNh1mBhBbsXx/+rgR/N553ggEzfDYEWvOoYfj+CFcq4JuvYO\n\
IehCVKiAdTv4tt4oJU5riPs0Zf6hnP+fLqyMXB0vlKsRGxh2/PejP6alE+OVamNlKTyVSm\n\
cBwHbp4dZNQR1iZA==\n\
-----END OPENSSH PRIVATE KEY-----\n",
        )
        .unwrap();

        let result = load_or_generate(&path);

        assert!(
            matches!(result, Err(Error::Key(_))),
            "encrypted private key should be rejected: {result:?}"
        );
    }

    #[test]
    fn keeps_existing_public_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tmd750_ed25519");
        let key = load_or_generate(&path).unwrap();
        fs::write(&key.public_path, "custom public file\n").unwrap();

        let loaded = load_or_generate(&path).unwrap();

        assert_eq!(loaded.public_key, key.public_key, "key line should match");
        assert_eq!(
            fs::read_to_string(&loaded.public_path).unwrap(),
            "custom public file\n",
            "existing public key file should not be overwritten"
        );
    }

    #[test]
    fn creates_missing_public_key_for_existing_private_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tmd750_ed25519");
        let key = load_or_generate(&path).unwrap();
        fs::remove_file(&key.public_path).unwrap();

        let loaded = load_or_generate(&path).unwrap();

        assert_eq!(
            fs::read_to_string(&loaded.public_path).unwrap(),
            format!("{}\n", loaded.public_key),
            "missing public key file should be created"
        );
    }

    #[test]
    fn rejects_directory_as_public_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tmd750_ed25519");
        fs::create_dir(dir.path().join("tmd750_ed25519.pub")).unwrap();

        let result = load_or_generate(&path);

        assert!(
            matches!(result, Err(Error::Key(_))),
            "directory public key path should be rejected: {result:?}"
        );
    }

    #[test]
    fn sanitizes_comment_control_characters() {
        let mut key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap();
        key.set_comment("line\nbreak");
        let line = authorized_key_line(key.public_key()).unwrap();
        assert!(
            !line.contains('\n'),
            "authorized_keys line should not contain a newline: {line}"
        );
        assert!(
            line.ends_with(" tmd750-linux"),
            "control characters should fall back to the default comment: {line}"
        );
    }

    #[test]
    fn relative_paths_are_made_absolute() {
        let absolute = absolute_path(Path::new("relative_key")).unwrap();
        assert!(
            absolute.is_absolute(),
            "relative key path should resolve to an absolute path: {}",
            absolute.display()
        );
    }

    #[test]
    fn accepts_paths_with_spaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my keys").join("tmd750 ed25519");
        let key = load_or_generate(&path).unwrap();
        assert!(key.private_path.exists(), "private key with spaces exists");
        assert!(key.public_path.exists(), "public key with spaces exists");
    }
}
