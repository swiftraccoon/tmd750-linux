//! Tests for the p19 overlay text and paths.

use clap as _;
use cli_console as _;
use kenwood_tmd750 as _;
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
use tmd750_panel as _;
use tokio as _;
use toml as _;

use tmd750_linux::overlay::{
    ARMHF_CONF, AUTHORIZED_KEYS, AUTHORIZED_KEYS_PARITY, DROPBEAR_BIN, DROPBEAR_DIR, DROPBEAR_HOME,
    DROPBEAR_LIB_DIR, DROPIN, HEAD_PROFILE, HEAD_PROFILE_BACKUP, HOST_KEY, LD_SO_CACHE, MODE_DIR,
    MODE_FILE, MODE_KEY, MODE_SCRIPT, MODE_SHADOW, PASSWD, ROOT_HOME, SHADOW, UNIT, WANTS_DIR,
    WANTS_LINK, armhf_conf, authorized_keys, backup_dir, dropbear_unit, edit_passwd,
    guard_head_profile, root_home, wpa_dropin,
};

const FACTORY_PASSWD: &str = "root:x:0:0:root:/home/root:/bin/sh\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n\
bin:x:2:2:bin:/bin:/usr/sbin/nologin\n";

#[test]
fn edit_passwd_changes_only_the_root_home() {
    let edited = edit_passwd(FACTORY_PASSWD, ROOT_HOME).unwrap();
    assert_eq!(
        edited,
        "root:x:0:0:root:/etc/dropbear/home:/bin/sh\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n\
bin:x:2:2:bin:/bin:/usr/sbin/nologin\n",
        "only root's home field changes"
    );
    assert_eq!(
        root_home(&edited),
        Some("/etc/dropbear/home"),
        "root's home is read back"
    );
    assert_eq!(
        root_home(FACTORY_PASSWD),
        Some("/home/root"),
        "the factory home is read"
    );
}

#[test]
fn edit_passwd_is_idempotent_on_an_already_edited_file() {
    let once = edit_passwd(FACTORY_PASSWD, ROOT_HOME).unwrap();
    let twice = edit_passwd(&once, ROOT_HOME).unwrap();
    assert_eq!(twice, once, "editing again changes nothing");
}

#[test]
fn edit_passwd_errors_without_a_root_line() {
    let passwd = "daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n";
    assert!(edit_passwd(passwd, ROOT_HOME).is_err(), "no root line");
    assert_eq!(root_home(passwd), None, "root home is absent");
    assert!(
        edit_passwd("root:x:0:0:root\n", ROOT_HOME).is_err(),
        "a malformed root line is refused"
    );
    assert_eq!(
        root_home("root:x:0:0:root\n"),
        None,
        "a malformed root line has no home"
    );
}

#[test]
fn edit_passwd_preserves_extra_lines() {
    let passwd = "# a comment\n\
root:x:0:0:root:/home/root:/bin/sh\n\
user:x:1000:1000:User:/home/user:/bin/bash\n\
\n\
other:x:1001:1001:Other:/home/root:/bin/sh\n";
    let edited = edit_passwd(passwd, ROOT_HOME).unwrap();
    assert_eq!(
        edited,
        "# a comment\n\
root:x:0:0:root:/etc/dropbear/home:/bin/sh\n\
user:x:1000:1000:User:/home/user:/bin/bash\n\
\n\
other:x:1001:1001:Other:/home/root:/bin/sh\n",
        "every other line and the blank line are preserved"
    );
}

#[test]
fn edit_passwd_preserves_crlf_line_endings() {
    let passwd = "root:x:0:0:root:/home/root:/bin/sh\r\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\r\n";
    let edited = edit_passwd(passwd, ROOT_HOME).unwrap();
    assert_eq!(
        edited,
        "root:x:0:0:root:/etc/dropbear/home:/bin/sh\r\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\r\n",
        "CRLF line endings are preserved"
    );
    assert_eq!(
        root_home(&edited),
        Some("/etc/dropbear/home"),
        "root's home is read from a CRLF file"
    );
}

#[test]
fn dropbear_unit_default_port() {
    assert_eq!(
        dropbear_unit(22),
        "[Unit]\n\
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
WantedBy=multi-user.target\n",
        "the verified unit"
    );
}

#[test]
fn dropbear_unit_custom_port() {
    let unit = dropbear_unit(2222);
    assert!(
        unit.contains("ExecStart=/etc/dropbear/dropbear -F -R -p 2222\n"),
        "the port is in ExecStart"
    );
    assert!(
        unit.contains("Environment=LD_LIBRARY_PATH=/etc/dropbear/lib\n"),
        "the library path is unchanged"
    );
    assert!(
        unit.ends_with("WantedBy=multi-user.target\n"),
        "the unit ends with a newline"
    );
}

#[test]
fn wpa_dropin_is_exact() {
    assert_eq!(
        wpa_dropin(),
        "[Service]\n\
ExecStartPost=/bin/systemctl start dropbear.service\n\
ExecStopPost=/bin/systemctl start dropbear.service\n",
        "the verified drop-in"
    );
}

#[test]
fn armhf_conf_is_the_dropbear_library_path() {
    assert_eq!(armhf_conf(), "/etc/dropbear/lib\n", "armhf.conf content");
}

#[test]
fn authorized_keys_trims_and_ends_with_one_newline() {
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITest tmd750-linux";
    assert_eq!(
        authorized_keys(key).unwrap(),
        format!("{key}\n"),
        "one newline"
    );
    assert_eq!(
        authorized_keys(&format!("  {key}  \n\n")).unwrap(),
        format!("{key}\n"),
        "surrounding white space is trimmed"
    );
}

#[test]
fn backup_dir_uses_the_stamp() {
    assert_eq!(
        backup_dir("20261225T120000Z"),
        "/etc/dropbear.backup-20261225T120000Z",
        "backup directory name"
    );
}

#[test]
fn overlay_paths_match_the_verified_layout() {
    assert_eq!(DROPBEAR_DIR, "/etc/dropbear", "dropbear directory");
    assert_eq!(DROPBEAR_BIN, "/etc/dropbear/dropbear", "dropbear binary");
    assert_eq!(DROPBEAR_LIB_DIR, "/etc/dropbear/lib", "library directory");
    assert_eq!(DROPBEAR_HOME, "/etc/dropbear/home", "root home");
    assert_eq!(ROOT_HOME, "/etc/dropbear/home", "root home constant");
    assert_eq!(
        AUTHORIZED_KEYS, "/etc/dropbear/home/.ssh/authorized_keys",
        "root key path"
    );
    assert_eq!(
        AUTHORIZED_KEYS_PARITY, "/etc/dropbear/authorized_keys",
        "parity key path"
    );
    assert_eq!(
        HOST_KEY, "/etc/dropbear/dropbear_ed25519_host_key",
        "host key path"
    );
    assert_eq!(PASSWD, "/etc/passwd", "passwd path");
    assert_eq!(SHADOW, "/etc/shadow", "shadow path");
    assert_eq!(UNIT, "/etc/systemd/system/dropbear.service", "unit path");
    assert_eq!(
        WANTS_DIR, "/etc/systemd/system/multi-user.target.wants",
        "wants directory path"
    );
    assert_eq!(
        WANTS_LINK, "/etc/systemd/system/multi-user.target.wants/dropbear.service",
        "wants link path"
    );
    assert_eq!(
        DROPIN, "/etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf",
        "drop-in path"
    );
    assert_eq!(
        ARMHF_CONF, "/etc/ld.so.conf.d/armhf.conf",
        "armhf.conf path"
    );
    assert_eq!(LD_SO_CACHE, "/etc/ld.so.cache", "ld.so.cache path");
    assert_eq!(
        tmd750_panel::overlay::Overlay::Etc.upper(),
        "/mnt/upper",
        "overlay upper directory"
    );
    assert_eq!(
        HEAD_PROFILE, "/etc/profile.d/ex5240-head.sh",
        "panel profile path"
    );
    assert_eq!(
        HEAD_PROFILE_BACKUP, "ex5240-head.sh",
        "panel profile backup name"
    );
    assert_eq!(MODE_FILE, 0o644, "ordinary file mode");
    assert_eq!(MODE_KEY, 0o600, "key file mode");
    assert_eq!(MODE_DIR, 0o700, "directory mode");
    assert_eq!(MODE_SHADOW, 0o400, "shadow mode");
    assert_eq!(MODE_SCRIPT, 0o755, "panel profile mode");
}

#[test]
fn guard_head_profile_wraps_the_launch() {
    let script = "/usr/bin/ex5240-Head_main -diSTM0 &\n";
    let guarded = guard_head_profile(script).unwrap();
    assert!(
        guarded.contains("if ! ps -ef | grep -q \"[e]x5240-Head_main\"; then"),
        "the guard is added: {guarded}"
    );
    assert_eq!(
        guard_head_profile(&guarded).unwrap(),
        guarded,
        "guarding again changes nothing"
    );
    assert!(
        guard_head_profile("#!/bin/sh\n").is_err(),
        "a missing launch line is reported"
    );
}

#[cfg(unix)]
#[test]
fn guarded_head_profile_is_valid_shell() -> Result<(), Box<dyn std::error::Error>> {
    let script = guard_head_profile("/usr/bin/ex5240-Head_main -diSTM0 &\n")?;
    let temporary = tempfile::tempdir()?;
    let path = temporary.path().join("ex5240-head.sh");
    std::fs::write(&path, script)?;
    let status = std::process::Command::new("sh")
        .arg("-n")
        .arg(&path)
        .status()?;
    assert!(status.success(), "sh -n accepts the guarded script");
    Ok(())
}
