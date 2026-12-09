//! Updates: what is waiting (system and apps), when we last looked, and the
//! buttons to look, update apps and download system updates, or restart to
//! install them. The work is done by the `safyre-updates@…` user units
//! (see `crate::updates::engine`); this page starts them, reads the shared
//! status file, and lists only from caches, never from the servers.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::{Failure, Sys},
    ui::{Event, Id, Widget, buttons, error, heading, info, info_line, note},
    updates::{
        Busy, Pkg, Status, ago,
        engine::{alive, pending, restart, system_prepared},
        load,
    },
};

const CHECK: Id = 1;
const UPDATE: Id = 2;
const RESTART: Id = 3;
const RESTART_NOW: Id = 4;
const NOT_NOW: Id = 5;

/// How often the page looks again while something is going on...
const POLL: Duration = Duration::from_secs(1);
/// ...and for how long after a button, before the unit has set `busy`.
const GRACE: Duration = Duration::from_secs(5);
/// Packages named before "And N more."
const SHOWN: usize = 12;

/// (system, apps)
type Lists = (Vec<Pkg>, Vec<Pkg>);

/// What one read of the world found.
struct Read {
    status: Status,
    /// The run named in `status.busy` is really still going.
    busy: Option<Busy>,
    now: u64,
    /// Fresh cached lists replace the file's; `None` while busy.
    lists: Option<Result<Lists, Failure>>,
    prepared: bool,
}

enum Msg {
    Read(Box<Read>),
    Started(Result<(), Failure>),
    Restarted(Result<(), Failure>),
}

#[derive(Default)]
pub struct Updates {
    status: Option<Status>,
    busy: Option<Busy>,
    now: u64,
    prepared: bool,
    error: Option<String>,
    confirm: bool,
    open: bool,
    /// When the next read is due.
    next: Option<Instant>,
    /// Keep reading until then, even if nothing is busy yet.
    grace_until: Option<Instant>,
}

fn read_job() -> Job {
    Job::new(|sys: &dyn Sys| {
        let mut status = load(sys);
        let busy = status
            .busy
            .filter(|&(_, pid)| alive(sys, pid))
            .map(|(b, _)| b);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut prepared = status.system_ready;
        let mut lists = None;
        if busy.is_none() {
            let r = pending(sys, true);
            if let Ok((system, apps)) = &r {
                status.system = system.clone();
                status.apps = apps.clone();
            }
            prepared = system_prepared(sys);
            lists = Some(r);
        }
        Msg::Read(Box::new(Read {
            status,
            busy,
            now,
            lists,
            prepared,
        }))
    })
}

fn start_job(unit: &'static str) -> Job {
    Job::new(move |sys: &dyn Sys| {
        let name = format!("safyre-updates@{unit}.service");
        Msg::Started(
            sys.run("systemctl", &["--user", "start", "--no-block", &name])
                .map(|_| ()),
        )
    })
}

fn busy_words(b: Busy) -> String {
    let with = |text: &str, percent: Option<u8>| match percent {
        Some(p) => format!("{text} {p}%"),
        None => text.to_string(),
    };
    match b {
        Busy::Checking => "Looking for updates…".into(),
        Busy::Downloading { percent } => with("Downloading system updates…", percent),
        Busy::UpdatingApps { percent } => with("Updating apps…", percent),
    }
}

fn list(v: &mut Vec<Widget>, title: &str, pkgs: &[Pkg]) {
    if pkgs.is_empty() {
        return;
    }
    v.push(heading(title));
    for p in pkgs.iter().take(SHOWN) {
        v.push(info(&p.name, &p.version));
    }
    if pkgs.len() > SHOWN {
        v.push(note(format!("And {} more.", pkgs.len() - SHOWN)));
    }
}

impl Updates {
    /// Poll again soon if something is going on.
    fn schedule(&mut self, cx: &Cx) {
        let waiting = self.grace_until.is_some_and(|t| cx.now < t);
        self.next = (self.open && (self.busy.is_some() || waiting)).then(|| cx.now + POLL);
    }
}

impl Page for Updates {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        self.open = true;
        self.confirm = false;
        vec![read_job()]
    }

    fn close(&mut self) {
        self.open = false;
        self.confirm = false;
        self.next = None;
        self.grace_until = None;
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        let Some(st) = &self.status else {
            v.push(heading("Updates"));
            v.push(note("Reading the update status…"));
            return v;
        };
        let failed = st.error.as_ref().or(self.error.as_ref());
        if let Some(e) = failed {
            v.push(error(e));
        }
        let when = st
            .checked_at
            .map_or("Never".to_string(), |t| ago(t, self.now));
        v.push(info("Last checked", when));
        let waiting = !st.system.is_empty() || !st.apps.is_empty();
        if let Some(b) = self.busy {
            v.push(info_line(busy_words(b)));
        } else if !waiting && failed.is_none() {
            v.push(info_line("Everything is up to date."));
        }
        list(&mut v, "System", &st.system);
        list(&mut v, "Apps", &st.apps);
        let system = !st.system.is_empty();
        if !st.apps.is_empty() {
            v.push(note(
                "Apps that are open update the next time you open them.",
            ));
        }
        if system && self.prepared {
            v.push(note(
                "System updates are downloaded. They are installed while your computer restarts.",
            ));
        }
        if let Some(n) = st.release {
            v.push(note(format!(
                "A new Safyre version is available (Fedora {n}). Moving to it can't be done here yet."
            )));
        }
        if self.busy.is_none() {
            if self.confirm {
                let n = st.system.len();
                v.push(info_line(format!(
                    "Your computer will restart and install {n} update{}. Save your work first.",
                    if n == 1 { "" } else { "s" }
                )));
                v.push(buttons(&[
                    (RESTART_NOW, "Restart now", false),
                    (NOT_NOW, "Not now", false),
                ]));
            } else {
                let mut b = vec![(CHECK, "Check now", false)];
                if system && self.prepared {
                    b.push((RESTART, "Restart and update", false));
                }
                if !st.apps.is_empty() || (system && !self.prepared) {
                    b.insert(1, (UPDATE, "Update now", false));
                }
                v.push(buttons(&b));
            }
        }
        v
    }

    fn on_event(&mut self, ev: Event, cx: &Cx) -> Vec<Job> {
        let Event::Click(id) = ev else {
            return vec![];
        };
        match id {
            CHECK | UPDATE => {
                self.error = None;
                self.grace_until = Some(cx.now + GRACE);
                vec![start_job(if id == CHECK { "check" } else { "apply" })]
            }
            RESTART => {
                self.confirm = true;
                vec![]
            }
            NOT_NOW => {
                self.confirm = false;
                vec![]
            }
            RESTART_NOW => {
                self.error = None;
                vec![Job::new(|sys: &dyn Sys| Msg::Restarted(restart(sys)))]
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Read(r) => {
                let r = *r;
                self.error = match r.lists {
                    Some(Err(e)) => Some(e.sentence()),
                    _ => None,
                };
                self.status = Some(r.status);
                self.busy = r.busy;
                self.now = r.now;
                self.prepared = r.prepared;
                self.schedule(cx);
            }
            Msg::Started(Err(e)) | Msg::Restarted(Err(e)) => {
                self.error = Some(e.sentence());
                self.confirm = false;
                self.grace_until = None;
            }
            Msg::Started(Ok(())) => {
                self.next = self.open.then(|| cx.now + POLL);
            }
            Msg::Restarted(Ok(())) => {}
        }
        vec![]
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        match self.next {
            Some(t) if cx.now >= t => {
                // The reply schedules the next read; no pile-up meanwhile.
                self.next = None;
                vec![read_job()]
            }
            _ => vec![],
        }
    }

    fn wake_at(&self) -> Option<Instant> {
        self.next
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Software update",
            "Upgrade",
            "Flatpak",
            "Restart and update",
            "Download",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send, settle},
        sys::FakeSys,
        updates::save,
    };

    const COLS: &str = "--columns=name,application,version,branch";
    const BUS: &str = "busctl --json=short";
    const PK: &str =
        "org.freedesktop.PackageKit /org/freedesktop/PackageKit org.freedesktop.PackageKit.Offline";
    const APPLY: &str = "systemctl --user start --no-block safyre-updates@apply.service";
    const CHECK_UNIT: &str = "systemctl --user start --no-block safyre-updates@check.service";
    const TWO: &str = "Results:\nSecurity  firefox-146.0-1.fc45.aarch64 (updates)\nNormal  bash-5.3-2.fc45.aarch64 (updates)\n";
    const VESKTOP: &str = "Vesktop\tdev.vencord.Vesktop\t1.5.8\tstable\n";

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// What `pkcon`, `flatpak` and PackageKit say from their caches.
    fn world(pkcon: &str, apps: &str, prepared: bool) -> FakeSys {
        let sys = FakeSys::new();
        sys.file("/proc/77/stat", "x");
        sys.answer("pkcon -p -c -1 get-updates", pkcon);
        sys.answer(
            &format!("flatpak remote-ls --system --updates --cached {COLS}"),
            apps,
        );
        sys.answer(
            &format!("flatpak remote-ls --user --updates --cached {COLS}"),
            "",
        );
        sys.answer(
            &format!("busctl --json=short get-property {PK} UpdatePrepared"),
            &format!("{{\"type\":\"b\",\"data\":{prepared}}}\n"),
        );
        sys.answer(CHECK_UNIT, "");
        sys.answer(APPLY, "");
        sys
    }

    fn pkg(name: &str, version: &str) -> Pkg {
        Pkg {
            name: name.into(),
            version: version.into(),
        }
    }

    fn texts(v: &[Widget]) -> Vec<String> {
        let mut out = Vec::new();
        for w in v {
            match w {
                Widget::Heading(t) | Widget::Note(t) => out.push(t.clone()),
                Widget::Status { text, .. } => out.push(text.clone()),
                Widget::Info { label, value } => {
                    out.push(label.clone());
                    out.push(value.clone());
                }
                _ => {}
            }
        }
        out
    }

    fn has(v: &[Widget], t: &str) -> bool {
        texts(v).iter().any(|x| x == t)
    }

    fn labels(v: &[Widget]) -> Vec<String> {
        v.iter()
            .flat_map(|w| match w {
                Widget::Buttons(b) => b.iter().map(|b| b.label.clone()).collect(),
                _ => vec![],
            })
            .collect()
    }

    fn opened_page(sys: &FakeSys) -> (Updates, Cx) {
        let cx = Cx::now();
        let mut p = Updates::default();
        opened(&mut p, sys, &cx);
        (p, cx)
    }

    #[test]
    fn lists_what_is_pending_with_when_it_was_checked() {
        let sys = world(TWO, VESKTOP, false);
        save(
            &sys,
            &Status {
                checked_at: Some(now() - 3 * 3600),
                ..Default::default()
            },
        )
        .unwrap();
        let (p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert!(has(&v, "Last checked") && has(&v, "3 hours ago"), "{v:#?}");
        assert!(has(&v, "System") && has(&v, "firefox") && has(&v, "146.0-1.fc45"));
        assert!(has(&v, "Apps") && has(&v, "Vesktop"));
        assert_eq!(labels(&v), ["Check now", "Update now"]);
        assert!(has(
            &v,
            "Apps that are open update the next time you open them."
        ));
        assert!(!has(&v, "Everything is up to date."));
    }

    #[test]
    fn never_checked_says_never() {
        let sys = world(
            "Results:\nThere are no updates available at this time.\n",
            "",
            false,
        );
        let (p, cx) = opened_page(&sys);
        assert!(has(&p.view(&cx), "Never"));
    }

    #[test]
    fn nothing_pending_after_a_manual_dnf_upgrade() {
        let sys = world(
            "Results:\nThere are no updates available at this time.\n",
            "",
            true,
        );
        save(
            &sys,
            &Status {
                checked_at: Some(now()),
                system: vec![pkg("firefox", "146.0-1.fc45"), pkg("bash", "5.3-2.fc45")],
                system_ready: true,
                ..Default::default()
            },
        )
        .unwrap();
        let (p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert!(has(&v, "Everything is up to date."), "{v:#?}");
        assert_eq!(labels(&v), ["Check now"]);
    }

    #[test]
    fn an_error_is_not_shown_beside_everything_is_up_to_date() {
        let sys = world(
            "Results:\nThere are no updates available at this time.\n",
            "",
            false,
        );
        save(
            &sys,
            &Status {
                checked_at: Some(now()),
                error: Some("Couldn't look for updates: no network.".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let (p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert!(has(&v, "Couldn't look for updates: no network."), "{v:#?}");
        assert!(!has(&v, "Everything is up to date."), "{v:#?}");
    }

    #[test]
    fn prepared_system_updates_offer_a_restart_with_a_second_press() {
        let sys = world(TWO, "", true);
        let (mut p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert_eq!(labels(&v), ["Check now", "Restart and update"]);
        assert!(has(
            &v,
            "System updates are downloaded. They are installed while your computer restarts."
        ));
        send(&mut p, Event::Click(RESTART), &sys, &cx);
        let v = p.view(&cx);
        assert!(has(
            &v,
            "Your computer will restart and install 2 updates. Save your work first."
        ));
        assert_eq!(labels(&v), ["Restart now", "Not now"]);
        assert!(!sys.ran().iter().any(|r| r == "systemctl reboot"));
    }

    #[test]
    fn restart_now_triggers_the_offline_update_and_reboots() {
        let sys = world(TWO, "", true);
        sys.answer(
            &format!("{BUS} --timeout=120 -- call {PK} Trigger s reboot"),
            "",
        );
        sys.answer("systemctl reboot", "");
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(RESTART), &sys, &cx);
        assert!(!sys.ran().iter().any(|r| r == "systemctl reboot"));
        send(&mut p, Event::Click(RESTART_NOW), &sys, &cx);
        assert!(sys.ran().iter().any(|r| r == "systemctl reboot"));
    }

    #[test]
    fn not_now_goes_back_and_a_refused_restart_says_why() {
        let sys = world(TWO, "", true);
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(RESTART), &sys, &cx);
        send(&mut p, Event::Click(NOT_NOW), &sys, &cx);
        assert_eq!(labels(&p.view(&cx)), ["Check now", "Restart and update"]);
        send(&mut p, Event::Click(RESTART), &sys, &cx);
        sys.refuse(
            &format!("{BUS} --timeout=120 -- call {PK} Trigger s reboot"),
            "Access denied",
        );
        send(&mut p, Event::Click(RESTART_NOW), &sys, &cx);
        let v = p.view(&cx);
        assert!(has(&v, "busctl didn't work: Access denied."), "{v:#?}");
        assert_eq!(labels(&v), ["Check now", "Restart and update"]);
    }

    #[test]
    fn leaving_the_page_clears_the_question() {
        let sys = world(TWO, "", true);
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(RESTART), &sys, &cx);
        p.close();
        assert_eq!(labels(&p.view(&cx)), ["Check now", "Restart and update"]);
        assert!(p.wake_at().is_none());
    }

    #[test]
    fn one_system_update_is_singular() {
        let sys = world(
            "Results:\nNormal  bash-5.3-2.fc45.aarch64 (updates)\n",
            "",
            true,
        );
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(RESTART), &sys, &cx);
        assert!(has(
            &p.view(&cx),
            "Your computer will restart and install 1 update. Save your work first."
        ));
    }

    #[test]
    fn update_now_starts_the_unit_and_shows_progress() {
        let sys = world(TWO, VESKTOP, false);
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(UPDATE), &sys, &cx);
        assert!(sys.ran().contains(&APPLY.to_string()));
        assert!(p.wake_at().is_some(), "polls after the button");
        save(
            &sys,
            &Status {
                busy: Some((Busy::Downloading { percent: Some(42) }, 77)),
                ..Default::default()
            },
        )
        .unwrap();
        let later = Cx {
            now: cx.now + Duration::from_secs(2),
        };
        let jobs = p.tick(&later);
        assert_eq!(jobs.len(), 1);
        settle(&mut p, jobs, &sys, &later);
        let v = p.view(&later);
        assert!(has(&v, "Downloading system updates… 42%"), "{v:#?}");
        assert!(labels(&v).is_empty(), "no buttons while busy");
        assert!(p.wake_at().is_some(), "keeps polling while busy");
        let after_click = sys
            .ran()
            .iter()
            .skip_while(|r| !r.contains("@apply"))
            .skip(1)
            .any(|r| r.contains("get-updates"));
        assert!(!after_click, "doesn't list while PackageKit is busy");
    }

    #[test]
    fn progress_without_a_percent_and_apps() {
        assert_eq!(busy_words(Busy::Checking), "Looking for updates…");
        assert_eq!(
            busy_words(Busy::Downloading { percent: None }),
            "Downloading system updates…"
        );
        assert_eq!(
            busy_words(Busy::UpdatingApps { percent: Some(7) }),
            "Updating apps… 7%"
        );
    }

    #[test]
    fn a_dead_run_does_not_freeze_the_page() {
        let sys = world(TWO, "", false);
        save(
            &sys,
            &Status {
                busy: Some((Busy::Checking, 99)),
                ..Default::default()
            },
        )
        .unwrap();
        let (p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert!(!has(&v, "Looking for updates…"));
        assert_eq!(labels(&v), ["Check now", "Update now"]);
        assert!(p.wake_at().is_none());
    }

    #[test]
    fn says_errors_and_a_new_release_in_words() {
        let sys = world(TWO, "", false);
        save(
            &sys,
            &Status {
                error: Some("Couldn't look for updates: pkcon didn't work: x.".into()),
                release: Some(46),
                ..Default::default()
            },
        )
        .unwrap();
        let (p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert!(has(&v, "Couldn't look for updates: pkcon didn't work: x."));
        assert!(has(
            &v,
            "A new Safyre version is available (Fedora 46). Moving to it can't be done here yet."
        ));
        assert_eq!(
            v.iter()
                .filter(|w| matches!(
                    w,
                    Widget::Status {
                        tone: crate::ui::Tone::Error,
                        ..
                    }
                ))
                .count(),
            1
        );

        let none = FakeSys::new();
        let (p, cx) = opened_page(&none);
        assert!(has(&p.view(&cx), "pkcon isn't installed."));
    }

    #[test]
    fn long_lists_are_cut_with_a_count() {
        let many: String = (0..15)
            .map(|i| format!("Normal  pkg{i:02}-1.0-1.fc45.aarch64 (updates)\n"))
            .collect();
        let sys = world(&format!("Results:\n{many}"), "", false);
        let (p, cx) = opened_page(&sys);
        let v = p.view(&cx);
        assert!(has(&v, "pkg11") && !has(&v, "pkg12"));
        assert!(has(&v, "And 3 more."));
    }

    #[test]
    fn check_now_starts_the_check_unit() {
        let sys = world(TWO, "", false);
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(CHECK), &sys, &cx);
        assert!(sys.ran().contains(&CHECK_UNIT.to_string()));
    }

    #[test]
    fn a_unit_that_wont_start_says_so() {
        let sys = world(TWO, "", false);
        sys.refuse(CHECK_UNIT, "Failed to connect to bus");
        let (mut p, cx) = opened_page(&sys);
        send(&mut p, Event::Click(CHECK), &sys, &cx);
        assert!(has(
            &p.view(&cx),
            "systemctl didn't work: Failed to connect to bus."
        ));
    }
}
