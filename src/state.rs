//! The app's state, apart from the pages' own: which screen is showing,
//! search, focus, scrolling, dragging. Pure: input in, jobs out.

use std::time::{Duration, Instant};

use crate::{
    page::{Cx, Job, Page, Reply},
    pages,
    ui::{Event, Id, Widget, snap},
};

/// How long zooming into or out of a page takes.
pub const ZOOM: Duration = Duration::from_millis(280);
/// One wheel notch is this many px; over a slider it moves one step.
pub const NOTCH: f32 = 40.0;
/// Search shows at most this many results.
pub const MAX_HITS: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Page(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct Zoom {
    pub start: Instant,
    pub inward: bool,
    /// The page zoomed into or out of.
    pub page: usize,
}

/// A search result: a page, or one setting on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub page: usize,
    pub label: Option<String>,
}

/// What a spot on screen does when clicked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    /// A page bead on the home ring.
    Page(usize),
    /// A search result.
    Hit(usize),
    /// The back bead.
    Back,
    /// The outer ring round a page: home.
    Ring,
    /// A switch, and what it would become.
    Toggle(Id, bool),
    /// A slider's tube, from `x0`, `w` wide.
    Tube {
        id: Id,
        x0: f32,
        w: f32,
    },
    Choice(Id, usize),
    Row(Id),
    RowBead(Id, usize),
    Field(Id),
    Button(Id),
    Swatch(Id, usize),
    /// Inside the window, on nothing.
    Empty,
    /// Outside the window's oval (meniscus cuts it off).
    Outside,
}

/// A slider being dragged.
#[derive(Debug, Clone, Copy)]
struct Drag {
    id: Id,
    x0: f32,
    w: f32,
    value: f64,
}

/// Jobs to send, each with the page it's for.
pub type Jobs = Vec<(usize, Job)>;

pub struct State {
    pub pages: Vec<Box<dyn Page>>,
    pub screen: Screen,
    pub search: Option<String>,
    /// The search result Enter opens.
    pub pick: usize,
    /// The field being typed in.
    pub focus: Option<Id>,
    pub scroll: f32,
    /// Set by the scene: how far the page can scroll.
    pub max_scroll: f32,
    /// A setting to scroll to (opened from search); the scene does it.
    pub seek: Option<String>,
    pub zoom: Option<Zoom>,
    drag: Option<Drag>,
    wheel: f32,
    /// The time shown on the home screen ("3:42 PM"), if it could be read.
    pub clock: Option<String>,
    /// Reads the local (hour, minute); tests swap it.
    pub clock_source: fn() -> Option<(u32, u32)>,
    /// When the clock is read again (the next whole minute), on the
    /// monotonic clock and on the wall clock (which moves during sleep).
    clock_due: Option<(Instant, std::time::SystemTime)>,
}

impl Default for State {
    fn default() -> Self {
        State::new(pages::ALL.iter().map(|e| (e.make)()).collect())
    }
}

fn tag(page: usize, jobs: Vec<Job>) -> Jobs {
    jobs.into_iter().map(|j| (page, j)).collect()
}

impl State {
    pub fn new(pages: Vec<Box<dyn Page>>) -> State {
        State {
            pages,
            screen: Screen::Home,
            search: None,
            pick: 0,
            focus: None,
            scroll: 0.0,
            max_scroll: 0.0,
            seek: None,
            zoom: None,
            drag: None,
            wheel: 0.0,
            clock: None,
            clock_source: crate::clock::local_now,
            clock_due: None,
        }
    }

    pub fn page(&self) -> Option<usize> {
        match self.screen {
            Screen::Page(i) => Some(i),
            Screen::Home => None,
        }
    }

    /// The current page's widgets.
    pub fn view(&self, cx: &Cx) -> Vec<Widget> {
        self.page()
            .map(|i| self.pages[i].view(cx))
            .unwrap_or_default()
    }

    /// 0 → 1 over a zoom; 1 when none.
    pub fn zoom_progress(&self, now: Instant) -> f32 {
        self.zoom.map_or(1.0, |z| {
            let t = now.saturating_duration_since(z.start).as_secs_f32() / ZOOM.as_secs_f32();
            let t = t.clamp(0.0, 1.0);
            // Ease out.
            1.0 - (1.0 - t) * (1.0 - t)
        })
    }

    /// What search finds: page names first, then settings on them.
    pub fn hits(&self, cx: &Cx) -> Vec<Hit> {
        let Some(q) = self.search.as_deref() else {
            return vec![];
        };
        let q = q.trim().to_lowercase();
        if q.is_empty() {
            return vec![];
        }
        // 0: starts with, 1: a word starts with, 2: contains.
        let rank = |s: &str| {
            let s = s.to_lowercase();
            if s.starts_with(&q) {
                Some(0)
            } else if s
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(&q))
            {
                Some(1)
            } else if s.contains(&q) {
                Some(2)
            } else {
                None
            }
        };
        let mut found: Vec<(usize, Hit)> = Vec::new();
        for (i, entry) in pages::ALL.iter().enumerate() {
            if let Some(r) = rank(entry.name) {
                found.push((
                    r,
                    Hit {
                        page: i,
                        label: None,
                    },
                ));
            }
        }
        for (i, page) in self.pages.iter().enumerate() {
            let view = page.view(cx);
            let labels = page
                .words()
                .iter()
                .copied()
                .chain(view.iter().filter_map(Widget::label));
            for l in labels {
                if let Some(r) = rank(l) {
                    let hit = Hit {
                        page: i,
                        label: Some(l.to_string()),
                    };
                    let same = |h: &Hit| {
                        h.page == i
                            && h.label
                                .as_deref()
                                .is_some_and(|x| x.eq_ignore_ascii_case(l))
                    };
                    if !found.iter().any(|(_, h)| same(h)) {
                        found.push((3 + r, hit));
                    }
                }
            }
        }
        found.sort_by_key(|(r, _)| *r);
        found.into_iter().map(|(_, h)| h).take(MAX_HITS).collect()
    }

    pub fn open(&mut self, i: usize, now: Instant) -> Jobs {
        if i >= self.pages.len() {
            return vec![];
        }
        if let Screen::Page(j) = self.screen
            && j != i
        {
            self.pages[j].close();
        }
        self.screen = Screen::Page(i);
        self.zoom = Some(Zoom {
            start: now,
            inward: true,
            page: i,
        });
        self.search = None;
        self.focus = None;
        self.scroll = 0.0;
        self.drag = None;
        tag(i, self.pages[i].open(&Cx { now }))
    }

    pub fn home(&mut self, now: Instant) {
        if let Screen::Page(i) = self.screen {
            self.pages[i].close();
            self.zoom = Some(Zoom {
                start: now,
                inward: false,
                page: i,
            });
        }
        self.screen = Screen::Home;
        self.focus = None;
        self.drag = None;
        self.seek = None;
    }

    /// Send `ev` to the page showing.
    pub fn event(&mut self, ev: Event, now: Instant) -> Jobs {
        match self.page() {
            Some(i) => {
                let jobs = tag(i, self.pages[i].on_event(ev, &Cx { now }));
                self.claim_focus(i, now);
                jobs
            }
            None => vec![],
        }
    }

    pub fn reply(&mut self, page: usize, reply: Reply, now: Instant) -> Jobs {
        match self.pages.get_mut(page) {
            Some(p) => {
                let jobs = tag(page, p.on_reply(reply, &Cx { now }));
                self.claim_focus(page, now);
                jobs
            }
            None => vec![],
        }
    }

    /// If page `i` (showing) wants a field typed into, focus it and
    /// scroll it into view.
    fn claim_focus(&mut self, i: usize, now: Instant) {
        let Some(id) = self.pages[i].take_focus() else {
            return;
        };
        if self.page() != Some(i) {
            return;
        }
        let label = self.view(&Cx { now }).into_iter().find_map(|w| match w {
            Widget::Field { id: f, label, .. } if f == id => Some(label),
            _ => None,
        });
        if let Some(label) = label {
            self.focus = Some(id);
            self.seek = Some(label);
        }
    }

    pub fn tick(&mut self, now: Instant) -> Jobs {
        let cx = Cx { now };
        let mut jobs = Vec::new();
        for (i, p) in self.pages.iter_mut().enumerate() {
            if p.wake_at().is_some_and(|t| t <= now) {
                jobs.extend(tag(i, p.tick(&cx)));
            }
        }
        jobs
    }

    pub fn wake_at(&self) -> Option<Instant> {
        let clock = self
            .clock_due
            .map(|(due, _)| due)
            .filter(|_| self.screen == Screen::Home);
        self.pages
            .iter()
            .filter_map(|p| p.wake_at())
            .chain(clock)
            .min()
    }

    /// On the home screen, read the time when a new minute has begun.
    /// (Here, for tests; the app reads it off the UI thread, see
    /// [`State::clock_wanted`].)
    pub fn refresh_clock(&mut self, now: Instant) {
        self.refresh_clock_at(now, std::time::SystemTime::now());
    }

    /// `refresh_clock` at a given wall-clock time.
    pub fn refresh_clock_at(&mut self, now: Instant, wall: std::time::SystemTime) {
        if self.clock_wanted_at(now, wall) {
            self.set_clock((self.clock_source)());
        }
    }

    /// Whether the time should be read now (on the home screen, when a new
    /// minute has begun). If so, it is taken as read until the next minute:
    /// hand what `clock_source` says to [`State::set_clock`].
    pub fn clock_wanted(&mut self, now: Instant) -> bool {
        self.clock_wanted_at(now, std::time::SystemTime::now())
    }

    fn clock_wanted_at(&mut self, now: Instant, wall: std::time::SystemTime) -> bool {
        if self.screen != Screen::Home {
            self.clock_due = None;
            return false;
        }
        if self
            .clock_due
            .is_some_and(|(due, wall_due)| now < due && wall < wall_due)
        {
            return false;
        }
        let wait = crate::clock::next_minute(wall);
        self.clock_due = Some((now + wait, wall + wait));
        true
    }

    /// The local (hour, minute) just read, if it could be.
    pub fn set_clock(&mut self, hm: Option<(u32, u32)>) {
        self.clock = hm.map(|(h, m)| crate::clock::twelve_hour(h, m));
    }

    fn field_text(&self, id: Id, cx: &Cx) -> Option<String> {
        self.view(cx).into_iter().find_map(|w| match w {
            Widget::Field { id: f, text, .. } if f == id => Some(text),
            _ => None,
        })
    }

    fn slider(&self, id: Id, cx: &Cx) -> Option<(f64, f64, f64, f64)> {
        self.view(cx).into_iter().find_map(|w| match w {
            Widget::Slider {
                id: s,
                value,
                min,
                max,
                step,
                ..
            } if s == id => Some((value, min, max, step)),
            _ => None,
        })
    }

    /// Typed text: into the focused field, else into search.
    pub fn type_text(&mut self, text: &str, now: Instant) -> Jobs {
        let cx = Cx { now };
        if let Some(id) = self.focus {
            let t = self.field_text(id, &cx).unwrap_or_default() + text;
            return self.event(Event::Edit(id, t), now);
        }
        if text.trim().is_empty() && self.search.is_none() {
            return vec![];
        }
        if self.page().is_some() {
            self.home(now);
        }
        self.search.get_or_insert_with(String::new).push_str(text);
        self.pick = 0;
        vec![]
    }

    pub fn erase(&mut self, now: Instant) -> Jobs {
        let cx = Cx { now };
        if let Some(id) = self.focus {
            let mut t = self.field_text(id, &cx).unwrap_or_default();
            t.pop();
            return self.event(Event::Edit(id, t), now);
        }
        if let Some(s) = &mut self.search {
            s.pop();
            if s.is_empty() {
                self.search = None;
            }
            self.pick = 0;
        }
        vec![]
    }

    pub fn enter(&mut self, now: Instant) -> Jobs {
        let cx = Cx { now };
        if let Some(id) = self.focus {
            let t = self.field_text(id, &cx).unwrap_or_default();
            return self.event(Event::Submit(id, t), now);
        }
        if self.search.is_some() {
            let hits = self.hits(&cx);
            if let Some(h) = hits.get(self.pick).or(hits.first()).cloned() {
                return self.open_hit(h, now);
            }
        }
        vec![]
    }

    fn open_hit(&mut self, h: Hit, now: Instant) -> Jobs {
        let jobs = self.open(h.page, now);
        self.seek = h.label;
        jobs
    }

    pub fn escape(&mut self, now: Instant) {
        if self.focus.is_some() {
            self.focus = None;
        } else if self.search.is_some() {
            self.search = None;
        } else {
            self.home(now);
        }
    }

    /// Up/down through search results.
    pub fn next(&mut self, by: i32, now: Instant) {
        let n = self.hits(&Cx { now }).len();
        if n > 0 {
            self.pick = (self.pick as i32 + by).rem_euclid(n as i32) as usize;
        }
    }

    pub fn click(&mut self, target: Target, x: f32, now: Instant) -> Jobs {
        if !matches!(target, Target::Field(_)) {
            self.focus = None;
        }
        match target {
            Target::Page(i) => self.open(i, now),
            Target::Hit(n) => {
                let hits = self.hits(&Cx { now });
                match hits.get(n).cloned() {
                    Some(h) => self.open_hit(h, now),
                    None => vec![],
                }
            }
            Target::Back | Target::Ring => {
                self.home(now);
                vec![]
            }
            Target::Toggle(id, on) => self.event(Event::Toggle(id, on), now),
            Target::Tube { id, x0, w } => {
                let Some((_, min, max, step)) = self.slider(id, &Cx { now }) else {
                    return vec![];
                };
                let value = snap(
                    min + ((x - x0) / w.max(1.0)).clamp(0.0, 1.0) as f64 * (max - min),
                    min,
                    max,
                    step,
                );
                self.drag = Some(Drag { id, x0, w, value });
                self.event(
                    Event::Slide {
                        id,
                        value,
                        done: false,
                    },
                    now,
                )
            }
            Target::Choice(id, n) => self.event(Event::Choose(id, n), now),
            Target::Row(id) | Target::Button(id) => self.event(Event::Click(id), now),
            Target::RowBead(id, n) => self.event(Event::RowBead(id, n), now),
            Target::Field(id) => {
                self.focus = Some(id);
                vec![]
            }
            Target::Swatch(id, n) => self.event(Event::Swatch(id, n), now),
            Target::Empty | Target::Outside => vec![],
        }
    }

    /// The pointer moved to `x` with the button down.
    pub fn drag_to(&mut self, x: f32, now: Instant) -> Jobs {
        let Some(d) = self.drag else {
            return vec![];
        };
        let Some((_, min, max, step)) = self.slider(d.id, &Cx { now }) else {
            return vec![];
        };
        let value = snap(
            min + ((x - d.x0) / d.w.max(1.0)).clamp(0.0, 1.0) as f64 * (max - min),
            min,
            max,
            step,
        );
        if value == d.value {
            return vec![];
        }
        self.drag = Some(Drag { value, ..d });
        self.event(
            Event::Slide {
                id: d.id,
                value,
                done: false,
            },
            now,
        )
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn release(&mut self, now: Instant) -> Jobs {
        match self.drag.take() {
            Some(d) => self.event(
                Event::Slide {
                    id: d.id,
                    value: d.value,
                    done: true,
                },
                now,
            ),
            None => vec![],
        }
    }

    /// The wheel turned by `dy` px (down positive) over `target`.
    pub fn wheel(&mut self, target: Target, dy: f32, now: Instant) -> Jobs {
        if let Target::Tube { id, .. } = target
            && let Some((value, min, max, step)) = self.slider(id, &Cx { now })
        {
            self.wheel += dy;
            let steps = (self.wheel / NOTCH).trunc();
            if steps == 0.0 {
                return vec![];
            }
            self.wheel -= steps * NOTCH;
            // Up is more.
            let value = snap(value - steps as f64 * step, min, max, step);
            return self.event(
                Event::Slide {
                    id,
                    value,
                    done: true,
                },
                now,
            );
        }
        self.wheel = 0.0;
        if self.page().is_some() {
            self.scroll = (self.scroll + dy).clamp(0.0, self.max_scroll.max(0.0));
        }
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        sys::FakeSys,
        ui::{field, slider},
    };
    use std::sync::{Arc, Mutex};

    /// A page that records its events.
    struct Probe {
        events: Arc<Mutex<Vec<Event>>>,
        text: String,
    }

    impl Page for Probe {
        fn view(&self, _cx: &Cx) -> Vec<Widget> {
            vec![
                field(1, "Name", &self.text),
                slider(2, "Volume level", 50.0, (0.0, 100.0, 5.0), ""),
            ]
        }
        fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
            if let Event::Edit(_, t) = &ev {
                self.text = t.clone();
            }
            self.events.lock().unwrap().push(ev);
            vec![]
        }
        fn take_focus(&mut self) -> Option<Id> {
            let asked = self.events.lock().unwrap().last() == Some(&Event::Click(9));
            asked.then_some(1)
        }
    }

    fn probe() -> (State, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut pages: Vec<Box<dyn Page>> = pages::ALL.iter().map(|e| (e.make)()).collect();
        pages[0] = Box::new(Probe {
            events: events.clone(),
            text: String::new(),
        });
        (State::new(pages), events)
    }

    #[test]
    fn search_finds_pages_then_settings_and_enter_opens() {
        let now = Instant::now();
        let mut s = State::default();
        s.type_text("dis", now);
        let hits = s.hits(&Cx { now });
        assert_eq!(
            hits[0],
            Hit {
                page: 3,
                label: None
            }
        );
        s.erase(now);
        s.erase(now);
        s.erase(now);
        assert!(s.search.is_none());
        s.type_text("bright", now);
        let hits = s.hits(&Cx { now });
        assert_eq!(
            hits[0],
            Hit {
                page: 3,
                label: Some("Brightness".into())
            }
        );
        s.enter(now);
        assert_eq!(s.screen, Screen::Page(3));
        assert_eq!(s.seek.as_deref(), Some("Brightness"));
        assert!(s.search.is_none());
    }

    #[test]
    fn typing_on_a_page_searches_unless_a_field_has_focus() {
        let now = Instant::now();
        let (mut s, events) = probe();
        s.open(0, now);
        s.click(Target::Field(1), 0.0, now);
        s.type_text("a", now);
        s.type_text("b", now);
        s.erase(now);
        s.enter(now);
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                Event::Edit(1, "a".into()),
                Event::Edit(1, "ab".into()),
                Event::Edit(1, "a".into()),
                Event::Submit(1, "a".into()),
            ]
        );
        s.escape(now);
        assert_eq!(s.focus, None);
        s.type_text("k", now);
        assert_eq!(s.screen, Screen::Home);
        assert_eq!(s.search.as_deref(), Some("k"));
        s.escape(now);
        assert!(s.search.is_none());
    }

    #[test]
    fn a_page_asking_for_a_password_gets_typing() {
        let now = Instant::now();
        let (mut s, events) = probe();
        s.open(0, now);
        // A click on the probe's row makes it ask for field 1.
        s.click(Target::Row(9), 0.0, now);
        assert_eq!(s.focus, Some(1));
        assert_eq!(s.seek.as_deref(), Some("Name"));
        s.type_text("x", now);
        assert!(s.search.is_none() && s.page() == Some(0));
        assert_eq!(
            events.lock().unwrap().last(),
            Some(&Event::Edit(1, "x".into()))
        );
    }

    #[test]
    fn slider_drag_and_wheel() {
        let now = Instant::now();
        let (mut s, events) = probe();
        s.open(0, now);
        let tube = Target::Tube {
            id: 2,
            x0: 100.0,
            w: 200.0,
        };
        s.click(tube, 151.0, now);
        s.drag_to(152.0, now); // same step: nothing
        s.drag_to(400.0, now);
        s.release(now);
        s.release(now);
        s.wheel(tube, -20.0, now);
        s.wheel(tube, -20.0, now);
        let slide = |value, done| Event::Slide { id: 2, value, done };
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                slide(25.0, false),
                slide(100.0, false),
                slide(100.0, true),
                slide(55.0, true),
            ]
        );
    }

    #[test]
    fn escape_goes_home_and_ring_too() {
        let now = Instant::now();
        let mut s = State::default();
        s.click(Target::Page(14), 0.0, now);
        assert_eq!(s.screen, Screen::Page(14));
        s.escape(now);
        assert_eq!(s.screen, Screen::Home);
        s.click(Target::Page(14), 0.0, now);
        s.click(Target::Ring, 0.0, now);
        assert_eq!(s.screen, Screen::Home);
        assert!(!s.zoom.unwrap().inward);
    }

    #[test]
    fn jobs_are_tagged_with_their_page() {
        let now = Instant::now();
        let mut s = State::default();
        let jobs = s.open(6, now);
        assert!(!jobs.is_empty());
        let sys = FakeSys::new();
        for (page, job) in jobs {
            assert_eq!(page, 6);
            let more = s.reply(page, job.run(&sys), now);
            assert!(more.is_empty());
        }
    }

    #[test]
    fn scroll_is_clamped() {
        let now = Instant::now();
        let mut s = State::default();
        s.open(14, now);
        s.max_scroll = 100.0;
        s.wheel(Target::Empty, 500.0, now);
        assert_eq!(s.scroll, 100.0);
        s.wheel(Target::Empty, -900.0, now);
        assert_eq!(s.scroll, 0.0);
    }
    #[test]
    fn home_shows_the_time_and_wakes_for_the_next_minute() {
        let mut s = State {
            clock_source: || Some((15, 42)),
            ..State::default()
        };
        let now = Instant::now();
        s.refresh_clock(now);
        assert_eq!(s.clock.as_deref(), Some("3:42 PM"));
        let wake = s.wake_at().unwrap();
        assert!(wake > now && wake <= now + Duration::from_secs(60));
        // Not read again before the minute is up.
        s.clock_source = || Some((15, 43));
        s.refresh_clock(now);
        assert_eq!(s.clock.as_deref(), Some("3:42 PM"));
        s.refresh_clock(wake);
        assert_eq!(s.clock.as_deref(), Some("3:43 PM"));
    }

    #[test]
    fn the_clock_catches_up_after_sleep() {
        let mut s = State {
            clock_source: || Some((9, 0)),
            ..State::default()
        };
        let now = Instant::now();
        let wall = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_020);
        s.refresh_clock_at(now, wall);
        assert_eq!(s.clock.as_deref(), Some("9:00 AM"));
        // Asleep for an hour: the monotonic clock didn't move, the wall did.
        s.clock_source = || Some((10, 0));
        s.refresh_clock_at(now, wall + Duration::from_secs(3600));
        assert_eq!(s.clock.as_deref(), Some("10:00 AM"));
    }

    #[test]
    fn no_clock_when_the_time_cant_be_read() {
        let mut s = State {
            clock_source: || None,
            ..State::default()
        };
        s.refresh_clock(Instant::now());
        assert_eq!(s.clock, None);
    }

    #[test]
    fn the_clock_sleeps_on_a_page() {
        let mut s = State {
            clock_source: || Some((1, 2)),
            screen: Screen::Page(0),
            ..State::default()
        };
        s.refresh_clock(Instant::now());
        assert_eq!(s.clock, None);
    }

    #[test]
    fn the_app_reads_the_clock_once_a_minute_elsewhere() {
        let mut s = State {
            clock_source: || panic!("not read on the UI thread"),
            ..State::default()
        };
        let now = Instant::now();
        assert!(s.clock_wanted(now));
        assert!(!s.clock_wanted(now), "asked once per minute");
        s.set_clock(Some((15, 42)));
        assert_eq!(s.clock.as_deref(), Some("3:42 PM"));
    }
}
