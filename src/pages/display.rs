//! Display: brightness (brightnessctl), each screen's resolution, scale,
//! on/off and place (settings.toml `[display."<connector>"]`, screens from
//! meniscus's outputs.json). Night light isn't drawn by meniscus yet, so
//! the page says so instead of showing controls that do nothing.
//!
//! A resolution change, or turning a screen off, goes back by itself after
//! 15 s unless "Keep" is pressed — the screen might show nothing.

use std::time::{Duration, Instant};

use crate::{
    greeter,
    meniscus::{self, Mode, Output},
    page::{Cx, Job, Page, Reply},
    settings::{Local, load_job, round},
    sys::Sys,
    ui::{
        Event, Id, Widget, ask, button, buttons, choice, error, heading, info_line, note, slider,
        switch,
    },
};

/// The MacBook's panel backlight.
pub const BACKLIGHT: &str = "apple-panel-bl";
/// How long a risky change waits for "Keep".
pub const REVERT_AFTER: Duration = Duration::from_secs(15);

const BRIGHTNESS: Id = 1;
const KEEP: Id = 2;
const UNDO: Id = 3;
const LOGIN: Id = 4;
// Per screen: base + screen index.
const ON: Id = 100;
const MODE: Id = 200;
const SCALE: Id = 300;
const PLACE: Id = 400;

const PLACES: [&str; 4] = ["Left of", "Right of", "Above", "Below"];

enum Msg {
    Outputs(Result<Vec<Output>, String>),
    /// Brightness now, in percent.
    Bright(Result<f64, String>),
    BrightSet(Result<(), String>),
}

/// A change that goes back unless kept.
#[derive(Debug, Clone)]
struct Revert {
    output: String,
    /// "mode" or "enabled".
    key: &'static str,
    old: toml_edit::Value,
    deadline: Instant,
    next_tick: Instant,
}

#[derive(Default)]
pub struct Display {
    local: Local,
    outputs: Option<Result<Vec<Output>, String>>,
    /// None: not read yet. Err: no brightness control.
    bright: Option<Result<f64, String>>,
    bright_busy: bool,
    bright_want: Option<f64>,
    bright_error: Option<String>,
    revert: Option<Revert>,
    /// What just happened ("Went back…", or why not).
    status: Option<(String, bool)>,
    /// The last "Use on the login screen": done, or why not.
    login: Option<Result<(), String>>,
}

fn read_brightness(sys: &dyn Sys) -> Result<f64, String> {
    let out = sys
        .run("brightnessctl", &["-m", "-d", BACKLIGHT, "info"])
        .map_err(|e| match e {
            crate::sys::Failure::Missing(_) => e.sentence(),
            _ => "This screen's brightness can't be changed here.".to_string(),
        })?;
    // apple-panel-bl,backlight,5,1%,509
    let f: Vec<&str> = out.trim().split(',').collect();
    let cur: f64 = f.get(2).and_then(|s| s.parse().ok()).ok_or("bad")?;
    let max: f64 = f.get(4).and_then(|s| s.parse().ok()).ok_or("bad")?;
    if max <= 0.0 {
        return Err("This screen's brightness can't be read.".into());
    }
    Ok((cur / max * 100.0).round())
}

fn set_brightness(percent: f64) -> Job {
    Job::new(move |sys| {
        let arg = format!("{}%", percent.round() as i64);
        Msg::BrightSet(
            sys.run("brightnessctl", &["-q", "-d", BACKLIGHT, "set", &arg])
                .map(|_| ())
                .map_err(|e| e.sentence()),
        )
    })
}

fn read_outputs() -> Job {
    Job::new(|sys| Msg::Outputs(meniscus::outputs(sys)))
}

/// A screen's size on the desk, in logical px.
fn logical(mode: Option<&str>, scale: f64) -> (i64, i64) {
    let m = mode.and_then(Mode::parse);
    let s = if scale > 0.0 { scale } else { 1.0 };
    m.map_or((1280, 800), |m| {
        (
            (m.w as f64 / s).round() as i64,
            (m.h as f64 / s).round() as i64,
        )
    })
}

impl Display {
    fn outputs(&self) -> &[Output] {
        match &self.outputs {
            Some(Ok(o)) => o,
            _ => &[],
        }
    }

    fn mode_of(&self, o: &Output) -> Option<String> {
        self.local
            .s
            .str(&["display", &o.name, "mode"])
            .map(str::to_string)
            .or_else(|| o.current.clone())
    }

    fn scale_of(&self, o: &Output) -> f64 {
        self.local
            .s
            .float(&["display", &o.name, "scale"])
            .unwrap_or(o.scale)
    }

    fn enabled_of(&self, o: &Output) -> bool {
        self.local
            .s
            .bool(&["display", &o.name, "enabled"])
            .unwrap_or(o.enabled)
    }

    fn position_of(&self, o: &Output) -> (i64, i64) {
        match self
            .local
            .s
            .ints(&["display", &o.name, "position"])
            .as_deref()
        {
            Some([x, y]) => (*x, *y),
            _ => (o.position[0] as i64, o.position[1] as i64),
        }
    }

    /// Which of [`PLACES`] screen `i` is, next to the first screen.
    fn place_of(&self, i: usize) -> Option<usize> {
        let os = self.outputs();
        let (a, b) = (&os[0], &os[i]);
        let (ax, ay) = self.position_of(a);
        let (bx, by) = self.position_of(b);
        let (aw, ah) = logical(self.mode_of(a).as_deref(), self.scale_of(a));
        if bx < ax {
            Some(0)
        } else if bx >= ax + aw {
            Some(1)
        } else if by < ay {
            Some(2)
        } else if by >= ay + ah {
            Some(3)
        } else {
            None
        }
    }

    fn brightness(&mut self, percent: f64) -> Vec<Job> {
        self.bright = Some(Ok(percent));
        if self.bright_busy {
            self.bright_want = Some(percent);
            vec![]
        } else {
            self.bright_busy = true;
            vec![set_brightness(percent)]
        }
    }

    /// Change `key` of screen `name`, to be kept or undone.
    fn risky(
        &mut self,
        name: &str,
        key: &'static str,
        new: toml_edit::Value,
        old: toml_edit::Value,
        cx: &Cx,
    ) -> Vec<Job> {
        // A second risky change while one waits: the first is kept.
        self.revert = Some(Revert {
            output: name.to_string(),
            key,
            old,
            deadline: cx.now + REVERT_AFTER,
            next_tick: cx.now + Duration::from_secs(1),
        });
        self.status = None;
        vec![self.local.set(&["display", name, key], new)]
    }

    fn undo(&mut self, said: &str) -> Vec<Job> {
        let Some(r) = self.revert.take() else {
            return vec![];
        };
        self.status = Some((said.to_string(), false));
        vec![
            self.local.set(&["display", &r.output, r.key], r.old),
            read_outputs(),
        ]
    }

    fn screen_widgets(&self, v: &mut Vec<Widget>) {
        let os = self.outputs();
        let many = os.len() > 1;
        for (i, o) in os.iter().enumerate() {
            let i32_ = i as Id;
            v.push(heading(if many {
                format!("{} ({})", o.title(), o.name)
            } else {
                o.title()
            }));
            // meniscus keeps the first (built-in) screen on.
            if many && i > 0 {
                v.push(switch(ON + i32_, "On", self.enabled_of(o)));
            }
            let current = self.mode_of(o);
            let labels: Vec<String> = o
                .modes
                .iter()
                .map(|m| Mode::parse(m).map_or_else(|| m.clone(), |m| m.label()))
                .collect();
            let chosen = o.modes.iter().position(|m| Some(m) == current.as_ref());
            if !labels.is_empty() {
                v.push(choice(MODE + i32_, "Resolution", labels, chosen));
            }
            let scale = self.scale_of(o);
            v.push(slider(
                SCALE + i32_,
                "Scale",
                scale,
                (1.0, 3.0, 0.25),
                format!("{} %", (scale * 100.0).round()),
            ));
            if i > 0 {
                let first = os[0].title();
                v.push(choice(
                    PLACE + i32_,
                    "Where it sits",
                    PLACES.iter().map(|p| format!("{p} {first}")),
                    self.place_of(i),
                ));
            }
        }
    }
}

impl Page for Display {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        self.status = None;
        vec![
            load_job(),
            read_outputs(),
            Job::new(|sys| Msg::Bright(read_brightness(sys))),
        ]
    }

    fn view(&self, cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        if let Some(r) = &self.revert {
            let left = r
                .deadline
                .saturating_duration_since(cx.now)
                .as_secs_f64()
                .ceil();
            let what = if r.key == "mode" {
                "this resolution"
            } else {
                "this screen off"
            };
            v.push(ask(format!("Keep {what}? It goes back in {left} s.")));
            v.push(buttons(&[(KEEP, "Keep", true), (UNDO, "Go back", false)]));
        }
        if let Some((s, bad)) = &self.status {
            v.push(if *bad { error(s) } else { info_line(s) });
        }
        if let Some(e) = &self.local.error {
            v.push(error(e));
        }
        match &self.bright {
            Some(Ok(p)) => v.push(slider(
                BRIGHTNESS,
                "Brightness",
                *p,
                (1.0, 100.0, 1.0),
                format!("{p} %"),
            )),
            Some(Err(e)) => v.push(note(e)),
            None => {}
        }
        if let Some(e) = &self.bright_error {
            v.push(error(e));
        }
        match &self.outputs {
            Some(Err(e)) => v.push(note(e)),
            Some(Ok(_)) => self.screen_widgets(&mut v),
            None => {}
        }
        if !self.outputs().is_empty() {
            v.push(button(LOGIN, "Use these scales on the login screen too"));
            match &self.login {
                Some(Ok(())) => v.push(info_line("The login screen uses these scales now.")),
                Some(Err(e)) => v.push(error(e)),
                None => {}
            }
        }

        // meniscus reads [night_light] but can't draw it yet: say so
        // rather than show controls that do nothing.
        v.push(heading("Night light"));
        v.push(note("Night light isn't available yet."));
        v
    }

    fn on_event(&mut self, ev: Event, cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Slide {
                id: BRIGHTNESS,
                value,
                ..
            } => self.brightness(value.round()),
            Event::Click(KEEP) => {
                self.revert = None;
                self.status = None;
                vec![read_outputs()]
            }
            Event::Click(UNDO) => self.undo("Went back."),
            Event::Click(LOGIN) => {
                self.login = None;
                let scales: Vec<(String, f64)> = self
                    .outputs()
                    .iter()
                    .map(|o| (o.name.clone(), round(self.scale_of(o), 2)))
                    .collect();
                vec![greeter::edit_job(move |g| {
                    for (name, scale) in scales {
                        g.set(&["display", &name, "scale"], scale);
                    }
                })]
            }
            Event::Toggle(id, on) if (ON..ON + 100).contains(&id) => {
                let i = (id - ON) as usize;
                if i == 0 {
                    return vec![];
                }
                let Some(o) = self.outputs().get(i).cloned() else {
                    return vec![];
                };
                let others_on = self
                    .outputs()
                    .iter()
                    .filter(|x| x.name != o.name && self.enabled_of(x))
                    .count();
                if !on && others_on == 0 {
                    self.status = Some(("One screen has to stay on.".into(), true));
                    return vec![];
                }
                if on {
                    vec![self.local.set(&["display", &o.name, "enabled"], true)]
                } else {
                    self.risky(&o.name, "enabled", false.into(), true.into(), cx)
                }
            }
            Event::Choose(id, n) if (MODE..MODE + 100).contains(&id) => {
                let Some(o) = self.outputs().get((id - MODE) as usize).cloned() else {
                    return vec![];
                };
                let (Some(new), Some(old)) = (o.modes.get(n).cloned(), self.mode_of(&o)) else {
                    return vec![];
                };
                if new == old {
                    return vec![];
                }
                // Going back to where a waiting change started: no question.
                let old = match &self.revert {
                    Some(r) if r.output == o.name && r.key == "mode" => {
                        r.old.as_str().unwrap_or(&old).to_string()
                    }
                    _ => old,
                };
                if new == old {
                    self.revert = None;
                    return vec![self.local.set(&["display", &o.name, "mode"], new)];
                }
                self.risky(&o.name, "mode", new.into(), old.into(), cx)
            }
            Event::Slide { id, value, done } if (SCALE..SCALE + 100).contains(&id) => {
                let Some(o) = self.outputs().get((id - SCALE) as usize).cloned() else {
                    return vec![];
                };
                let path = ["display", o.name.as_str(), "scale"];
                let value = round(value, 2);
                if done {
                    vec![self.local.set(&path, value)]
                } else {
                    self.local.s.set(&path, value);
                    vec![]
                }
            }
            Event::Choose(id, n) if (PLACE..PLACE + 100).contains(&id) => {
                let i = (id - PLACE) as usize;
                let os = self.outputs();
                let (Some(a), Some(b)) = (os.first().cloned(), os.get(i).cloned()) else {
                    return vec![];
                };
                let (ax, ay) = self.position_of(&a);
                let (aw, ah) = logical(self.mode_of(&a).as_deref(), self.scale_of(&a));
                let (bw, bh) = logical(self.mode_of(&b).as_deref(), self.scale_of(&b));
                let pos = match n {
                    0 => (ax - bw, ay),
                    1 => (ax + aw, ay),
                    2 => (ax, ay - bh),
                    _ => (ax, ay + ah),
                };
                let a_name = a.name.clone();
                let b_name = b.name.clone();
                vec![self.local.edit(move |s| {
                    // Both written, so the first screen stays where it is.
                    let mut arr = toml_edit::Array::new();
                    arr.push(ax);
                    arr.push(ay);
                    s.set(&["display", &a_name, "position"], arr);
                    let mut arr = toml_edit::Array::new();
                    arr.push(pos.0);
                    arr.push(pos.1);
                    s.set(&["display", &b_name, "position"], arr);
                })]
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Err(reply) = self.local.take(reply) else {
            return vec![];
        };
        let reply = match reply.downcast::<greeter::Saved>() {
            Ok(saved) => {
                self.login = Some(saved.0);
                return vec![];
            }
            Err(r) => r,
        };
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Outputs(o) => self.outputs = Some(o),
            Msg::Bright(b) => {
                // A drag already under way wins over a late read.
                if !self.bright_busy {
                    self.bright = Some(b);
                }
            }
            Msg::BrightSet(r) => {
                self.bright_busy = false;
                self.bright_error = r.err();
                if let Some(p) = self.bright_want.take() {
                    return self.brightness(p);
                }
            }
        }
        vec![]
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        match &mut self.revert {
            Some(r) if cx.now >= r.deadline => {
                let what = if r.key == "mode" {
                    "Went back to the previous resolution."
                } else {
                    "Turned the screen back on."
                };
                self.undo(what)
            }
            Some(r) => {
                r.next_tick = cx.now + Duration::from_secs(1);
                vec![]
            }
            None => vec![],
        }
    }

    fn wake_at(&self) -> Option<Instant> {
        self.revert.as_ref().map(|r| r.next_tick.min(r.deadline))
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Brightness",
            "Resolution",
            "Scale",
            "Night light",
            "Screens",
            "Monitor",
            "Refresh rate",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send, settle},
        sys::FakeSys,
    };

    const TWO: &str = r#"{"outputs":[
      {"name":"eDP-1","make":"Apple","model":"Built-in","enabled":true,"current":"2560x1600@60.000",
       "scale":2.0,"position":[0,0],"modes":["2560x1600@60.000","1920x1200@60.000"]},
      {"name":"HDMI-A-1","make":"Dell","model":"U2720Q","enabled":true,"current":"3840x2160@60.000",
       "scale":2.0,"position":[1280,0],"modes":["3840x2160@60.000"]}]}"#;

    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.file("/fake/run/meniscus/outputs.json", TWO);
        sys.answer(
            "brightnessctl -m -d apple-panel-bl info",
            "apple-panel-bl,backlight,254,50%,509\n",
        );
        sys.answer("brightnessctl -q -d apple-panel-bl set 70%", "");
        sys.answer("brightnessctl -q -d apple-panel-bl set 80%", "");
        sys
    }

    fn labels(v: &[Widget]) -> Vec<String> {
        v.iter()
            .filter_map(|w| w.label().map(str::to_string))
            .collect()
    }

    #[test]
    fn shows_brightness_and_screens() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        let Widget::Slider { value, text, .. } = &v[0] else {
            panic!("{v:?}")
        };
        assert_eq!((*value, text.as_str()), (50.0, "50 %"));
        let l = labels(&v);
        assert!(l.contains(&"Built-in display (eDP-1)".to_string()), "{l:?}");
        assert!(l.contains(&"Dell U2720Q (HDMI-A-1)".to_string()), "{l:?}");
        assert_eq!(p.place_of(1), Some(1), "right of the laptop");
    }

    #[test]
    fn scales_go_to_the_login_screen() {
        let sys = fake();
        let cx = Cx::now();
        sys.file(sys.settings_path(), "[display.eDP-1]\nscale = 1.5\n");
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(LOGIN), &sys, &cx);
        let ran = sys.ran();
        let last = ran.last().unwrap();
        assert!(last.starts_with("pkexec sh -c "), "{last}");
        assert!(
            last.ends_with("[display.eDP-1]\nscale = 1.5\n\n[display.HDMI-A-1]\nscale = 2.0\n"),
            "{last}"
        );
    }

    #[test]
    fn brightness_drags_are_coalesced() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        let slide = |v| Event::Slide {
            id: BRIGHTNESS,
            value: v,
            done: false,
        };
        let first = p.on_event(slide(60.0), &cx);
        assert_eq!(first.len(), 1);
        assert!(p.on_event(slide(70.0), &cx).is_empty(), "one at a time");
        assert!(p.on_event(slide(80.0), &cx).is_empty());
        // The first set fails (not answered); then only the latest is sent.
        settle(&mut p, first, &sys, &cx);
        assert_eq!(
            sys.ran()[1..],
            [
                "brightnessctl -q -d apple-panel-bl set 60%",
                "brightnessctl -q -d apple-panel-bl set 80%"
            ]
        );
        assert!(p.bright_error.is_none(), "the last one worked");
    }

    #[test]
    fn no_backlight_is_said() {
        let sys = FakeSys::new();
        let cx = Cx::now();
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], note("brightnessctl isn't installed."));
        assert!(matches!(&v[1], Widget::Note(t) if t.contains("meniscus hasn't said")));
    }

    #[test]
    fn mode_change_goes_back_unless_kept() {
        let sys = fake();
        let t0 = Instant::now();
        let cx = Cx { now: t0 };
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Choose(MODE, 1), &sys, &cx);
        let path = sys.settings_path();
        assert!(
            sys.read_file(&path)
                .unwrap()
                .contains("mode = \"1920x1200@60.000\"")
        );
        let v = p.view(&cx);
        assert_eq!(v[0], ask("Keep this resolution? It goes back in 15 s."));
        // 15 s later, no Keep: back to the old mode.
        let later = Cx {
            now: t0 + REVERT_AFTER,
        };
        let jobs = p.tick(&later);
        settle(&mut p, jobs, &sys, &later);
        assert!(
            sys.read_file(&path)
                .unwrap()
                .contains("mode = \"2560x1600@60.000\"")
        );
        assert!(p.revert.is_none());
        assert_eq!(
            p.view(&later)[0],
            info_line("Went back to the previous resolution.")
        );

        // Kept: stays.
        send(&mut p, Event::Choose(MODE, 1), &sys, &cx);
        send(&mut p, Event::Click(KEEP), &sys, &cx);
        let jobs = p.tick(&later);
        settle(&mut p, jobs, &sys, &later);
        assert!(sys.read_file(&path).unwrap().contains("1920x1200"));
    }

    #[test]
    fn last_screen_stays_on_and_off_is_risky() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Toggle(ON + 1, false), &sys, &cx);
        assert!(p.revert.is_some());
        send(&mut p, Event::Click(KEEP), &sys, &cx);
        // The built-in screen has no off switch, and ignores one.
        assert!(
            !p.view(&cx)
                .iter()
                .any(|w| matches!(w, Widget::Switch { id: ON, .. }))
        );
        send(&mut p, Event::Toggle(ON, false), &sys, &cx);
        assert!(
            !sys.read_file(sys.settings_path())
                .unwrap()
                .contains("[display.eDP-1]\nenabled")
        );
    }

    #[test]
    fn placing_a_screen_writes_both_positions() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Display::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Choose(PLACE + 1, 0), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert!(text.contains("position = [0, 0]"), "{text}");
        assert!(text.contains("position = [-1920, 0]"), "{text}");
        assert_eq!(p.place_of(1), Some(0));
    }
}
