//! Printers: CUPS. List (`lpstat`), make default (`lpoptions -d`, per
//! user), print a test page (`lp`), remove (`lpadmin -x`), and add a
//! driverless printer found on the network (`lpinfo` → `lpadmin -m
//! everywhere`). Admin commands that CUPS refuses are tried again through
//! `pkexec`, which asks for the password.

use std::time::Duration;

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::{Failure, Sys},
    ui::{Event, Id, RowExt, Widget, buttons, error, heading, info_line, note, row},
};

const FIND: Id = 1;
/// Printers: `PRINTER + i`.
const PRINTER: Id = 100;
/// Found on the network: `FOUND + i`.
const FOUND: Id = 300;

pub const TEST_PAGE: &str = "/usr/share/cups/data/testprint";
/// Waiting for a printer to answer, or for a password.
const ADMIN_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq)]
pub struct Printer {
    pub name: String,
    pub uri: String,
    /// "Ready", "Printing", "Turned off" or what lpstat said.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub uri: String,
    pub info: String,
}

/// "No destinations" is an empty list, not a failure.
fn lpstat(sys: &dyn Sys, args: &[&str]) -> Result<String, Failure> {
    match sys.run("lpstat", args) {
        Err(Failure::Failed { said, .. }) if said.contains("No destinations") => Ok(String::new()),
        r => r,
    }
}

/// `lpstat -d`: the default printer's name.
pub fn parse_default(text: &str) -> Option<String> {
    let l = text.lines().find(|l| l.contains("destination: "))?;
    let name = l.rsplit_once(": ")?.1.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// `lpstat -v` (`device for NAME: URI`) and `lpstat -p` (`printer NAME
/// is idle.  enabled since …`), for the queues `lpstat -e` named.
pub fn parse_printers(names: &str, devices: &str, states: &str) -> Vec<Printer> {
    names
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|name| {
            let uri = devices
                .lines()
                .find_map(|l| {
                    l.split_once(&format!(" {name}: "))
                        .map(|(_, u)| u.trim().to_string())
                })
                .unwrap_or_default();
            let line = states
                .lines()
                .find(|l| l.split_whitespace().nth(1) == Some(name))
                .unwrap_or("");
            let state = if line.contains("disabled") {
                "Turned off"
            } else if line.contains("printing") {
                "Printing"
            } else if line.contains("idle") {
                "Ready"
            } else {
                ""
            };
            Printer {
                name: name.to_string(),
                uri,
                state: state.to_string(),
            }
        })
        .collect()
}

/// `lpinfo -l -v`: network printers with a real address.
pub fn parse_found(text: &str) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut uri = None;
    for line in text.lines() {
        let l = line.trim();
        if let Some(u) = l.strip_prefix("Device: uri = ") {
            uri = Some(u.trim().to_string()).filter(|u| u.contains("://"));
        } else if let (Some(i), Some(u)) = (l.strip_prefix("info = "), &uri) {
            out.push(Found {
                uri: u.clone(),
                info: i.trim().to_string(),
            });
            uri = None;
        }
    }
    out
}

/// A queue name CUPS accepts, from a printer's description.
pub fn queue_name(info: &str) -> String {
    let mut s: String = info
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    let s: String = s.trim_matches('_').chars().take(100).collect();
    if s.is_empty() { "Printer".into() } else { s }
}

fn refused(said: &str) -> bool {
    let s = said.to_lowercase();
    [
        "forbidden",
        "not authorized",
        "unauthorized",
        "permission",
        "password",
    ]
    .iter()
    .any(|w| s.contains(w))
}

/// `lpadmin args`, and again through pkexec if CUPS says no.
fn admin(sys: &dyn Sys, args: &[&str]) -> Result<(), String> {
    match sys.run_lines("lpadmin", args, ADMIN_WAIT, &mut |_| {}) {
        Ok(_) => Ok(()),
        Err(Failure::Failed { said, .. }) if refused(&said) => {
            let with = [&["lpadmin"][..], args].concat();
            sys.run_lines("pkexec", &with, ADMIN_WAIT, &mut |_| {})
                .map(drop)
                .map_err(|e| match e {
                    Failure::Failed { said, .. }
                        if said.is_empty() || said.contains("dismissed") =>
                    {
                        "That needs your password.".into()
                    }
                    e => e.sentence(),
                })
        }
        Err(e) => Err(e.sentence()),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snap {
    pub printers: Vec<Printer>,
    pub default: Option<String>,
    pub error: Option<String>,
}

pub fn read(sys: &dyn Sys) -> Snap {
    let mut snap = Snap::default();
    let names = match lpstat(sys, &["-e"]) {
        Ok(n) => n,
        Err(Failure::Missing(_)) => {
            snap.error = Some("Printing isn't installed (CUPS's lpstat is missing).".into());
            return snap;
        }
        Err(e) => {
            snap.error = Some(e.sentence());
            return snap;
        }
    };
    let devices = lpstat(sys, &["-v"]).unwrap_or_default();
    let states = lpstat(sys, &["-p"]).unwrap_or_default();
    snap.printers = parse_printers(&names, &devices, &states);
    snap.default = lpstat(sys, &["-d"]).ok().and_then(|d| parse_default(&d));
    snap
}

enum Msg {
    Loaded(Box<Snap>),
    Found(Result<Vec<Found>, String>),
    /// What to say: (sentence, is it a problem).
    Done(String, bool),
}

#[derive(Default)]
pub struct Printers {
    snap: Option<Snap>,
    found: Option<Vec<Found>>,
    finding: bool,
    busy: Option<String>,
    status: Option<(String, bool)>,
}

impl Printers {
    fn load() -> Job {
        Job::new(|sys| Msg::Loaded(Box::new(read(sys))))
    }

    fn printers(&self) -> &[Printer] {
        self.snap.as_ref().map_or(&[], |s| &s.printers)
    }

    /// Found printers not already added.
    fn new_found(&self) -> Vec<Found> {
        self.found
            .iter()
            .flatten()
            .filter(|f| !self.printers().iter().any(|p| p.uri == f.uri))
            .cloned()
            .collect()
    }

    fn act(
        &mut self,
        doing: String,
        f: impl FnOnce(&dyn Sys) -> Result<String, String> + Send + 'static,
    ) -> Vec<Job> {
        self.busy = Some(doing);
        self.status = None;
        vec![
            Job::new(move |sys| match f(sys) {
                Ok(s) => Msg::Done(s, false),
                Err(e) => Msg::Done(e, true),
            }),
            Self::load(),
        ]
    }
}

impl Page for Printers {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        self.status = None;
        vec![Self::load()]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        let Some(s) = &self.snap else {
            v.push(heading("Printers"));
            return v;
        };
        if let Some(b) = &self.busy {
            v.push(info_line(b));
        }
        if let Some((t, bad)) = &self.status {
            v.push(if *bad { error(t) } else { info_line(t) });
        }
        if let Some(e) = &s.error {
            v.push(error(e));
            return v;
        }
        v.push(heading("Printers"));
        if s.printers.is_empty() {
            v.push(note("No printers yet."));
        }
        for (i, p) in s.printers.iter().enumerate() {
            let default = s.default.as_deref() == Some(p.name.as_str());
            let mut detail = Vec::new();
            if default {
                detail.push("Default");
            }
            if !p.state.is_empty() {
                detail.push(&p.state);
            }
            v.push(
                row(PRINTER + i as Id, &p.name, detail.join(" · "))
                    .chosen(default)
                    .clickable()
                    .bead("document-print", true)
                    .bead("list-remove", true),
            );
        }
        if !s.printers.is_empty() {
            v.push(note("Click a printer to make it the default. Its beads print a test page and remove it."));
        }
        v.push(heading("Add a printer"));
        match &self.found {
            _ if self.finding => v.push(note("Looking on the network…")),
            None => v.push(note(
                "Printers on this network that print without a driver can be added here.",
            )),
            Some(_) => {
                let new = self.new_found();
                if new.is_empty() {
                    v.push(note(
                        "No new printers found. Is it on, and on this network?",
                    ));
                }
                for (i, f) in new.iter().enumerate() {
                    v.push(row(FOUND + i as Id, &f.info, "Click to add").clickable());
                }
            }
        }
        if !self.finding {
            v.push(buttons(&[(FIND, "Find printers", false)]));
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        if self.busy.is_some() {
            return vec![];
        }
        match ev {
            Event::Click(FIND) if !self.finding => {
                self.finding = true;
                self.status = None;
                vec![Job::new(|sys| {
                    let args = [
                        "--timeout",
                        "8",
                        "--include-schemes",
                        "dnssd,ipp,ipps",
                        "-l",
                        "-v",
                    ];
                    Msg::Found(
                        sys.run("lpinfo", &args)
                            .map(|o| parse_found(&o))
                            .map_err(|e| e.sentence()),
                    )
                })]
            }
            Event::Click(id) if (PRINTER..FOUND).contains(&id) => {
                let Some(p) = self.printers().get((id - PRINTER) as usize).cloned() else {
                    return vec![];
                };
                self.act(
                    format!("Making “{}” the default…", p.name),
                    move |sys| {
                        sys.run("lpoptions", &["-d", &p.name])
                            .map(|_| format!("“{}” is the default printer now.", p.name))
                            .map_err(|e| e.sentence())
                    },
                )
            }
            Event::RowBead(id, n) if (PRINTER..FOUND).contains(&id) => {
                let Some(p) = self.printers().get((id - PRINTER) as usize).cloned() else {
                    return vec![];
                };
                if n == 0 {
                    self.act(
                        format!("Sending a test page to “{}”…", p.name),
                        move |sys| {
                            sys.run("lp", &["-d", &p.name, TEST_PAGE])
                                .map(|_| format!("Test page sent to “{}”.", p.name))
                                .map_err(|e| e.sentence())
                        },
                    )
                } else {
                    self.act(format!("Removing “{}”…", p.name), move |sys| {
                        admin(sys, &["-x", &p.name]).map(|_| format!("Removed “{}”.", p.name))
                    })
                }
            }
            Event::Click(id) if id >= FOUND => {
                let Some(f) = self.new_found().get((id - FOUND) as usize).cloned() else {
                    return vec![];
                };
                let taken: Vec<String> = self.printers().iter().map(|p| p.name.clone()).collect();
                self.act(format!("Adding “{}”…", f.info), move |sys| {
                    let base = queue_name(&f.info);
                    let mut name = base.clone();
                    let mut n = 2;
                    while taken.contains(&name) {
                        name = format!("{base}_{n}");
                        n += 1;
                    }
                    admin(sys, &["-p", &name, "-E", "-v", &f.uri, "-m", "everywhere"])
                        .map(|_| format!("Added “{}”.", f.info))
                        .map_err(|e| format!("Couldn't add “{}”: {e}", f.info))
                })
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Loaded(s) => self.snap = Some(*s),
            Msg::Found(r) => {
                self.finding = false;
                match r {
                    Ok(f) => self.found = Some(f),
                    Err(e) => self.status = Some((e, true)),
                }
            }
            Msg::Done(s, bad) => {
                self.busy = None;
                self.status = Some((s, bad));
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Printer",
            "Add printer",
            "Test page",
            "Default printer",
            "CUPS",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
    };

    fn sys() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer("lpstat -e", "Office\nHome_Laser\n")
            .answer(
                "lpstat -v",
                "device for Office: ipps://office.local:631/ipp/print\ndevice for Home_Laser: dnssd://Home%20Laser._ipp._tcp.local/\n",
            )
            .answer(
                "lpstat -p",
                "printer Office is idle.  enabled since Mon 08 Dec 2026\nprinter Home_Laser disabled since Mon 08 Dec 2026 -\n\treason unknown\n",
            )
            .answer("lpstat -d", "system default destination: Office\n");
        sys
    }

    fn rows(v: &[Widget]) -> Vec<String> {
        v.iter()
            .filter_map(|w| match w {
                Widget::Row { text, detail, .. } => Some(format!("{text} / {detail}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lists_printers_with_default_and_state() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Printers::default();
        opened(&mut p, &sys, &cx);
        assert_eq!(
            rows(&p.view(&cx)),
            ["Office / Default · Ready", "Home_Laser / Turned off"]
        );
        assert_eq!(p.printers()[1].uri, "dnssd://Home%20Laser._ipp._tcp.local/");
    }

    #[test]
    fn no_printers_is_not_an_error() {
        let sys = FakeSys::new();
        sys.refuse("lpstat -e", "lpstat: No destinations added.")
            .refuse("lpstat -v", "lpstat: No destinations added.")
            .refuse("lpstat -p", "lpstat: No destinations added.")
            .answer("lpstat -d", "no system default destination\n");
        let cx = Cx::now();
        let mut p = Printers::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(v.contains(&note("No printers yet.")), "{v:?}");
        assert!(!v.iter().any(|w| matches!(w, Widget::Status { .. })));
    }

    #[test]
    fn find_and_add_retries_with_pkexec() {
        let sys = sys();
        sys.answer(
            "lpinfo --timeout 8 --include-schemes dnssd,ipp,ipps -l -v",
            "Device: uri = ipp\n        class = network\n        info = Internet Printing Protocol (ipp)\n\
             Device: uri = dnssd://Brother%20HL-L2350DW._ipp._tcp.local/?uuid=e3248000\n        class = network\n        info = Brother HL-L2350DW series\n        make-and-model = Brother HL-L2350DW\n",
        )
        .refuse(
            "lpadmin -p Brother_HL-L2350DW_series -E -v dnssd://Brother%20HL-L2350DW._ipp._tcp.local/?uuid=e3248000 -m everywhere",
            "lpadmin: Forbidden",
        )
        .answer(
            "pkexec lpadmin -p Brother_HL-L2350DW_series -E -v dnssd://Brother%20HL-L2350DW._ipp._tcp.local/?uuid=e3248000 -m everywhere",
            "",
        );
        let cx = Cx::now();
        let mut p = Printers::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(FIND), &sys, &cx);
        assert_eq!(
            rows(&p.view(&cx))[2],
            "Brother HL-L2350DW series / Click to add"
        );
        send(&mut p, Event::Click(FOUND), &sys, &cx);
        assert_eq!(
            p.status,
            Some(("Added “Brother HL-L2350DW series”.".into(), false))
        );
    }

    #[test]
    fn default_test_page_remove() {
        let sys = sys();
        sys.answer("lpoptions -d Home_Laser", "")
            .answer(
                &format!("lp -d Office {TEST_PAGE}"),
                "request id is Office-3 (1 file(s))\n",
            )
            .answer("lpadmin -x Home_Laser", "");
        let cx = Cx::now();
        let mut p = Printers::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(PRINTER + 1), &sys, &cx);
        assert!(!p.status.as_ref().unwrap().1);
        send(&mut p, Event::RowBead(PRINTER, 0), &sys, &cx);
        assert_eq!(
            p.status,
            Some(("Test page sent to “Office”.".into(), false))
        );
        send(&mut p, Event::RowBead(PRINTER + 1, 1), &sys, &cx);
        assert_eq!(p.status, Some(("Removed “Home_Laser”.".into(), false)));
    }

    #[test]
    fn names() {
        assert_eq!(
            queue_name("HP LaserJet (Office) #2"),
            "HP_LaserJet_Office_2"
        );
        assert_eq!(queue_name("???"), "Printer");
        assert_eq!(parse_default("no system default destination"), None);
    }

    #[test]
    fn no_cups() {
        let cx = Cx::now();
        let mut p = Printers::default();
        opened(&mut p, &FakeSys::new(), &cx);
        assert_eq!(
            p.view(&cx),
            [error(
                "Printing isn't installed (CUPS's lpstat is missing)."
            )]
        );
    }
}
