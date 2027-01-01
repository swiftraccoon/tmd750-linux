//! The p19 overlay built from the repository bundle, and the v1.03 rootfs check.
//!
//! The full v1.03 systemd, Dropbear and SSH boot test is the kenwood
//! `tmd750-emu` `panel_update` test, run with
//! `TMD750_DROPBEAR_BUNDLE=<repo>/bundle` (the test generates its own key):
//!
//! ```text
//! TMD750_V102_RELEASE=release.bin.gz TMD750_V103_ZIP=update.zip \
//!     TMD750_DROPBEAR_BUNDLE=$PWD/bundle \
//!     cargo test --release -p tmd750-emu --test panel_update -- --ignored
//! ```
//!
//! This test checks the files that go into the p19 overlay and, when the
//! firmware files are available, that the v1.03 root filesystem lacks Dropbear
//! and `libcrypt.so.1`.

use clap as _;
use cli_console as _;
use kenwood_tmd750 as _;
use kenwood_transport as _;
use rand_core as _;
use serde as _;
use serde_json as _;
use sha2 as _;
use ssh_key as _;
use tempfile as _;
use thiserror as _;
use time as _;
use tiny_http as _;
use tmd750_emu as _;
use tmd750_fw as _;
use tmd750_linux as _;
use tmd750_panel as _;
use tokio as _;
use toml as _;

#[cfg(unix)]
mod systemd {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use tmd750_fw::firmware::PrefixMask;
    use tmd750_fw::release::{FirmwareFile, FirmwareKey};
    use tmd750_fw::rootfs::Inventory;
    use tmd750_linux::bundle::{FILES, SYMLINKS, verify};
    use tmd750_linux::overlay::{
        HEAD_PROFILE, MODE_DIR, MODE_FILE, MODE_KEY, MODE_SCRIPT, MODE_SHADOW, ROOT_HOME,
        armhf_conf, authorized_keys, dropbear_unit, edit_passwd, guard_head_profile, wpa_dropin,
    };

    type Failure = Box<dyn std::error::Error + Send + Sync>;
    type TestResult = Result<(), Failure>;

    const PUBLIC_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey tmd750-linux";
    const FACTORY_PASSWD: &str = "root:x:0:0:root:/home/root:/bin/sh\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n";
    const FACTORY_SHADOW: &str = "root::19000:0:99999:7:::\n\
daemon:*:19000:0:99999:7:::\n";

    fn write_file(path: &Path, bytes: &[u8], mode: u32) -> TestResult {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
        fs::set_permissions(path, Permissions::from_mode(mode))?;
        Ok(())
    }

    #[expect(
        clippy::unwrap_used,
        reason = "the overlay test checks paths it just created"
    )]
    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Build the p19 `/upper` tree as the installer does, with `/etc` as the root.
    fn build_overlay(upper: &Path) -> TestResult {
        let dropbear = upper.join("dropbear");
        let lib = dropbear.join("lib");
        let home = dropbear.join("home");
        let ssh = home.join(".ssh");
        let systemd = upper.join("systemd/system");
        let wants = systemd.join("multi-user.target.wants");
        let wpa = systemd.join("wpa_supplicant@wlan0.service.d");
        let ld = upper.join("ld.so.conf.d");
        let profile = upper.join("profile.d");
        for directory in [&lib, &ssh, &wants, &wpa, &ld, &profile] {
            fs::create_dir_all(directory)?;
        }

        for file in FILES {
            let target = dropbear.join(file.path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, file.bytes)?;
            fs::set_permissions(&target, Permissions::from_mode(file.mode & 0o777))?;
        }
        for (path, target) in SYMLINKS {
            let link = dropbear.join(path);
            if let Some(parent) = link.parent() {
                fs::create_dir_all(parent)?;
            }
            symlink(target, &link)?;
        }

        let public = authorized_keys(PUBLIC_KEY)?;
        write_file(&ssh.join("authorized_keys"), public.as_bytes(), MODE_KEY)?;
        write_file(
            &dropbear.join("authorized_keys"),
            public.as_bytes(),
            MODE_KEY,
        )?;
        fs::set_permissions(&home, Permissions::from_mode(MODE_DIR))?;
        fs::set_permissions(&ssh, Permissions::from_mode(MODE_DIR))?;

        write_file(
            &systemd.join("dropbear.service"),
            dropbear_unit(22).as_bytes(),
            MODE_FILE,
        )?;
        symlink(
            "/etc/systemd/system/dropbear.service",
            wants.join("dropbear.service"),
        )?;
        write_file(
            &wpa.join("10-dropbear.conf"),
            wpa_dropin().as_bytes(),
            MODE_FILE,
        )?;

        let passwd = edit_passwd(FACTORY_PASSWD, ROOT_HOME)?;
        write_file(&upper.join("passwd"), passwd.as_bytes(), MODE_FILE)?;
        write_file(
            &upper.join("shadow"),
            FACTORY_SHADOW.as_bytes(),
            MODE_SHADOW,
        )?;
        write_file(&ld.join("armhf.conf"), armhf_conf().as_bytes(), MODE_FILE)?;
        let profile_script = guard_head_profile("/usr/bin/ex5240-Head_main -diSTM0 &\n")?;
        write_file(
            &profile.join("ex5240-head.sh"),
            profile_script.as_bytes(),
            MODE_SCRIPT,
        )?;
        Ok(())
    }

    /// Check every file, mode and symlink of the p19 overlay.
    fn check_overlay(upper: &Path) -> TestResult {
        let dropbear = upper.join("dropbear");
        for file in FILES {
            let target = dropbear.join(file.path);
            let bytes = fs::read(&target)?;
            assert_eq!(bytes, file.bytes, "{} content", file.path);
            assert_eq!(
                mode(&target),
                file.mode & 0o777,
                "{} permissions",
                file.path
            );
        }
        for (path, target) in SYMLINKS {
            let link = dropbear.join(path);
            let metadata = fs::symlink_metadata(&link)?;
            assert!(metadata.file_type().is_symlink(), "{path} is a symlink");
            assert_eq!(
                fs::read_link(&link)?,
                PathBuf::from(target),
                "{path} target"
            );
        }

        let public = authorized_keys(PUBLIC_KEY)?;
        for path in [
            dropbear.join("home/.ssh/authorized_keys"),
            dropbear.join("authorized_keys"),
        ] {
            assert_eq!(
                fs::read_to_string(&path)?,
                public,
                "{} content",
                path.display()
            );
            assert_eq!(mode(&path), MODE_KEY, "{} permissions", path.display());
        }
        assert_eq!(mode(&dropbear.join("home")), MODE_DIR, "home permissions");
        assert_eq!(
            mode(&dropbear.join("home/.ssh")),
            MODE_DIR,
            ".ssh permissions"
        );

        let systemd = upper.join("systemd/system");
        let unit = systemd.join("dropbear.service");
        assert_eq!(
            fs::read_to_string(&unit)?,
            dropbear_unit(22),
            "unit content"
        );
        assert_eq!(mode(&unit), MODE_FILE, "unit permissions");
        let wants = systemd.join("multi-user.target.wants/dropbear.service");
        assert!(
            fs::symlink_metadata(&wants)?.file_type().is_symlink(),
            "wants link is a symlink"
        );
        assert_eq!(
            fs::read_link(&wants)?,
            PathBuf::from("/etc/systemd/system/dropbear.service"),
            "wants link target"
        );
        let dropin = systemd.join("wpa_supplicant@wlan0.service.d/10-dropbear.conf");
        assert_eq!(
            fs::read_to_string(&dropin)?,
            wpa_dropin(),
            "drop-in content"
        );
        assert_eq!(mode(&dropin), MODE_FILE, "drop-in permissions");

        let passwd = fs::read_to_string(upper.join("passwd"))?;
        assert_eq!(
            passwd,
            edit_passwd(FACTORY_PASSWD, ROOT_HOME)?,
            "passwd content on p19"
        );
        assert_eq!(mode(&upper.join("passwd")), MODE_FILE, "passwd permissions");
        let shadow = fs::read_to_string(upper.join("shadow"))?;
        assert_eq!(shadow, FACTORY_SHADOW, "shadow content on p19");
        assert_eq!(
            mode(&upper.join("shadow")),
            MODE_SHADOW,
            "shadow permissions"
        );
        let armhf = upper.join("ld.so.conf.d/armhf.conf");
        assert_eq!(
            fs::read_to_string(&armhf)?,
            armhf_conf(),
            "armhf.conf content"
        );
        assert_eq!(mode(&armhf), MODE_FILE, "armhf.conf permissions");
        let profile = upper.join("profile.d/ex5240-head.sh");
        assert_eq!(
            fs::read_to_string(&profile)?,
            guard_head_profile("/usr/bin/ex5240-Head_main -diSTM0 &\n")?,
            "panel profile content"
        );
        assert_eq!(mode(&profile), MODE_SCRIPT, "panel profile permissions");
        assert_eq!(
            HEAD_PROFILE, "/etc/profile.d/ex5240-head.sh",
            "panel profile path"
        );
        Ok(())
    }

    fn env_path(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).map(PathBuf::from)
    }

    /// Check that the v1.03 root filesystem has no Dropbear and no libcrypt.so.1.
    fn check_v103_rootfs(zip: &Path) -> TestResult {
        let mut archive = FirmwareFile::open(zip)?;
        if archive.is_locked() {
            let (Ok(key), Ok(mask)) = (
                std::env::var("TMD750_V103_KEY"),
                std::env::var("TMD750_V103_PREFIX_MASK"),
            ) else {
                eprintln!(
                    "skipping the v1.03 rootfs check: set TMD750_V103_KEY and TMD750_V103_PREFIX_MASK"
                );
                return Ok(());
            };
            let key: FirmwareKey = key.parse()?;
            let mask: PrefixMask = mask.parse()?;
            archive.unlock(mask, key)?;
        }
        let inventory = Inventory::read(&archive, Path::new("debugfs"))?;
        let entries = inventory.entries();
        for path in [
            "/usr/sbin/dropbear",
            "/usr/lib/arm-linux-gnueabihf/libtomcrypt.so.1",
            "/usr/lib/arm-linux-gnueabihf/libtommath.so.1",
            "/usr/lib/arm-linux-gnueabihf/libcrypt.so.1",
        ] {
            assert!(
                !entries.contains_key(path),
                "{path} is not in the v1.03 root filesystem"
            );
        }
        assert!(
            entries.keys().any(|path| path.ends_with("/libcrypt.so.2")),
            "the v1.03 root filesystem has libcrypt.so.2"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the repository bundle; optional v1.03 check needs TMD750_V102_RELEASE, TMD750_V103_ZIP and debugfs"]
    fn p19_overlay_from_repo_bundle() -> TestResult {
        verify()?;
        let temporary = tempfile::tempdir()?;
        let upper = temporary.path().join("upper");
        build_overlay(&upper)?;
        check_overlay(&upper)?;

        if env_path("TMD750_V102_RELEASE").is_some()
            && let Some(zip) = env_path("TMD750_V103_ZIP")
        {
            check_v103_rootfs(&zip)?;
        } else {
            eprintln!(
                "skipping the v1.03 rootfs check: set TMD750_V102_RELEASE and TMD750_V103_ZIP"
            );
        }
        Ok(())
    }
}
