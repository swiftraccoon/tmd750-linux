//! The persistent overlay files on p19.
//!
//! The v1.03 updater does not write p19, the 50 MiB ext4 partition mounted at
//! `/mnt` with upper directory `/mnt/upper`. The panel mounts it over `/etc`,
//! so the files here survive reboots and firmware updates. The paths use the
//! verified p19 layout: Dropbear and its libraries under `/etc/dropbear`, the
//! root key under `/etc/dropbear/home/.ssh`, the systemd unit and wants link,
//! the WLAN drop-in that starts Dropbear after the panel restarts the WLAN
//! service, the panel profile guard, and the `ld.so` parity files.

use tmd750_panel::profile::HEAD_PROFILE as PANEL_HEAD_PROFILE;
use tmd750_panel::services::{DROPBEAR_AUTHORIZED_KEYS, DROPBEAR_UNIT};

use crate::error::{Error, Result};

/// The Dropbear directory on the overlay.
pub const DROPBEAR_DIR: &str = "/etc/dropbear";
/// The Dropbear server binary.
pub const DROPBEAR_BIN: &str = "/etc/dropbear/dropbear";
/// The directory with the libraries that Dropbear loads.
pub const DROPBEAR_LIB_DIR: &str = "/etc/dropbear/lib";
/// Root's home directory on the overlay.
pub const DROPBEAR_HOME: &str = "/etc/dropbear/home";
/// Root's working `authorized_keys` path for the p19 Dropbear.
pub const AUTHORIZED_KEYS: &str = "/etc/dropbear/home/.ssh/authorized_keys";
/// The `authorized_keys` path that matches the verified p19 layout.
pub const AUTHORIZED_KEYS_PARITY: &str = DROPBEAR_AUTHORIZED_KEYS;
/// The Ed25519 host key that `dropbear -R` generates when it is missing.
pub const HOST_KEY: &str = "/etc/dropbear/dropbear_ed25519_host_key";
/// The password file on the overlay.
pub const PASSWD: &str = "/etc/passwd";
/// The shadow file on the overlay.
pub const SHADOW: &str = "/etc/shadow";
/// The Dropbear systemd unit.
pub const UNIT: &str = DROPBEAR_UNIT;
/// The directory that holds the wants symlinks.
pub const WANTS_DIR: &str = "/etc/systemd/system/multi-user.target.wants";
/// The wants symlink for the Dropbear unit.
pub const WANTS_LINK: &str = "/etc/systemd/system/multi-user.target.wants/dropbear.service";
/// The drop-in directory for the WLAN service.
pub const DROPIN_DIR: &str = "/etc/systemd/system/wpa_supplicant@wlan0.service.d";
/// The drop-in that starts Dropbear after the WLAN service runs.
pub const DROPIN: &str = "/etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf";
/// The `ld.so.conf.d` directory.
pub const ARMHF_CONF_DIR: &str = "/etc/ld.so.conf.d";
/// The `ld.so` configuration that names the Dropbear library directory.
pub const ARMHF_CONF: &str = "/etc/ld.so.conf.d/armhf.conf";
/// The dynamic linker cache on the overlay.
pub const LD_SO_CACHE: &str = "/etc/ld.so.cache";
/// The login profile script that starts the panel program.
pub const HEAD_PROFILE: &str = PANEL_HEAD_PROFILE;
/// The backup name of the login profile script on p19.
pub const HEAD_PROFILE_BACKUP: &str = "ex5240-head.sh";
/// The overlay upper directory inside p19.
pub const UPPER_DIR: &str = "/mnt/upper";
/// Root's home directory in the edited password file.
pub const ROOT_HOME: &str = DROPBEAR_HOME;
/// Mode of ordinary overlay files.
pub const MODE_FILE: u32 = 0o644;
/// Mode of SSH key files.
pub const MODE_KEY: u32 = 0o600;
/// Mode of overlay directories.
pub const MODE_DIR: u32 = 0o700;
/// Mode of the shadow file.
pub const MODE_SHADOW: u32 = 0o400;
/// Mode of the panel profile script.
pub const MODE_SCRIPT: u32 = 0o755;

/// The Dropbear systemd unit for the given SSH port.
///
/// `ssh_port` must be nonzero; configuration validation rejects zero.
/// `LD_LIBRARY_PATH` makes Dropbear load the bundled libraries. `-R` generates
/// a host key when it is missing, `Restart=always` keeps the server up, and
/// `KillMode=process` stops only Dropbear so active SSH sessions survive a
/// service stop or restart.
#[must_use]
pub fn dropbear_unit(ssh_port: u16) -> String {
    format!(
        "[Unit]\n\
         Description=Dropbear SSH server\n\
         After=network.target\n\
         \n\
         [Service]\n\
         Environment=LD_LIBRARY_PATH={DROPBEAR_LIB_DIR}\n\
         ExecStart={DROPBEAR_BIN} -F -R -p {ssh_port}\n\
         Restart=always\n\
         KillMode=process\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n"
    )
}

/// The WLAN drop-in that starts Dropbear when the panel restarts the WLAN
/// service.
///
/// systemd reads units before the panel mounts p19 over `/etc`, so the p19
/// unit is not seen at boot. The panel then restarts
/// `wpa_supplicant@wlan0.service`; the drop-in is loaded from p19 at that
/// point and starts `dropbear.service`. The live WLAN unit fails without its
/// configuration, so `ExecStopPost` is the path that starts Dropbear.
#[must_use]
pub const fn wpa_dropin() -> &'static str {
    "[Service]\n\
     ExecStartPost=/bin/systemctl start dropbear.service\n\
     ExecStopPost=/bin/systemctl start dropbear.service\n"
}

/// The `ld.so` configuration that names the Dropbear library directory.
///
/// The unit's `LD_LIBRARY_PATH` is the mechanism that loads the bundled
/// libraries; this file is parity with the verified p19 layout.
#[must_use]
pub const fn armhf_conf() -> &'static str {
    "/etc/dropbear/lib\n"
}

/// Replace only the home field of the `root` line in a password file.
///
/// Every other line, every other field, and every line ending (`\n` or
/// `\r\n`, with or without a final newline) is preserved.
///
/// # Errors
///
/// Returns [`Error::Overlay`] when the password file has no `root` line, the
/// `root` line has fewer than six fields, or `home` is empty or contains `:`,
/// `\n`, `\r`, or NUL.
pub fn edit_passwd(passwd: &str, home: &str) -> Result<String> {
    if home.is_empty()
        || home.contains(':')
        || home.contains('\n')
        || home.contains('\r')
        || home.contains('\0')
    {
        return Err(Error::Overlay(
            "home directory must not be empty or contain ':', a newline, a carriage return, or NUL"
                .to_owned(),
        ));
    }
    let mut edited = String::with_capacity(passwd.len() + home.len());
    let mut found = false;
    for line in passwd.split_inclusive('\n') {
        let (content, ending) = split_line_ending(line);
        if !found && content.split(':').next() == Some("root") {
            let fields: Vec<&str> = content.split(':').collect();
            if fields.len() < 6 {
                return Err(Error::Overlay(format!(
                    "root line in passwd has {} fields, expected at least 6",
                    fields.len()
                )));
            }
            for (index, field) in fields.iter().enumerate() {
                if index > 0 {
                    edited.push(':');
                }
                if index == 5 {
                    edited.push_str(home);
                } else {
                    edited.push_str(field);
                }
            }
            edited.push_str(ending);
            found = true;
        } else {
            edited.push_str(line);
        }
    }
    if !found {
        return Err(Error::Overlay("passwd has no root line".to_owned()));
    }
    Ok(edited)
}

/// The home field of the first `root` line in a password file, if it has one.
///
/// A malformed first `root` line yields `None`, matching [`edit_passwd`].
#[must_use]
pub fn root_home(passwd: &str) -> Option<&str> {
    for line in passwd.split('\n') {
        let content = line.strip_suffix('\r').unwrap_or(line);
        let mut fields = content.split(':');
        if fields.next() == Some("root") {
            return fields.nth(4);
        }
    }
    None
}

/// Wrap the panel program launch in a running-instance check.
///
/// The script is returned unchanged when it already contains the guard.
///
/// # Errors
///
/// Returns [`Error::Overlay`] when the script has no launch line and no guard.
pub fn guard_head_profile(script: &str) -> Result<String> {
    tmd750_panel::profile::guard_head_launch(script)
        .map_err(|error| Error::Overlay(error.to_string()))
}

/// The `authorized_keys` text for a public key: the trimmed key and one final
/// newline.
///
/// # Errors
///
/// Returns [`Error::Overlay`] when the key is empty or only whitespace.
pub fn authorized_keys(public_key: &str) -> Result<String> {
    let trimmed = public_key.trim();
    if trimmed.is_empty() {
        return Err(Error::Overlay(
            "authorized_keys public key is empty".to_owned(),
        ));
    }
    let mut keys = trimmed.to_owned();
    keys.push('\n');
    Ok(keys)
}

/// The backup directory on the overlay for a timestamp, for example
/// `/etc/dropbear.backup-20261225T170304Z`.
///
/// `stamp` must be a non-empty filename-safe component without `/`, `\`, or
/// `..`. Callers use [`crate::state::backup_stamp`].
#[must_use]
pub fn backup_dir(stamp: &str) -> String {
    format!("{DROPBEAR_DIR}.backup-{stamp}")
}

/// Split a line into its content and its line ending (`\n`, `\r\n`, or
/// empty).
fn split_line_ending(line: &str) -> (&str, &str) {
    line.strip_suffix('\n').map_or((line, ""), |rest| {
        rest.strip_suffix('\r')
            .map_or((rest, "\n"), |rest| (rest, "\r\n"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACTORY_PASSWD: &str = "\
root:x:0:0:root:/home/root:/bin/sh
bin:x:1:1:bin:/bin:/sbin/nologin
daemon:x:2:2:daemon:/sbin:/sbin/nologin
";

    #[test]
    fn constants_match_the_verified_layout() {
        assert_eq!(DROPBEAR_DIR, "/etc/dropbear", "dropbear dir");
        assert_eq!(DROPBEAR_BIN, "/etc/dropbear/dropbear", "dropbear binary");
        assert_eq!(DROPBEAR_LIB_DIR, "/etc/dropbear/lib", "library dir");
        assert_eq!(DROPBEAR_HOME, "/etc/dropbear/home", "dropbear home");
        assert_eq!(
            AUTHORIZED_KEYS, "/etc/dropbear/home/.ssh/authorized_keys",
            "working authorized_keys"
        );
        assert_eq!(
            AUTHORIZED_KEYS_PARITY, "/etc/dropbear/authorized_keys",
            "parity authorized_keys"
        );
        assert_eq!(
            HOST_KEY, "/etc/dropbear/dropbear_ed25519_host_key",
            "host key"
        );
        assert_eq!(PASSWD, "/etc/passwd", "passwd");
        assert_eq!(SHADOW, "/etc/shadow", "shadow");
        assert_eq!(UNIT, "/etc/systemd/system/dropbear.service", "unit");
        assert_eq!(
            WANTS_DIR, "/etc/systemd/system/multi-user.target.wants",
            "wants directory"
        );
        assert_eq!(
            WANTS_LINK, "/etc/systemd/system/multi-user.target.wants/dropbear.service",
            "wants link"
        );
        assert_eq!(
            DROPIN_DIR, "/etc/systemd/system/wpa_supplicant@wlan0.service.d",
            "drop-in dir"
        );
        assert_eq!(
            DROPIN, "/etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf",
            "drop-in"
        );
        assert_eq!(ARMHF_CONF_DIR, "/etc/ld.so.conf.d", "ld.so.conf.d");
        assert_eq!(ARMHF_CONF, "/etc/ld.so.conf.d/armhf.conf", "armhf.conf");
        assert_eq!(LD_SO_CACHE, "/etc/ld.so.cache", "ld.so.cache");
        assert_eq!(UPPER_DIR, "/mnt/upper", "overlay upper dir");
        assert_eq!(ROOT_HOME, "/etc/dropbear/home", "root home");
        assert_eq!(MODE_FILE, 0o644, "ordinary file mode");
        assert_eq!(MODE_KEY, 0o600, "key file mode");
        assert_eq!(MODE_DIR, 0o700, "directory mode");
        assert_eq!(MODE_SHADOW, 0o400, "shadow mode");
    }

    #[test]
    fn dropbear_unit_is_exact() {
        let expected = "[Unit]\n\
                        Description=Dropbear SSH server\n\
                        After=network.target\n\
                        \n\
                        [Service]\n\
                        Environment=LD_LIBRARY_PATH=/etc/dropbear/lib\n\
                        ExecStart=/etc/dropbear/dropbear -F -R -p 22\n\
                        Restart=always\n\
                        KillMode=process\n\
                        \n\
                        [Install]\n\
                        WantedBy=multi-user.target\n";
        assert_eq!(dropbear_unit(22), expected, "unit text");
        assert_eq!(expected.len(), 232, "unit length matches the verified p19");
        assert!(
            dropbear_unit(2222).contains("ExecStart=/etc/dropbear/dropbear -F -R -p 2222\n"),
            "custom port appears in ExecStart"
        );
        assert!(
            dropbear_unit(22).contains("KillMode=process\n"),
            "the unit keeps active SSH sessions alive on stop"
        );
    }

    #[test]
    fn wpa_dropin_is_exact() {
        let expected = "[Service]\n\
                        ExecStartPost=/bin/systemctl start dropbear.service\n\
                        ExecStopPost=/bin/systemctl start dropbear.service\n";
        assert_eq!(wpa_dropin(), expected, "drop-in text");
        assert_eq!(
            expected.len(),
            113,
            "drop-in length matches the verified p19"
        );
    }

    #[test]
    fn armhf_conf_names_the_library_dir() {
        assert_eq!(
            armhf_conf(),
            format!("{DROPBEAR_LIB_DIR}\n"),
            "armhf.conf names the library directory"
        );
    }

    #[test]
    fn backup_dir_uses_the_stamp() {
        assert_eq!(
            backup_dir("20261225T170304Z"),
            "/etc/dropbear.backup-20261225T170304Z",
            "backup directory"
        );
    }

    #[test]
    fn authorized_keys_trims_and_adds_one_newline() {
        assert_eq!(
            authorized_keys("  ssh-ed25519 AAAA test\n\n").unwrap(),
            "ssh-ed25519 AAAA test\n",
            "trimmed with one newline"
        );
        assert_eq!(
            authorized_keys("ssh-ed25519 AAAA test").unwrap(),
            "ssh-ed25519 AAAA test\n",
            "newline added"
        );
        assert!(
            matches!(authorized_keys("   "), Err(Error::Overlay(_))),
            "empty key is rejected"
        );
    }

    #[test]
    fn edit_passwd_changes_only_root_home() {
        let edited = edit_passwd(FACTORY_PASSWD, ROOT_HOME).unwrap();
        let expected = "\
root:x:0:0:root:/etc/dropbear/home:/bin/sh
bin:x:1:1:bin:/bin:/sbin/nologin
daemon:x:2:2:daemon:/sbin:/sbin/nologin
";
        assert_eq!(edited, expected, "only root home changed");
        assert_eq!(
            root_home(&edited),
            Some(ROOT_HOME),
            "root_home reads the new home"
        );
        let again = edit_passwd(&edited, ROOT_HOME).unwrap();
        assert_eq!(again, edited, "already edited passwd is unchanged");
    }

    #[test]
    fn edit_passwd_preserves_crlf_and_missing_final_newline() {
        let crlf = "root:x:0:0:root:/home/root:/bin/sh\r\nbin:x:1:1:bin:/bin:/sbin/nologin\r\n";
        let edited = edit_passwd(crlf, ROOT_HOME).unwrap();
        assert_eq!(
            edited,
            "root:x:0:0:root:/etc/dropbear/home:/bin/sh\r\nbin:x:1:1:bin:/bin:/sbin/nologin\r\n",
            "CRLF endings preserved"
        );
        let no_newline = "root:x:0:0:root:/home/root:/bin/sh";
        let edited = edit_passwd(no_newline, ROOT_HOME).unwrap();
        assert_eq!(
            edited, "root:x:0:0:root:/etc/dropbear/home:/bin/sh",
            "missing final newline preserved"
        );
    }

    #[test]
    fn edit_passwd_preserves_extra_and_empty_lines() {
        let passwd = "\nroot:x:0:0:root:/home/root:/bin/sh\n\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n";
        let edited = edit_passwd(passwd, ROOT_HOME).unwrap();
        assert_eq!(
            edited,
            "\nroot:x:0:0:root:/etc/dropbear/home:/bin/sh\n\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n",
            "extra and empty lines preserved"
        );
    }

    #[test]
    fn edit_passwd_rejects_missing_or_malformed_root() {
        let missing = "bin:x:1:1:bin:/bin:/sbin/nologin\n";
        assert!(
            matches!(
                edit_passwd(missing, ROOT_HOME).unwrap_err(),
                Error::Overlay(_)
            ),
            "missing root line is an error"
        );
        let malformed = "root:x:0\nbin:x:1:1:bin:/bin:/sbin/nologin\n";
        assert!(
            matches!(
                edit_passwd(malformed, ROOT_HOME).unwrap_err(),
                Error::Overlay(_)
            ),
            "short root line is an error"
        );
        assert!(
            matches!(
                edit_passwd(FACTORY_PASSWD, "/home/a:b").unwrap_err(),
                Error::Overlay(_)
            ),
            "colon in home is an error"
        );
        assert!(
            matches!(
                edit_passwd(FACTORY_PASSWD, "/home/a\nb").unwrap_err(),
                Error::Overlay(_)
            ),
            "newline in home is an error"
        );
        assert!(
            matches!(
                edit_passwd(FACTORY_PASSWD, "").unwrap_err(),
                Error::Overlay(_)
            ),
            "empty home is an error"
        );
        assert!(
            matches!(
                edit_passwd(FACTORY_PASSWD, "/home/a\0b").unwrap_err(),
                Error::Overlay(_)
            ),
            "NUL in home is an error"
        );
    }

    #[test]
    fn root_home_reads_the_first_root_line() {
        assert_eq!(
            root_home(FACTORY_PASSWD),
            Some("/home/root"),
            "factory root home"
        );
        assert_eq!(
            root_home("root:x:0:0:root:/etc/dropbear/home:/bin/sh\r\n"),
            Some("/etc/dropbear/home"),
            "CRLF root home"
        );
        assert_eq!(
            root_home("bin:x:1:1:bin:/bin:/sbin/nologin\n"),
            None,
            "no root line"
        );
        assert_eq!(root_home("root:x:0\n"), None, "short root line");
        assert_eq!(
            root_home("root:x:0\nroot:x:0:0:root:/home/root:/bin/sh\n"),
            None,
            "malformed first root line stops the search"
        );
        assert_eq!(root_home(""), None, "empty passwd");
    }
}
