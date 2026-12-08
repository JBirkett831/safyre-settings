//! Battery & Power: the battery (UPower), the power mode
//! (net.hadess.PowerProfiles, from tuned-ppd), the charge limit (sysfs,
//! written through pkexec) and when to lock and sleep (`[power]` in
//! settings.toml, which meniscus applies live).

use std::{
    path::Path,
    time::{Duration, Instant},
};

use crate::{
    page::{Cx, Job, Page, Reply},
    pages::bus,
    settings::{Local, load_job},
    sys::Sys,
    ui::{Event, Id, Widget, ask, choice, error, heading, info, note},
};

const PROFILE: Id = 1;
const LIMIT: Id = 2;
const LOCK: Id = 3;
const SLEEP: Id = 4;

const BATTERY: &str = "/sys/class/power_supply/macsmc-battery";
const UPOWER: &str = "org.freedesktop.UPower";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const PPD: &str = "net.hadess.PowerProfiles";
const PPD_PATH: &str = "/net/hadess/PowerProfiles";
/// Charge limits offered (percent).
const LIMITS: [u32; 2] = [80, 100];
/// While open, the battery is read again this often.
const REFRESH: Duration = Duration::from_secs(30);
/// ...for this long after the page was last opened.
const AWAKE: Duration = Duration::from_secs(600);

/// Idle times offered for locking and sleeping: (seconds, words).
pub const IDLE: [(i64, &str); 8] = [
    (0, "Never"),
    (60, "1 min"),
    (120, "2 min"),
    (300, "5 min"),
    (600, "10 min"),
    (900, "15 min"),
    (1800, "30 min"),
    (3600, "1 hour"),
];
/// meniscus's defaults when `[power]` doesn't say.
pub const LOCK_DEFAULT: i64 = 600;
pub const SLEEP_DEFAULT: i64 = 0;

/// A choice of [`IDLE`] times; a time not on the list is added to it.
pub fn idle_choice(id: Id, label: &str, secs: i64) -> Widget {
    let mut options: Vec<String> = IDLE.iter().map(|(_, w)| w.to_string()).collect();
    let chosen = IDLE
        .iter()
        .position(|(s, _)| *s == secs)
        .unwrap_or_else(|| {
            options.push(format!("{} s", secs));
            options.len() - 1
        });
    choice(id, label, options, Some(chosen))
}

/// The seconds of [`IDLE`] option `n` (none for an extra, odd one).
pub fn idle_secs(n: usize) -> Option<i64> {
    IDLE.get(n).map(|(s, _)| *s)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Battery {
    pub percent: f64,
    /// UPower's state number.
    pub state: u32,
    /// Seconds; 0 when UPower doesn't know.
    pub to_empty: i64,
    pub to_full: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub battery: Result<Battery, String>,
    /// How much it holds now against new, in percent.
    pub health: Option<f64>,
    pub cycles: Option<u32>,
    /// (available profiles, active one), or why not.
    pub profiles: Result<(Vec<String>, String), String>,
    /// The charge limit, if this battery has one.
    pub limit: Option<u32>,
}

/// UPower's state in words.
pub fn state_words(state: u32) -> &'static str {
    match state {
        1 => "Charging",
        2 => "On battery",
        3 => "Empty",
        4 => "Full",
        5 => "Plugged in, not charging",
        6 => "Plugged in",
        _ => "Unknown",
    }
}

/// "2 h 7 min", "45 min".
pub fn duration_words(secs: i64) -> String {
    let mins = (secs + 30) / 60;
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// A profile's name in words.
pub fn profile_words(p: &str) -> String {
    match p {
        "power-saver" => "Power saver".into(),
        "balanced" => "Balanced".into(),
        "performance" => "Performance".into(),
        other => other.to_string(),
    }
}

/// Health in percent from the sysfs files (energy, else charge).
pub fn health(sys: &dyn Sys) -> Option<f64> {
    let num = |name: &str| -> Option<f64> {
        sys.read(&Path::new(BATTERY).join(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    ["energy", "charge"].iter().find_map(|k| {
        let full = num(&format!("{k}_full"))?;
        let design = num(&format!("{k}_full_design"))?;
        (design > 0.0).then(|| (full / design * 100.0).min(100.0))
    })
}

fn read_limit(sys: &dyn Sys) -> Option<u32> {
    sys.read(&Path::new(BATTERY).join("charge_control_end_threshold"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub fn read_facts(sys: &dyn Sys) -> Facts {
    let battery = bus::props(
        sys,
        UPOWER,
        DISPLAY_DEVICE,
        "org.freedesktop.UPower.Device",
        &[
            "Percentage",
            "State",
            "TimeToEmpty",
            "TimeToFull",
            "IsPresent",
        ],
    )
    .map_err(|e| e.sentence())
    .and_then(|v| {
        if v[4].as_bool() == Some(false) {
            return Err("No battery found.".into());
        }
        Ok(Battery {
            percent: v[0].as_f64().unwrap_or(0.0),
            state: v[1].as_u64().unwrap_or(0) as u32,
            to_empty: v[2].as_i64().unwrap_or(0),
            to_full: v[3].as_i64().unwrap_or(0),
        })
    });
    let profiles = bus::props(sys, PPD, PPD_PATH, PPD, &["ActiveProfile", "Profiles"])
        .map_err(|e| e.sentence())
        .map(|v| {
            let list = v[1]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p["Profile"]["data"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            (list, v[0].as_str().unwrap_or("").to_string())
        });
    let cycles = sys
        .read(&Path::new(BATTERY).join("cycle_count"))
        .ok()
        .and_then(|c| c.trim().parse().ok());
    Facts {
        battery,
        health: health(sys),
        cycles,
        profiles,
        limit: read_limit(sys),
    }
}

enum Msg {
    Facts(Box<Facts>),
    Profile(Result<String, String>),
    Limit(Result<Option<u32>, String>),
}

#[derive(Default)]
pub struct Power {
    local: Local,
    facts: Option<Facts>,
    /// A charge limit being asked for (a password dialog may be up).
    asking: Option<u32>,
    status: Option<String>,
    opened: Option<Instant>,
    read_at: Option<Instant>,
}

fn facts_job() -> Job {
    Job::new(|sys: &dyn Sys| Msg::Facts(Box::new(read_facts(sys))))
}

fn set_limit_job(n: u32) -> Job {
    Job::new(move |sys: &dyn Sys| {
        let script = format!("echo {n} > {BATTERY}/charge_control_end_threshold");
        let r = sys.converse("pkexec", &["sh", "-c", &script], &[]);
        Msg::Limit(match r {
            Ok(_) => Ok(read_limit(sys)),
            Err(e) => Err(limit_refused(&e.sentence())),
        })
    })
}

/// pkexec's refusals in plain words.
fn limit_refused(said: &str) -> String {
    if said.contains("Not authorized") || said.contains("dismissed") || said.contains("126") {
        "The charge limit wasn't changed: permission was refused.".into()
    } else {
        format!("The charge limit wasn't changed. {said}")
    }
}

impl Power {
    fn battery_view(&self, v: &mut Vec<Widget>) {
        v.push(heading("Battery"));
        let Some(f) = &self.facts else {
            v.push(note("Reading the battery…"));
            return;
        };
        match &f.battery {
            Ok(b) => {
                v.push(info("Charge", format!("{:.0} %", b.percent)));
                let held = b.state == 5 && f.limit.is_some_and(|l| l < 100);
                let state = if held {
                    format!("Plugged in, held at {} %", f.limit.unwrap_or(100))
                } else {
                    state_words(b.state).to_string()
                };
                v.push(info("State", state));
                if b.state == 1 && b.to_full > 0 {
                    v.push(info("Full in", duration_words(b.to_full)));
                } else if b.state == 2 && b.to_empty > 0 {
                    v.push(info("Time left", duration_words(b.to_empty)));
                }
            }
            Err(e) => v.push(error(e)),
        }
        if let Some(h) = f.health {
            v.push(info("Health", format!("{h:.0} % of its first capacity")));
        }
        if let Some(c) = f.cycles {
            v.push(info("Charge cycles", c.to_string()));
        }
    }
}

impl Page for Power {
    fn open(&mut self, cx: &Cx) -> Vec<Job> {
        self.opened = Some(cx.now);
        self.read_at = Some(cx.now);
        vec![load_job(), facts_job()]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        if let Some(e) = &self.local.error {
            v.push(error(e));
        }
        self.battery_view(&mut v);

        v.push(heading("Speed and battery life"));
        match self.facts.as_ref().map(|f| &f.profiles) {
            Some(Ok((list, active))) if !list.is_empty() => {
                v.push(choice(
                    PROFILE,
                    "Power mode",
                    list.iter().map(|p| profile_words(p)),
                    list.iter().position(|p| p == active),
                ));
                v.push(note(
                    "Power saver lasts longest; Performance is fastest and warmest.",
                ));
            }
            Some(Ok(_)) => v.push(note("No power modes are offered on this computer.")),
            Some(Err(e)) => v.push(error(format!("Power modes can't be read. {e}"))),
            None => {}
        }

        if let Some(f) = &self.facts
            && let Some(limit) = f.limit
        {
            v.push(heading("Charging"));
            v.push(choice(
                LIMIT,
                "Stop charging at",
                LIMITS.iter().map(|l| format!("{l} %")),
                LIMITS.iter().position(|l| *l == limit),
            ));
            if !LIMITS.contains(&limit) {
                v.push(note(format!("Now set to {limit} %.")));
            }
            v.push(note(
                "Stopping at 80 % keeps the battery healthy for longer. Changing it asks for your password.",
            ));
        }
        if let Some(n) = self.asking {
            v.push(ask(format!("Asking permission to stop charging at {n} %…")));
        }
        if let Some(s) = &self.status {
            v.push(error(s));
        }

        let s = &self.local.s;
        v.push(heading("When idle"));
        let lock = s.int(&["power", "lock_after"]).unwrap_or(LOCK_DEFAULT);
        let sleep = s.int(&["power", "sleep_after"]).unwrap_or(SLEEP_DEFAULT);
        v.push(idle_choice(LOCK, "Lock the screen after", lock));
        v.push(idle_choice(SLEEP, "Sleep after", sleep));
        v.push(note(
            "Counted from the last time you touched the keyboard or touchpad.",
        ));
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Choose(PROFILE, n) => {
                let Some(Ok((list, active))) = self.facts.as_mut().map(|f| &mut f.profiles) else {
                    return vec![];
                };
                let Some(p) = list.get(n).cloned() else {
                    return vec![];
                };
                *active = p.clone();
                vec![Job::new(move |sys: &dyn Sys| {
                    Msg::Profile(
                        bus::set_str(sys, PPD, PPD_PATH, PPD, "ActiveProfile", &p)
                            .map(|_| p)
                            .map_err(|e| e.sentence()),
                    )
                })]
            }
            Event::Choose(LIMIT, n) => {
                let Some(&want) = LIMITS.get(n) else {
                    return vec![];
                };
                if self.asking.is_some() || self.facts.as_ref().and_then(|f| f.limit) == Some(want)
                {
                    return vec![];
                }
                self.asking = Some(want);
                self.status = None;
                vec![set_limit_job(want)]
            }
            Event::Choose(id @ (LOCK | SLEEP), n) => {
                let Some(secs) = idle_secs(n) else {
                    return vec![];
                };
                let key = if id == LOCK {
                    "lock_after"
                } else {
                    "sleep_after"
                };
                vec![self.local.set(&["power", key], secs)]
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Err(reply) = self.local.take(reply) else {
            return vec![];
        };
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Facts(f) => self.facts = Some(*f),
            Msg::Profile(Ok(_)) => self.status = None,
            Msg::Profile(Err(e)) => {
                self.status = Some(format!("The power mode wasn't changed. {e}"));
                return vec![facts_job()];
            }
            Msg::Limit(r) => {
                self.asking = None;
                match r {
                    Ok(now) => {
                        if let Some(f) = &mut self.facts {
                            f.limit = now;
                        }
                        self.status = None;
                    }
                    Err(e) => self.status = Some(e),
                }
            }
        }
        vec![]
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        self.read_at = Some(cx.now);
        vec![facts_job()]
    }

    fn wake_at(&self) -> Option<Instant> {
        let opened = self.opened?;
        let next = self.read_at? + REFRESH;
        (next < opened + AWAKE).then_some(next)
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Battery",
            "Power mode",
            "Charge limit",
            "Lock the screen after",
            "Sleep after",
            "Health",
            "Power profile",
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

    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer(
            "busctl --json=short get-property org.freedesktop.UPower /org/freedesktop/UPower/devices/DisplayDevice org.freedesktop.UPower.Device Percentage State TimeToEmpty TimeToFull IsPresent",
            "{\"type\":\"d\",\"data\":8.7e+01}\n{\"type\":\"u\",\"data\":2}\n{\"type\":\"x\",\"data\":7616}\n{\"type\":\"x\",\"data\":0}\n{\"type\":\"b\",\"data\":true}\n",
        );
        sys.answer(
            "busctl --json=short get-property net.hadess.PowerProfiles /net/hadess/PowerProfiles net.hadess.PowerProfiles ActiveProfile Profiles",
            r#"{"type":"s","data":"balanced"}
{"type":"aa{sv}","data":[{"Profile":{"type":"s","data":"power-saver"},"Driver":{"type":"s","data":"tuned"}},{"Profile":{"type":"s","data":"balanced"},"Driver":{"type":"s","data":"tuned"}},{"Profile":{"type":"s","data":"performance"},"Driver":{"type":"s","data":"tuned"}}]}
"#,
        );
        sys.file(format!("{BATTERY}/energy_full"), "48370200\n");
        sys.file(format!("{BATTERY}/energy_full_design"), "58174200\n");
        sys.file(format!("{BATTERY}/charge_control_end_threshold"), "100\n");
        sys.file(format!("{BATTERY}/cycle_count"), "112\n");
        sys
    }

    fn has(v: &[Widget], w: Widget) -> bool {
        v.contains(&w)
    }

    #[test]
    fn shows_the_battery_and_modes() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Power::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(has(&v, info("Charge", "87 %")), "{v:#?}");
        assert!(has(&v, info("State", "On battery")));
        assert!(has(&v, info("Time left", "2 h 7 min")));
        assert!(has(&v, info("Health", "83 % of its first capacity")));
        assert!(has(&v, info("Charge cycles", "112")));
        assert!(has(
            &v,
            choice(
                PROFILE,
                "Power mode",
                ["Power saver", "Balanced", "Performance"],
                Some(1)
            )
        ));
        assert!(has(
            &v,
            choice(LIMIT, "Stop charging at", ["80 %", "100 %"], Some(1))
        ));
        // meniscus's defaults: lock after 10 min, never sleep.
        assert!(has(&v, idle_choice(LOCK, "Lock the screen after", 600)));
        assert!(has(&v, idle_choice(SLEEP, "Sleep after", 0)));
    }

    #[test]
    fn sets_mode_limit_and_idle_times() {
        let sys = fake();
        sys.answer(
            "busctl --timeout=120 -- set-property net.hadess.PowerProfiles /net/hadess/PowerProfiles net.hadess.PowerProfiles ActiveProfile s performance",
            "",
        );
        sys.answer(
            "pkexec sh -c echo 80 > /sys/class/power_supply/macsmc-battery/charge_control_end_threshold",
            "",
        );
        let cx = Cx::now();
        let mut p = Power::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Choose(PROFILE, 2), &sys, &cx);
        assert!(
            sys.ran()
                .iter()
                .any(|c| c.ends_with("ActiveProfile s performance"))
        );
        send(&mut p, Event::Choose(LOCK, 3), &sys, &cx);
        send(&mut p, Event::Choose(SLEEP, 7), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert_eq!(text, "[power]\nlock_after = 300\nsleep_after = 3600\n");
        // The fake pkexec doesn't really write, so the limit reads 100 still.
        send(&mut p, Event::Choose(LIMIT, 0), &sys, &cx);
        assert!(
            sys.ran()
                .iter()
                .any(|c| c.starts_with("pkexec sh -c echo 80 >"))
        );
        assert!(p.asking.is_none() && p.status.is_none());
    }

    #[test]
    fn refusals_are_said_plainly() {
        let sys = fake();
        sys.refuse(
            "pkexec sh -c echo 80 > /sys/class/power_supply/macsmc-battery/charge_control_end_threshold",
            "Error executing command as another user: Not authorized",
        );
        let cx = Cx::now();
        let mut p = Power::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Choose(LIMIT, 0), &sys, &cx);
        assert!(has(
            &p.view(&cx),
            error("The charge limit wasn't changed: permission was refused.")
        ));
        // No UPower: said, and the rest still works.
        let sys = FakeSys::new();
        let mut p = Power::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(has(&v, error("busctl isn't installed.")), "{v:#?}");
        assert!(has(&v, idle_choice(LOCK, "Lock the screen after", 600)));
    }

    #[test]
    fn words_for_times() {
        assert_eq!(duration_words(7616), "2 h 7 min");
        assert_eq!(duration_words(3600), "1 h");
        assert_eq!(duration_words(1200), "20 min");
        let Widget::Choice {
            options, chosen, ..
        } = idle_choice(1, "x", 45)
        else {
            panic!()
        };
        assert_eq!(
            (options.last().unwrap().as_str(), chosen),
            ("45 s", Some(8))
        );
        assert_eq!(idle_secs(8), None);
    }
}
