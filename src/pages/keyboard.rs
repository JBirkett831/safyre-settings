//! Keyboard: layouts (`[keyboard] layouts`/`variants`, names from xkb's
//! evdev.lst), the key to switch them (`options`), key repeat, and
//! meniscus's shortcuts (view only, from `meniscus --list-bindings`).

use crate::{
    greeter,
    meniscus::{self, Binding},
    page::{Cx, Job, Page, Reply},
    settings::{Local, Settings, load_job},
    ui::{
        Event, Id, RowExt, Widget, button, choice, error, field, heading, info, info_line, note,
        row, slider,
    },
};

pub const EVDEV: &str = "/usr/share/X11/xkb/rules/evdev.lst";

const ADD: Id = 1;
const SWITCH: Id = 2;
const DELAY: Id = 3;
const RATE: Id = 4;
const LOGIN: Id = 5;
const LAYOUT: Id = 100;
const HIT: Id = 200;
/// How many matches the add field shows.
const HITS: usize = 8;

/// xkb options that pick the switch key, and their names.
const SWITCHES: [(&str, &str); 4] = [
    ("grp:alt_shift_toggle", "Alt+Shift"),
    ("grp:win_space_toggle", "Super+Space"),
    ("grp:caps_toggle", "Caps Lock"),
    ("grp:shifts_toggle", "Both Shifts"),
];

/// The layouts and variants xkb knows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalogue {
    /// (name, description)
    pub layouts: Vec<(String, String)>,
    /// (layout, variant, description)
    pub variants: Vec<(String, String, String)>,
}

impl Catalogue {
    /// Parse evdev.lst: `! layout` and `! variant` sections.
    pub fn parse(text: &str) -> Catalogue {
        let mut c = Catalogue::default();
        let mut section = "";
        for line in text.lines() {
            if let Some(s) = line.strip_prefix('!') {
                section = match s.trim() {
                    "layout" => "layout",
                    "variant" => "variant",
                    _ => "",
                };
                continue;
            }
            let line = line.trim();
            let Some((name, rest)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            let rest = rest.trim();
            match section {
                "layout" => c.layouts.push((name.into(), rest.into())),
                "variant" => {
                    if let Some((layout, desc)) = rest.split_once(':') {
                        c.variants
                            .push((layout.trim().into(), name.into(), desc.trim().into()));
                    }
                }
                _ => {}
            }
        }
        c
    }

    /// "English (US, intl., with dead keys)" for us/intl.
    pub fn describe(&self, layout: &str, variant: &str) -> String {
        if !variant.is_empty()
            && let Some(v) = self
                .variants
                .iter()
                .find(|(l, n, _)| l == layout && n == variant)
        {
            return v.2.clone();
        }
        self.layouts
            .iter()
            .find(|(n, _)| n == layout)
            .map_or_else(|| layout.to_string(), |l| l.1.clone())
    }

    /// Layouts and variants whose name or description holds `query`.
    pub fn search(&self, query: &str) -> Vec<(String, String, String)> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return vec![];
        }
        let hit = |s: &str| s.to_lowercase().contains(&q);
        let mut out: Vec<(String, String, String)> = self
            .layouts
            .iter()
            .filter(|(n, d)| hit(n) || hit(d))
            .map(|(n, d)| (n.clone(), String::new(), d.clone()))
            .collect();
        out.extend(
            self.variants
                .iter()
                .filter(|(l, n, d)| hit(d) || hit(n) || hit(l))
                .cloned(),
        );
        out
    }
}

enum Msg {
    Catalogue(Result<Catalogue, String>),
    Bindings(Result<Vec<Binding>, String>),
}

#[derive(Default)]
pub struct Keyboard {
    local: Local,
    catalogue: Catalogue,
    catalogue_error: Option<String>,
    bindings: Option<Result<Vec<Binding>, String>>,
    query: String,
    /// The last "Use on the login screen": done, or why not.
    login: Option<Result<(), String>>,
}

/// (layouts, variants), padded to the same length.
fn layouts(s: &Settings) -> Vec<(String, String)> {
    let ls = s
        .strings(&["keyboard", "layouts"])
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| vec!["us".into()]);
    let vs = s.strings(&["keyboard", "variants"]).unwrap_or_default();
    ls.into_iter()
        .enumerate()
        .map(|(i, l)| (l, vs.get(i).cloned().unwrap_or_default()))
        .collect()
}

fn write_layouts(s: &mut Settings, list: &[(String, String)]) {
    let ls: toml_edit::Array = list.iter().map(|(l, _)| l.as_str()).collect();
    let vs: toml_edit::Array = list.iter().map(|(_, v)| v.as_str()).collect();
    s.set(&["keyboard", "layouts"], ls);
    s.set(&["keyboard", "variants"], vs);
}

/// `options` with its layout-switch key replaced by `grp` (None: none).
pub fn with_switch(options: &str, grp: Option<&str>) -> String {
    let mut parts: Vec<&str> = options
        .split(',')
        .map(str::trim)
        .filter(|o| !o.is_empty() && !o.starts_with("grp:"))
        .collect();
    if let Some(g) = grp {
        parts.push(g);
    }
    parts.join(",")
}

impl Keyboard {
    fn hits(&self) -> Vec<(String, String, String)> {
        let have = layouts(&self.local.s);
        self.catalogue
            .search(&self.query)
            .into_iter()
            .filter(|(l, v, _)| !have.iter().any(|(hl, hv)| hl == l && hv == v))
            .take(HITS)
            .collect()
    }

    fn change(&mut self, f: impl Fn(&mut Vec<(String, String)>) + Send + 'static) -> Vec<Job> {
        vec![self.local.edit(move |s| {
            let mut list = layouts(s);
            f(&mut list);
            write_layouts(s, &list);
        })]
    }
}

impl Page for Keyboard {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        let mut jobs = vec![load_job()];
        if self.catalogue.layouts.is_empty() {
            jobs.push(Job::new(|sys| {
                Msg::Catalogue(
                    sys.read(std::path::Path::new(EVDEV))
                        .map(|t| Catalogue::parse(&t))
                        .map_err(|_| {
                            "The list of keyboard layouts isn't installed (xkeyboard-config)."
                                .to_string()
                        }),
                )
            }));
        }
        jobs.push(Job::new(|sys| Msg::Bindings(meniscus::bindings(sys))));
        jobs
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let s = &self.local.s;
        let mut v = Vec::new();
        if let Some(e) = &self.local.error {
            v.push(error(e));
        }
        v.push(heading("Layouts"));
        let list = layouts(s);
        let n = list.len();
        for (i, (l, var)) in list.iter().enumerate() {
            let name = if var.is_empty() {
                l.clone()
            } else {
                format!("{l} {var}")
            };
            let detail = if i == 0 {
                format!("{name}, first")
            } else {
                name
            };
            v.push(
                row(LAYOUT + i as Id, self.catalogue.describe(l, var), detail)
                    .bead("go-up", i > 0)
                    .bead("go-down", i + 1 < n)
                    .bead("list-remove", n > 1),
            );
        }
        v.push(field(ADD, "Add", &self.query).hint("a language or country"));
        if let Some(e) = &self.catalogue_error {
            v.push(note(e));
        }
        for (i, (l, var, desc)) in self.hits().into_iter().enumerate() {
            let name = if var.is_empty() {
                l
            } else {
                format!("{l} {var}")
            };
            v.push(
                row(HIT + i as Id, desc, name)
                    .clickable()
                    .bead("list-add", true),
            );
        }
        if n > 1 {
            let opts = s.str(&["keyboard", "options"]).unwrap_or("");
            let chosen = SWITCHES
                .iter()
                .position(|(o, _)| opts.split(',').any(|x| x.trim() == *o));
            v.push(choice(
                SWITCH,
                "Switch layouts with",
                SWITCHES.iter().map(|(_, l)| *l),
                chosen,
            ));
        }
        v.push(button(LOGIN, "Use on the login screen too"));
        match &self.login {
            Some(Ok(())) => v.push(info_line("The login screen uses these layouts now.")),
            Some(Err(e)) => v.push(error(e)),
            None => {}
        }
        v.push(heading("Typing"));
        let delay = s.int(&["keyboard", "repeat_delay"]).unwrap_or(400);
        v.push(slider(
            DELAY,
            "Repeat delay",
            delay as f64,
            (150.0, 1000.0, 10.0),
            format!("{delay} ms"),
        ));
        let rate = s.int(&["keyboard", "repeat_rate"]).unwrap_or(30);
        v.push(slider(
            RATE,
            "Repeat rate",
            rate as f64,
            (5.0, 60.0, 1.0),
            format!("{rate} per second"),
        ));
        v.push(heading("Shortcuts"));
        match &self.bindings {
            Some(Ok(b)) if b.is_empty() => v.push(note("meniscus has no shortcuts.")),
            Some(Ok(b)) => {
                for b in b {
                    v.push(info(&b.keys, &b.does));
                }
            }
            Some(Err(e)) => v.push(note(e)),
            None => {}
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Edit(ADD, t) => {
                self.query = t;
                vec![]
            }
            Event::Submit(ADD, _) => match self.hits().first().cloned() {
                Some((l, var, _)) => {
                    self.query.clear();
                    self.change(move |list| list.push((l.clone(), var.clone())))
                }
                None => vec![],
            },
            Event::Click(id) if (HIT..HIT + HITS as Id).contains(&id) => {
                match self.hits().get((id - HIT) as usize).cloned() {
                    Some((l, var, _)) => {
                        self.query.clear();
                        self.change(move |list| list.push((l.clone(), var.clone())))
                    }
                    None => vec![],
                }
            }
            Event::RowBead(id, bead) if (LAYOUT..HIT).contains(&id) => {
                let i = (id - LAYOUT) as usize;
                let n = layouts(&self.local.s).len();
                match bead {
                    0 if i > 0 && i < n => self.change(move |l| l.swap(i - 1, i)),
                    1 if i + 1 < n => self.change(move |l| l.swap(i, i + 1)),
                    2 if n > 1 && i < n => self.change(move |l| {
                        if l.len() > 1 && i < l.len() {
                            l.remove(i);
                        }
                    }),
                    _ => vec![],
                }
            }
            Event::Click(LOGIN) => {
                self.login = None;
                let list = layouts(&self.local.s);
                let opts = self
                    .local
                    .s
                    .str(&["keyboard", "options"])
                    .map(str::to_string);
                vec![greeter::edit_job(move |g| {
                    write_layouts(g, &list);
                    match opts {
                        Some(o) => g.set(&["keyboard", "options"], o),
                        None => g.remove(&["keyboard", "options"]),
                    }
                })]
            }
            Event::Choose(SWITCH, n) => match SWITCHES.get(n) {
                Some((grp, _)) => {
                    let opts = with_switch(
                        self.local.s.str(&["keyboard", "options"]).unwrap_or(""),
                        Some(grp),
                    );
                    vec![self.local.set(&["keyboard", "options"], opts)]
                }
                None => vec![],
            },
            Event::Slide { id, value, done } if id == DELAY || id == RATE => {
                let key = if id == DELAY {
                    "repeat_delay"
                } else {
                    "repeat_rate"
                };
                let v = value.round() as i64;
                if done {
                    vec![self.local.set(&["keyboard", key], v)]
                } else {
                    self.local.s.set(&["keyboard", key], v);
                    vec![]
                }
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
        if let Ok(msg) = reply.downcast::<Msg>() {
            match *msg {
                Msg::Catalogue(Ok(c)) => {
                    self.catalogue = c;
                    self.catalogue_error = None;
                }
                Msg::Catalogue(Err(e)) => self.catalogue_error = Some(e),
                Msg::Bindings(b) => self.bindings = Some(b),
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Layouts",
            "Repeat delay",
            "Repeat rate",
            "Shortcuts",
            "Keys",
            "Language",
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

    const LST: &str = "! model\n  pc105  Generic 105-key PC\n\n! layout\n  us              English (US)\n  de              German\n  fr              French\n\n! variant\n  intl            us: English (US, intl., with dead keys)\n  nodeadkeys      de: German (no dead keys)\n\n! option\n  grp                  Switching to another layout\n";

    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.file(EVDEV, LST);
        sys.answer(
            "meniscus --list-bindings",
            "Super+Enter\tOpen Safyre Terminal\n",
        );
        sys
    }

    fn rows(v: &[Widget]) -> Vec<String> {
        v.iter()
            .filter_map(|w| match w {
                Widget::Row { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn parses_evdev() {
        let c = Catalogue::parse(LST);
        assert_eq!(c.layouts.len(), 3);
        assert_eq!(c.variants.len(), 2);
        assert_eq!(c.describe("de", "nodeadkeys"), "German (no dead keys)");
        assert_eq!(c.describe("us", ""), "English (US)");
        assert_eq!(c.search("germ").len(), 2);
    }

    #[test]
    fn add_order_remove_layouts() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Keyboard::default();
        opened(&mut p, &sys, &cx);
        assert_eq!(rows(&p.view(&cx)), vec!["English (US)"]);
        send(&mut p, Event::Edit(ADD, "germ".into()), &sys, &cx);
        assert_eq!(
            rows(&p.view(&cx)),
            vec!["English (US)", "German", "German (no dead keys)"]
        );
        send(&mut p, Event::Click(HIT + 1), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert!(text.contains("layouts = [\"us\", \"de\"]"), "{text}");
        assert!(text.contains("variants = [\"\", \"nodeadkeys\"]"), "{text}");
        assert!(p.query.is_empty());
        // Move it first, then remove the US one.
        send(&mut p, Event::RowBead(LAYOUT + 1, 0), &sys, &cx);
        send(&mut p, Event::RowBead(LAYOUT + 1, 2), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert!(text.contains("layouts = [\"de\"]"), "{text}");
        // The last one can't go.
        send(&mut p, Event::RowBead(LAYOUT, 2), &sys, &cx);
        assert!(
            sys.read_file(sys.settings_path())
                .unwrap()
                .contains("[\"de\"]")
        );
    }

    #[test]
    fn layouts_go_to_the_login_screen() {
        let sys = fake();
        let cx = Cx::now();
        sys.file(
            sys.settings_path(),
            "[keyboard]\nlayouts = [\"de\", \"us\"]\nvariants = [\"nodeadkeys\", \"\"]\noptions = \"grp:caps_toggle\"\n",
        );
        let mut p = Keyboard::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(LOGIN), &sys, &cx);
        let ran = sys.ran();
        let last = ran.last().unwrap();
        assert!(last.starts_with("pkexec sh -c "), "{last}");
        assert!(
            last.ends_with(
                "[keyboard]\nlayouts = [\"de\", \"us\"]\nvariants = [\"nodeadkeys\", \"\"]\noptions = \"grp:caps_toggle\"\n"
            ),
            "{last}"
        );
        // The fake pkexec isn't answered: that is said, not hidden.
        assert!(matches!(p.login, Some(Err(_))));
        assert!(
            p.view(&cx)
                .iter()
                .any(|w| matches!(w, Widget::Status { .. }))
        );
    }

    #[test]
    fn switch_key_keeps_other_options() {
        assert_eq!(
            with_switch("ctrl:nocaps,grp:caps_toggle", Some("grp:win_space_toggle")),
            "ctrl:nocaps,grp:win_space_toggle"
        );
        assert_eq!(with_switch("", None), "");
    }

    #[test]
    fn shortcuts_and_repeat() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Keyboard::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(v.contains(&info("Super+Enter", "Open Safyre Terminal")));
        send(
            &mut p,
            Event::Slide {
                id: RATE,
                value: 42.4,
                done: true,
            },
            &sys,
            &cx,
        );
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert_eq!(text, "[keyboard]\nrepeat_rate = 42\n");
    }
}
