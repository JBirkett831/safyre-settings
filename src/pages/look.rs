//! Wallpaper & Look: the desk's picture or plain colour (`[look]` in
//! settings.toml), and what apps are told through gsettings
//! (org.gnome.desktop.interface color-scheme, text-scaling-factor,
//! cursor-size; the cursor size goes to settings.toml too, for meniscus).

use std::path::{Path, PathBuf};

use crate::{
    page::{Cx, Job, Page, Reply},
    settings::{Local, load_job, round},
    sys::Sys,
    ui::{
        Event, Id, RowExt, Widget, choice, error, field, heading, note, parse_colour, row, slider,
    },
};

const NONE: Id = 1;
const SWATCH: Id = 2;
const CODE: Id = 3;
const SCHEME: Id = 4;
const TEXT: Id = 5;
const CURSOR: Id = 6;
const PICTURE: Id = 100;

const SCHEMA: &str = "org.gnome.desktop.interface";
/// The page colour meniscus uses when nothing is set.
pub const DEFAULT_BACKGROUND: &str = "#fbfbfa";
const COLOURS: [&str; 8] = [
    "#fbfbfa", "#f3efe7", "#e9eef3", "#e8efe7", "#f4e6e4", "#d9d9d6", "#3a3a38", "#1f2630",
];
const SCHEMES: [(&str, &str); 3] = [
    ("prefer-light", "Light"),
    ("prefer-dark", "Dark"),
    ("default", "No preference"),
];
const CURSORS: [(i64, &str); 4] = [
    (24, "Normal"),
    (32, "Large"),
    (48, "Larger"),
    (64, "Largest"),
];
/// Picture files meniscus can show.
const PICTURE_TYPES: [&str; 3] = ["png", "jpg", "jpeg"];
const MAX_PICTURES: usize = 80;

/// What apps are told now.
#[derive(Debug, Clone, PartialEq)]
pub struct Gnome {
    pub scheme: String,
    pub text: f64,
    pub cursor: i64,
}

enum Msg {
    Gnome(Result<Gnome, String>),
    Pictures(Vec<PathBuf>),
    Set(Result<(), String>),
}

#[derive(Default)]
pub struct Look {
    local: Local,
    gnome: Option<Result<Gnome, String>>,
    pictures: Vec<PathBuf>,
    code: Option<String>,
    status: Option<String>,
}

fn read_gnome(sys: &dyn Sys) -> Result<Gnome, String> {
    let get = |key: &str| {
        sys.run("gsettings", &["get", SCHEMA, key])
            .map(|s| s.trim().trim_matches('\'').to_string())
            .map_err(|e| e.sentence())
    };
    Ok(Gnome {
        scheme: get("color-scheme")?,
        text: get("text-scaling-factor")?.parse().unwrap_or(1.0),
        cursor: get("cursor-size")?.parse().unwrap_or(24),
    })
}

fn gset(key: &'static str, value: String) -> Job {
    Job::new(move |sys| {
        Msg::Set(
            sys.run("gsettings", &["set", SCHEMA, key, &value])
                .map(|_| ())
                .map_err(|e| e.sentence()),
        )
    })
}

/// Pictures under `dir`, `depth` folders down.
fn find_pictures(sys: &dyn Sys, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(mut list) = sys.list(dir) else {
        return;
    };
    list.sort();
    for p in list {
        if out.len() >= MAX_PICTURES {
            return;
        }
        let hidden = p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if hidden {
            continue;
        }
        if sys.is_dir(&p) {
            if depth > 0 {
                find_pictures(sys, &p, depth - 1, out);
            }
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| PICTURE_TYPES.contains(&e.to_ascii_lowercase().as_str()))
        {
            out.push(p);
        }
    }
}

pub fn pictures(sys: &dyn Sys) -> Vec<PathBuf> {
    let mut out = Vec::new();
    find_pictures(sys, &sys.home().join("Pictures"), 2, &mut out);
    find_pictures(sys, Path::new("/usr/share/backgrounds"), 3, &mut out);
    out
}

fn hex(c: [f32; 3]) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]))
}

impl Look {
    fn wallpaper(&self) -> String {
        self.local
            .s
            .str(&["look", "wallpaper"])
            .unwrap_or("")
            .to_string()
    }

    /// The pictures listed: the ones found, and the one set if not found.
    fn listed(&self) -> Vec<PathBuf> {
        let mut list = self.pictures.clone();
        let cur = self.wallpaper();
        if !cur.is_empty() && !list.iter().any(|p| p.as_os_str() == cur.as_str()) {
            list.insert(0, PathBuf::from(cur));
        }
        list
    }
}

impl Page for Look {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        self.status = None;
        vec![
            load_job(),
            Job::new(|sys| Msg::Gnome(read_gnome(sys))),
            Job::new(|sys| Msg::Pictures(pictures(sys))),
        ]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let s = &self.local.s;
        let mut v = Vec::new();
        if let Some(e) = &self.local.error {
            v.push(error(e));
        }
        if let Some(e) = &self.status {
            v.push(error(e));
        }
        v.push(heading("Wallpaper"));
        let cur = self.wallpaper();
        v.push(
            row(NONE, "No picture", "just a colour")
                .clickable()
                .chosen(cur.is_empty()),
        );
        let home = std::env::var("HOME").unwrap_or_default();
        for (i, p) in self.listed().iter().enumerate() {
            let name = p
                .file_stem()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let dir = p
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
            let dir = match dir.strip_prefix(&home) {
                Some(rest) if !home.is_empty() => format!("~{rest}"),
                _ => dir,
            };
            v.push(
                row(PICTURE + i as Id, name, dir)
                    .clickable()
                    .chosen(p.as_os_str() == cur.as_str()),
            );
        }
        if self.pictures.is_empty() {
            v.push(note(
                "Put pictures (PNG or JPEG) in your Pictures folder to see them here.",
            ));
        }
        v.push(heading("Background colour"));
        let bg = s
            .str(&["look", "background"])
            .unwrap_or(DEFAULT_BACKGROUND)
            .to_ascii_lowercase();
        v.push(Widget::Swatches {
            id: SWATCH,
            colours: COLOURS.iter().filter_map(|c| parse_colour(c)).collect(),
            chosen: COLOURS.iter().position(|c| *c == bg),
        });
        v.push(field(CODE, "Colour code", self.code.clone().unwrap_or(bg)).hint("#rrggbb"));
        v.push(heading("Apps"));
        match &self.gnome {
            Some(Ok(g)) => {
                v.push(choice(
                    SCHEME,
                    "Apps prefer",
                    SCHEMES.iter().map(|(_, l)| *l),
                    SCHEMES.iter().position(|(k, _)| *k == g.scheme),
                ));
                v.push(slider(
                    TEXT,
                    "Text size",
                    g.text,
                    (0.8, 1.6, 0.05),
                    format!("{} %", (g.text * 100.0).round()),
                ));
                v.push(choice(
                    CURSOR,
                    "Cursor size",
                    CURSORS.iter().map(|(_, l)| *l),
                    CURSORS.iter().position(|(n, _)| *n == g.cursor),
                ));
            }
            Some(Err(e)) => v.push(note(e)),
            None => {}
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Click(NONE) => vec![self.local.set(&["look", "wallpaper"], "")],
            Event::Click(id) if id >= PICTURE => match self.listed().get((id - PICTURE) as usize) {
                Some(p) => {
                    let p = p.to_string_lossy().into_owned();
                    vec![self.local.set(&["look", "wallpaper"], p)]
                }
                None => vec![],
            },
            Event::Swatch(SWATCH, n) => match COLOURS.get(n) {
                Some(c) => {
                    self.code = None;
                    vec![self.local.set(&["look", "background"], *c)]
                }
                None => vec![],
            },
            Event::Edit(CODE, t) => {
                self.code = Some(t);
                vec![]
            }
            Event::Submit(CODE, t) => match parse_colour(&t) {
                Some(c) => {
                    self.code = None;
                    self.status = None;
                    vec![self.local.set(&["look", "background"], hex(c))]
                }
                None => {
                    self.status = Some("Write a colour like #fbfbfa.".into());
                    vec![]
                }
            },
            Event::Choose(SCHEME, n) => {
                let Some((k, _)) = SCHEMES.get(n) else {
                    return vec![];
                };
                if let Some(Ok(g)) = &mut self.gnome {
                    g.scheme = k.to_string();
                }
                vec![gset("color-scheme", k.to_string())]
            }
            Event::Slide {
                id: TEXT,
                value,
                done,
            } => {
                let value = round(value, 2);
                if let Some(Ok(g)) = &mut self.gnome {
                    g.text = value;
                }
                if done {
                    vec![gset("text-scaling-factor", format!("{value}"))]
                } else {
                    vec![]
                }
            }
            Event::Choose(CURSOR, n) => {
                let Some((size, _)) = CURSORS.get(n) else {
                    return vec![];
                };
                if let Some(Ok(g)) = &mut self.gnome {
                    g.cursor = *size;
                }
                vec![
                    gset("cursor-size", size.to_string()),
                    self.local.set(&["look", "cursor_size"], *size),
                ]
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Err(reply) = self.local.take(reply) else {
            return vec![];
        };
        if let Ok(msg) = reply.downcast::<Msg>() {
            match *msg {
                Msg::Gnome(g) => self.gnome = Some(g),
                Msg::Pictures(p) => self.pictures = p,
                Msg::Set(r) => self.status = r.err(),
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Wallpaper",
            "Background colour",
            "Dark mode",
            "Light mode",
            "Text size",
            "Cursor size",
            "Font size",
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
            "gsettings get org.gnome.desktop.interface color-scheme",
            "'prefer-light'\n",
        );
        sys.answer(
            "gsettings get org.gnome.desktop.interface text-scaling-factor",
            "1.0\n",
        );
        sys.answer(
            "gsettings get org.gnome.desktop.interface cursor-size",
            "24\n",
        );
        sys.answer(
            "gsettings set org.gnome.desktop.interface color-scheme prefer-dark",
            "",
        );
        sys.answer(
            "gsettings set org.gnome.desktop.interface cursor-size 48",
            "",
        );
        sys.file("/fake/home/Pictures/sea.jpg", "");
        sys.file("/fake/home/Pictures/notes.txt", "");
        sys.file("/fake/home/Pictures/trip/hill.PNG", "");
        sys
    }

    #[test]
    fn lists_pictures_and_sets_wallpaper() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Look::default();
        opened(&mut p, &sys, &cx);
        assert_eq!(
            p.pictures,
            vec![
                PathBuf::from("/fake/home/Pictures/sea.jpg"),
                PathBuf::from("/fake/home/Pictures/trip/hill.PNG")
            ]
        );
        send(&mut p, Event::Click(PICTURE), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert_eq!(
            text,
            "[look]\nwallpaper = \"/fake/home/Pictures/sea.jpg\"\n"
        );
        send(&mut p, Event::Click(NONE), &sys, &cx);
        assert!(
            sys.read_file(sys.settings_path())
                .unwrap()
                .contains("wallpaper = \"\"")
        );
    }

    #[test]
    fn colours_by_swatch_and_code() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Look::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Swatch(SWATCH, 6), &sys, &cx);
        assert!(
            sys.read_file(sys.settings_path())
                .unwrap()
                .contains("#3a3a38")
        );
        send(&mut p, Event::Submit(CODE, "blue".into()), &sys, &cx);
        assert_eq!(p.status.as_deref(), Some("Write a colour like #fbfbfa."));
        send(&mut p, Event::Submit(CODE, "#FF8800".into()), &sys, &cx);
        assert!(
            sys.read_file(sys.settings_path())
                .unwrap()
                .contains("background = \"#ff8800\"")
        );
        assert!(p.status.is_none());
    }

    #[test]
    fn app_preferences_go_to_gsettings() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Look::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Choose(SCHEME, 1), &sys, &cx);
        send(&mut p, Event::Choose(CURSOR, 2), &sys, &cx);
        let ran = sys.ran();
        assert!(ran.contains(
            &"gsettings set org.gnome.desktop.interface color-scheme prefer-dark".to_string()
        ));
        assert!(
            ran.contains(&"gsettings set org.gnome.desktop.interface cursor-size 48".to_string())
        );
        assert!(
            sys.read_file(sys.settings_path())
                .unwrap()
                .contains("cursor_size = 48")
        );
        assert!(p.status.is_none());
        // A refused set says so.
        send(
            &mut p,
            Event::Slide {
                id: TEXT,
                value: 1.25,
                done: true,
            },
            &sys,
            &cx,
        );
        assert_eq!(p.status.as_deref(), Some("gsettings isn't installed."));
    }

    #[test]
    fn no_gsettings_is_said() {
        let sys = FakeSys::new();
        let cx = Cx::now();
        let mut p = Look::default();
        opened(&mut p, &sys, &cx);
        assert!(p.view(&cx).contains(&note("gsettings isn't installed.")));
    }
}
