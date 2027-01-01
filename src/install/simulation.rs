//! Whole installs and uninstalls, with the commands that the radio would get.
//!
//! A [`Panel`] stands for the operation panel. It has a directory in place of the
//! root directory, and scripts in place of the programs that this computer does not
//! have or that would change it. The shell of this computer runs the payload of a
//! [`FakeRadio`] there, and so it does each command that comes over SSH, with
//! [`PATHS`] applied. The downloads need `curl`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use cli_console::Signal;
use kenwood_tmd750::protocol::mcp::HeaderCommand;
use kenwood_tmd750::{Profile, Setting, Settings};
use serde_json::json;
use tempfile::{TempDir, tempdir};

use super::*;
use crate::config::Config;
use crate::plan::tests::{READY, change, radio_with, resolved};
use crate::radio::fake::{Event, FakeRadio};
use crate::ssh::tests::{search_path_from, write_program};
use crate::stop::tests::SOON;
use crate::url::{UrlSlot, is_payload};

/// The URL in the radio before the first install.
const URL: &str = "https://example.com/hosts.txt";
const PASSWD: &str = "root:x:0:0:root:/home/root:/bin/sh\nsshd:x:75:75:SSH:/:/bin/false\n";
const PROFILE: &str = "#APL\n/usr/bin/ex5240-Head_main -diSTM0 &\n";
const MAC: &str = "02:00:00:00:00:01";
const OTHER_MAC: &str = "02:00:00:00:00:02";

/// The files that the panel begins with, and their modes.
const FILES: [(&str, u32, &str); 7] = [
    ("etc/passwd", 0o644, PASSWD),
    ("etc/shadow", 0o400, "root::19000:0:99999:7:::\n"),
    ("etc/ld.so.cache", 0o644, "cache\n"),
    ("etc/version", 0o644, "20230101000000\n"),
    ("etc/profile.d/ex5240-head.sh", 0o755, PROFILE),
    (
        "proc/mounts",
        0o444,
        "overlay /etc overlay rw,lowerdir=/etc,upperdir=/mnt/upper,workdir=/mnt/work 0 0\n",
    ),
    (
        "proc/sys/kernel/random/boot_id",
        0o444,
        "12345678-1234-1234-1234-123456789abc\n",
    ),
];

/// Leads the paths in a command to the directory of the panel, by `sed`. Dropbear
/// itself is a program for another processor.
const PATHS: &str = "\
s|/etc/dropbear/dropbear -V|echo Dropbear v0|g
s|/lib/ld-linux-armhf.so.3 --list|echo|g
s|/etc/|@ROOT@/etc/|g
s|/mnt|@ROOT@/mnt|g
s|/proc/|@ROOT@/proc/|g
s|/sys/class/|@ROOT@/sys/class/|g
s|/tmp/|@ROOT@/tmp/|g
s|@ROOT@|@DIR@/root|g
";

/// The scripts, in which `@DIR@` stands for the directory of the [`Panel`]. They
/// look at the marks in `run`, which [`Marks`] sets.
const SCRIPTS: [(&str, &str); 9] = [
    // Runs its argument as a command on the panel.
    (
        "panel",
        r#"PATH=@DIR@/bin:/usr/bin:/bin:/usr/sbin:/sbin
export PATH
command=$(printf '%s\n' "$1" | sed -f @DIR@/bin/paths)
output=@DIR@/run/output.$$
/bin/sh -c "$command" > "$output" 2>&1
code=$?
sed 's|@DIR@/root||g' "$output"
rm "$output"
exit $code"#,
    ),
    // Gets each command before it is run. One with the text in the mark `at` waits
    // for as long as there is the mark `reached`.
    (
        "arrive",
        r#"[ -e @DIR@/run/at ] || exit 0
case $1 in
    *"$(cat @DIR@/run/at)"*) mv @DIR@/run/at @DIR@/run/reached ;;
esac
while [ -e @DIR@/run/reached ]; do sleep 0.05; done"#,
    ),
    (
        "wget",
        r#"[ "$1" = --help ] && echo ' --post-file=FILE' && exit
post=
while [ $# -gt 1 ]; do
    case $1 in
        -O | -qO) file=$2; shift ;;
        -T) shift ;;
        --post-file=*) post=${1#*=} ;;
    esac
    shift
done
if [ "$post" ]; then
    sed 's|@DIR@/root||g' "$post" |
        curl -s -f --noproxy '*' -H Expect: --data-binary @- "$1"
    exit
fi
if [ -e @DIR@/run/no-download ]; then
    case $1 in
        *"$(cat @DIR@/run/no-download)") exit 4 ;;
    esac
fi
curl -s -f --noproxy '*' -o "$file" "$1" || exit 4
case $1 in
    */cmd) @DIR@/bin/arrive "$(cat "$file")" ;;
    */p) ;;
    *) exit 0 ;;
esac
sed -f @DIR@/bin/paths "$file" > "$file.sed" && mv "$file.sed" "$file""#,
    ),
    // Knows one service. While Dropbear runs, `run/dropbear` has its process ID,
    // its port and the time of its start.
    (
        "systemctl",
        r#"etc=@DIR@/root/etc
running=@DIR@/run/dropbear
stop() {
    [ -e $running ] || return 0
    rm -r "@DIR@/root/proc/$(sed -n 1p $running)" $running
}
start() {
    [ -e $running ] && return
    port=$(sed -n 's/^ExecStart=.* -p //p' $etc/systemd/system/dropbear.service)
    [ "$port" ] || exit 5
    count=$(($(cat @DIR@/run/count) + 1))
    echo $count > @DIR@/run/count
    mkdir @DIR@/root/proc/$count
    touch @DIR@/root/proc/$count/exe
    printf '%s\n' $count "$port" ${count}000000 > $running
}
case $* in
    daemon-reload) ;;
    'start dropbear.service') start ;;
    'stop dropbear.service' | '--no-block stop dropbear.service') stop ;;
    'disable dropbear.service')
        rm -f $etc/systemd/system/multi-user.target.wants/dropbear.service ;;
    'is-active dropbear.service')
        [ -e $running ] && echo active && exit
        echo inactive
        exit 3 ;;
    'show -p MainPID --value dropbear.service')
        [ -e $running ] && sed -n 1p $running || echo 0 ;;
    'show -p ExecMainStartTimestampMonotonic --value dropbear.service')
        [ -e $running ] && sed -n 3p $running ;;
    reboot)
        touch @DIR@/run/is-away
        [ -e @DIR@/run/keeps-running ] && exit
        stop
        # The WLAN service starts Dropbear.
        grep -q 'systemctl start dropbear.service' \
            $etc/systemd/system/wpa_supplicant@wlan0.service.d/10-dropbear.conf && start ;;
    *) echo "systemctl $*: unknown" && exit 1 ;;
esac"#,
    ),
    ("pkill", "exit 1"),
    (
        "sync",
        "rm -r @DIR@/synced && cp -Rp @DIR@/root @DIR@/synced",
    ),
    ("id", "echo 'uid=0(root) gid=0(root)'"),
    ("uname", "echo Linux"),
    // Both the client of this computer and the Dropbear of the panel, which is at
    // 127.0.0.1 only.
    (
        "ssh",
        r#"refuse() {
    echo "$1" >&2
    exit 255
}
while [ $# -gt 2 ]; do
    case $1:$2 in
        -i:*) key=$2 ;;
        -p:*) port=$2 ;;
        -o:UserKnownHostsFile=*) known_hosts=$(echo "${2#*=}" | tr -d '"') ;;
    esac
    shift 2
done
@DIR@/bin/arrive "ssh: $2"
[ "$1" = root@127.0.0.1 ] || refuse "no route to $1"
[ -e @DIR@/run/is-unreachable ] && refuse 'no answer'
[ -e @DIR@/run/is-away ] && mv @DIR@/run/is-away @DIR@/run/was-away &&
    refuse 'no answer for now'
[ "$2" = 'systemctl reboot' ] && [ -e @DIR@/run/loses-reboot ] &&
    rm @DIR@/run/loses-reboot && refuse 'the connection was lost'
[ "$(sed -n 2p @DIR@/run/dropbear)" = "$port" ] || refuse 'connection refused'
# `dropbear -R` makes a missing host key for the first connection, not before.
host_key_file=@DIR@/root/etc/dropbear/dropbear_ed25519_host_key
for new in @DIR@/run/host-key-*.pub; do
    [ -s $host_key_file ] || mv "$new" $host_key_file
done
host_key="127.0.0.1 $(cat $host_key_file)"
[ -e "$known_hosts" ] || echo "$host_key" > "$known_hosts"
grep -qF "$host_key" "$known_hosts" || refuse 'the host key has changed'
home=$(sed -n 's/^root:.*:\([^:]*\):[^:]*$/\1/p' @DIR@/root/etc/passwd)
grep -qF "$(cut -d ' ' -f 1,2 "$key.pub")" "@DIR@/root$home/.ssh/authorized_keys" ||
    refuse 'permission denied'
@DIR@/bin/panel "$2""#,
    ),
];

/// What becomes of a command that a test waits for.
#[derive(PartialEq, Eq)]
enum Then {
    GoOn,
    Hang,
}

/// What has happened to a [`Panel`]: files that its scripts look at.
#[derive(Clone)]
struct Marks(PathBuf);

impl Marks {
    fn set(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn clear(&self, name: &str) {
        fs::remove_file(self.0.join(name)).unwrap();
    }

    fn is_set(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }

    /// Whether the panel is still there.
    fn are_there(&self) -> bool {
        self.0.exists()
    }
}

/// The mode and the content of files, by their paths.
type Files = BTreeMap<String, (u32, Vec<u8>)>;

/// An operation panel.
struct Panel {
    dir: TempDir,
    marks: Marks,
    /// The shells that run a payload.
    shells: Arc<Mutex<Vec<Child>>>,
}

impl Panel {
    fn new(mac: &str) -> Self {
        let dir = tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let write = |name: &str, mode, text: &str| {
            fs::create_dir_all(path(name).parent().unwrap()).unwrap();
            fs::write(path(name), text).unwrap();
            fs::set_permissions(path(name), Permissions::from_mode(mode)).unwrap();
        };
        for (name, mode, text) in FILES {
            write(&format!("root/{name}"), mode, text);
        }
        write("root/sys/class/net/wlan0/address", 0o444, mac);
        for name in ["root/mnt/upper", "root/tmp", "synced/etc", "synced/mnt"] {
            fs::create_dir_all(path(name)).unwrap();
        }
        write("run/count", 0o644, "1000");
        for number in 1..=4 {
            let _key = key::load_or_generate(&path(&format!("run/host-key-{number}"))).unwrap();
        }
        let of_dir = |text: &str| text.replace("@DIR@", dir.path().to_str().unwrap());
        write("bin/paths", 0o644, &of_dir(PATHS));
        for (name, script) in SCRIPTS {
            write_program(&path(&format!("bin/{name}")), &of_dir(script));
        }
        if !Path::new("/usr/bin/sha256sum").exists() {
            write_program(&path("bin/sha256sum"), "shasum -a 256 \"$@\"");
        }
        Self {
            marks: Marks(path("run")),
            dir,
            shells: Arc::default(),
        }
    }

    /// Where this computer looks for its programs, with the `ssh` of the panel first.
    fn search_path(&self) -> OsString {
        search_path_from(&self.dir.path().join("bin"))
    }

    /// Download from the reflector hosts URL of `radio`, whenever that has got
    /// another payload.
    fn follow(&self, radio: &FakeRadio) {
        let (radio, marks, shells) = (radio.clone(), self.marks.clone(), Arc::clone(&self.shells));
        let panel = self.dir.path().join("bin/panel");
        let _detached = thread::spawn(move || {
            let mut known = String::new();
            while marks.are_there() {
                let settings = Settings::new(radio.memory()).unwrap();
                let url = slot().read(&settings).unwrap_or_default();
                if url != known && is_payload(&url) {
                    let mut shell = Command::new(&panel);
                    let _ = shell.arg(format!("wget -q -O /tmp/hosts {url}"));
                    let shell = shell.process_group(0).spawn().unwrap();
                    shells.lock().unwrap().push(shell);
                    known = url;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
    }

    /// Do `action` when the panel gets a command with `text`, before it runs it.
    fn at(&self, text: &str, action: impl FnOnce() -> Then + Send + 'static) {
        self.marks.set("at", text);
        let marks = self.marks.clone();
        let _detached = thread::spawn(move || {
            while marks.are_there() && !marks.is_set("reached") {
                thread::sleep(Duration::from_millis(20));
            }
            if marks.are_there() && action() == Then::GoOn {
                marks.clear("reached");
            }
        });
    }

    /// Be the panel of another radio from now on.
    fn change_mac(&self) {
        let address = self.file("sys/class/net/wlan0/address");
        fs::remove_file(&address).unwrap();
        fs::write(address, OTHER_MAC).unwrap();
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join("root").join(name)
    }

    /// The files that the panel keeps.
    fn files(&self) -> Files {
        Self::files_below(&self.dir.path().join("root"))
    }

    /// The files that a power cut can damage, because they have changed since the
    /// last `sync`. The radio cuts the power of the panel whenever it starts again.
    fn unsynced(&self) -> Vec<String> {
        self.changed_since(&Self::files_below(&self.dir.path().join("synced")))
    }

    fn files_below(root: &Path) -> Files {
        let mut files = Files::new();
        let mut dirs = vec![root.join("etc"), root.join("mnt")];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(root).unwrap();
                let name = name.to_str().unwrap().to_owned();
                let metadata = fs::symlink_metadata(&path).unwrap();
                if metadata.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let content = if metadata.is_symlink() {
                    let target = fs::read_link(&path).unwrap();
                    target.into_os_string().into_encoded_bytes()
                } else {
                    fs::read(&path).unwrap()
                };
                let mode = metadata.permissions().mode() & 0o777;
                let _none = files.insert(name, (mode, content));
            }
        }
        files
    }

    /// The paths of the files that are not as they were `before`.
    fn changed_since(&self, before: &Files) -> Vec<String> {
        let now = self.files();
        let mut names: Vec<&String> = before.keys().chain(now.keys()).collect();
        names.sort_unstable();
        names.dedup();
        let is_other = |name: &&String| before.get(*name) != now.get(*name);
        names.into_iter().filter(is_other).cloned().collect()
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        for shell in self.shells.lock().unwrap().iter_mut() {
            // The shell and all that it has started, which can have ended.
            let script = "kill -s KILL -- \"-$0\" 2>/dev/null";
            let mut kill = Command::new("/bin/sh");
            let _ = kill.args(["-c", script, &shell.id().to_string()]);
            let _killed = kill.status().unwrap();
            let _ended = shell.wait().unwrap();
        }
    }
}

/// The URL that the radio uses.
fn slot() -> UrlSlot {
    UrlSlot::new(Profile::PmOff, 1).unwrap()
}

/// A radio with its panel, and a computer with a state directory.
struct Bench {
    panel: Panel,
    radio: FakeRadio,
    config: ResolvedConfig,
    restart_timeout: Duration,
    stop: Stop,
    /// When [`Bench::ctrl_c`] was pressed, and what a second time would have printed.
    stopped: Arc<OnceLock<(Instant, Option<String>)>>,
}

impl Bench {
    fn new() -> Self {
        Self::with_mac(MAC)
    }

    fn with_mac(mac: &str) -> Self {
        let bench = Self::without_contact(mac);
        bench.panel.follow(&bench.radio);
        bench
    }

    /// A bench whose panel does not use the URL of the radio.
    fn without_contact(mac: &str) -> Self {
        let mut memory = radio_with(READY);
        change(&mut memory, [(Setting::ReflectorHostsUrl, URL)]);
        let panel = Panel::new(mac);
        let computer = panel.dir.path().join("computer");
        let config = resolved(Config {
            laptop_ip: Some(Ipv4Addr::LOCALHOST),
            identity: Some(computer.join("key")),
            state_dir: Some(computer.join("state")),
            timeout_seconds: 60,
            ..Config::default()
        });
        Self {
            panel,
            radio: FakeRadio::holding(memory),
            config,
            restart_timeout: Duration::from_secs(60),
            stop: Stop::default(),
            stopped: Arc::default(),
        }
    }

    async fn install(&self) -> Result<InstallReport> {
        let mut progress = Progress::new();
        let mut setup = Setup::new(&self.config, &self.stop, &mut progress)?;
        setup.ssh = setup.ssh.with_search_path(self.panel.search_path());
        setup.restart_timeout = self.restart_timeout;
        install_on(&mut self.radio.connect(), setup, progress).await
    }

    /// Install, and check that nothing is left to do.
    async fn install_all(&self) {
        let report = self.install().await.unwrap();
        assert!(report.url_restored, "the original URL is back");
        assert!(report.verified_reboot, "SSH answers after the reboot");
        assert_eq!(self.url(), URL, "it is the original URL");
        assert_eq!(self.stop.left_to_do(), None, "nothing is left to do");
        assert_eq!(self.panel.unsynced(), [""; 0], "every file is stored");
    }

    fn ssh(&self, state: &State) -> SshClient {
        let ssh = recorded_ssh(&self.config, Some(state), &self.stop);
        ssh.with_search_path(self.panel.search_path())
    }

    async fn uninstall(&self) -> Result<UninstallReport> {
        let state = self.state();
        let ssh = self.ssh(&state);
        let has_payload = state.url.payload.is_some();
        let radio = has_payload.then(|| self.radio.connect());
        let progress = Progress::new();
        uninstall_from(radio, state, &self.config, &ssh, &self.stop, progress).await
    }

    /// Uninstall with a state that does not name the copies on the panel, and check
    /// that they stay and that the report names them.
    async fn uninstall_but_copies(&self, factory: &Files) {
        const COPIES: [&str; 2] = ["mnt/upper/ld.so.cache", "mnt/upper/shadow"];

        let report = self.uninstall().await.unwrap();
        assert_eq!(self.panel.changed_since(factory), COPIES, "the rest");
        assert_eq!(self.panel.unsynced(), [""; 0], "every change is stored");
        for copy in COPIES {
            let is_kept = report.kept.contains(&format!("/{copy}"));
            assert!(is_kept, "{copy} is named: {:?}", report.kept);
        }
    }

    /// What `restore-url` does once it has found the radio.
    async fn restore(&self) -> Result<Option<PathBuf>> {
        let (mut state, mut radio) = (self.state(), self.radio.connect());
        let mut progress = Progress::new();
        let Self { config, stop, .. } = self;
        restore_original_url(&mut radio, &mut state, config, stop, &mut progress).await
    }

    fn state(&self) -> State {
        State::load(&State::path(&self.config.state_dir)).unwrap()
    }

    fn url(&self) -> String {
        self.radio.url(slot())
    }

    /// Let `event` happen to the radio once its panel gets the first command.
    fn expect_after_contact(&self, event: Event) {
        let radio = self.radio.clone();
        self.panel.at("id", move || {
            radio.expect(event);
            Then::GoOn
        });
    }

    /// Presses Ctrl-C.
    fn ctrl_c(&self) -> impl Fn() + Send + use<> {
        let (stop, stopped) = (self.stop.clone(), Arc::clone(&self.stopped));
        move || {
            let _now = stopped.get_or_init(|| (Instant::now(), stop.left_to_do()));
            stop.ask(Signal::Interrupt);
        }
    }

    /// Press Ctrl-C when the panel gets a command with `text`, and let SSH answer no
    /// more.
    fn stop_at(&self, text: &str, then: Then) {
        let (marks, ctrl_c) = (self.panel.marks.clone(), self.ctrl_c());
        self.panel.at(text, move || {
            marks.set("is-unreachable", "");
            ctrl_c();
            then
        });
    }

    /// Check that `result` came soon after Ctrl-C, and because of it.
    fn assert_stopped<T: std::fmt::Debug>(&self, result: &Result<T>) {
        assert!(
            matches!(result, Err(Error::Stopped(Signal::Interrupt))),
            "it was stopped: {result:?}"
        );
        let since = self.stopped.get().map(|(when, _left)| when.elapsed());
        assert!(since.unwrap_or_default() < SOON, "soon: {since:?}");
    }

    /// Check that an install ends because of a stop, and has put the URL back.
    async fn assert_install_stops(&self) {
        self.assert_stopped(&self.install().await);
        assert_eq!(self.url(), URL, "the original URL is back");
        assert_eq!(self.state().url.payload, None, "the state says so");
        assert_eq!(self.stop.left_to_do(), None, "nothing is left to do");
    }
}

/// What [`Panel::changed_since`] returns when all is as it was.
const NOTHING: [&str; 0] = [];

#[tokio::test(start_paused = true)]
async fn an_uninstall_after_two_installs_gives_the_panel_its_files_back() {
    let bench = Bench::new();
    let factory = bench.panel.files();
    bench.install_all().await;
    let first = bench.state();
    assert_eq!(first.original_passwd.as_deref(), Some(PASSWD), "original");
    let profile = first.original_head_profile.as_deref();
    assert_eq!(profile, Some(PROFILE), "the original script");
    assert_eq!(first.radio.mac.as_deref(), Some(MAC), "which radio it is");

    bench.install_all().await;
    let second = bench.state();
    assert_eq!(second.original_passwd, first.original_passwd, "original");
    let profile = second.original_head_profile.as_deref();
    assert_eq!(profile, Some(PROFILE), "the original script");
    assert_eq!(second.added_files, first.added_files, "added files");

    let report = bench.uninstall().await.unwrap();
    assert!(report.passwd_restored, "root's home");
    assert_eq!(report.kept, NOTHING, "the state names the copies");
    assert_eq!(bench.panel.changed_since(&factory), NOTHING, "its files");
    assert!(!bench.state().is_installed(), "the state says so");

    bench.install_all().await;
    let _report = bench.uninstall().await.unwrap();
    assert_eq!(bench.panel.changed_since(&factory), NOTHING, "once more");
}

#[tokio::test(start_paused = true)]
async fn an_install_over_one_without_a_state_does_not_take_its_edits_for_originals() {
    let bench = Bench::new();
    let factory = bench.panel.files();
    bench.install_all().await;
    fs::remove_file(State::path(&bench.config.state_dir)).unwrap();

    bench.install_all().await;
    let state = bench.state();
    assert_eq!(state.original_passwd, None, "nobody knows root's home");
    let profile = state.original_head_profile.as_deref();
    assert_eq!(profile, Some(PROFILE), "the script without the guard");
    bench.uninstall_but_copies(&factory).await;
}

#[tokio::test(start_paused = true)]
async fn an_uninstall_sets_the_home_of_the_firmware_when_no_other_is_known() {
    for is_known in [true, false] {
        let bench = Bench::new();
        let own = PASSWD.replace("/home/root", "/srv/root");
        fs::write(bench.panel.file("etc/passwd"), &own).unwrap();
        bench.install_all().await;
        if !is_known {
            fs::remove_file(State::path(&bench.config.state_dir)).unwrap();
            bench.install_all().await;
        }

        let report = bench.uninstall().await.unwrap();
        assert!(report.passwd_restored, "root's home");
        let passwd = fs::read_to_string(bench.panel.file("etc/passwd")).unwrap();
        let expected = if is_known { own.as_str() } else { PASSWD };
        assert_eq!(passwd, expected, "known: {is_known}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_original_files_are_saved_before_the_first_change() {
    let bench = Bench::new();
    let saved = Arc::new(OnceLock::new());
    let (path, at_the_change) = (State::path(&bench.config.state_dir), Arc::clone(&saved));
    bench.panel.at("mkdir -p", move || {
        at_the_change.set(State::load(&path).unwrap()).unwrap();
        Then::GoOn
    });
    bench.install_all().await;
    let saved = saved.get().unwrap();
    assert_eq!(saved.original_passwd.as_deref(), Some(PASSWD), "passwd");
    let profile = saved.original_head_profile.as_deref();
    assert_eq!(profile, Some(PROFILE), "the script");
    assert!(saved.is_installed(), "and the files that come now");
}

#[tokio::test(start_paused = true)]
async fn an_uninstall_after_a_failed_first_install_does_not_say_that_it_is_complete() {
    let mut bench = Bench::new();
    let factory = bench.panel.files();
    // The last download of the first step, when the other files are there.
    bench.panel.marks.set("no-download", "/files/SHA256SUMS");
    let failed = bench.install().await;
    assert!(
        matches!(&failed, Err(Error::Command { exit_code: 4, .. })),
        "the download failed: {failed:?}"
    );
    assert_ne!(bench.panel.changed_since(&factory), NOTHING, "files");

    let timeout = std::mem::replace(&mut bench.config.timeout_seconds, 1);
    let refused = bench.uninstall().await;
    assert!(
        matches!(&refused, Err(Error::Ssh(_))),
        "nobody can log in to remove them: {refused:?}"
    );

    bench.config.timeout_seconds = timeout;
    bench.panel.marks.clear("no-download");
    bench.install_all().await;
    let _report = bench.uninstall().await.unwrap();
    assert_eq!(bench.panel.changed_since(&factory), NOTHING, "its files");
}

#[tokio::test(start_paused = true)]
async fn a_failed_download_over_an_earlier_install_leaves_a_record_that_is_true() {
    let mut bench = Bench::new();
    let factory = bench.panel.files();
    bench.install_all().await;
    let first = bench.state();

    bench.config.ssh_port = 2222;
    bench.config.identity = bench.config.identity.with_file_name("other-key");
    for file in [
        "/authorized_keys",
        "/files/dropbear.service",
        "/files/10-dropbear.conf",
        "/files/armhf.conf",
    ] {
        bench.panel.marks.set("no-download", file);
        let failed = bench.install().await;
        assert!(
            matches!(&failed, Err(Error::Command { exit_code: 4, .. })),
            "the download of {file} failed: {failed:?}"
        );
        let state = bench.state();
        if file == "/authorized_keys" {
            assert_eq!(state.key_path, first.key_path, "the key on the panel");
        }
        assert_eq!(state.ssh_port, first.ssh_port, "the port at which it is");
    }

    let _report = bench.uninstall().await.unwrap();
    assert_eq!(bench.panel.changed_since(&factory), NOTHING, "its files");
}

#[tokio::test(start_paused = true)]
async fn files_of_the_user_in_roots_home_outlive_an_uninstall() {
    for name in ["notes.txt", ".ssh/config"] {
        let bench = Bench::new();
        let factory = bench.panel.files();
        bench.install_all().await;
        let name = format!("etc/dropbear/home/{name}");
        fs::write(bench.panel.file(&name), "mine").unwrap();

        let report = bench.uninstall().await.unwrap();
        assert_eq!(report.kept, ["/etc/dropbear/home"], "it is named");
        let left = bench.panel.changed_since(&factory);
        assert_eq!(left, [name.as_str()], "nothing else stays");

        bench.install_all().await;
        let text = fs::read_to_string(bench.panel.file(&name)).unwrap();
        assert_eq!(text, "mine", "a later install leaves it alone, too");
    }
}

#[tokio::test(start_paused = true)]
async fn a_backup_of_an_earlier_version_is_named_and_left_alone() {
    let bench = Bench::new();
    let backup = bench.panel.file("etc/dropbear.backup-20261225T170304Z");
    fs::create_dir(&backup).unwrap();
    fs::write(backup.join("passwd"), PASSWD).unwrap();
    let before = bench.panel.files();

    bench.install_all().await;
    let report = bench.uninstall().await.unwrap();
    let named = ["/etc/dropbear.backup-20261225T170304Z"];
    assert_eq!(report.kept, named, "it is named");
    assert_eq!(bench.panel.changed_since(&before), NOTHING, "left alone");
}

#[tokio::test(start_paused = true)]
async fn an_install_without_enough_space_says_what_can_go() {
    let bench = Bench::new();
    let before = bench.panel.files();
    let df = "printf 'Filesystem Blocks Used Available\\np19 42000 37905 4095\\n'";
    write_program(&bench.panel.dir.path().join("bin/df"), df);

    let refused = bench.install().await;
    assert!(
        matches!(&refused, Err(Error::Message(text)) if text.contains("4095 KiB free") && text.contains("/etc/dropbear.backup-*")),
        "the backups of earlier versions: {refused:?}"
    );
    assert_eq!(bench.url(), URL, "the original URL is back");
    assert_eq!(bench.panel.changed_since(&before), NOTHING, "no change");
}

#[tokio::test(start_paused = true)]
async fn a_guard_that_was_changed_by_hand_stays_and_so_does_the_original() {
    let bench = Bench::new();
    bench.install_all().await;
    let script = bench.panel.file("etc/profile.d/ex5240-head.sh");
    let by_hand = format!("ps -ef | grep -q \"[e]x5240-Head_main\" ||\n{PROFILE}");
    fs::write(&script, &by_hand).unwrap();

    let _report = bench.uninstall().await.unwrap();
    assert_eq!(fs::read_to_string(script).unwrap(), by_hand, "left alone");
    let state = bench.state();
    assert_eq!(state.original_passwd, None, "this one is back");
    let profile = state.original_head_profile.as_deref();
    assert_eq!(profile, Some(PROFILE), "this one is not");
}

#[tokio::test(start_paused = true)]
async fn an_edited_original_in_a_state_of_version_1_is_not_put_back() {
    for is_installed_again in [true, false] {
        let bench = Bench::new();
        let factory = bench.panel.files();
        bench.install_all().await;
        let first = bench.state();
        // The second install of version 0.1.1 took the file of the first one for the
        // original, and found no copy to add.
        let edited = fs::read_to_string(bench.panel.file("etc/passwd")).unwrap();
        assert!(overlay::is_edited_passwd(&edited), "root's home: {edited}");
        let version_1 = json!({
            "version": 1,
            "installed_at": "20261225T170304Z",
            "radio": first.radio,
            "key_path": first.key_path,
            "public_key": first.public_key,
            "original_primary_field": URL,
            "original_copies": ["a", "b", "c"],
            "injected_payload": null,
            "backup_files": first.backup_files,
            "installed_files": first.installed_files,
            "p19_backup_dir": "/etc/dropbear.backup-20261225T170304Z",
            "original_passwd": edited,
            "added_files": [],
            "host_key_fingerprint": first.host_key_fingerprint,
        });
        let state_path = State::path(&bench.config.state_dir);
        fs::write(state_path, version_1.to_string()).unwrap();

        if is_installed_again {
            bench.install_all().await;
            let state = bench.state();
            assert_eq!(state.original_passwd, None, "the edited one is none");
        }
        bench.uninstall_but_copies(&factory).await;
    }
}

#[tokio::test(start_paused = true)]
async fn another_radio_gets_a_state_of_its_own() {
    let mut first = Bench::new();
    let mut second = Bench::with_mac(OTHER_MAC);
    second.config = first.config.clone();
    let passwd = format!("{PASSWD}second:x:1000:1000::/:/bin/sh\n");
    fs::write(second.panel.file("etc/passwd"), &passwd).unwrap();
    let profile = format!("{PROFILE}echo second\n");
    fs::write(second.panel.file("etc/profile.d/ex5240-head.sh"), &profile).unwrap();
    let factory = [first.panel.files(), second.panel.files()];

    first.install_all().await;
    let state = first.state();
    second.install_all().await;
    let own = second.state();
    assert_eq!(own.radio.mac.as_deref(), Some(OTHER_MAC), "MAC address");
    assert_eq!(own.original_passwd, Some(passwd), "its own original");
    assert_eq!(own.original_head_profile, Some(profile), "its own script");
    let is_of_first = |file: &String| state.backup_files.contains(file);
    assert!(!own.backup_files.iter().any(is_of_first), "its own backups");

    // The first radio is at the address of the second one now.
    second.ssh(&own).forget_host_keys();
    let refused = first.uninstall().await;
    assert!(
        matches!(&refused, Err(Error::OtherRadio(text)) if text.contains(MAC) && text.contains(OTHER_MAC)),
        "it has another MAC address: {refused:?}"
    );
    second.ssh(&own).forget_host_keys();
    let _report = second.uninstall().await.unwrap();
    assert_eq!(second.panel.changed_since(&factory[1]), NOTHING, "second");

    first.config.state_dir = first.config.state_dir.join("radio-020000000001");
    assert_eq!(first.state(), state, "the first state is kept");
    let _report = first.uninstall().await.unwrap();
    assert_eq!(first.panel.changed_since(&factory[0]), NOTHING, "first");
}

#[tokio::test(start_paused = true)]
async fn an_uninstall_at_a_given_address_takes_the_radio_that_is_there() {
    let mut bench = Bench::new();
    let factory = bench.panel.files();
    bench.install_all().await;
    bench.panel.change_mac();
    let refused = bench.uninstall().await;
    assert!(
        matches!(refused, Err(Error::OtherRadio(_))),
        "another MAC address: {refused:?}"
    );

    bench.config.radio_ip = Some(Ipv4Addr::LOCALHOST);
    let _report = bench.uninstall().await.unwrap();
    assert_eq!(bench.panel.changed_since(&factory), NOTHING, "its files");
}

#[tokio::test(start_paused = true)]
async fn an_uninstall_that_reaches_another_radio_changes_nothing() {
    let mut bench = Bench::new();
    bench.config.restore_url = false;
    let _report = bench.install().await.unwrap();
    bench.panel.change_mac();
    let (files, state) = (bench.panel.files(), bench.state());
    let refused = bench.uninstall().await;
    assert!(
        matches!(refused, Err(Error::OtherRadio(_))),
        "another MAC address: {refused:?}"
    );
    assert_eq!(bench.panel.changed_since(&files), NOTHING, "its files");
    assert!(is_payload(&bench.url()), "the URL of the radio on USB");
    assert_eq!(bench.state(), state, "what is left to do");
}

#[tokio::test(start_paused = true)]
async fn an_install_that_keeps_its_url_does_the_rest() {
    let mut bench = Bench::new();
    bench.config.restore_url = false;
    let report = bench.install().await.unwrap();
    assert!(report.verified_reboot, "SSH answers after the reboot");
    assert!(is_payload(&bench.url()), "the payload is still there");
    assert!(bench.state().url.payload.is_some(), "the state says so");
    assert_eq!(bench.stop.left_to_do(), None, "that is what was wanted");
}

#[tokio::test(start_paused = true)]
async fn a_failed_restore_leaves_ssh_and_says_what_is_left_to_do() {
    let bench = Bench::new();
    bench.expect_after_contact(Event::MuteInProgrammingMode);
    let report = bench.install().await.unwrap();
    assert!(!report.url_restored, "the radio stopped answering");
    assert!(!report.verified_reboot, "it has to be turned off first");
    let unsynced = bench.panel.unsynced();
    assert_eq!(
        unsynced, [""; 0],
        "every file was stored before the restore"
    );
    let tries = bench.radio.opened_when_stuck();
    assert_eq!(tries, 0, "a radio that needs a power cycle is left alone");
    assert!(is_payload(&bench.url()), "the payload is still there");

    let state = bench.state();
    assert!(state.is_installed(), "the files are on record");
    assert!(state.url.payload.is_some(), "and so is the payload");
    assert!(state.host_key_fingerprint.is_some(), "and the host key");
    assert_eq!(
        state.host_key_fingerprint, report.host_key_fingerprint,
        "it"
    );
    let left_to_do = bench.stop.left_to_do().unwrap();
    for part in ["off and on", "Menu 710", "tmd750-linux restore-url"] {
        assert!(left_to_do.contains(part), "{part} is named: {left_to_do}");
    }

    bench.radio.power_cycle();
    let _backup = bench.restore().await.unwrap();
    assert_eq!(bench.url(), URL, "the original URL is back");
    assert_eq!(bench.stop.left_to_do(), None, "nothing is left to do");
}

#[tokio::test(start_paused = true)]
async fn a_restore_that_did_not_begin_is_tried_once_more() {
    let bench = Bench::new();
    bench.expect_after_contact(Event::PortInUse(1));
    bench.install_all().await;
}

#[tokio::test(start_paused = true)]
async fn a_radio_that_has_not_started_again_is_not_verified() {
    let mut bench = Bench::new();
    bench.panel.marks.set("keeps-running", "");
    bench.restart_timeout = Duration::from_secs(4);
    let report = bench.install().await.unwrap();
    assert!(report.url_restored, "the original URL is back");
    assert!(bench.panel.marks.is_set("was-away"), "SSH was away once");
    assert!(!report.verified_reboot, "but it is the same Dropbear");
}

#[tokio::test(start_paused = true)]
async fn a_reboot_command_that_was_lost_is_sent_again() {
    let mut bench = Bench::new();
    bench.panel.marks.set("loses-reboot", "");
    bench.restart_timeout = Duration::from_secs(4);
    let report = bench.install().await.unwrap();
    assert!(!bench.panel.marks.is_set("loses-reboot"), "one was lost");
    assert!(report.verified_reboot, "the radio has started again");
}

#[tokio::test(start_paused = true)]
async fn an_install_without_contact_says_what_to_check() {
    let mut bench = Bench::without_contact(MAC);
    bench.config.timeout_seconds = 1;
    let error = bench.install().await.unwrap_err().to_string();
    for part in [
        "Menu 710",
        "Menu 711",
        "same network",
        "--laptop-ip",
        "firewall",
    ] {
        assert!(error.contains(part), "{part} is named: {error}");
    }
    assert_eq!(bench.url(), URL, "the original URL is back");
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait_for_contact() {
    let bench = Bench::without_contact(MAC);
    let ctrl_c = bench.ctrl_c();
    let _detached = thread::spawn(move || {
        thread::sleep(Duration::from_secs(1));
        ctrl_c();
    });
    bench.assert_install_stops().await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait_for_a_command() {
    let bench = Bench::new();
    bench.stop_at("cat /etc/passwd", Then::Hang);
    bench.assert_install_stops().await;
    let (_when, left_to_do) = bench.stopped.get().unwrap();
    assert!(left_to_do.is_some(), "a second Ctrl-C says what is left");
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait_for_the_first_login() {
    let bench = Bench::new();
    bench.stop_at("ssh: id", Then::GoOn);
    bench.assert_install_stops().await;
    assert!(bench.state().is_installed(), "an uninstall has work to do");
}

#[tokio::test(start_paused = true)]
async fn a_stop_does_not_cut_off_the_restore() {
    let bench = Bench::new();
    let ctrl_c = Event::CtrlC(HeaderCommand::Read, bench.stop.clone());
    bench.expect_after_contact(ctrl_c);
    bench.assert_install_stops().await;
    for mark in ["is-away", "was-away"] {
        assert!(!bench.panel.marks.is_set(mark), "no reboot after it");
    }
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait_after_the_reboot() {
    let bench = Bench::new();
    bench.stop_at("ssh: systemctl reboot", Then::GoOn);
    bench.assert_install_stops().await;
    assert!(bench.state().host_key_fingerprint.is_some(), "SSH worked");
}

#[tokio::test(start_paused = true)]
async fn a_stop_ends_an_uninstall_before_it_changes_the_panel() {
    let bench = Bench::new();
    bench.install_all().await;
    let (files, state) = (bench.panel.files(), bench.state());
    bench.stop_at("ssh: cat /etc/passwd", Then::Hang);
    bench.assert_stopped(&bench.uninstall().await);
    assert_eq!(bench.panel.changed_since(&files), NOTHING, "the files");
    assert_eq!(bench.state(), state, "the state");
}

#[tokio::test(start_paused = true)]
async fn an_uninstall_without_ssh_restores_the_url_and_keeps_the_record() {
    let mut bench = Bench::new();
    bench.expect_after_contact(Event::MuteInProgrammingMode);
    let _report = bench.install().await.unwrap();
    bench.radio.power_cycle();
    bench.panel.marks.set("is-unreachable", "");
    bench.config.timeout_seconds = 1;

    let start = Instant::now();
    let result = bench.uninstall().await;
    assert!(
        matches!(&result, Err(Error::Ssh(text)) if text.contains("no answer")),
        "SSH does not answer: {result:?}"
    );
    assert!(start.elapsed() < SOON, "soon: {:?}", start.elapsed());
    assert_eq!(bench.url(), URL, "the original URL is back");
    let state = bench.state();
    assert_eq!(state.url.payload, None, "the state says so");
    assert!(state.is_installed(), "the files are still on record");
}
