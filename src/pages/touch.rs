//! Touchpad & Mouse: `[touchpad]` and `[mouse]` in settings.toml. The
//! smallest real page — a good one to copy.

use crate::{
    page::{Cx, Job, Page, Reply},
    settings::{Local, load_job, round},
    ui::{Event, Id, Widget, choice, error, heading, note, slider, switch},
};

const TAP: Id = 1;
const PAD_SCROLL: Id = 2;
const PAD_SPEED: Id = 3;
const TYPING: Id = 4;
const MOUSE_SPEED: Id = 5;
const MOUSE_SCROLL: Id = 6;

#[derive(Default)]
pub struct Touch {
    local: Local,
}

/// A pointer speed (-1..1) in words.
pub fn speed_text(v: f64) -> String {
    if v.abs() < 0.05 {
        "Normal".into()
    } else if v < 0.0 {
        format!("Slower ({v:.1})")
    } else {
        format!("Faster (+{v:.1})")
    }
}

impl Touch {
    fn scroll_choice(&self, id: Id, section: &str) -> Widget {
        let natural = self
            .local
            .s
            .bool(&[section, "natural_scroll"])
            .unwrap_or(false);
        choice(
            id,
            "Scrolling",
            ["Traditional", "Natural"],
            Some(natural as usize),
        )
    }

    fn speed(&self, id: Id, section: &str) -> Widget {
        let v = self.local.s.float(&[section, "speed"]).unwrap_or(0.0);
        slider(id, "Pointer speed", v, (-1.0, 1.0, 0.1), speed_text(v))
    }
}

impl Page for Touch {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        vec![load_job()]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let s = &self.local.s;
        let mut v = Vec::new();
        if let Some(e) = &self.local.error {
            v.push(error(e));
        }
        v.push(heading("Touchpad"));
        v.push(switch(
            TAP,
            "Tap to click",
            s.bool(&["touchpad", "tap_to_click"]).unwrap_or(true),
        ));
        v.push(self.scroll_choice(PAD_SCROLL, "touchpad"));
        v.push(note(
            "Natural: the page moves with your fingers, like a phone.",
        ));
        v.push(self.speed(PAD_SPEED, "touchpad"));
        v.push(switch(
            TYPING,
            "Ignore the touchpad while typing",
            s.bool(&["touchpad", "disable_while_typing"])
                .unwrap_or(true),
        ));
        v.push(heading("Mouse"));
        v.push(self.speed(MOUSE_SPEED, "mouse"));
        v.push(self.scroll_choice(MOUSE_SCROLL, "mouse"));
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        let l = &mut self.local;
        match ev {
            Event::Toggle(TAP, on) => vec![l.set(&["touchpad", "tap_to_click"], on)],
            Event::Toggle(TYPING, on) => vec![l.set(&["touchpad", "disable_while_typing"], on)],
            Event::Choose(id @ (PAD_SCROLL | MOUSE_SCROLL), n) => {
                let section = if id == PAD_SCROLL {
                    "touchpad"
                } else {
                    "mouse"
                };
                vec![l.set(&[section, "natural_scroll"], n == 1)]
            }
            Event::Slide { id, value, done } if id == PAD_SPEED || id == MOUSE_SPEED => {
                let section = if id == PAD_SPEED { "touchpad" } else { "mouse" };
                let path = [section, "speed"];
                let value = round(value, 2);
                if done {
                    vec![l.set(&path, value)]
                } else {
                    // While dragging: show it, write it when let go.
                    l.s.set(&path, value);
                    vec![]
                }
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let _ = self.local.take(reply);
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Natural scrolling",
            "Tap to click",
            "Pointer speed",
            "Mouse",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
        ui::Event,
    };

    fn find<'a>(v: &'a [Widget], label: &str) -> &'a Widget {
        v.iter().find(|w| w.label() == Some(label)).unwrap()
    }

    #[test]
    fn shows_defaults_then_writes_changes() {
        let sys = FakeSys::new();
        let cx = Cx::now();
        let mut p = Touch::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(*find(&v, "Tap to click"), switch(TAP, "Tap to click", true));
        send(&mut p, Event::Toggle(TAP, false), &sys, &cx);
        send(&mut p, Event::Choose(PAD_SCROLL, 1), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert!(text.contains("tap_to_click = false"), "{text}");
        assert!(text.contains("natural_scroll = true"), "{text}");
        assert!(sys.ran().is_empty(), "no commands");
    }

    #[test]
    fn slider_writes_only_when_let_go() {
        let sys = FakeSys::new();
        let cx = Cx::now();
        let mut p = Touch::default();
        opened(&mut p, &sys, &cx);
        let slide = |done| Event::Slide {
            id: MOUSE_SPEED,
            value: 0.30000001,
            done,
        };
        send(&mut p, slide(false), &sys, &cx);
        assert!(sys.read_file(sys.settings_path()).is_none());
        let v = p.view(&cx);
        let Widget::Slider { text, .. } = &v[v.len() - 2] else {
            panic!("{v:?}")
        };
        assert_eq!(text, "Faster (+0.3)");
        send(&mut p, slide(true), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert_eq!(text, "[mouse]\nspeed = 0.3\n");
    }

    #[test]
    fn broken_file_says_so() {
        let sys = FakeSys::new();
        sys.file(sys.settings_path(), "[touchpad\n");
        let cx = Cx::now();
        let mut p = Touch::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Toggle(TAP, false), &sys, &cx);
        let Widget::Status { text, .. } = &p.view(&cx)[0] else {
            panic!()
        };
        assert!(text.contains("mistake on line 1"), "{text}");
    }
}
