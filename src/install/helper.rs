//! The root helper's work: answering the Install drop's requests over a
//! [`Sys`], and the supervisor that runs Anaconda, follows its output and
//! keeps the shared state file up to date.
//!
//! One install at a time, whoever asks: the supervisor holds `lock` in the
//! state folder while Anaconda runs and writes `state.json` at every step,
//! so any helper (a reopened drop starts a new one) reads the same
//! progress, and a second `Start` gets `Busy`. The supervisor is started
//! apart from the helper (its own systemd unit), so closing the drop or
//! ending the session doesn't stop an install halfway.

use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead as _, BufReader, Write as _},
    os::unix::fs::{
        DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
    },
    os::unix::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{
    Disk, Keyboard, KsError, KsInput, Progress, ProgressState, Reply, Request,
    kickstart::ANACONDA_ARGV, parse_anaconda_line,
};
use crate::sys::Sys;

/// Where the drop finds the helper; run as `pkexec HELPER_PATH`.
pub const HELPER_PATH: &str = "/usr/libexec/safyre-install-helper";
/// The polkit action for [`HELPER_PATH`] (its policy and the live-only rule).
pub const POLKIT_ACTION: &str = "org.safyre.install";
/// Holds the `systemctl` shim (`data/install/systemctl`), first in
/// Anaconda's PATH.
pub const SHIM_DIR: &str = "/usr/libexec/safyre-install/bin";
/// Root-only: the kickstart, the lock and the state file.
pub const STATE_DIR: &str = "/run/safyre-install";
/// Readable by the live user: Anaconda's output and logs.
pub const LOG_DIR: &str = "/tmp/safyre-install";
/// The journal tag (`journalctl -t safyre-install`).
pub const JOURNAL_TAG: &str = "safyre-install";
/// What the UEFI boot entry and Anaconda's banner are called.
pub const PRODUCT_NAME: &str = "Safyre OS";
/// Where the live system's ISO is mounted (dracut).
pub const LIVE_DIR: &str = "/run/initramfs/live";

const LSBLK_COLUMNS: &str = "NAME,PATH,TYPE,SIZE,MODEL,VENDOR,RM,RO,TRAN,PKNAME,MOUNTPOINTS";
/// Mounts whose devices hold the running live system.
const LIVE_MOUNTS: [&str; 2] = [LIVE_DIR, "/run/initramfs/overlayfs"];
/// A start written this recently is still on its way to the lock.
const START_GRACE: Duration = Duration::from_secs(30);

/// How the helper starts the supervisor.
#[derive(Debug, Clone)]
pub enum Launch {
    /// On a thread of this process (tests).
    Thread,
    /// This command, in a process group of its own, not waited for.
    Detached(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct Config {
    /// [`STATE_DIR`].
    pub dir: PathBuf,
    /// [`LOG_DIR`].
    pub log_dir: PathBuf,
    /// Anaconda and its leading arguments; the kickstart path goes last.
    pub anaconda: Vec<String>,
    /// Added to Anaconda's environment.
    pub env: Vec<(String, String)>,
    /// Put first in Anaconda's PATH.
    pub shim_dir: PathBuf,
    /// Anaconda's own logs, copied into `log_dir` at the end.
    pub copy_logs: Vec<PathBuf>,
    /// Also send Anaconda's output to the journal.
    pub journal: bool,
    /// Run before Anaconda if it exists (unmounts a failed try's target).
    pub cleanup: Option<PathBuf>,
    /// Read this instead of running `lsblk` (testing by hand, never as root).
    pub lsblk_file: Option<PathBuf>,
    /// The command behind Restart.
    pub restart: Vec<String>,
    /// How long Anaconda gets to stop after a failure before it is killed.
    pub term_grace: Duration,
    pub launch: Launch,
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

impl Config {
    /// The live system's helper, as root.
    pub fn production() -> Config {
        let version = fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.strip_prefix("VERSION_ID="))
                    .map(|v| v.trim_matches('"').to_string())
            })
            .unwrap_or_default();
        Config {
            dir: STATE_DIR.into(),
            log_dir: LOG_DIR.into(),
            anaconda: strings(&ANACONDA_ARGV),
            env: vec![
                ("ANACONDA_PRODUCTNAME".into(), PRODUCT_NAME.into()),
                ("ANACONDA_PRODUCTVERSION".into(), version),
                ("ANACONDA_ISFINAL".into(), "true".into()),
            ],
            shim_dir: SHIM_DIR.into(),
            copy_logs: ["anaconda.log", "storage.log", "packaging.log"]
                .iter()
                .map(|f| Path::new("/tmp").join(f))
                .collect(),
            journal: true,
            cleanup: Some("/usr/bin/anaconda-cleanup".into()),
            lsblk_file: None,
            restart: strings(&["systemctl", "reboot"]),
            term_grace: Duration::from_secs(15),
            launch: Launch::Detached(
                [
                    "systemd-run",
                    "--unit=safyre-install",
                    "--collect",
                    "--quiet",
                    "--",
                    HELPER_PATH,
                    "--supervise",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            ),
        }
    }

    /// [`Config::production`] as root. Run as anyone else (trying the
    /// drop by hand), it is made harmless and these may change it:
    /// `SAFYRE_INSTALL_DIR` (state; logs go in its `log`),
    /// `SAFYRE_INSTALL_ANACONDA` (a stand-in such as
    /// tests/fake-anaconda.sh), `SAFYRE_INSTALL_LSBLK` (an lsblk JSON
    /// file). Restart then does nothing, and nothing goes to the journal.
    pub fn from_env(root: bool, exe: &Path) -> Config {
        let mut c = Config::production();
        if root {
            return c;
        }
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        let dir = var("SAFYRE_INSTALL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("safyre-install-test"));
        c.log_dir = dir.join("log");
        c.dir = dir;
        c.anaconda = vec![
            var("SAFYRE_INSTALL_ANACONDA")
                .map(|v| v.to_string_lossy().into_owned())
                .unwrap_or_else(|| "false".into()),
            "--cmdline".into(),
            "--kickstart".into(),
        ];
        c.lsblk_file = var("SAFYRE_INSTALL_LSBLK").map(PathBuf::from);
        c.copy_logs = Vec::new();
        c.journal = false;
        c.cleanup = None;
        c.restart = strings(&["true"]);
        c.launch = Launch::Detached(vec![
            exe.to_string_lossy().into_owned(),
            "--supervise".into(),
        ]);
        c
    }

    pub fn ks_path(&self) -> PathBuf {
        self.dir.join("ks.cfg")
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.join("lock")
    }
}

pub struct HelperState {
    pub cfg: Config,
}

/// What the state file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    progress: Progress,
    wrote_disk: bool,
    /// Anaconda (or the supervisor about to start it) is still going.
    running: bool,
    /// Unix seconds of this write.
    at: u64,
    /// A supervisor has taken this start (it is never taken twice).
    #[serde(default)]
    claimed: bool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn load(cfg: &Config) -> Option<Saved> {
    serde_json::from_str(&fs::read_to_string(cfg.state_path()).ok()?).ok()
}

fn save(cfg: &Config, progress: Progress, wrote_disk: bool, running: bool) {
    write_state(cfg, progress, wrote_disk, running, false);
}

/// [`save`] by the supervisor that has taken the start.
fn save_claimed(cfg: &Config, progress: Progress, wrote_disk: bool, running: bool) {
    write_state(cfg, progress, wrote_disk, running, true);
}

/// Once a try has written to the disk, the state says so for the rest
/// of the boot (`/run` is emptied only by a restart).
fn write_state(cfg: &Config, progress: Progress, wrote_disk: bool, running: bool, claimed: bool) {
    let wrote_disk = wrote_disk || load(cfg).is_some_and(|s| s.wrote_disk);
    let progress = match progress {
        Progress::Failed { .. } => Progress::Failed { wrote_disk },
        p => p,
    };
    let s = Saved {
        progress,
        wrote_disk,
        running,
        at: now(),
        claimed,
    };
    let text = serde_json::to_string(&s).unwrap_or_default();
    if let Err(e) = crate::sys::write_atomic(&cfg.state_path(), &text) {
        eprintln!("safyre-install-helper: can't write the state: {e}");
    }
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

fn open_lock(cfg: &Config) -> std::io::Result<File> {
    private_dir(&cfg.dir)?;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(cfg.lock_path())
}

/// Someone (a supervisor) holds the lock right now.
fn locked(cfg: &Config) -> bool {
    match open_lock(cfg) {
        Ok(f) => match f.try_lock() {
            Ok(()) => {
                let _ = f.unlock();
                false
            }
            Err(e) => matches!(e, fs::TryLockError::WouldBlock),
        },
        Err(_) => false,
    }
}

/// The devices holding the running live system: the ISO's device and
/// everything under it down to the disk (`lsblk -s`).
pub fn boot_devices(sys: &dyn Sys) -> Vec<String> {
    let mut out = Vec::new();
    for m in LIVE_MOUNTS {
        let Ok(src) = sys.run("findmnt", &["-n", "-o", "SOURCE", m]) else {
            continue;
        };
        let src = src.trim();
        if !src.starts_with("/dev/") {
            continue;
        }
        out.push(src.to_string());
        if let Ok(chain) = sys.run("lsblk", &["-n", "-s", "-o", "PATH", src]) {
            out.extend(
                chain
                    .lines()
                    .map(|l| l.trim().trim_start_matches(['`', '|', '-', ' ']))
                    .filter(|l| l.starts_with("/dev/"))
                    .map(str::to_string),
            );
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The disks that may be erased, looked at now.
pub fn disks_now(sys: &dyn Sys, cfg: &Config) -> Result<Vec<Disk>, String> {
    let json = match &cfg.lsblk_file {
        Some(f) => sys.read(f).map_err(|e| e.to_string())?,
        None => sys
            .run("lsblk", &["-J", "-b", "-o", LSBLK_COLUMNS])
            .map_err(|e| e.sentence())?,
    };
    Ok(super::eligible_disks(&json, &boot_devices(sys)))
}

fn localectl_field<'a>(status: &'a str, name: &str) -> &'a str {
    status
        .lines()
        .find_map(|l| l.trim().strip_prefix(name)?.trim().strip_prefix(':'))
        .map(str::trim)
        .filter(|v| *v != "n/a")
        .unwrap_or("")
}

/// The live session's keyboard and language, from `localectl status` and
/// `/etc/locale.conf`.
pub fn live_settings(sys: &dyn Sys) -> (Keyboard, String) {
    let status = sys
        .run("localectl", &["status", "--no-pager"])
        .unwrap_or_default();
    let keyboard = Keyboard {
        vc_keymap: localectl_field(&status, "VC Keymap").to_string(),
        x_layouts: localectl_field(&status, "X11 Layout").to_string(),
        x_variant: localectl_field(&status, "X11 Variant").to_string(),
    };
    let from_conf = sys.read(Path::new("/etc/locale.conf")).ok().and_then(|t| {
        t.lines()
            .find_map(|l| l.trim().strip_prefix("LANG="))
            .map(|v| v.trim_matches('"').to_string())
    });
    let lang = from_conf.unwrap_or_else(|| {
        localectl_field(&status, "System Locale")
            .split_whitespace()
            .find_map(|w| w.strip_prefix("LANG="))
            .unwrap_or("")
            .to_string()
    });
    (keyboard, lang)
}

fn us() -> Keyboard {
    Keyboard {
        vc_keymap: "us".into(),
        x_layouts: "us".into(),
        x_variant: String::new(),
    }
}

/// The kickstart for `disk`, falling back to `en_US.UTF-8` and a US
/// keyboard when the live values can't go into it (`C.UTF-8`, `n/a`).
pub fn kickstart_for(disk: &str, keyboard: Keyboard, lang: String) -> Result<String, KsError> {
    let mut input = KsInput {
        disk: disk.to_string(),
        keyboard,
        lang,
    };
    if input.keyboard.vc_keymap.is_empty() && !input.keyboard.x_layouts.is_empty() {
        input.keyboard.vc_keymap = input
            .keyboard
            .x_layouts
            .split(',')
            .next()
            .unwrap_or("")
            .into();
    }
    loop {
        match super::kickstart(&input) {
            Err(KsError::BadField("lang")) if input.lang != "en_US.UTF-8" => {
                eprintln!(
                    "safyre-install-helper: language {:?} can't be used; installing en_US.UTF-8",
                    input.lang
                );
                input.lang = "en_US.UTF-8".into();
            }
            Err(KsError::BadField(f)) if f != "disk" && f != "lang" && input.keyboard != us() => {
                eprintln!(
                    "safyre-install-helper: keyboard {:?} can't be used; installing us",
                    input.keyboard
                );
                input.keyboard = us();
            }
            other => return other,
        }
    }
}

fn write_kickstart(cfg: &Config, text: &str) -> std::io::Result<()> {
    private_dir(&cfg.dir)?;
    let path = cfg.ks_path();
    let _ = fs::remove_file(&path);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

/// Answer one request from the drop.
pub fn handle(req: Request, st: &mut HelperState, sys: &dyn Sys) -> Reply {
    let cfg = &st.cfg;
    match req {
        Request::List => match disks_now(sys, cfg) {
            Ok(d) => Reply::Disks(d),
            Err(e) => Reply::Error(e),
        },
        Request::Status => status(cfg),
        Request::Start { disk } => start(cfg, sys, &disk),
        Request::Restart => {
            if running(cfg) {
                return Reply::Busy;
            }
            let Some((program, args)) = cfg.restart.split_first() else {
                return Reply::Error("Can't restart.".into());
            };
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match sys.run(program, &args) {
                Ok(_) => Reply::Started,
                Err(e) => Reply::Error(e.sentence()),
            }
        }
    }
}

fn running(cfg: &Config) -> bool {
    locked(cfg)
        || load(cfg)
            .is_some_and(|s| s.running && now().saturating_sub(s.at) < START_GRACE.as_secs())
}

fn status(cfg: &Config) -> Reply {
    let Some(s) = load(cfg) else {
        return Reply::Idle;
    };
    if s.running && !running(cfg) {
        // The supervisor went away without saying how it ended.
        let failed = Progress::Failed {
            wrote_disk: s.wrote_disk,
        };
        save(cfg, failed, s.wrote_disk, false);
        return Reply::Status(failed);
    }
    Reply::Status(s.progress)
}

fn start(cfg: &Config, sys: &dyn Sys, disk: &str) -> Reply {
    // Hold the lock while deciding, so two helpers can't both start.
    let lock = match open_lock(cfg) {
        Ok(f) => f,
        Err(e) => return Reply::Error(format!("Can't get ready: {e}.")),
    };
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Reply::Busy,
        Err(fs::TryLockError::Error(e)) => return Reply::Error(format!("Can't get ready: {e}.")),
    }
    let ready = prepare(cfg, sys, disk);
    // Unlock, not just close: a child another thread is starting right now
    // may share the open file for a moment.
    let _ = lock.unlock();
    if let Err(reply) = ready {
        return reply;
    }
    launch(cfg)
}

/// Check the disk again and write the kickstart and the starting state.
fn prepare(cfg: &Config, sys: &dyn Sys, disk: &str) -> Result<(), Reply> {
    if let Some(s) = load(cfg)
        && ((s.running && now().saturating_sub(s.at) < START_GRACE.as_secs())
            || s.progress == Progress::Done)
    {
        return Err(Reply::Busy);
    }
    // A try that wrote to the disk leaves mounts and installer state
    // behind: only a restart makes another one possible.
    if load(cfg).is_some_and(|s| s.wrote_disk) {
        return Err(Reply::Error(
            "Restart before installing again: the disk was changed.".into(),
        ));
    }
    // Is it still there, and still not the one we run from?
    let disks = disks_now(sys, cfg).map_err(Reply::Error)?;
    if !disks.iter().any(|d| d.path == disk) {
        return Err(Reply::Error("That disk isn't there any more.".into()));
    }
    let (keyboard, lang) = live_settings(sys);
    let ks = kickstart_for(disk, keyboard, lang)
        .map_err(|e| Reply::Error(format!("Can't install there: {e}.")))?;
    write_kickstart(cfg, &ks).map_err(|e| Reply::Error(format!("Can't get ready: {e}.")))?;
    save(cfg, Progress::Step { percent: 0 }, false, true);
    Ok(())
}

fn launch(cfg: &Config) -> Reply {
    match &cfg.launch {
        Launch::Thread => {
            let c = cfg.clone();
            std::thread::spawn(move || supervise(&c));
        }
        Launch::Detached(argv) => {
            let spawned = argv.split_first().map(|(p, a)| {
                Command::new(p)
                    .args(a)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit())
                    .process_group(0)
                    .spawn()
            });
            match spawned {
                Some(Ok(mut child)) => {
                    // Reap it when it ends (systemd-run returns at once).
                    std::thread::spawn(move || child.wait());
                }
                Some(Err(e)) => {
                    save(cfg, Progress::Failed { wrote_disk: false }, false, false);
                    return Reply::Error(format!("Can't start the install: {e}."));
                }
                None => {
                    save(cfg, Progress::Failed { wrote_disk: false }, false, false);
                    return Reply::Error("Can't start the install.".into());
                }
            }
        }
    }
    Reply::Started
}

/// `/tmp/safyre-install`, made ours: anything else at that path (a link,
/// a file, someone else's folder or one others may write in) is moved
/// aside first, and the folder is checked again once made. An error
/// means no log files are written at all (the journal still gets it all).
fn log_dir(cfg: &Config) -> std::io::Result<()> {
    let dir = &cfg.log_dir;
    let uid = rustix::process::geteuid().as_raw();
    match fs::symlink_metadata(dir) {
        Ok(m) if usable_log_dir(&m, uid) => {}
        // Renames the link itself, never what it points at.
        Ok(_) => fs::rename(dir, dir.with_extension(format!("old-{}", now())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    match fs::DirBuilder::new().mode(0o755).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    // Someone may have put something there since we looked.
    if !usable_log_dir(&fs::symlink_metadata(dir)?, uid) {
        return Err(std::io::Error::other("the log folder isn't ours"));
    }
    Ok(())
}

/// A folder root may write the logs into: a real folder (not a link),
/// owned by `uid`, that nobody else can write to.
fn usable_log_dir(m: &fs::Metadata, uid: u32) -> bool {
    m.file_type().is_dir() && m.uid() == uid && m.permissions().mode() & 0o022 == 0
}

/// A new file `name` in the checked log folder, readable by everyone.
/// Made with O_EXCL, which never follows a link.
fn log_file(cfg: &Config, name: &std::ffi::OsStr) -> std::io::Result<File> {
    let path = cfg.log_dir.join(name);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(path)?;
    f.set_permissions(fs::Permissions::from_mode(0o644))?;
    Ok(f)
}

fn kill_group(pid: rustix::process::Pid, sig: rustix::process::Signal) {
    let _ = rustix::process::kill_process_group(pid, sig);
}

/// Run Anaconda on the kickstart `Start` wrote, to its end, keeping the
/// state file up to date; returns how it ended. Holds the lock throughout.
/// `None`: refused, nothing run: another install is going, or there is
/// no fresh, untaken start from [`handle`] (run by hand, or again).
pub fn supervise(cfg: &Config) -> Option<Progress> {
    let lock = open_lock(cfg).ok()?;
    // A helper answering Status holds the lock for a moment: wait a little.
    let began = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if began.elapsed() < Duration::from_secs(3) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                eprintln!("safyre-install-helper: an install is already going");
                return None;
            }
        }
    }
    let fresh = load(cfg).is_some_and(|s| {
        s.running
            && !s.claimed
            && s.progress == (Progress::Step { percent: 0 })
            && now().saturating_sub(s.at) < START_GRACE.as_secs()
    });
    if !fresh || !cfg.ks_path().is_file() {
        eprintln!("safyre-install-helper: no install was asked for");
        let _ = lock.unlock();
        return None;
    }
    save_claimed(cfg, Progress::Step { percent: 0 }, false, true);
    let end = run_anaconda(cfg);
    // Used up: it is never run a second time.
    let _ = fs::remove_file(cfg.ks_path());
    let _ = lock.unlock();
    Some(end)
}

fn run_anaconda(cfg: &Config) -> Progress {
    let failed = |wrote_disk| Progress::Failed { wrote_disk };
    let logs = match log_dir(cfg) {
        Ok(()) => true,
        Err(e) => {
            eprintln!(
                "safyre-install-helper: no log folder at {}: {e}; logging to the journal only",
                cfg.log_dir.display()
            );
            false
        }
    };
    let mut log = logs
        .then(|| log_file(cfg, std::ffi::OsStr::new("anaconda.log")).ok())
        .flatten();
    let mut journal = cfg
        .journal
        .then(|| {
            Command::new("systemd-cat")
                .args(["-t", JOURNAL_TAG])
                .stdin(Stdio::piped())
                .spawn()
                .ok()
        })
        .flatten();
    let mut say = |line: &str| {
        if let Some(f) = &mut log {
            let _ = writeln!(f, "{line}");
        }
        if let Some(j) = journal.as_mut().and_then(|j| j.stdin.as_mut()) {
            let _ = writeln!(j, "{line}");
        }
    };

    if let Some(c) = cfg.cleanup.as_ref().filter(|c| c.exists()) {
        let _ = Command::new(c)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![cfg.shim_dir.clone()];
    paths.extend(std::env::split_paths(&path));
    let path = std::env::join_paths(paths).unwrap_or_default();
    let Some((program, args)) = cfg.anaconda.split_first() else {
        save_claimed(cfg, failed(false), false, false);
        return failed(false);
    };
    let spawned = Command::new(program)
        .args(args)
        .arg(cfg.ks_path())
        .env("PATH", path)
        .envs(cfg.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            say(&format!("safyre-install: can't run {program}: {e}"));
            save_claimed(cfg, failed(false), false, false);
            return failed(false);
        }
    };
    let pid = rustix::process::Pid::from_child(&child);

    let (tx, rx) = mpsc::channel::<String>();
    let pipe = |r: Box<dyn std::io::Read + Send>, tx: mpsc::Sender<String>| {
        std::thread::spawn(move || {
            for line in BufReader::new(r).split(b'\n') {
                let Ok(line) = line else { break };
                if tx
                    .send(String::from_utf8_lossy(&line).into_owned())
                    .is_err()
                {
                    break;
                }
            }
        });
    };
    if let Some(o) = child.stdout.take() {
        pipe(Box::new(o), tx.clone());
    }
    if let Some(e) = child.stderr.take() {
        pipe(Box::new(e), tx.clone());
    }
    drop(tx);

    let mut st = ProgressState::default();
    let mut gave_up: Option<Instant> = None;
    let mut killed = false;
    let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                say(&line);
                if let Some(p) = parse_anaconda_line(&line, &mut st) {
                    // Done only once its exit status says so (below).
                    let shown = if p == Progress::Done {
                        Progress::Step { percent: 99 }
                    } else {
                        p
                    };
                    save_claimed(cfg, shown, st.wrote_disk(), true);
                    if matches!(p, Progress::Failed { .. }) && gave_up.is_none() {
                        // It would sleep 180 s now; it has nothing more to say.
                        kill_group(pid, rustix::process::Signal::TERM);
                        gave_up = Some(Instant::now());
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) if exited.is_some() => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if exited.is_none()
            && let Ok(Some(s)) = child.try_wait()
        {
            exited = Some((s, Instant::now()));
        }
        // Something it left behind may hold the pipe: don't wait on it.
        if exited.is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(2)) {
            break;
        }
        if !killed && gave_up.is_some_and(|at| at.elapsed() > cfg.term_grace) {
            kill_group(pid, rustix::process::Signal::KILL);
            killed = true;
        }
    }
    while let Ok(line) = rx.try_recv() {
        say(&line);
        parse_anaconda_line(&line, &mut st);
    }
    let code = exited.map(|(s, _)| s);
    let end = match (st.current(), code) {
        (Some(Progress::Done), Some(s)) if s.success() => Progress::Done,
        _ => failed(st.wrote_disk()),
    };
    say(&format!(
        "safyre-install: Anaconda ended ({}); install {}",
        code.map_or("unknown".into(), |s| s.to_string()),
        if end == Progress::Done {
            "done"
        } else {
            "failed"
        }
    ));
    for f in &cfg.copy_logs {
        if let Some(name) = f.file_name() {
            // Its own anaconda.log is the detailed one; ours holds what it printed.
            let name = if name == "anaconda.log" {
                std::ffi::OsStr::new("anaconda-full.log")
            } else {
                name
            };
            if !logs {
                continue;
            }
            if let (Ok(mut from), Ok(mut to)) = (File::open(f), log_file(cfg, name)) {
                let _ = std::io::copy(&mut from, &mut to);
            }
        }
    }
    drop(say);
    if let Some(mut j) = journal {
        drop(j.stdin.take());
        let _ = j.wait();
    }
    save_claimed(cfg, end, st.wrote_disk(), false);
    end
}

/// The disk to install to without asking: only on the live system
/// (`live_dir` exists), when the kernel command line says
/// `safyre.autoinstall=<disk>` and that is the one and only eligible disk.
pub fn autoinstall_disk(cmdline: &str, live_dir: bool, disks: &[Disk]) -> Option<String> {
    let want = cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("safyre.autoinstall="))?;
    match disks {
        [only] if live_dir && only.path == want => Some(only.path.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    const SIZES: &str = include_str!("../../tests/fixtures/lsblk-sizes.json");
    const USB: &str = include_str!("../../tests/fixtures/lsblk-usb-boot.json");
    const LOCALE: &str =
        "   System Locale: LANG=en_GB.UTF-8\n       VC Keymap: uk\n      X11 Layout: gb\n";

    fn lsblk_cmd() -> String {
        format!("lsblk -J -b -o {LSBLK_COLUMNS}")
    }

    fn fixture(name: &str) -> String {
        format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    /// A shim like the real one, whose "real systemctl" is `echo`.
    fn shim(dir: &Path) -> PathBuf {
        let real = include_str!("../../data/install/systemctl");
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let p = bin.join("systemctl");
        fs::write(
            &p,
            real.replace("exec /usr/bin/systemctl", "exec echo passed")
                .replace("logger ", "true "),
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn state(tmp: &Path, env: &[(&str, &str)]) -> HelperState {
        let anaconda_tmp = tmp.join("anaconda-tmp");
        fs::create_dir_all(&anaconda_tmp).unwrap();
        let mut env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        env.push(("ANACONDA_PRODUCTNAME".into(), PRODUCT_NAME.into()));
        env.push((
            "FAKE_TMP".into(),
            anaconda_tmp.to_string_lossy().into_owned(),
        ));
        HelperState {
            cfg: Config {
                dir: tmp.join("run"),
                log_dir: tmp.join("log"),
                anaconda: vec![
                    format!("{}/tests/fake-anaconda.sh", env!("CARGO_MANIFEST_DIR")),
                    "--cmdline".into(),
                    "--kickstart".into(),
                ],
                env,
                shim_dir: shim(tmp),
                copy_logs: ["anaconda.log", "storage.log", "packaging.log"]
                    .iter()
                    .map(|f| anaconda_tmp.join(f))
                    .collect(),
                journal: false,
                cleanup: None,
                lsblk_file: None,
                restart: strings(&["systemctl", "reboot"]),
                term_grace: Duration::from_secs(5),
                launch: Launch::Thread,
            },
        }
    }

    fn sys_with(lsblk: &str) -> FakeSys {
        let sys = FakeSys::new();
        sys.answer(&lsblk_cmd(), lsblk);
        sys.answer("localectl status --no-pager", LOCALE);
        sys.file("/etc/locale.conf", "LANG=\"en_GB.UTF-8\"\n");
        sys
    }

    /// Ask for the status until `done` says so (or 20 s pass).
    fn wait_for(st: &mut HelperState, sys: &FakeSys, done: impl Fn(&Reply) -> bool) -> Reply {
        let start = Instant::now();
        loop {
            let r = handle(Request::Status, st, sys);
            if done(&r) || start.elapsed() > Duration::from_secs(20) {
                return r;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn finished(r: &Reply) -> bool {
        matches!(
            r,
            Reply::Status(Progress::Done) | Reply::Status(Progress::Failed { .. })
        )
    }

    /// The supervisor has written its last state.
    fn settled(st: &HelperState) {
        let start = Instant::now();
        while load(&st.cfg).is_some_and(|s| s.running) && start.elapsed() < Duration::from_secs(20)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn start_rechecks_disk_still_eligible() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[]);
        // Picked /dev/vdb, then it was unplugged: lsblk no longer has it.
        let gone = SIZES
            .replace("/dev/vdb", "/dev/vdx")
            .replace("20000000000", "1");
        let sys = sys_with(&gone);
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            &mut st,
            &sys,
        );
        assert!(matches!(r, Reply::Error(_)), "{r:?}");
        assert!(!st.cfg.ks_path().exists());
        assert_eq!(handle(Request::Status, &mut st, &sys), Reply::Idle);
        assert!(sys.ran().contains(&lsblk_cmd()));

        // The disk we booted from (told by findmnt) is never started on.
        let idle = USB.replace("\"/run/initramfs/live\"", "null");
        let sys = sys_with(&idle);
        sys.answer("findmnt -n -o SOURCE /run/initramfs/live", "/dev/sda1\n");
        sys.answer("lsblk -n -s -o PATH /dev/sda1", "/dev/sda1\n`-/dev/sda\n");
        let r = handle(
            Request::Start {
                disk: "/dev/sda".into(),
            },
            &mut st,
            &sys,
        );
        assert!(matches!(r, Reply::Error(_)), "{r:?}");
        assert!(!st.cfg.ks_path().exists());
        assert_eq!(
            handle(Request::List, &mut st, &sys),
            Reply::Disks(super::super::eligible_disks(&idle, &["/dev/sda".into()]))
        );
    }

    #[test]
    fn boot_devices_follow_down_to_the_disk() {
        let sys = FakeSys::new();
        sys.answer("findmnt -n -o SOURCE /run/initramfs/live", "/dev/sr0\n");
        sys.answer("lsblk -n -s -o PATH /dev/sr0", "/dev/sr0\n");
        sys.answer(
            "findmnt -n -o SOURCE /run/initramfs/overlayfs",
            "/dev/mapper/live-rw\n",
        );
        sys.answer(
            "lsblk -n -s -o PATH /dev/mapper/live-rw",
            "/dev/mapper/live-rw\n`-/dev/sdb3\n  `-/dev/sdb\n",
        );
        assert_eq!(
            boot_devices(&sys),
            ["/dev/mapper/live-rw", "/dev/sdb", "/dev/sdb3", "/dev/sr0"]
        );
        assert!(boot_devices(&FakeSys::new()).is_empty());
    }

    #[test]
    fn second_start_while_running_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-ok.log");
        let mut st = state(
            tmp.path(),
            &[
                ("FAKE_LOG", &log),
                ("FAKE_STOP", "Installing software 38%"),
                ("FAKE_STOP_SECS", "2"),
            ],
        );
        let sys = sys_with(SIZES);
        let start = Request::Start {
            disk: "/dev/vdb".into(),
        };
        assert_eq!(handle(start.clone(), &mut st, &sys), Reply::Started);
        assert_eq!(handle(start.clone(), &mut st, &sys), Reply::Busy);
        let r = wait_for(&mut st, &sys, |r| {
            *r == Reply::Status(Progress::Step { percent: 41 })
        });
        assert_eq!(r, Reply::Status(Progress::Step { percent: 41 }));
        assert_eq!(handle(start.clone(), &mut st, &sys), Reply::Busy);
        assert_eq!(handle(Request::Restart, &mut st, &sys), Reply::Busy);
        assert_eq!(
            wait_for(&mut st, &sys, finished),
            Reply::Status(Progress::Done)
        );
        settled(&st);
        // Installed: no second install.
        assert_eq!(handle(start, &mut st, &sys), Reply::Busy);
    }

    #[test]
    fn status_reports_parsed_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-ok.log");
        let mut st = state(tmp.path(), &[("FAKE_LOG", &log)]);
        let sys = sys_with(SIZES);
        assert_eq!(handle(Request::Status, &mut st, &sys), Reply::Idle);
        assert_eq!(
            handle(
                Request::Start {
                    disk: "/dev/vdc".into()
                },
                &mut st,
                &sys
            ),
            Reply::Started
        );
        assert_eq!(
            wait_for(&mut st, &sys, finished),
            Reply::Status(Progress::Done)
        );
        settled(&st);
        let out = fs::read_to_string(tmp.path().join("log/anaconda.log")).unwrap();
        let first = out.lines().next().unwrap();
        assert!(first.contains("product=Safyre OS"), "{first}");
        let shim = tmp.path().join("bin/systemctl");
        assert!(
            first.contains(&format!("systemctl={}", shim.display())),
            "{first}"
        );
        assert!(
            first.contains(&format!(
                "args=--cmdline --kickstart {}",
                st.cfg.ks_path().display()
            )),
            "{first}"
        );
        assert!(first.ends_with("ks=there"), "{first}");
        assert!(out.contains("\nComplete!\n"));
        for f in ["anaconda-full.log", "storage.log", "packaging.log"] {
            let p = tmp.path().join("log").join(f);
            assert_eq!(
                fs::read_to_string(&p).unwrap().trim(),
                format!(
                    "fake {} log",
                    f.trim_end_matches(".log").trim_end_matches("-full")
                )
            );
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }
        let dir = fs::metadata(tmp.path().join("log")).unwrap();
        assert_eq!(dir.permissions().mode() & 0o777, 0o755);
        // The supervisor is gone and the lock is free again.
        assert!(!locked(&st.cfg));
        assert_eq!(
            handle(Request::Status, &mut st, &sys),
            Reply::Status(Progress::Done)
        );
    }

    #[test]
    fn late_failure_is_said_at_once_and_anaconda_stopped() {
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-fail-late.log");
        // Real Anaconda sleeps 180 s after the message, then exits 1.
        let mut st = state(
            tmp.path(),
            &[("FAKE_LOG", &log), ("FAKE_HANG", "180"), ("FAKE_EXIT", "1")],
        );
        let sys = sys_with(SIZES);
        let began = Instant::now();
        let start = Request::Start {
            disk: "/dev/vdb".into(),
        };
        assert_eq!(handle(start, &mut st, &sys), Reply::Started);
        assert_eq!(
            wait_for(&mut st, &sys, finished),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        settled(&st);
        assert!(
            began.elapsed() < Duration::from_secs(15),
            "{:?}",
            began.elapsed()
        );
        assert!(!load(&st.cfg).unwrap().running);
        assert!(!locked(&st.cfg));
    }

    #[test]
    fn failed_post_script_fails_the_install() {
        // The real output of a failed `%post --erroronfail` (a live-boot VM
        // run); whether Anaconda lingers or exits at once, the install
        // failed after the disk was written.
        for env in [
            [("FAKE_HANG", "180"), ("FAKE_EXIT", "1")],
            [("FAKE_HANG", "0"), ("FAKE_EXIT", "1")],
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let log = fixture("anaconda-fail-post.log");
            let mut st = state(tmp.path(), &[("FAKE_LOG", &log), env[0], env[1]]);
            let sys = sys_with(SIZES);
            let began = Instant::now();
            let start = Request::Start {
                disk: "/dev/vdb".into(),
            };
            assert_eq!(handle(start, &mut st, &sys), Reply::Started);
            assert_eq!(
                wait_for(&mut st, &sys, finished),
                Reply::Status(Progress::Failed { wrote_disk: true })
            );
            settled(&st);
            assert!(began.elapsed() < Duration::from_secs(15));
        }
    }

    #[test]
    fn a_failed_install_can_be_started_again() {
        // Failed before the disk was touched: a second try may run.
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-fail-early.log");
        let mut st = state(tmp.path(), &[("FAKE_LOG", &log), ("FAKE_EXIT", "1")]);
        let sys = sys_with(SIZES);
        let start = || Request::Start {
            disk: "/dev/vdb".into(),
        };
        assert_eq!(handle(start(), &mut st, &sys), Reply::Started);
        assert_eq!(
            wait_for(&mut st, &sys, finished),
            Reply::Status(Progress::Failed { wrote_disk: false })
        );
        settled(&st);
        assert!(matches!(handle(Request::List, &mut st, &sys), Reply::Disks(d) if !d.is_empty()));
        assert_eq!(handle(start(), &mut st, &sys), Reply::Started);
        assert_eq!(
            wait_for(&mut st, &sys, finished),
            Reply::Status(Progress::Failed { wrote_disk: false })
        );
        settled(&st);
    }

    /// Run one install to its failure; returns its status.
    fn fail_once(st: &mut HelperState, sys: &FakeSys, log: &str) -> Reply {
        st.cfg.env.push(("FAKE_LOG".into(), log.into()));
        st.cfg.env.push(("FAKE_EXIT".into(), "1".into()));
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            st,
            sys,
        );
        assert_eq!(r, Reply::Started);
        let r = wait_for(st, sys, finished);
        settled(st);
        r
    }

    #[test]
    fn start_refused_after_written_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[]);
        let sys = sys_with(SIZES);
        assert_eq!(
            fail_once(&mut st, &sys, &fixture("anaconda-fail-late.log")),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            &mut st,
            &sys,
        );
        assert!(matches!(r, Reply::Error(_)), "{r:?}");
        assert!(!st.cfg.ks_path().exists());
        assert_eq!(
            handle(Request::Status, &mut st, &sys),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        // Nothing was run: the supervisor finds no start to take.
        assert_eq!(supervise(&st.cfg), None);
        // Restart is still allowed.
        sys.answer("systemctl reboot", "");
        assert_eq!(handle(Request::Restart, &mut st, &sys), Reply::Started);
    }

    #[test]
    fn written_flag_survives_helper_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[]);
        let sys = sys_with(SIZES);
        assert_eq!(
            fail_once(&mut st, &sys, &fixture("anaconda-fail-post.log")),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        // A reopened drop starts a new helper on the same state folder.
        let mut again = HelperState {
            cfg: st.cfg.clone(),
        };
        assert_eq!(
            handle(Request::Status, &mut again, &sys),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            &mut again,
            &sys,
        );
        assert!(matches!(r, Reply::Error(_)), "{r:?}");
        // Whatever is written later in this boot, the flag stays set.
        save(
            &again.cfg,
            Progress::Failed { wrote_disk: false },
            false,
            false,
        );
        assert!(load(&again.cfg).unwrap().wrote_disk);
        assert_eq!(
            handle(Request::Status, &mut again, &sys),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
    }

    #[test]
    fn failure_text_honest_after_second_attempt() {
        // First try fails untouched; the second fails in the storage step,
        // having rewritten the partition table without printing
        // "Creating disklabel on" (seen in a real live boot).
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[]);
        let sys = sys_with(SIZES);
        assert_eq!(
            fail_once(&mut st, &sys, &fixture("anaconda-fail-early.log")),
            Reply::Status(Progress::Failed { wrote_disk: false })
        );
        let second = tmp.path().join("second.log");
        fs::write(
            &second,
            "Configuring storage\n\
             The exact error message is: \n\
             Partition(s) 3 on /dev/vda have been written, but we have been unable to inform the kernel of the change, probably because it/they are in use.\n",
        )
        .unwrap();
        assert_eq!(
            fail_once(&mut st, &sys, second.to_str().unwrap()),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        // And no third try in this boot.
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            &mut st,
            &sys,
        );
        assert!(matches!(r, Reply::Error(_)), "{r:?}");
    }

    #[test]
    fn exit_status_decides() {
        for (log, code, want) in [
            // Said it was done but failed after: failed.
            (
                "anaconda-ok.log",
                "1",
                Progress::Failed { wrote_disk: true },
            ),
            // Exited fine without finishing: failed, disk untouched.
            (
                "anaconda-fail-early.log",
                "0",
                Progress::Failed { wrote_disk: false },
            ),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let log = fixture(log);
            let st = state(tmp.path(), &[("FAKE_LOG", &log), ("FAKE_EXIT", code)]);
            prepared(&st.cfg);
            assert_eq!(supervise(&st.cfg), Some(want), "{log} {code}");
        }
        // Log cut before the storage step, exit 0: still failed.
        let tmp = tempfile::tempdir().unwrap();
        let cut = tmp.path().join("cut.log");
        fs::write(&cut, "Checking storage configuration...\n").unwrap();
        let st = state(tmp.path(), &[("FAKE_LOG", cut.to_str().unwrap())]);
        prepared(&st.cfg);
        assert_eq!(
            supervise(&st.cfg),
            Some(Progress::Failed { wrote_disk: false })
        );
    }

    /// What `prepare` leaves for the supervisor: a kickstart and a fresh start.
    fn prepared(cfg: &Config) {
        private_dir(&cfg.dir).unwrap();
        fs::write(cfg.ks_path(), "cmdline\n").unwrap();
        save(cfg, Progress::Step { percent: 0 }, false, true);
    }

    #[test]
    fn done_is_never_shown_before_the_exit_status() {
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-ok.log");
        // Says Complete!, then fails on its way out.
        let mut st = state(
            tmp.path(),
            &[("FAKE_LOG", &log), ("FAKE_HANG", "1"), ("FAKE_EXIT", "1")],
        );
        let sys = sys_with(SIZES);
        let start = Request::Start {
            disk: "/dev/vdb".into(),
        };
        assert_eq!(handle(start, &mut st, &sys), Reply::Started);
        let began = Instant::now();
        let last = loop {
            let r = handle(Request::Status, &mut st, &sys);
            assert_ne!(r, Reply::Status(Progress::Done));
            if matches!(r, Reply::Status(Progress::Failed { .. }))
                || began.elapsed() > Duration::from_secs(20)
            {
                break r;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(last, Reply::Status(Progress::Failed { wrote_disk: true }));
        settled(&st);
    }

    #[test]
    fn supervise_needs_a_fresh_start_and_runs_once() {
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-ok.log");
        let st = state(tmp.path(), &[("FAKE_LOG", &log)]);
        // Nothing prepared (`--supervise` run by hand): refused, nothing run.
        private_dir(&st.cfg.dir).unwrap();
        fs::write(st.cfg.ks_path(), "cmdline\n").unwrap();
        assert_eq!(supervise(&st.cfg), None);
        assert!(load(&st.cfg).is_none());
        assert!(!st.cfg.log_dir.join("anaconda.log").exists());
        // A start prepared long ago: refused too.
        let old = Saved {
            progress: Progress::Step { percent: 0 },
            wrote_disk: false,
            running: true,
            at: now() - 120,
            claimed: false,
        };
        fs::write(st.cfg.state_path(), serde_json::to_string(&old).unwrap()).unwrap();
        assert_eq!(supervise(&st.cfg), None);
        // Prepared: runs, and the kickstart is used up.
        prepared(&st.cfg);
        assert_eq!(supervise(&st.cfg), Some(Progress::Done));
        assert!(!st.cfg.ks_path().exists());
        // Run again with the same state: refused.
        fs::write(st.cfg.ks_path(), "cmdline\n").unwrap();
        assert_eq!(supervise(&st.cfg), None);
        assert_eq!(load(&st.cfg).unwrap().progress, Progress::Done);
    }

    #[test]
    fn supervise_while_one_runs_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let st = state(tmp.path(), &[]);
        prepared(&st.cfg);
        let held = open_lock(&st.cfg).unwrap();
        held.lock().unwrap();
        let began = Instant::now();
        assert_eq!(supervise(&st.cfg), None);
        assert!(began.elapsed() < Duration::from_secs(10));
        held.unlock().unwrap();
        // Its state is left alone.
        assert_eq!(
            load(&st.cfg).unwrap().progress,
            Progress::Step { percent: 0 }
        );
    }

    #[test]
    fn log_dir_that_is_a_link_is_not_written_through() {
        let tmp = tempfile::tempdir().unwrap();
        let log = fixture("anaconda-ok.log");
        let mut st = state(tmp.path(), &[("FAKE_LOG", &log)]);
        let target = tmp.path().join("target");
        fs::create_dir(&target).unwrap();
        // The log folder sits in a folder we can't change, and is a link.
        let parent = tmp.path().join("locked");
        fs::create_dir(&parent).unwrap();
        st.cfg.log_dir = parent.join("safyre-install");
        std::os::unix::fs::symlink(&target, &st.cfg.log_dir).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
        prepared(&st.cfg);
        let end = supervise(&st.cfg);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        // The install still runs; no file was written through the link.
        assert_eq!(end, Some(Progress::Done));
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);

        // A link in a folder we can change: moved aside, a real folder made.
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[("FAKE_LOG", &log)]);
        let target = tmp.path().join("target");
        fs::create_dir(&target).unwrap();
        st.cfg.log_dir = tmp.path().join("safyre-install");
        std::os::unix::fs::symlink(&target, &st.cfg.log_dir).unwrap();
        prepared(&st.cfg);
        assert_eq!(supervise(&st.cfg), Some(Progress::Done));
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        let m = fs::symlink_metadata(&st.cfg.log_dir).unwrap();
        assert!(m.is_dir());
        assert!(st.cfg.log_dir.join("anaconda.log").exists());
    }

    #[test]
    fn only_our_own_closed_folder_takes_logs() {
        let tmp = tempfile::tempdir().unwrap();
        let me = rustix::process::geteuid().as_raw();
        let dir = tmp.path().join("d");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let m = fs::symlink_metadata(&dir).unwrap();
        assert!(usable_log_dir(&m, me));
        // Someone else's.
        assert!(!usable_log_dir(&m, me + 1));
        // Others may write in it.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(!usable_log_dir(&fs::symlink_metadata(&dir).unwrap(), me));
        // A link to our own folder.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let link = tmp.path().join("l");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!usable_log_dir(&fs::symlink_metadata(&link).unwrap(), me));
    }

    #[test]
    fn stale_running_state_is_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[]);
        fs::create_dir_all(&st.cfg.dir).unwrap();
        let s = Saved {
            progress: Progress::Step { percent: 50 },
            wrote_disk: true,
            running: true,
            at: now() - 120,
            claimed: true,
        };
        fs::write(st.cfg.state_path(), serde_json::to_string(&s).unwrap()).unwrap();
        let sys = sys_with(SIZES);
        assert_eq!(
            handle(Request::Status, &mut st, &sys),
            Reply::Status(Progress::Failed { wrote_disk: true })
        );
        // It had written to the disk: no second try in this boot.
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            &mut st,
            &sys,
        );
        assert!(matches!(r, Reply::Error(_)), "{r:?}");
        // One that had not may be tried again.
        let s = Saved {
            wrote_disk: false,
            ..s
        };
        fs::write(st.cfg.state_path(), serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(
            handle(Request::Status, &mut st, &sys),
            Reply::Status(Progress::Failed { wrote_disk: false })
        );
        let log = fixture("anaconda-ok.log");
        st.cfg.env.push(("FAKE_LOG".into(), log));
        assert_eq!(
            handle(
                Request::Start {
                    disk: "/dev/vdb".into()
                },
                &mut st,
                &sys
            ),
            Reply::Started
        );
        assert_eq!(
            wait_for(&mut st, &sys, finished),
            Reply::Status(Progress::Done)
        );
        settled(&st);
    }

    #[test]
    fn kickstart_written_0600_root() {
        let tmp = tempfile::tempdir().unwrap();
        // Anaconda takes a while: the kickstart is used up when it ends.
        let mut st = state(tmp.path(), &[("FAKE_HANG", "2")]);
        // A file someone left there is replaced, not reused.
        fs::create_dir_all(&st.cfg.dir).unwrap();
        fs::write(st.cfg.ks_path(), "old").unwrap();
        fs::set_permissions(st.cfg.ks_path(), fs::Permissions::from_mode(0o666)).unwrap();
        let sys = sys_with(SIZES);
        let r = handle(
            Request::Start {
                disk: "/dev/vdb".into(),
            },
            &mut st,
            &sys,
        );
        assert_eq!(r, Reply::Started);
        let ks = st.cfg.ks_path();
        let m = fs::metadata(&ks).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
        // Owned by whoever runs the helper: root, as pkexec runs it.
        assert_eq!(m.uid(), rustix::process::geteuid().as_raw());
        let dir = fs::metadata(&st.cfg.dir).unwrap();
        assert_eq!(dir.permissions().mode() & 0o777, 0o700);
        let text = fs::read_to_string(&ks).unwrap();
        assert!(text.contains("\nignoredisk --only-use=vdb\n"));
        assert!(text.contains("\nkeyboard --vckeymap=uk --xlayouts=gb\n"));
        assert!(text.contains("\nlang en_GB.UTF-8\n"));
        wait_for(&mut st, &sys, finished);
        settled(&st);
    }

    #[test]
    fn unusable_live_values_fall_back() {
        let bad = Keyboard {
            vc_keymap: "us\n%post".into(),
            x_layouts: "us".into(),
            x_variant: String::new(),
        };
        let ks = kickstart_for("/dev/vda", bad, "C.UTF-8".into()).unwrap();
        assert!(ks.contains("\nlang en_US.UTF-8\n"));
        assert!(ks.contains("\nkeyboard --vckeymap=us --xlayouts=us\n"));
        assert!(!ks.contains("%post\n%post"));
        let ks = kickstart_for("/dev/vda", us(), "POSIX".into()).unwrap();
        assert!(ks.contains("\nlang en_US.UTF-8\n"));
        // No console keymap: the first X layout.
        let kb = Keyboard {
            vc_keymap: String::new(),
            x_layouts: "de,us".into(),
            ..us()
        };
        let ks = kickstart_for("/dev/vda", kb, "de_DE.UTF-8".into()).unwrap();
        assert!(ks.contains("\nkeyboard --vckeymap=de --xlayouts=de,us\n"));
        // A bad disk is never papered over.
        assert!(kickstart_for("/dev/vda\nx", us(), "en_US.UTF-8".into()).is_err());
    }

    #[test]
    fn live_settings_read_localectl_and_locale_conf() {
        let sys = FakeSys::new();
        sys.answer(
            "localectl status --no-pager",
            "   System Locale: LANG=C.UTF-8\n       VC Keymap: n/a\n      X11 Layout: us\n     X11 Variant: intl\n",
        );
        let (kb, lang) = live_settings(&sys);
        assert_eq!(kb.vc_keymap, "");
        assert_eq!(kb.x_layouts, "us");
        assert_eq!(kb.x_variant, "intl");
        assert_eq!(lang, "C.UTF-8");
        sys.file("/etc/locale.conf", "LANG=fr_FR.UTF-8\n");
        assert_eq!(live_settings(&sys).1, "fr_FR.UTF-8");
    }

    #[test]
    fn anaconda_saves_no_logs_or_kickstarts_on_the_installed_system() {
        // Its log copy (/var/log/anaconda, /root/original-ks.cfg) runs after
        // %post, so the post script can't remove it: tell Anaconda not to.
        assert_eq!(
            Config::production().anaconda,
            strings(&["anaconda", "--cmdline", "--nosave=all", "--kickstart"])
        );
    }

    #[test]
    fn odd_live_xkb_options_keep_the_layout() {
        let sys = FakeSys::new();
        sys.answer(
            "localectl status --no-pager",
            "       VC Keymap: de\n      X11 Layout: de\n     X11 Options: grp:alt shift'x\n",
        );
        let (kb, _) = live_settings(&sys);
        let ks = kickstart_for("/dev/vda", kb, "de_DE.UTF-8".into()).unwrap();
        assert!(
            ks.contains("\nkeyboard --vckeymap=de --xlayouts=de\n"),
            "{ks}"
        );
    }

    #[test]
    fn restart_reboots_when_nothing_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut st = state(tmp.path(), &[]);
        let sys = sys_with(SIZES);
        sys.answer("systemctl reboot", "");
        assert_eq!(handle(Request::Restart, &mut st, &sys), Reply::Started);
        assert!(sys.ran().contains(&"systemctl reboot".to_string()));
    }

    #[test]
    fn shim_refuses_reboot_and_passes_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let shim = shim(tmp.path()).join("systemctl");
        for verb in ["reboot", "poweroff", "halt", "kexec"] {
            let out = Command::new(&shim)
                .args(["--no-wall", verb])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{verb}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("refused"));
        }
        let out = Command::new(&shim)
            .args(["start", "chronyd"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "passed start chronyd\n"
        );
    }

    fn disk(path: &str) -> Disk {
        Disk {
            path: path.into(),
            label: "QEMU disk · 34 GB".into(),
            bytes: 34_359_738_368,
        }
    }

    #[test]
    fn autoinstall_ignored_without_live_dir() {
        let cmd = "BOOT_IMAGE=/vmlinuz quiet safyre.autoinstall=/dev/vda";
        assert_eq!(autoinstall_disk(cmd, false, &[disk("/dev/vda")]), None);
        assert_eq!(
            autoinstall_disk(cmd, true, &[disk("/dev/vda")]),
            Some("/dev/vda".into())
        );
    }

    #[test]
    fn autoinstall_ignored_when_two_disks() {
        let cmd = "quiet safyre.autoinstall=/dev/vda";
        let two = [disk("/dev/vda"), disk("/dev/vdb")];
        assert_eq!(autoinstall_disk(cmd, true, &two), None);
        // Nor when the one disk isn't the one named, or none is named.
        assert_eq!(autoinstall_disk(cmd, true, &[disk("/dev/vdb")]), None);
        assert_eq!(autoinstall_disk("quiet", true, &[disk("/dev/vda")]), None);
        assert_eq!(autoinstall_disk(cmd, true, &[]), None);
    }
}
