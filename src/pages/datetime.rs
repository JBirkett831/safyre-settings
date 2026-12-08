//! Date & Time: `timedatectl` — the time zone (searched), automatic time
//! (NTP), and setting the time by hand when that's off. The time shown
//! ticks while the page is open.

use std::time::{Duration, Instant};

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, RowExt, Widget, ask, button, error, field, heading, info, note, row, switch},
};

const AUTO: Id = 1;
const DATE: Id = 2;
const TIME: Id = 3;
const SET: Id = 4;
const SEARCH: Id = 5;
const ZONE: Id = 100;

/// Zones listed for a search, at most.
const MAX_ZONES: usize = 12;
/// The clock ticks this long after the page was opened.
const AWAKE: Duration = Duration::from_secs(600);

/// A wall-clock moment: (year, month, day, hour, minute, second).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Moment {
    pub y: i64,
    pub mo: u32,
    pub d: u32,
    pub h: u32,
    pub mi: u32,
    pub s: u32,
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

impl Moment {
    /// `n` seconds later.
    pub fn plus(self, n: i64) -> Moment {
        let secs = days_from_civil(self.y, self.mo, self.d) * 86400
            + (self.h * 3600 + self.mi * 60 + self.s) as i64
            + n;
        let (y, mo, d) = civil_from_days(secs.div_euclid(86400));
        let t = secs.rem_euclid(86400) as u32;
        Moment {
            y,
            mo,
            d,
            h: t / 3600,
            mi: t / 60 % 60,
            s: t % 60,
        }
    }

    /// "Tuesday 8 December 2026".
    pub fn date_words(&self) -> String {
        const DAYS: [&str; 7] = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let wd = (days_from_civil(self.y, self.mo, self.d) + 4).rem_euclid(7) as usize;
        format!(
            "{} {} {} {}",
            DAYS[wd],
            self.d,
            MONTHS[(self.mo as usize).clamp(1, 12) - 1],
            self.y
        )
    }
}

/// "2026-12-08" and "02:03:54" (or "02:03") into a moment.
pub fn parse_moment(date: &str, time: &str) -> Option<Moment> {
    let mut d = date.trim().split('-').map(|p| p.parse::<i64>().ok());
    let (y, mo, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.trim().split(':').map(|p| p.parse::<u32>().ok());
    let (h, mi) = (t.next()??, t.next()??);
    let s = t.next().flatten().unwrap_or(0);
    if d.next().is_some() || t.next().is_some() {
        return None;
    }
    let ok = (1..=12).contains(&mo)
        && day >= 1
        && civil_from_days(days_from_civil(y, mo as u32, day as u32)) == (y, mo as u32, day as u32)
        && h < 24
        && mi < 60
        && s < 60;
    ok.then_some(Moment {
        y,
        mo: mo as u32,
        d: day as u32,
        h,
        mi,
        s,
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clock {
    pub zone: String,
    pub ntp: bool,
    pub can_ntp: bool,
    pub synced: bool,
    pub now: Moment,
    /// "PST".
    pub abbrev: String,
}

/// `timedatectl show`.
pub fn parse_show(text: &str) -> Option<Clock> {
    let get = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
            .map(str::trim)
    };
    // "Tue 2026-12-08 02:03:54 PST"
    let mut parts = get("TimeUSec")?.split_whitespace().skip(1);
    let (date, time) = (parts.next()?, parts.next()?);
    Some(Clock {
        zone: get("Timezone").unwrap_or("").to_string(),
        ntp: get("NTP") == Some("yes"),
        can_ntp: get("CanNTP") == Some("yes"),
        synced: get("NTPSynchronized") == Some("yes"),
        now: parse_moment(date, time)?,
        abbrev: parts.next().unwrap_or("").to_string(),
    })
}

/// "America/Los_Angeles" → ("Los Angeles", "America").
pub fn zone_words(zone: &str) -> (String, String) {
    match zone.rsplit_once('/') {
        Some((region, city)) => (city.replace('_', " "), region.replace('_', " ")),
        None => (zone.replace('_', " "), String::new()),
    }
}

/// Zones matching every word of `query` (in any order, any case).
pub fn search_zones<'a>(zones: &'a [String], query: &str) -> Vec<&'a String> {
    let q = query.to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    zones
        .iter()
        .filter(|z| {
            let z = z.to_lowercase().replace('_', " ");
            words.iter().all(|w| z.contains(w))
        })
        .take(MAX_ZONES)
        .collect()
}

enum Msg {
    Read(Result<Clock, String>),
    Zones(Vec<String>),
    /// A change finished; the clock read again after.
    Changed(Result<(), String>),
}

#[derive(Default)]
pub struct DateTime {
    clock: Option<Result<Clock, String>>,
    /// When `clock` was read.
    read_at: Option<Instant>,
    opened: Option<Instant>,
    next_tick: Option<Instant>,
    zones: Vec<String>,
    search: String,
    date: Option<String>,
    time: Option<String>,
    busy: bool,
    status: Option<String>,
}

fn read_job() -> Job {
    Job::new(|sys: &dyn Sys| {
        Msg::Read(
            sys.run("timedatectl", &["show"])
                .map_err(|e| e.sentence())
                .and_then(|t| {
                    parse_show(&t).ok_or("timedatectl said something unexpected.".into())
                }),
        )
    })
}

/// A `timedatectl` change (it may ask for a password), then a re-read.
fn change_job(args: Vec<String>, what: &'static str) -> Job {
    Job::new(move |sys: &dyn Sys| {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        Msg::Changed(
            sys.converse("timedatectl", &a, &[])
                .map(|_| ())
                .map_err(|e| format!("{what} wasn't changed. {}", e.sentence())),
        )
    })
}

impl DateTime {
    /// The time now, ticking on from when it was read.
    fn now(&self, cx: &Cx) -> Option<Moment> {
        let Some(Ok(c)) = &self.clock else {
            return None;
        };
        let gone = self
            .read_at
            .map_or(0, |t| cx.now.saturating_duration_since(t).as_secs());
        Some(c.now.plus(gone as i64))
    }
}

impl Page for DateTime {
    fn open(&mut self, cx: &Cx) -> Vec<Job> {
        self.opened = Some(cx.now);
        self.next_tick = Some(cx.now + Duration::from_secs(1));
        let mut jobs = vec![read_job()];
        if self.zones.is_empty() {
            jobs.push(Job::new(|sys: &dyn Sys| {
                Msg::Zones(
                    sys.run("timedatectl", &["list-timezones"])
                        .map(|t| t.lines().map(|l| l.trim().to_string()).collect())
                        .unwrap_or_default(),
                )
            }));
        }
        jobs
    }

    fn view(&self, cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        let c = match &self.clock {
            None => return vec![note("Reading the clock…")],
            Some(Err(e)) => return vec![error(e)],
            Some(Ok(c)) => c,
        };
        if let Some(s) = &self.status {
            v.push(error(s));
        }
        if self.busy {
            v.push(ask("Changing it… (it may ask for your password)"));
        }
        let now = self.now(cx).unwrap_or_default();
        v.push(heading("Now"));
        v.push(info(
            "Time",
            format!("{:02}:{:02}:{:02}", now.h, now.mi, now.s),
        ));
        v.push(info("Date", now.date_words()));

        v.push(heading("Setting the time"));
        if c.can_ntp {
            v.push(switch(AUTO, "Set the time automatically", c.ntp));
            if c.ntp {
                v.push(note(if c.synced {
                    "Kept right over the internet."
                } else {
                    "Will be set over the internet once connected."
                }));
            }
        } else {
            v.push(note(
                "Automatic time isn't available (no time service is installed).",
            ));
        }
        if !c.ntp || !c.can_ntp {
            let date = format!("{:04}-{:02}-{:02}", now.y, now.mo, now.d);
            let time = format!("{:02}:{:02}", now.h, now.mi);
            v.push(field(DATE, "Date", self.date.as_deref().unwrap_or(&date)).hint("2026-12-31"));
            v.push(field(TIME, "Time", self.time.as_deref().unwrap_or(&time)).hint("13:45"));
            v.push(button(SET, "Set date and time"));
        }

        v.push(heading("Time zone"));
        let (city, region) = zone_words(&c.zone);
        let zone = match (region.is_empty(), c.abbrev.is_empty()) {
            (false, false) => format!("{city}, {region} ({})", c.abbrev),
            (false, true) => format!("{city}, {region}"),
            (true, false) => format!("{city} ({})", c.abbrev),
            (true, true) => city,
        };
        v.push(info("Current", zone));
        v.push(field(SEARCH, "Search", &self.search).hint("Type a city or region"));
        let hits = search_zones(&self.zones, &self.search);
        if !self.search.trim().is_empty() && hits.is_empty() {
            v.push(note("No time zone matches that."));
        }
        for (i, z) in hits.into_iter().enumerate() {
            let (city, region) = zone_words(z);
            v.push(
                row(ZONE + i as Id, city, region)
                    .clickable()
                    .chosen(*z == c.zone),
            );
        }
        v
    }

    fn on_event(&mut self, ev: Event, cx: &Cx) -> Vec<Job> {
        if self.busy {
            return vec![];
        }
        let job = match ev {
            Event::Toggle(AUTO, on) => {
                change_job(vec!["set-ntp".into(), on.to_string()], "Automatic time")
            }
            Event::Edit(DATE, t) => {
                self.date = Some(t);
                return vec![];
            }
            Event::Edit(TIME, t) => {
                self.time = Some(t);
                return vec![];
            }
            Event::Click(SET) | Event::Submit(DATE | TIME, _) => {
                let now = self.now(cx).unwrap_or_default();
                let date = self
                    .date
                    .clone()
                    .unwrap_or_else(|| format!("{:04}-{:02}-{:02}", now.y, now.mo, now.d));
                let time = self
                    .time
                    .clone()
                    .unwrap_or_else(|| format!("{:02}:{:02}", now.h, now.mi));
                let Some(m) = parse_moment(&date, &time) else {
                    self.status =
                        Some("Write the date like 2026-12-31 and the time like 13:45.".into());
                    return vec![];
                };
                let at = format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    m.y, m.mo, m.d, m.h, m.mi, m.s
                );
                change_job(vec!["set-time".into(), at], "The time")
            }
            Event::Edit(SEARCH, t) | Event::Submit(SEARCH, t) => {
                self.search = t;
                return vec![];
            }
            Event::Click(id) if id >= ZONE => {
                let hits = search_zones(&self.zones, &self.search);
                let Some(z) = hits.get((id - ZONE) as usize) else {
                    return vec![];
                };
                let z = z.to_string();
                self.search.clear();
                change_job(vec!["set-timezone".into(), z], "The time zone")
            }
            _ => return vec![],
        };
        self.busy = true;
        self.status = None;
        vec![job]
    }

    fn on_reply(&mut self, reply: Reply, cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Read(r) => {
                self.clock = Some(r);
                self.read_at = Some(cx.now);
            }
            Msg::Zones(z) => self.zones = z,
            Msg::Changed(r) => {
                self.busy = false;
                self.status = r.err();
                self.date = None;
                self.time = None;
                return vec![read_job()];
            }
        }
        vec![]
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        // On the next whole second of the clock as read.
        let since = self
            .read_at
            .map_or(Duration::ZERO, |t| cx.now.saturating_duration_since(t));
        let rest = Duration::from_millis(1000 - (since.as_millis() % 1000) as u64);
        self.next_tick = Some(cx.now + rest);
        vec![]
    }

    fn wake_at(&self) -> Option<Instant> {
        let next = self.next_tick?;
        (next < self.opened? + AWAKE).then_some(next)
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Time zone",
            "Set the time automatically",
            "Date",
            "Time",
            "Clock",
            "NTP",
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

    const SHOW: &str = "Timezone=America/Los_Angeles\nLocalRTC=no\nCanNTP=yes\nNTP=yes\nNTPSynchronized=yes\nTimeUSec=Tue 2026-12-08 02:03:54 PST\nRTCTimeUSec=Tue 2026-12-08 10:03:54 UTC\n";

    fn fake(show: &str) -> FakeSys {
        let sys = FakeSys::new();
        sys.answer("timedatectl show", show);
        sys.answer(
            "timedatectl list-timezones",
            "Africa/Abidjan\nAmerica/Los_Angeles\nAmerica/New_York\nEurope/Berlin\nUTC\n",
        );
        sys
    }

    #[test]
    fn reads_and_ticks() {
        let sys = fake(SHOW);
        let cx = Cx::now();
        let mut p = DateTime::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(v.contains(&info("Time", "02:03:54")), "{v:#?}");
        assert!(v.contains(&info("Date", "Tuesday 8 December 2026")));
        assert!(v.contains(&info("Current", "Los Angeles, America (PST)")));
        assert!(v.contains(&switch(AUTO, "Set the time automatically", true)));
        assert!(!v.iter().any(|w| w.id() == Some(DATE)), "no manual fields");
        let later = Cx {
            now: cx.now + Duration::from_secs(22 * 3600),
        };
        let v = p.view(&later);
        assert!(v.contains(&info("Time", "00:03:54")));
        assert!(v.contains(&info("Date", "Wednesday 9 December 2026")));
        assert!(p.wake_at().is_some());
        p.tick(&later);
        assert!(p.wake_at().is_none(), "stops ticking after a while");
    }

    #[test]
    fn searches_and_sets_zone() {
        let sys = fake(SHOW);
        sys.answer("timedatectl set-timezone Europe/Berlin", "");
        let cx = Cx::now();
        let mut p = DateTime::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Edit(SEARCH, "berl".into()), &sys, &cx);
        let v = p.view(&cx);
        assert!(
            v.contains(&row(ZONE, "Berlin", "Europe").clickable()),
            "{v:#?}"
        );
        send(&mut p, Event::Click(ZONE), &sys, &cx);
        assert!(
            sys.ran()
                .contains(&"timedatectl set-timezone Europe/Berlin".into())
        );
        assert_eq!(sys.ran().last().unwrap(), "timedatectl show", "read again");
        assert!(p.search.is_empty() && !p.busy);
    }

    #[test]
    fn manual_time_when_automatic_is_off() {
        let sys = fake(&SHOW.replace("NTP=yes", "NTP=no"));
        sys.answer("timedatectl set-time 2026-12-31 13:45:00", "");
        sys.refuse("timedatectl set-ntp true", "Access denied");
        let cx = Cx::now();
        let mut p = DateTime::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(v.contains(&field(DATE, "Date", "2026-12-08").hint("2026-12-31")));
        send(&mut p, Event::Edit(TIME, "25:00".into()), &sys, &cx);
        send(&mut p, Event::Click(SET), &sys, &cx);
        assert!(p.status.as_deref().unwrap().starts_with("Write the date"));
        send(&mut p, Event::Edit(DATE, "2026-12-31".into()), &sys, &cx);
        send(&mut p, Event::Edit(TIME, "13:45".into()), &sys, &cx);
        send(&mut p, Event::Click(SET), &sys, &cx);
        assert!(
            sys.ran()
                .contains(&"timedatectl set-time 2026-12-31 13:45:00".into())
        );
        assert_eq!(p.status, None);
        send(&mut p, Event::Toggle(AUTO, true), &sys, &cx);
        assert_eq!(
            p.status.as_deref(),
            Some("Automatic time wasn't changed. timedatectl didn't work: Access denied.")
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            parse_moment("2024-02-29", "1:02"),
            Some(Moment {
                y: 2024,
                mo: 2,
                d: 29,
                h: 1,
                mi: 2,
                s: 0
            })
        );
        assert_eq!(parse_moment("2026-02-29", "1:02"), None);
        assert_eq!(parse_moment("2026-1-1", "12:60"), None);
        let m = parse_moment("2026-12-31", "23:59:59").unwrap().plus(1);
        assert_eq!(m.date_words(), "Friday 1 January 2027");
        assert_eq!(zone_words("UTC"), ("UTC".into(), String::new()));
        let z: Vec<String> = ["America/New_York".into()].to_vec();
        assert_eq!(search_zones(&z, "york new").len(), 1);
    }
}
