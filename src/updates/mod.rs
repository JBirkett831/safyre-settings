//! What is waiting to be updated, and what we have said about it. Pure:
//! readers for `pkcon` and `flatpak` output, the power rule, the words
//! for the page, and the status file the engine and the page share. The
//! engine binary and the page build on this; nothing here runs a command.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sys::Sys;

pub mod engine;

/// One thing that can be updated: its name and the version it would get.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pkg {
    pub name: String,
    pub version: String,
}

/// The packages in `pkcon get-updates` output: the lines after `Results:`,
/// each `<info> <name-[epoch:]version-release.arch> (<repo>)`. Sorted by
/// name (ignoring case); the same name for another arch counts once.
pub fn parse_pkcon(text: &str) -> Vec<Pkg> {
    let Some((_, results)) = text.split_once("Results:") else {
        return Vec::new();
    };
    let mut out: Vec<Pkg> = results
        .lines()
        .filter_map(|line| {
            let t: Vec<&str> = line.split_whitespace().collect();
            let [.., nevra, repo] = t[..] else {
                return None;
            };
            if t.len() < 3 || !repo.starts_with('(') || !repo.ends_with(')') {
                return None;
            }
            let (rest, _arch) = nevra.rsplit_once('.')?;
            let (rest, release) = rest.rsplit_once('-')?;
            let (name, version) = rest.rsplit_once('-')?;
            let version = version.split_once(':').map_or(version, |(_, v)| v);
            Some(Pkg {
                name: name.into(),
                version: format!("{version}-{release}"),
            })
        })
        .collect();
    sort_pkgs(&mut out);
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// The apps in `flatpak remote-ls --updates --columns=name,application,version,branch`
/// output (tab-separated). A missing name falls back to the application id,
/// a missing version to the branch. Sorted by name (ignoring case).
pub fn parse_flatpak(text: &str) -> Vec<Pkg> {
    let mut out: Vec<Pkg> = text
        .lines()
        .filter_map(|line| {
            let col = |i: usize| line.split('\t').nth(i).map_or("", str::trim);
            let name = if col(0).is_empty() { col(1) } else { col(0) };
            let version = if col(2).is_empty() { col(3) } else { col(2) };
            (!name.is_empty()).then(|| Pkg {
                name: name.into(),
                version: version.into(),
            })
        })
        .collect();
    sort_pkgs(&mut out);
    out
}

fn sort_pkgs(pkgs: &mut [Pkg]) {
    pkgs.sort_by_key(|p| p.name.to_lowercase());
}

/// Progress out of a line: `Percentage:\t42` (pkcon) or the last `NN%` in
/// the line (flatpak). Anything over 100 isn't progress.
pub fn parse_percent(line: &str) -> Option<u8> {
    let n = if let Some(rest) = line.strip_prefix("Percentage:") {
        rest.trim().parse::<u32>().ok()?
    } else {
        let before = &line[..line.rfind('%')?];
        let digits: String = before
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        digits.parse::<u32>().ok()?
    };
    u8::try_from(n).ok().filter(|&n| n <= 100)
}

/// One entry of `/sys/class/power_supply`.
pub struct Supply {
    /// `Mains`, `USB`, `Battery`...
    pub kind: String,
    pub online: Option<bool>,
    pub capacity: Option<u8>,
}

/// Fine to update in the background: on a charger, no battery at all, or
/// a battery above 30 %.
pub fn power_ok(s: &[Supply]) -> bool {
    let plugged = s
        .iter()
        .any(|x| matches!(x.kind.as_str(), "Mains" | "USB") && x.online == Some(true));
    let mut batteries = s.iter().filter(|x| x.kind == "Battery").peekable();
    if plugged || batteries.peek().is_none() {
        return true;
    }
    batteries
        .filter_map(|b| b.capacity)
        .max()
        .is_some_and(|c| c > 30)
}

/// How long ago `then` was, for the page (unix seconds).
pub fn ago(then: u64, now: u64) -> String {
    let s = now.saturating_sub(then);
    let plural = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match s {
        0..=59 => "Just now".into(),
        60..=3599 => plural(s / 60, "minute"),
        3600..=86399 => plural(s / 3600, "hour"),
        86400..=172799 => "Yesterday".into(),
        _ => plural(s / 86400, "day"),
    }
}

/// What the engine is doing right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Busy {
    Checking,
    Downloading { percent: Option<u8> },
    UpdatingApps { percent: Option<u8> },
    UpdatingSystem { percent: Option<u8> },
}

/// What the engine last found and is doing; kept in [`status_path`] so the
/// page, the timer and the notice all see the same thing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// When the last check finished (unix seconds).
    pub checked_at: Option<u64>,
    pub system: Vec<Pkg>,
    pub apps: Vec<Pkg>,
    /// The system updates are downloaded and waiting for a restart.
    pub system_ready: bool,
    pub apps_ready: bool,
    /// A newer Fedora release, if there is one.
    pub release: Option<u32>,
    /// What is running and the process doing it.
    pub busy: Option<(Busy, u32)>,
    /// One plain sentence about why the last run failed.
    pub error: Option<String>,
    /// The fingerprint we last sent a notice for.
    pub notified: Option<String>,
}

/// `~/.local/state/safyre/updates.json`.
pub fn status_path(sys: &dyn Sys) -> PathBuf {
    sys.home().join(".local/state/safyre/updates.json")
}

/// The saved status; a missing or broken file is an empty one.
pub fn load(sys: &dyn Sys) -> Status {
    sys.read(&status_path(sys))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(sys: &dyn Sys, s: &Status) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(s).map_err(std::io::Error::other)?;
    sys.write_atomic(&status_path(sys), &text)
}

impl Status {
    /// Every `name version` (system, then apps), one per line: the same
    /// text means the same updates, so no second notice.
    pub fn fingerprint(&self) -> String {
        self.system
            .iter()
            .chain(&self.apps)
            .map(|p| format!("{} {}", p.name, p.version))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Something is pending and all of it is downloaded.
    pub fn ready(&self) -> bool {
        let pending = !self.system.is_empty() || !self.apps.is_empty();
        pending
            && (self.system.is_empty() || self.system_ready)
            && (self.apps.is_empty() || self.apps_ready)
    }
}

/// "3 system updates and 2 app updates", leaving out what is zero.
pub fn count_text(system: usize, apps: usize) -> String {
    let part = |n: usize, what: &str| format!("{n} {what} update{}", if n == 1 { "" } else { "s" });
    match (system, apps) {
        (s, 0) => part(s, "system"),
        (0, a) => part(a, "app"),
        (s, a) => format!("{} and {}", part(s, "system"), part(a, "app")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    fn pkg(name: &str, version: &str) -> Pkg {
        Pkg {
            name: name.into(),
            version: version.into(),
        }
    }

    const PKCON: &str = "Transaction:\tGetting updates\nStatus: \tFinished\nResults:\n\
Security     firefox-146.0-1.fc45.aarch64 (updates)\n\
Bug fix      bash-completion-1:2.18-2.fc45.noarch (updates)\n\
Normal       kernel-16k-7.3.5-402.asahi.fc45.aarch64 (copr:copr.fedorainfracloud.org:group_asahi:kernel)\n";

    #[test]
    fn reads_pkcon_updates() {
        assert_eq!(
            parse_pkcon(PKCON),
            vec![
                pkg("bash-completion", "2.18-2.fc45"),
                pkg("firefox", "146.0-1.fc45"),
                pkg("kernel-16k", "7.3.5-402.asahi.fc45"),
            ]
        );
        assert!(parse_pkcon("Results:\nThere are no updates available at this time.\n").is_empty());
    }

    #[test]
    fn pkcon_drops_other_arch_duplicates() {
        let t = "Results:\nNormal  glibc-2.42-1.fc45.aarch64 (updates)\nNormal  glibc-2.42-1.fc45.i686 (updates)\n";
        assert_eq!(parse_pkcon(t), vec![pkg("glibc", "2.42-1.fc45")]);
    }

    #[test]
    fn reads_flatpak_updates() {
        let t = "Vesktop\tdev.vencord.Vesktop\t1.5.8\tstable\n\torg.freedesktop.Platform.GL.default\t\t25.08\n";
        assert_eq!(
            parse_flatpak(t),
            vec![
                pkg("org.freedesktop.Platform.GL.default", "25.08"),
                pkg("Vesktop", "1.5.8"),
            ]
        );
    }

    #[test]
    fn reads_progress() {
        assert_eq!(parse_percent("Percentage:\t42"), Some(42));
        assert_eq!(parse_percent("Updating 1/3… ████ 67%  1.2 MB/s"), Some(67));
        assert_eq!(parse_percent("Status:\tDownloading"), None);
        assert_eq!(parse_percent("Percentage:\t101"), None);
    }

    #[test]
    fn power_rule() {
        let bat = |c| Supply {
            kind: "Battery".into(),
            online: None,
            capacity: Some(c),
        };
        let ac = |on| Supply {
            kind: "Mains".into(),
            online: Some(on),
            capacity: None,
        };
        assert!(power_ok(&[ac(false), bat(31)]));
        assert!(!power_ok(&[ac(false), bat(30)]));
        assert!(power_ok(&[ac(true), bat(5)]));
        assert!(power_ok(&[
            Supply {
                kind: "USB".into(),
                online: Some(true),
                capacity: None
            },
            bat(5)
        ]));
        assert!(power_ok(&[]), "no battery: a desktop");
    }

    #[test]
    fn says_when() {
        assert_eq!(ago(1000, 1030), "Just now");
        assert_eq!(ago(1000, 1000 + 60), "1 minute ago");
        assert_eq!(ago(1000, 1000 + 5 * 60), "5 minutes ago");
        assert_eq!(ago(1000, 1000 + 3 * 3600), "3 hours ago");
        assert_eq!(ago(1000, 1000 + 30 * 3600), "Yesterday");
        assert_eq!(ago(1000, 1000 + 4 * 86400), "4 days ago");
        assert_eq!(ago(2000, 1000), "Just now", "clock went back");
    }

    #[test]
    fn status_round_trips_and_survives_a_broken_file() {
        let sys = FakeSys::new();
        assert_eq!(load(&sys), Status::default());
        let s = Status {
            checked_at: Some(5),
            system: vec![pkg("a", "1")],
            busy: Some((Busy::Downloading { percent: Some(3) }, 77)),
            ..Status::default()
        };
        save(&sys, &s).unwrap();
        assert_eq!(
            status_path(&sys),
            PathBuf::from("/fake/home/.local/state/safyre/updates.json")
        );
        assert_eq!(load(&sys), s);
        sys.file(status_path(&sys), "{not json");
        assert_eq!(load(&sys), Status::default());
    }

    #[test]
    fn old_status_files_still_load() {
        let sys = FakeSys::new();
        sys.file(status_path(&sys), r#"{"checked_at": 9}"#);
        assert_eq!(
            load(&sys),
            Status {
                checked_at: Some(9),
                ..Status::default()
            }
        );
    }

    #[test]
    fn ready_and_fingerprint() {
        let mut s = Status {
            system: vec![pkg("a", "1")],
            apps: vec![pkg("B", "2")],
            ..Status::default()
        };
        assert!(!s.ready());
        s.system_ready = true;
        assert!(!s.ready());
        s.apps_ready = true;
        assert!(s.ready());
        assert_eq!(s.fingerprint(), "a 1\nB 2");
        assert!(!Status::default().ready(), "nothing pending is never ready");
    }

    #[test]
    fn counts_in_words() {
        assert_eq!(count_text(1, 0), "1 system update");
        assert_eq!(count_text(3, 2), "3 system updates and 2 app updates");
        assert_eq!(count_text(0, 1), "1 app update");
    }
}
