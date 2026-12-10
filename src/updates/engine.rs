//! The update engine behind `safyre-updates`: looks for updates, downloads
//! them, updates the system and apps, and keeps the shared status file
//! honest. The daily run only downloads; "Update now" (`apply`) installs
//! system packages live through PackageKit and updates apps. Everything
//! goes through `Sys`.

use std::time::Duration;

use super::{
    Busy, Pkg, Status, Supply, count_text, load, parse_flatpak, parse_percent, parse_pkcon,
    power_ok, save,
};
use crate::pages::bus;
use crate::sys::{Failure, Sys};

const PK: &str = "org.freedesktop.PackageKit";
const PK_PATH: &str = "/org/freedesktop/PackageKit";
const PK_OFFLINE: &str = "org.freedesktop.PackageKit.Offline";
const COLUMNS: &str = "--columns=name,application,version,branch";
const COPR: &str = "https://download.copr.fedorainfracloud.org/results";
const REFRESH_TIME: Duration = Duration::from_secs(30 * 60);
const WORK_TIME: Duration = Duration::from_secs(6 * 3600);

/// How the engine was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The timer: quiet, polite about power and network, may send a notice.
    Daily,
    /// "Check now": look and download.
    Check,
    /// "Update now": update the apps and get the system ready.
    Apply,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "daily" => Some(Mode::Daily),
            "check" => Some(Mode::Check),
            "apply" => Some(Mode::Apply),
            _ => None,
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Not the time (low battery, no network); nothing was touched.
    Skipped(&'static str),
    /// Finished; the notice to show, if there is something new to say.
    Done { notice: Option<String> },
    /// One plain sentence, also saved in the status for the page.
    Failed(String),
}

/// `pkcon` exits 5 when nothing is pending, so a "failure" that printed
/// `Results:` is not one. `lines` is everything it printed.
pub fn pkcon_result(out: Result<String, Failure>, lines: &str) -> Result<String, Failure> {
    match out {
        Err(_) if lines.contains("Results:") => Ok(lines.to_string()),
        other => other,
    }
}

/// What a failed command was complaining about, out of everything it
/// printed: the last `Fatal error:`/`Error:`/`error:` line (prefix cut), else
/// the last line with anything in it. (`pkcon -p` and `flatpak` print
/// progress before the error, so the first line is no use.)
fn complaint(lines: &str) -> Option<String> {
    let trimmed = || lines.lines().map(str::trim).filter(|l| !l.is_empty());
    let said = trimmed()
        .filter_map(|l| {
            ["Fatal error:", "Error:", "error:"]
                .iter()
                .find_map(|p| l.strip_prefix(p))
        })
        .next_back()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .or_else(|| trimmed().next_back())?;
    Some(said.chars().take(160).collect())
}

/// Run a command whose lines we watch; its output on success, and
/// everything it printed either way. A failure says what the command
/// complained about (see [`complaint`]).
fn stream(
    sys: &dyn Sys,
    program: &str,
    args: &[&str],
    timeout: Duration,
    on_line: &mut dyn FnMut(&str),
) -> (Result<String, Failure>, String) {
    let mut lines = String::new();
    let out = sys.run_lines(program, args, timeout, &mut |l| {
        lines.push_str(l);
        lines.push('\n');
        on_line(l);
    });
    let out = match out {
        Err(Failure::Failed { program, said }) => Err(Failure::Failed {
            said: complaint(&lines).unwrap_or(said),
            program,
        }),
        other => other,
    };
    (out, lines)
}

/// What is waiting: (system packages, apps). `cached` reads what is already
/// known instead of asking the servers.
pub fn pending(sys: &dyn Sys, cached: bool) -> Result<(Vec<Pkg>, Vec<Pkg>), Failure> {
    let (out, lines) = stream(
        sys,
        "pkcon",
        &["-p", "-c", "-1", "get-updates"],
        REFRESH_TIME,
        &mut |_| {},
    );
    let system = parse_pkcon(&pkcon_result(out, &lines)?);
    let list = |installation: &str| {
        let mut args = vec!["remote-ls", installation, "--updates"];
        if cached {
            args.push("--cached");
        }
        args.push(COLUMNS);
        let out = if cached {
            sys.run("flatpak", &args)
        } else {
            // Asks the servers: can be slow, so wait as long as a refresh.
            stream(sys, "flatpak", &args, REFRESH_TIME, &mut |_| {}).0
        };
        out.map(|t| parse_flatpak(&t))
    };
    // Flatpak is only recommended: without it there are no apps.
    let mut apps = match list("--system") {
        Err(Failure::Missing(_)) => Vec::new(),
        other => other?,
    };
    apps.extend(list("--user").unwrap_or_default());
    apps.sort_by_key(|p| p.name.to_lowercase());
    Ok((system, apps))
}

/// PackageKit holds a downloaded system update for the next restart.
pub fn system_prepared(sys: &dyn Sys) -> bool {
    bus::props(sys, PK, PK_PATH, PK_OFFLINE, &["UpdatePrepared"])
        .is_ok_and(|v| v.first().and_then(|b| b.as_bool()) == Some(true))
}

/// Every power supply the kernel lists (none on some desktops).
pub fn supplies(sys: &dyn Sys) -> Vec<Supply> {
    let dir = std::path::Path::new("/sys/class/power_supply");
    let mut out = Vec::new();
    for p in sys.list(dir).unwrap_or_default() {
        let text = |f: &str| sys.read(&p.join(f)).ok().map(|t| t.trim().to_string());
        let Some(kind) = text("type") else { continue };
        // A wireless mouse or headset isn't this computer's power.
        if text("scope").as_deref() == Some("Device") {
            continue;
        }
        out.push(Supply {
            kind,
            online: text("online").map(|t| t == "1"),
            capacity: text("capacity").and_then(|t| t.parse().ok()),
        });
    }
    out
}

/// `key` in os-release text, without quotes.
fn os_release(text: &str, key: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().trim_matches('"').to_string())
}

/// The next Fedora release, if Safyre has built for it (and on the Mac,
/// Asahi has its release package). PackageKit's dnf5 backend can't say, so
/// we look: the owner decides when it shows by adding the COPR chroot.
/// Any trouble just means `None`.
pub fn release_after(sys: &dyn Sys) -> Option<u32> {
    let text = sys.read("/etc/os-release".as_ref()).ok()?;
    let n = os_release(&text, "VERSION_ID")?.parse::<u32>().ok()? + 1;
    let arch = sys.run("uname", &["-m"]).ok()?;
    let arch = arch.trim();
    let mut repos = vec!["safyre/safyre"];
    if os_release(&text, "ID").as_deref() == Some("fedora-asahi-remix") {
        repos.push("@asahi/fedora-remix-branding");
    }
    repos
        .iter()
        .all(|r| {
            let url = format!("{COPR}/{r}/fedora-{n}-{arch}/repodata/repomd.xml");
            sys.run("curl", &["-fsSIL", "--max-time", "15", &url])
                .is_ok()
        })
        .then_some(n)
}

/// Is `pid` still running?
pub fn alive(sys: &dyn Sys, pid: u32) -> bool {
    sys.is_dir(format!("/proc/{pid}").as_ref())
}

/// Note what is running, for the page.
fn set_busy(sys: &dyn Sys, st: &mut Status, busy: Busy, pid: u32) {
    st.busy = Some((busy, pid));
    let _ = save(sys, st);
}

/// Run a long step, showing its progress as `busy(percent)`.
fn with_progress(
    sys: &dyn Sys,
    st: &mut Status,
    pid: u32,
    busy: fn(Option<u8>) -> Busy,
    program: &str,
    args: &[&str],
) -> Result<(), Failure> {
    set_busy(sys, st, busy(None), pid);
    let mut last = None;
    let (out, _) = stream(sys, program, args, WORK_TIME, &mut |l| {
        if let Some(p) = parse_percent(l)
            && last != Some(p)
        {
            last = Some(p);
            set_busy(sys, st, busy(Some(p)), pid);
        }
    });
    out.map(|_| ())
}

/// The steps of a run; the first failure ends it.
fn work(sys: &dyn Sys, mode: Mode, pid: u32, st: &mut Status) -> Result<(), Failure> {
    // Daily runs say `-n` (no questions) to pkcon.
    let quiet: &[&str] = if mode == Mode::Daily { &["-n"] } else { &[] };
    fn pk<'a>(quiet: &[&'a str], tail: &[&'a str]) -> Vec<&'a str> {
        let mut v = vec!["-p"];
        v.extend_from_slice(quiet);
        v.extend_from_slice(tail);
        v
    }
    let pkcon = |tail: &[&'static str]| pk(quiet, tail);

    set_busy(sys, st, Busy::Checking, pid);
    stream(
        sys,
        "pkcon",
        // By hand, look past the cache so a build from minutes ago shows up.
        &pkcon(if mode == Mode::Daily {
            &["refresh"]
        } else {
            &["refresh", "force"]
        }),
        REFRESH_TIME,
        &mut |_| {},
    )
    .0?;
    // Asks the servers, so Flatpak's list is fresh; the re-list below doesn't.
    let (system, apps) = pending(sys, false)?;
    st.release = release_after(sys);

    if !system.is_empty() {
        // "Update now" installs live; the daily run only downloads.
        let (args, busy): (_, fn(Option<u8>) -> Busy) = if mode == Mode::Apply {
            (pkcon(&["-y", "update"]), |percent| Busy::UpdatingSystem {
                percent,
            })
        } else {
            (pkcon(&["-y", "--only-download", "update"]), |percent| {
                Busy::Downloading { percent }
            })
        };
        with_progress(sys, st, pid, busy, "pkcon", &args)?;
    }
    if !apps.is_empty() {
        if mode == Mode::Apply {
            let args = ["update", "-y", "--noninteractive"];
            with_progress(
                sys,
                st,
                pid,
                |percent| Busy::UpdatingApps { percent },
                "flatpak",
                &args,
            )?;
        } else {
            let args = ["update", "-y", "--noninteractive", "--no-deploy"];
            with_progress(
                sys,
                st,
                pid,
                |percent| Busy::Downloading { percent },
                "flatpak",
                &args,
            )?;
        }
    }

    let (system, apps) = pending(sys, true)?;
    st.system_ready = !system.is_empty() && system_prepared(sys);
    st.apps_ready = mode != Mode::Apply && !apps.is_empty();
    (st.system, st.apps) = (system, apps);
    Ok(())
}

/// Do one run. `now` is unix seconds; `pid` is ours, so the page can tell a
/// dead run from a live one.
pub fn run(sys: &dyn Sys, mode: Mode, now: u64, pid: u32) -> Outcome {
    if mode == Mode::Daily {
        if !power_ok(&supplies(sys)) {
            return Outcome::Skipped("on battery");
        }
        // `-t 120` waits up to two minutes; give it a little longer.
        let online = stream(
            sys,
            "nm-online",
            &["-q", "-t", "120"],
            Duration::from_secs(130),
            &mut |_| {},
        );
        if online.0.is_err() {
            return Outcome::Skipped("no network");
        }
    }
    let mut st = load(sys);
    let result = work(sys, mode, pid, &mut st);
    st.busy = None;
    if let Err(e) = result {
        let what = if mode == Mode::Apply {
            "update"
        } else {
            "look for updates"
        };
        let why = format!("Couldn't {what}: {}", e.sentence());
        st.error = Some(why.clone());
        let _ = save(sys, &st);
        return Outcome::Failed(why);
    }
    st.checked_at = Some(now);
    st.error = None;
    let fingerprint = st.fingerprint();
    let notice = (mode == Mode::Daily && st.ready() && st.notified.as_ref() != Some(&fingerprint))
        .then(|| count_text(st.system.len(), st.apps.len()));
    if notice.is_some() {
        st.notified = Some(fingerprint);
    }
    match save(sys, &st) {
        Ok(()) => Outcome::Done { notice },
        Err(e) => Outcome::Failed(format!("Couldn't save what was found: {e}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::{Failure, FakeSys};
    use crate::updates::load;
    use std::path::Path;

    const COLS: &str = "--columns=name,application,version,branch";
    const BUS: &str = "busctl --json=short";
    const PK: &str =
        "org.freedesktop.PackageKit /org/freedesktop/PackageKit org.freedesktop.PackageKit.Offline";
    const REPO: &str = "https://download.copr.fedorainfracloud.org/results";

    /// 2 system updates and 1 app update, on battery at 81 %, Asahi 45.
    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.file("/sys/class/power_supply/macsmc-battery/type", "Battery\n");
        sys.file("/sys/class/power_supply/macsmc-battery/capacity", "81\n");
        sys.file("/sys/class/power_supply/macsmc-ac/type", "Mains\n");
        sys.file("/sys/class/power_supply/macsmc-ac/online", "0\n");
        sys.file("/proc/77/stat", "x");
        sys.file("/etc/os-release", "ID=fedora-asahi-remix\nVERSION_ID=45\n");
        sys.answer("uname -m", "aarch64\n");
        sys.answer("nm-online -q -t 120", "");
        sys.answer("pkcon -p -n refresh", "Percentage:\t50\n");
        sys.answer("pkcon -p refresh force", "");
        sys.answer("pkcon -p -y update", "");
        sys.answer(
            "pkcon -p -c -1 get-updates",
            "Results:\nSecurity  firefox-146.0-1.fc45.aarch64 (updates)\nNormal  bash-5.3-2.fc45.aarch64 (updates)\n",
        );
        sys.answer("pkcon -p -n -y --only-download update", "Percentage:\t10\n");
        sys.answer("pkcon -p -y --only-download update", "");
        for cached in ["", "--cached "] {
            let ls = format!("flatpak remote-ls --system --updates {cached}{COLS}");
            sys.answer(&ls, "Vesktop\tdev.vencord.Vesktop\t1.5.8\tstable\n");
            sys.answer(&ls.replace("--system", "--user"), "");
        }
        sys.answer("flatpak update -y --noninteractive --no-deploy", "");
        sys.answer("flatpak update -y --noninteractive", "");
        sys.answer(
            &format!("{BUS} get-property {PK} UpdatePrepared"),
            "{\"type\":\"b\",\"data\":true}\n",
        );
        sys.answer(
            &format!("{BUS} --timeout=120 -- call {PK} Trigger s reboot"),
            "",
        );
        sys.answer("systemctl reboot", "");
        sys.answer(&format!("curl -fsSIL --max-time 15 {REPO}/safyre/safyre/fedora-46-aarch64/repodata/repomd.xml"), "");
        sys.answer(&format!("curl -fsSIL --max-time 15 {REPO}/@asahi/fedora-remix-branding/fedora-46-aarch64/repodata/repomd.xml"), "");
        sys
    }

    #[test]
    fn nothing_pending_is_not_a_failure() {
        let lines = "Results:\nThere are no updates available at this time.\n";
        let e = Failure::Failed {
            program: "pkcon".into(),
            said: "Transaction:".into(),
        };
        assert!(pkcon_result(Err(e.clone()), lines).is_ok());
        assert!(pkcon_result(Err(e), "Transaction:\tGetting updates\n").is_err());
    }

    #[test]
    fn daily_refreshes_downloads_and_asks_for_one_notice() {
        let sys = fake();
        let Outcome::Done { notice: Some(body) } = run(&sys, Mode::Daily, 1000, 77) else {
            panic!()
        };
        assert_eq!(body, "2 system updates and 1 app update");
        let ran = sys.ran();
        for c in [
            "nm-online -q -t 120",
            "pkcon -p -n refresh",
            "pkcon -p -c -1 get-updates",
            "pkcon -p -n -y --only-download update",
            "flatpak update -y --noninteractive --no-deploy",
        ] {
            assert!(ran.iter().any(|r| r == c), "{c} not run: {ran:?}");
        }
        let s = load(&sys);
        assert_eq!(
            (
                s.checked_at,
                s.system.len(),
                s.apps.len(),
                s.system_ready,
                s.apps_ready
            ),
            (Some(1000), 2, 1, true, true)
        );
        assert_eq!(s.busy, None);
        assert_eq!(s.release, Some(46));
        assert_eq!(s.notified.as_deref(), Some(s.fingerprint().as_str()));
        // Same updates tomorrow: no second notice.
        assert!(matches!(
            run(&sys, Mode::Daily, 1000 + 86400, 78),
            Outcome::Done { notice: None }
        ));
    }

    #[test]
    fn daily_skips_on_low_battery_and_without_network_check_does_not() {
        let sys = fake();
        sys.file("/sys/class/power_supply/macsmc-battery/capacity", "25\n");
        assert!(matches!(
            run(&sys, Mode::Daily, 1000, 77),
            Outcome::Skipped(_)
        ));
        assert!(!sys.ran().iter().any(|r| r.starts_with("pkcon")));
        assert!(matches!(
            run(&sys, Mode::Check, 1000, 77),
            Outcome::Done { notice: None }
        ));
        let sys = fake();
        sys.refuse("nm-online -q -t 120", "");
        assert!(matches!(
            run(&sys, Mode::Daily, 1000, 77),
            Outcome::Skipped(_)
        ));
        assert_eq!(load(&sys).error, None, "offline is not an error");
    }

    #[test]
    fn a_failed_refresh_is_one_sentence_and_no_notice() {
        let sys = fake();
        sys.refuse("pkcon -p -n refresh", "Cannot download repomd.xml");
        let Outcome::Failed(why) = run(&sys, Mode::Daily, 1000, 77) else {
            panic!()
        };
        assert_eq!(
            why,
            "Couldn't look for updates: pkcon didn't work: Cannot download repomd.xml."
        );
        let s = load(&sys);
        assert_eq!(s.error.as_deref(), Some(why.as_str()));
        assert_eq!(s.busy, None);
    }

    #[test]
    fn apply_installs_system_and_apps_live() {
        let sys = fake();
        run(&sys, Mode::Apply, 1000, 77);
        let ran = sys.ran();
        assert!(
            ran.contains(&"pkcon -p refresh force".to_string()),
            "{ran:?}"
        );
        assert!(ran.contains(&"flatpak update -y --noninteractive".to_string()));
        assert!(ran.contains(&"pkcon -p -y update".to_string()), "{ran:?}");
        assert!(!ran.iter().any(|r| r.contains("--only-download")));
        assert!(
            !ran.iter()
                .any(|r| r.contains("Trigger") || r.contains("reboot")),
            "apply never restarts"
        );
    }

    #[test]
    fn a_failed_apply_clears_busy_and_says_so() {
        let sys = fake();
        sys.refuse("flatpak update -y --noninteractive", "no space left");
        let Outcome::Failed(why) = run(&sys, Mode::Apply, 1000, 77) else {
            panic!()
        };
        assert_eq!(why, "Couldn't update: flatpak didn't work: no space left.");
        assert_eq!(load(&sys).busy, None);
    }

    #[test]
    fn updates_done_by_hand_leave_nothing_ready() {
        let sys = fake();
        sys.answer(
            "pkcon -p -c -1 get-updates",
            "Results:\nThere are no updates available at this time.\n",
        );
        for c in ["", "--cached "] {
            sys.answer(
                &format!("flatpak remote-ls --system --updates {c}{COLS}"),
                "",
            );
        }
        run(&sys, Mode::Check, 1000, 77);
        let s = load(&sys);
        assert!(s.system.is_empty() && !s.system_ready && !s.ready());
    }

    #[test]
    fn a_new_release_needs_both_repos() {
        let sys = fake();
        assert_eq!(release_after(&sys), Some(46));
        // COPR redirects every repo address; only following it tells.
        assert!(
            sys.ran()
                .iter()
                .all(|r| !r.starts_with("curl") || r.contains("-fsSIL"))
        );
        sys.refuse(&format!("curl -fsSIL --max-time 15 {REPO}/@asahi/fedora-remix-branding/fedora-46-aarch64/repodata/repomd.xml"), "404");
        assert_eq!(release_after(&sys), None);
    }

    #[test]
    fn small_readers() {
        assert_eq!(Mode::parse("apply"), Some(Mode::Apply));
        assert_eq!(Mode::parse("x"), None);
        let sys = fake();
        assert!(alive(&sys, 77) && !alive(&sys, 78));
        assert!(system_prepared(&sys));
        assert_eq!(supplies(&sys).len(), 2);
    }

    #[test]
    fn a_failure_says_the_error_not_the_progress() {
        let lines = "Transaction:\tRefreshing cache\nStatus: \tWaiting\nPercentage:\t0\n\
Percentage:\t40\nFatal error: Cannot download repomd.xml\n\n";
        assert_eq!(
            complaint(lines).as_deref(),
            Some("Cannot download repomd.xml")
        );
        assert_eq!(
            complaint("Looking for updates…\nsomething broke\n").as_deref(),
            Some("something broke")
        );
        assert_eq!(complaint("\n \n"), None);
    }

    #[test]
    fn pkcon_exiting_5_with_results_is_not_a_failure() {
        let sys = fake();
        sys.refuse(
            "pkcon -p -c -1 get-updates",
            "Results:\nThere are no updates available at this time.",
        );
        for c in ["", "--cached "] {
            sys.answer(
                &format!("flatpak remote-ls --system --updates {c}{COLS}"),
                "",
            );
        }
        assert_eq!(pending(&sys, true).unwrap().0, vec![]);
        assert!(matches!(
            run(&sys, Mode::Check, 1000, 77),
            Outcome::Done { .. }
        ));
    }

    /// A computer that remembers each status file written.
    struct Watch {
        inner: FakeSys,
        writes: std::sync::Mutex<Vec<String>>,
    }

    impl Sys for Watch {
        fn run(&self, p: &str, a: &[&str]) -> Result<String, Failure> {
            self.inner.run(p, a)
        }
        fn read(&self, p: &Path) -> std::io::Result<String> {
            self.inner.read(p)
        }
        fn write_atomic(&self, p: &Path, t: &str) -> std::io::Result<()> {
            self.writes.lock().unwrap().push(t.to_string());
            self.inner.write_atomic(p, t)
        }
        fn list(&self, d: &Path) -> std::io::Result<Vec<std::path::PathBuf>> {
            self.inner.list(d)
        }
        fn is_dir(&self, p: &Path) -> bool {
            self.inner.is_dir(p)
        }
        fn config_dir(&self) -> std::path::PathBuf {
            self.inner.config_dir()
        }
        fn runtime_dir(&self) -> Option<std::path::PathBuf> {
            self.inner.runtime_dir()
        }
        fn home(&self) -> std::path::PathBuf {
            self.inner.home()
        }
        fn converse(&self, p: &str, a: &[&str], x: &[&str]) -> Result<String, Failure> {
            self.inner.converse(p, a, x)
        }
        fn remove_file(&self, p: &Path) -> std::io::Result<()> {
            self.inner.remove_file(p)
        }
    }

    #[test]
    fn progress_is_saved_only_when_it_changes() {
        let sys = Watch {
            inner: fake(),
            writes: Default::default(),
        };
        sys.inner.answer(
            "pkcon -p -y --only-download update",
            "Percentage:\t10\nPercentage:\t10\nPercentage:\t42\n",
        );
        let mut st = Status::default();
        with_progress(
            &sys,
            &mut st,
            77,
            |percent| Busy::Downloading { percent },
            "pkcon",
            &["-p", "-y", "--only-download", "update"],
        )
        .unwrap();
        let seen: Vec<Option<u8>> = sys
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| match serde_json::from_str::<Status>(t).unwrap().busy {
                Some((Busy::Downloading { percent }, _)) => Some(percent),
                _ => None,
            })
            .collect();
        assert_eq!(seen, vec![None, Some(10), Some(42)]);
    }

    #[test]
    fn no_flatpak_means_no_apps() {
        let sys = FakeSys::new();
        sys.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
        sys.answer("uname -m", "x86_64\n");
        sys.answer("nm-online -q -t 120", "");
        sys.answer("pkcon -p -n refresh", "");
        sys.answer(
            "pkcon -p -c -1 get-updates",
            "Results:\nNormal  bash-5.3-2.fc45.x86_64 (updates)\n",
        );
        sys.answer("pkcon -p -n -y --only-download update", "");
        sys.answer(
            &format!("{BUS} get-property {PK} UpdatePrepared"),
            "{\"type\":\"b\",\"data\":true}\n",
        );
        assert!(matches!(
            run(&sys, Mode::Daily, 1000, 77),
            Outcome::Done { notice: Some(_) }
        ));
        let s = load(&sys);
        assert!(s.apps.is_empty() && s.system.len() == 1 && s.system_ready);
        assert!(!sys.ran().iter().any(|r| r.starts_with("flatpak update")));
    }

    #[test]
    fn wireless_device_batteries_are_not_this_computers_power() {
        let sys = FakeSys::new();
        sys.file("/sys/class/power_supply/hid-mouse/type", "Battery\n");
        sys.file("/sys/class/power_supply/hid-mouse/scope", "Device\n");
        sys.file("/sys/class/power_supply/hid-mouse/capacity", "5\n");
        assert!(supplies(&sys).is_empty());
        // A desktop with only a low mouse is fine; a laptop's own battery counts.
        assert!(power_ok(&supplies(&sys)));
        sys.file("/sys/class/power_supply/BAT0/type", "Battery\n");
        sys.file("/sys/class/power_supply/BAT0/scope", "System\n");
        sys.file("/sys/class/power_supply/BAT0/capacity", "10\n");
        assert_eq!(supplies(&sys).len(), 1);
        assert!(!power_ok(&supplies(&sys)));
    }

    #[test]
    fn a_different_set_gets_one_new_notice() {
        let sys = fake();
        assert!(matches!(
            run(&sys, Mode::Daily, 1000, 77),
            Outcome::Done { notice: Some(_) }
        ));
        sys.answer(
            "pkcon -p -c -1 get-updates",
            "Results:\nNormal  bash-5.3-2.fc45.aarch64 (updates)\n",
        );
        let Outcome::Done { notice: Some(body) } = run(&sys, Mode::Daily, 2000, 77) else {
            panic!("no notice for the new set")
        };
        assert_eq!(body, "1 system update and 1 app update");
        assert!(matches!(
            run(&sys, Mode::Daily, 3000, 77),
            Outcome::Done { notice: None }
        ));
    }
}
