//! Bluetooth: power, looking for devices, pair / connect / disconnect /
//! forget, through `bluetoothctl` one command at a time. Pairing runs
//! with a display-only agent, so a passkey to type on a keyboard (or to
//! check on a phone) is shown on the page while bluetoothctl waits.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, RowExt, Widget, ask, buttons, error, heading, info_line, note, row, switch},
};

const POWER: Id = 1;
const SCAN: Id = 2;
/// Paired devices: `PAIRED + i`.
const PAIRED: Id = 100;
/// Found, not paired: `FOUND + i`.
const FOUND: Id = 300;

const REFRESH: Duration = Duration::from_secs(5);
/// While pairing, redraw this often (the passkey may appear).
const PAIR_POLL: Duration = Duration::from_millis(300);
const SCAN_SECS: &str = "10";
/// bluetoothctl gives up pairing after this; we wait a little longer.
const PAIR_SECS: &str = "40";
const PAIR_WAIT: Duration = Duration::from_secs(45);

/// `s` without terminal colour codes and prompt carriage returns.
pub fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                // ESC [ ... letter
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            }
            '\r' | '\x01' | '\x02' => {}
            c => out.push(c),
        }
    }
    out
}

fn is_mac(s: &str) -> bool {
    s.len() == 17
        && s.split(':').count() == 6
        && s.split(':')
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub mac: String,
    pub name: String,
}

/// Every `Device MAC Name` in bluetoothctl output (`devices`, or
/// `[NEW] Device …` while scanning). Devices with no name (shown as their
/// address) are left out.
pub fn parse_devices(text: &str) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    for line in text.lines() {
        let line = plain(line);
        if line.contains("[DEL]") {
            continue;
        }
        let Some(at) = line.find("Device ") else {
            continue;
        };
        let rest = &line[at + 7..];
        let (mac, name) = rest.split_once(' ').unwrap_or((rest, ""));
        let name = name.trim();
        if !is_mac(mac) || name.is_empty() || name.replace('-', ":") == mac {
            continue;
        }
        // "[CHG] Device X RSSI: …" is not a name.
        if name.contains(": ") && line.contains("[CHG]") {
            continue;
        }
        if !out.iter().any(|d| d.mac == mac) {
            out.push(Device {
                mac: mac.to_string(),
                name: name.to_string(),
            });
        }
    }
    out
}

/// What pairing asks of the person, from one line bluetoothctl printed.
pub fn prompt(line: &str, name: &str) -> Option<String> {
    let line = plain(line);
    let code = |key: &str| {
        let at = line.find(key)? + key.len();
        let c: String = line[at..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        (!c.is_empty()).then_some(c)
    };
    if let Some(c) = code("Confirm passkey") {
        Some(format!(
            "Check that “{name}” shows {c}, and accept it there."
        ))
    } else {
        code("Passkey:")
            .or_else(|| code("PIN code:"))
            .map(|c| format!("Type {c} on “{name}”, then press Enter on it."))
    }
}

/// A bluetoothctl failure in plain words.
fn said(out: &str) -> String {
    let out = plain(out);
    let line = out
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("Failed") || l.contains("Error") || l.contains("not available"))
        .unwrap_or("it didn't answer")
        .to_string();
    if line.contains("AuthenticationFailed") || line.contains("AuthenticationCanceled") {
        "the codes didn't match, or it was turned down".into()
    } else if line.contains("not available") || line.contains("DoesNotExist") {
        "it went away; look for devices again".into()
    } else if line.contains("ConnectionAttemptFailed")
        || line.contains("page-timeout")
        || line.contains("AuthenticationTimeout")
    {
        "it didn't answer; is it on and nearby?".into()
    } else if line.contains("NotReady") {
        "Bluetooth is off".into()
    } else {
        line
    }
}

/// Run a bluetoothctl command that says `ok` when it worked (it doesn't
/// always say so with its exit status).
fn ctl(sys: &dyn Sys, args: &[&str], ok: &str) -> Result<(), String> {
    match sys.run("bluetoothctl", args) {
        Ok(out) if plain(&out).contains(ok) => Ok(()),
        Ok(out) => Err(said(&out)),
        Err(crate::sys::Failure::Failed { said: s, .. }) => Err(said(&s)),
        Err(e) => Err(e.sentence()),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snap {
    /// None: no adapter (or bluetoothctl missing): `error` says which.
    pub powered: Option<bool>,
    pub paired: Vec<Device>,
    pub connected: Vec<String>,
    pub known: Vec<Device>,
    pub error: Option<String>,
}

pub fn read(sys: &dyn Sys) -> Snap {
    let mut snap = Snap::default();
    let show = match sys.run("bluetoothctl", &["show"]) {
        Ok(s) => plain(&s),
        Err(crate::sys::Failure::Missing(_)) => {
            snap.error = Some("bluetoothctl isn't installed.".into());
            return snap;
        }
        Err(_) => String::new(),
    };
    let Some(line) = show.lines().find(|l| l.trim().starts_with("Powered:")) else {
        snap.error = Some("No Bluetooth adapter was found.".into());
        return snap;
    };
    snap.powered = Some(line.contains("yes"));
    let list = |args: &[&str]| {
        sys.run("bluetoothctl", args)
            .map(|o| parse_devices(&o))
            .unwrap_or_default()
    };
    snap.paired = list(&["devices", "Paired"]);
    snap.connected = list(&["devices", "Connected"])
        .into_iter()
        .map(|d| d.mac)
        .collect();
    snap.known = list(&["devices"]);
    snap
}

enum Msg {
    Loaded(Box<Snap>),
    Scanned(Result<Vec<Device>, String>),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Bluetooth {
    snap: Option<Snap>,
    loading: bool,
    next: Option<Instant>,
    /// Seen while scanning (the adapter forgets them after a while).
    found: Vec<Device>,
    scanning: bool,
    busy: Option<String>,
    status: Option<String>,
    /// Set by the pairing job as bluetoothctl prints a passkey.
    passkey: Arc<Mutex<Option<String>>>,
    pairing: bool,
}

impl Bluetooth {
    fn load(&mut self) -> Vec<Job> {
        if self.loading {
            return vec![];
        }
        self.loading = true;
        vec![Job::new(|sys| Msg::Loaded(Box::new(read(sys))))]
    }

    fn paired(&self) -> &[Device] {
        self.snap.as_ref().map_or(&[], |s| &s.paired)
    }

    fn connected(&self, mac: &str) -> bool {
        self.snap
            .as_ref()
            .is_some_and(|s| s.connected.iter().any(|m| m == mac))
    }

    /// Found and not paired: from the last scan, plus ones the adapter
    /// still knows about.
    fn unpaired(&self) -> Vec<Device> {
        let known = self.snap.as_ref().map_or(&[][..], |s| &s.known);
        let mut out: Vec<Device> = Vec::new();
        for d in self.found.iter().chain(known) {
            if !self.paired().iter().any(|p| p.mac == d.mac) && !out.iter().any(|o| o.mac == d.mac)
            {
                out.push(d.clone());
            }
        }
        out
    }

    fn act(&mut self, doing: String, f: impl FnOnce(&dyn Sys) -> Msg + Send + 'static) -> Vec<Job> {
        self.busy = Some(doing);
        self.status = None;
        vec![Job::new(f)]
    }

    fn pair(&mut self, d: Device) -> Vec<Job> {
        *self.passkey.lock().unwrap() = None;
        self.pairing = true;
        let shown = self.passkey.clone();
        self.act(format!("Pairing with “{}”…", d.name), move |sys| {
            let attempt = |sys: &dyn Sys| {
                let mut seen = |l: &str| {
                    if let Some(p) = prompt(l, &d.name) {
                        *shown.lock().unwrap() = Some(p);
                    }
                };
                let args = [
                    "--agent",
                    "DisplayOnly",
                    "--timeout",
                    PAIR_SECS,
                    "pair",
                    &d.mac,
                ];
                match sys.run_lines("bluetoothctl", &args, PAIR_WAIT, &mut seen) {
                    Ok(out) if plain(&out).contains("Pairing successful") => Ok(()),
                    Ok(out) => Err(said(&out)),
                    Err(crate::sys::Failure::Failed { said: s, .. }) => Err(said(&s)),
                    Err(e) => Err(e.sentence()),
                }
            };
            let mut r = attempt(sys);
            if r.as_ref().is_err_and(|e| e.contains("went away")) {
                // Find it again, then try once more.
                let _ = sys.run("bluetoothctl", &["--timeout", "5", "scan", "on"]);
                r = attempt(sys);
            }
            let r = r
                .and_then(|_| ctl(sys, &["trust", &d.mac], "trust succeeded"))
                .and_then(|_| ctl(sys, &["connect", &d.mac], "Connection successful"));
            Msg::Done(r.map_err(|e| format!("Couldn't pair with “{}”: {e}.", d.name)))
        })
    }
}

impl Page for Bluetooth {
    fn open(&mut self, cx: &Cx) -> Vec<Job> {
        self.next = Some(cx.now + REFRESH);
        self.status = None;
        self.load()
    }

    fn close(&mut self) {
        self.next = None;
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        let Some(s) = &self.snap else {
            v.push(heading("Bluetooth"));
            return v;
        };
        if self.pairing
            && let Some(p) = self.passkey.lock().unwrap().as_ref()
        {
            v.push(ask(p));
        }
        if let Some(b) = &self.busy {
            v.push(info_line(b));
        }
        if let Some(e) = self.status.as_ref().or(s.error.as_ref()) {
            v.push(error(e));
        }
        let Some(on) = s.powered else {
            return v;
        };
        v.push(switch(POWER, "Bluetooth", on));
        if !on {
            v.push(note(
                "Turn Bluetooth on to use headphones, keyboards and mice without a cable.",
            ));
            return v;
        }
        v.push(heading("My devices"));
        if s.paired.is_empty() {
            v.push(note("Nothing paired yet."));
        }
        for (i, d) in s.paired.iter().enumerate() {
            let c = self.connected(&d.mac);
            v.push(
                row(
                    PAIRED + i as Id,
                    &d.name,
                    if c { "Connected" } else { "Not connected" },
                )
                .chosen(c)
                .clickable()
                .bead("list-remove", true),
            );
        }
        v.push(heading("Other devices"));
        let others = self.unpaired();
        if self.scanning {
            v.push(note(
                "Looking for devices… make sure yours is in pairing mode.",
            ));
        } else if others.is_empty() {
            v.push(note("Put your device in pairing mode, then look for it."));
        }
        for (i, d) in others.iter().enumerate() {
            v.push(row(FOUND + i as Id, &d.name, "Click to pair").clickable());
        }
        if !self.scanning {
            v.push(buttons(&[(SCAN, "Look for devices", false)]));
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        if self.busy.is_some() && !matches!(ev, Event::Toggle(..)) {
            return vec![];
        }
        match ev {
            Event::Toggle(POWER, on) => {
                let arg = if on { "on" } else { "off" };
                let ok = if on {
                    "power on succeeded"
                } else {
                    "power off succeeded"
                };
                self.act(format!("Turning Bluetooth {arg}…"), move |sys| {
                    Msg::Done(
                        ctl(sys, &["power", arg], ok)
                            .map_err(|e| format!("Bluetooth didn't turn {arg}: {e}.")),
                    )
                })
            }
            Event::Click(SCAN) if !self.scanning => {
                self.scanning = true;
                self.status = None;
                vec![Job::new(|sys| {
                    Msg::Scanned(
                        sys.run("bluetoothctl", &["--timeout", SCAN_SECS, "scan", "on"])
                            .map(|o| parse_devices(&o))
                            .map_err(|e| e.sentence()),
                    )
                })]
            }
            Event::Click(id) if (PAIRED..FOUND).contains(&id) => {
                let Some(d) = self.paired().get((id - PAIRED) as usize).cloned() else {
                    return vec![];
                };
                let (verb, ok, doing) = if self.connected(&d.mac) {
                    ("disconnect", "Successful disconnected", "Disconnecting")
                } else {
                    ("connect", "Connection successful", "Connecting to")
                };
                self.act(format!("{doing} “{}”…", d.name), move |sys| {
                    Msg::Done(
                        ctl(sys, &[verb, &d.mac], ok)
                            .map_err(|e| format!("Couldn't {verb} “{}”: {e}.", d.name)),
                    )
                })
            }
            Event::RowBead(id, 0) if (PAIRED..FOUND).contains(&id) => {
                let Some(d) = self.paired().get((id - PAIRED) as usize).cloned() else {
                    return vec![];
                };
                self.act(format!("Forgetting “{}”…", d.name), move |sys| {
                    Msg::Done(
                        ctl(sys, &["remove", &d.mac], "has been removed")
                            .map_err(|e| format!("Couldn't forget “{}”: {e}.", d.name)),
                    )
                })
            }
            Event::Click(id) if id >= FOUND => match self.unpaired().get((id - FOUND) as usize) {
                Some(d) => self.pair(d.clone()),
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Loaded(snap) => {
                self.loading = false;
                self.snap = Some(*snap);
                vec![]
            }
            Msg::Scanned(r) => {
                self.scanning = false;
                match r {
                    Ok(found) => {
                        for d in found {
                            if !self.found.iter().any(|f| f.mac == d.mac) {
                                self.found.push(d);
                            }
                        }
                    }
                    Err(e) => self.status = Some(e),
                }
                self.load()
            }
            Msg::Done(r) => {
                self.busy = None;
                self.pairing = false;
                *self.passkey.lock().unwrap() = None;
                self.status = r.err();
                self.load()
            }
        }
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        if self.next.is_none() {
            return vec![];
        }
        if self.pairing {
            // Only redraw (the passkey); don't queue reads behind pairing.
            self.next = Some(cx.now + PAIR_POLL);
            return vec![];
        }
        self.next = Some(cx.now + REFRESH);
        if self.busy.is_some() || self.scanning {
            return vec![];
        }
        self.load()
    }

    fn wake_at(&self) -> Option<Instant> {
        match self.next {
            Some(t) if self.pairing => Some(t.min(Instant::now() + PAIR_POLL)),
            t => t,
        }
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Bluetooth",
            "Pair",
            "Headphones",
            "AirPods",
            "Wireless keyboard",
            "Wireless mouse",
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

    const PODS: &str = "30:7A:D2:74:72:08";
    const KEYS: &str = "AA:BB:CC:DD:EE:01";

    fn sys() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer(
            "bluetoothctl show",
            "Controller A4:CF:99:77:F8:89 (public)\n\tName: Safyre\n\tPowered: yes\n\tPairable: no\n",
        )
        .answer("bluetoothctl devices Paired", "Device 30:7A:D2:74:72:08 Milk’s AirPods Pro\n")
        .answer("bluetoothctl devices Connected", "")
        .answer(
            "bluetoothctl devices",
            "Device 30:7A:D2:74:72:08 Milk’s AirPods Pro\nDevice 11:22:33:44:55:66 11-22-33-44-55-66\n",
        );
        sys
    }

    fn texts(v: &[Widget]) -> Vec<String> {
        v.iter()
            .filter_map(|w| match w {
                Widget::Row { text, detail, .. } => Some(format!("{text} / {detail}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn parses_devices_and_scan_output() {
        let out = "\x1b[0;94m[bluetooth]\x1b[0m# \r[\x1b[0;92mNEW\x1b[0m] Device AA:BB:CC:DD:EE:01 Magic Keyboard\n\
                   [CHG] Device AA:BB:CC:DD:EE:01 RSSI: -60\n\
                   [NEW] Device 11:22:33:44:55:66 11-22-33-44-55-66\n\
                   Discovery started\n";
        let d = parse_devices(out);
        assert_eq!(
            d,
            [Device {
                mac: KEYS.into(),
                name: "Magic Keyboard".into()
            }]
        );
    }

    #[test]
    fn passkey_prompts() {
        let line = "[\x1b[0;93magent\x1b[0m] Passkey: \x1b[1;37m12\x1b[1;30m3456\x1b[0m";
        assert_eq!(
            prompt(line, "Keys").unwrap(),
            "Type 123456 on “Keys”, then press Enter on it."
        );
        assert!(
            prompt("[agent] Confirm passkey 004211 (yes/no): ", "Phone")
                .unwrap()
                .contains("004211")
        );
        assert_eq!(prompt("Attempting to pair with X", "X"), None);
    }

    #[test]
    fn shows_paired_and_hides_nameless() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Bluetooth::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], switch(POWER, "Bluetooth", true));
        assert_eq!(texts(&v), ["Milk’s AirPods Pro / Not connected"]);
    }

    #[test]
    fn scan_then_pair_shows_passkey_then_connects() {
        let sys = sys();
        sys.answer(
            "bluetoothctl --timeout 10 scan on",
            "Discovery started\n[NEW] Device AA:BB:CC:DD:EE:01 Magic Keyboard\n",
        )
        .answer(
            &format!("bluetoothctl --agent DisplayOnly --timeout 40 pair {KEYS}"),
            "Attempting to pair with AA:BB:CC:DD:EE:01\n[agent] Passkey: 123456\nPairing successful\n",
        )
        .answer(&format!("bluetoothctl trust {KEYS}"), "Changing AA:BB:CC:DD:EE:01 trust succeeded\n")
        .answer(&format!("bluetoothctl connect {KEYS}"), "Attempting to connect\nConnection successful\n");
        let cx = Cx::now();
        let mut p = Bluetooth::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(SCAN), &sys, &cx);
        assert_eq!(texts(&p.view(&cx))[1], "Magic Keyboard / Click to pair");
        // The passkey shows while pairing runs.
        let jobs = p.on_event(Event::Click(FOUND), &cx);
        assert!(p.wake_at().unwrap() <= Instant::now() + PAIR_POLL);
        let mut jobs: Vec<_> = jobs.into_iter().collect();
        let reply = jobs.remove(0).run(&sys);
        assert_eq!(
            p.view(&cx)[0],
            ask("Type 123456 on “Magic Keyboard”, then press Enter on it.")
        );
        let more = p.on_reply(reply, &cx);
        crate::page::settle(&mut p, more, &sys, &cx);
        assert!(p.status.is_none(), "{:?}", p.status);
        assert!(sys.ran().contains(&format!("bluetoothctl connect {KEYS}")));
        assert!(!matches!(p.view(&cx)[0], Widget::Status { .. }));
    }

    #[test]
    fn failed_pair_says_why() {
        let sys = sys();
        sys.answer(
            &format!("bluetoothctl --agent DisplayOnly --timeout 40 pair {PODS}"),
            "Failed to pair: org.bluez.Error.AuthenticationFailed\n",
        );
        let cx = Cx::now();
        let mut p = Bluetooth::default();
        opened(&mut p, &sys, &cx);
        let jobs = p.pair(Device {
            mac: PODS.into(),
            name: "Pods".into(),
        });
        crate::page::settle(&mut p, jobs, &sys, &cx);
        assert_eq!(
            p.status.as_deref(),
            Some("Couldn't pair with “Pods”: the codes didn't match, or it was turned down.")
        );
    }

    #[test]
    fn connect_forget_power() {
        let sys = sys();
        sys.answer(
            &format!("bluetoothctl connect {PODS}"),
            "Connection successful\n",
        )
        .answer(
            &format!("bluetoothctl remove {PODS}"),
            "Device has been removed\n",
        )
        .answer("bluetoothctl power off", "Changing power off succeeded\n");
        let cx = Cx::now();
        let mut p = Bluetooth::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(PAIRED), &sys, &cx);
        send(&mut p, Event::RowBead(PAIRED, 0), &sys, &cx);
        send(&mut p, Event::Toggle(POWER, false), &sys, &cx);
        assert!(p.status.is_none(), "{:?}", p.status);
        let ran = sys.ran();
        for c in ["connect", "remove", "power off"] {
            assert!(
                ran.iter()
                    .any(|r| r.starts_with(&format!("bluetoothctl {c}"))),
                "{c}"
            );
        }
    }

    #[test]
    fn no_adapter() {
        let sys = FakeSys::new();
        sys.refuse("bluetoothctl show", "No default controller available");
        let cx = Cx::now();
        let mut p = Bluetooth::default();
        opened(&mut p, &sys, &cx);
        assert_eq!(p.view(&cx), [error("No Bluetooth adapter was found.")]);
    }
}
