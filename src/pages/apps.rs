//! Default & Startup Apps. Defaults through `xdg-mime` (and the default
//! terminal through `xdg-terminal-exec`'s list); candidates are the
//! installed apps that say they open that kind of file. Startup apps are
//! the XDG autostart entries meniscus starts (`xdg-desktop-autostart.target`):
//! turning a system one off writes a copy with `Hidden=true` into
//! `~/.config/autostart`, turning it back on removes that copy.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, RowExt, Widget, button, error, field, heading, note, row},
};

const ADD: Id = 1;
const SEARCH: Id = 2;
const KIND: Id = 100;
const CANDIDATE: Id = 200;
const STARTUP: Id = 1000;
const PICK: Id = 3000;

const DESKTOP: &str = "meniscus";
const SYSTEM_AUTOSTART: &str = "/etc/xdg/autostart";
const MAX_PICKS: usize = 12;

/// What a default is for, and the file types it covers (the first decides
/// what's shown as current).
pub const KINDS: [(&str, &[&str]); 9] = [
    (
        "Web browser",
        &[
            "x-scheme-handler/http",
            "x-scheme-handler/https",
            "text/html",
        ],
    ),
    ("Mail", &["x-scheme-handler/mailto"]),
    ("Files", &["inode/directory"]),
    (
        "Pictures",
        &["image/png", "image/jpeg", "image/gif", "image/webp"],
    ),
    (
        "Music",
        &["audio/mpeg", "audio/flac", "audio/ogg", "audio/x-wav"],
    ),
    ("Video", &["video/mp4", "video/x-matroska", "video/webm"]),
    ("PDF", &["application/pdf"]),
    ("Text", &["text/plain"]),
    ("Terminal", &[]),
];
const TERMINAL: usize = 8;

/// The `[Desktop Entry]` keys of a .desktop file (no translations).
pub fn entry(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut inside = false;
    for l in text.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            inside = l == "[Desktop Entry]";
        } else if inside
            && let Some((k, v)) = l.split_once('=')
            && !k.contains('[')
        {
            out.entry(k.trim().to_string())
                .or_insert_with(|| v.trim().to_string());
        }
    }
    out
}

/// `text` with `key=value` set in `[Desktop Entry]` (`None` removes it).
pub fn set_key(text: &str, key: &str, value: Option<&str>) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    let mut done = false;
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            if inside && !done {
                if let Some(v) = value {
                    out.push(format!("{key}={v}"));
                }
                done = true;
            }
            inside = t == "[Desktop Entry]";
        } else if inside && t.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            if !done && let Some(v) = value {
                out.push(format!("{key}={v}"));
            }
            done = true;
            continue;
        }
        out.push(l.to_string());
    }
    if inside
        && !done
        && let Some(v) = value
    {
        out.push(format!("{key}={v}"));
    }
    out.join("\n") + "\n"
}

fn list(value: Option<&String>) -> Vec<&str> {
    value
        .map(|v| v.split(';').filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// The desktop file name, e.g. `org.mozilla.firefox.desktop`.
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub mime: Vec<String>,
    pub terminal: bool,
    /// NoDisplay: not shown in menus (still a handler).
    pub hidden: bool,
}

/// Where apps live, most important first.
pub fn app_dirs(sys: &dyn Sys) -> Vec<PathBuf> {
    let home = sys.home();
    vec![
        home.join(".local/share/applications"),
        home.join(".local/share/flatpak/exports/share/applications"),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from("/usr/share/applications"),
    ]
}

/// Every installed app (the first of a name wins), sorted by name.
pub fn apps(sys: &dyn Sys) -> Vec<App> {
    let mut seen = BTreeMap::new();
    for dir in app_dirs(sys) {
        let Ok(files) = sys.list(&dir) else { continue };
        for p in files {
            let Some(id) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if !id.ends_with(".desktop") || seen.contains_key(&id) {
                continue;
            }
            let Ok(text) = sys.read(&p) else { continue };
            let e = entry(&text);
            if e.get("Type").is_some_and(|t| t != "Application") {
                continue;
            }
            // A Hidden file in a more important dir hides the app.
            let gone = e.get("Hidden").is_some_and(|h| h == "true");
            let app = App {
                name: e.get("Name").cloned().unwrap_or_else(|| id.clone()),
                mime: list(e.get("MimeType"))
                    .into_iter()
                    .map(String::from)
                    .collect(),
                terminal: list(e.get("Categories")).contains(&"TerminalEmulator"),
                hidden: e.get("NoDisplay").is_some_and(|h| h == "true"),
                path: p,
                id: id.clone(),
            };
            seen.insert(id, (!gone).then_some(app));
        }
    }
    let mut v: Vec<App> = seen.into_values().flatten().collect();
    v.sort_by_key(|a| a.name.to_lowercase());
    v
}

/// One startup entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Startup {
    /// File name, the same in both folders.
    pub file: String,
    pub name: String,
    pub on: bool,
    /// There's a system entry (so "off" is an override of it).
    pub system: bool,
    /// There's a file in ~/.config/autostart.
    pub yours: bool,
}

fn user_autostart(sys: &dyn Sys) -> PathBuf {
    sys.config_dir().join("autostart")
}

fn shows_here(e: &BTreeMap<String, String>) -> bool {
    let only = list(e.get("OnlyShowIn"));
    let not = list(e.get("NotShowIn"));
    (only.is_empty() || only.contains(&DESKTOP)) && !not.contains(&DESKTOP)
}

fn is_off(e: &BTreeMap<String, String>) -> bool {
    e.get("Hidden").is_some_and(|v| v == "true")
        || e.get("X-GNOME-Autostart-enabled")
            .is_some_and(|v| v == "false")
}

fn desktop_files(sys: &dyn Sys, dir: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    sys.list(dir)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            if !name.ends_with(".desktop") {
                return None;
            }
            Some((name, entry(&sys.read(&p).ok()?)))
        })
        .collect()
}

/// The startup apps meniscus would start (or would, if on), by name.
pub fn startups(sys: &dyn Sys) -> Vec<Startup> {
    let system = desktop_files(sys, Path::new(SYSTEM_AUTOSTART));
    let user = desktop_files(sys, &user_autostart(sys));
    let mut names: Vec<&String> = system.keys().chain(user.keys()).collect();
    names.sort();
    names.dedup();
    let mut out: Vec<Startup> = names
        .into_iter()
        .filter_map(|file| {
            let (s, u) = (system.get(file), user.get(file));
            if u.is_none() && s.is_some_and(is_off) {
                return None; // Turned off for everyone.
            }
            let e = u.or(s)?;
            if !shows_here(e) || e.get("Type").is_some_and(|t| t != "Application") {
                return None;
            }
            Some(Startup {
                file: file.clone(),
                name: e
                    .get("Name")
                    .or_else(|| s.and_then(|s| s.get("Name")))
                    .cloned()
                    .unwrap_or_else(|| file.trim_end_matches(".desktop").to_string()),
                on: !is_off(e),
                system: s.is_some(),
                yours: u.is_some(),
            })
        })
        .collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// Turn startup entry `s` on or off.
pub fn toggle(sys: &dyn Sys, s: &Startup, on: bool) -> Result<(), String> {
    let mine = user_autostart(sys).join(&s.file);
    let system = Path::new(SYSTEM_AUTOSTART).join(&s.file);
    let r = if on && s.system && s.yours {
        // Back to the system's own entry.
        sys.remove_file(&mine)
    } else {
        let text = if s.yours {
            sys.read(&mine)
        } else {
            sys.read(&system)
        }
        .map_err(|e| format!("{} can't be read: {e}.", s.name))?;
        let text = set_key(&text, "Hidden", (!on).then_some("true"));
        let text = if on {
            set_key(&text, "X-GNOME-Autostart-enabled", None)
        } else {
            text
        };
        sys.write_atomic(&mine, &text)
    };
    r.map_err(|e| format!("{} wasn't changed: {e}.", s.name))
}

/// The terminal list file `xdg-terminal-exec` reads first.
fn terminal_list(sys: &dyn Sys) -> PathBuf {
    let own = sys
        .config_dir()
        .join(format!("{DESKTOP}-xdg-terminals.list"));
    if sys.read(&own).is_ok() {
        own
    } else {
        sys.config_dir().join("xdg-terminals.list")
    }
}

/// The terminal list with `id` first.
pub fn terminal_first(old: &str, id: &str) -> String {
    let mut out = vec![id.to_string()];
    out.extend(old.lines().filter(|l| l.trim() != id).map(str::to_string));
    out.join("\n") + "\n"
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub apps: Vec<App>,
    /// The default app id for each of [`KINDS`] (if any).
    pub defaults: Vec<Option<String>>,
    /// Why the defaults can't be read.
    pub problem: Option<String>,
    pub startups: Vec<Startup>,
}

fn read_facts(sys: &dyn Sys) -> Facts {
    let mut problem = None;
    let defaults = KINDS
        .iter()
        .enumerate()
        .map(|(i, (_, mimes))| {
            let r = if i == TERMINAL {
                sys.run("xdg-terminal-exec", &["--print-id"])
            } else {
                sys.run("xdg-mime", &["query", "default", mimes[0]])
            };
            match r {
                Ok(out) => Some(out.trim().split(':').next().unwrap_or("").to_string())
                    .filter(|s| !s.is_empty()),
                Err(e) => {
                    if i != TERMINAL {
                        problem.get_or_insert(e.sentence());
                    }
                    None
                }
            }
        })
        .collect();
    Facts {
        apps: apps(sys),
        defaults,
        problem,
        startups: startups(sys),
    }
}

enum Msg {
    Facts(Box<Facts>),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Apps {
    facts: Option<Facts>,
    /// The kind whose choices are showing.
    open: Option<usize>,
    adding: bool,
    search: String,
    status: Option<String>,
}

fn read_job() -> Job {
    Job::new(|sys: &dyn Sys| Msg::Facts(Box::new(read_facts(sys))))
}

/// Do `f`, then read everything again.
fn change(f: impl FnOnce(&dyn Sys) -> Result<(), String> + Send + 'static) -> Job {
    Job::new(move |sys: &dyn Sys| Msg::Done(f(sys)))
}

impl Facts {
    fn name_of(&self, id: &str) -> String {
        self.apps.iter().find(|a| a.id == id).map_or_else(
            || id.trim_end_matches(".desktop").to_string(),
            |a| a.name.clone(),
        )
    }

    /// The apps that can be the default for kind `k`.
    pub fn candidates(&self, k: usize) -> Vec<&App> {
        let now = self.defaults.get(k).cloned().flatten();
        self.apps
            .iter()
            .filter(|a| {
                let fits = if k == TERMINAL {
                    a.terminal
                } else {
                    a.mime.iter().any(|m| m == KINDS[k].1[0])
                };
                fits && (!a.hidden || now.as_deref() == Some(&a.id))
            })
            .collect()
    }

    /// Apps that could be added to startup.
    fn addable(&self, query: &str) -> Vec<&App> {
        let q = query.to_lowercase();
        self.apps
            .iter()
            .filter(|a| !a.hidden && !self.startups.iter().any(|s| s.file == a.id))
            .filter(|a| a.name.to_lowercase().contains(q.trim()))
            .take(MAX_PICKS)
            .collect()
    }
}

impl Page for Apps {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        vec![read_job()]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let Some(f) = &self.facts else {
            return vec![note("Looking at your apps…")];
        };
        let mut v = Vec::new();
        if let Some(s) = &self.status {
            v.push(error(s));
        }
        v.push(heading("Default apps"));
        if let Some(p) = &f.problem {
            v.push(error(p));
        }
        for (k, (label, _)) in KINDS.iter().enumerate() {
            let now = match f.defaults.get(k).cloned().flatten() {
                Some(id) => f.name_of(&id),
                None => "None".into(),
            };
            v.push(
                row(KIND + k as Id, *label, now)
                    .clickable()
                    .chosen(self.open == Some(k)),
            );
            if self.open != Some(k) {
                continue;
            }
            let c = f.candidates(k);
            if c.is_empty() {
                v.push(note("No installed app says it can do this."));
            }
            for (j, a) in c.iter().enumerate() {
                let chosen = f.defaults.get(k).cloned().flatten().as_deref() == Some(&a.id);
                v.push(
                    row(CANDIDATE + j as Id, format!("   {}", a.name), "")
                        .clickable()
                        .chosen(chosen),
                );
            }
        }
        v.push(note("Click a kind to choose its app."));

        v.push(heading("Start at login"));
        if f.startups.is_empty() {
            v.push(note("Nothing starts at login."));
        }
        for (i, s) in f.startups.iter().enumerate() {
            let detail = match (s.on, s.system) {
                (true, true) => "On",
                (true, false) => "On, added by you",
                (false, true) => "Off",
                (false, false) => "Off, added by you",
            };
            let r = row(STARTUP + i as Id, &s.name, detail)
                .clickable()
                .chosen(s.on);
            // Only what you added can be removed; a system one turns off.
            v.push(if s.system {
                r
            } else {
                r.bead("list-remove", true)
            });
        }
        v.push(note("Click one to turn it on or off."));
        if self.adding {
            v.push(field(SEARCH, "Add", &self.search).hint("Type an app's name"));
            for (i, a) in f.addable(&self.search).iter().enumerate() {
                v.push(
                    row(PICK + i as Id, &a.name, "")
                        .clickable()
                        .bead("list-add", true),
                );
            }
        } else {
            v.push(button(ADD, "Add an app…"));
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        let Some(f) = &self.facts else {
            return vec![];
        };
        let job = match ev {
            Event::Click(id) if (KIND..CANDIDATE).contains(&id) => {
                let k = (id - KIND) as usize;
                self.open = if self.open == Some(k) { None } else { Some(k) };
                return vec![];
            }
            Event::Click(id) if (CANDIDATE..STARTUP).contains(&id) => {
                let Some(k) = self.open else { return vec![] };
                let Some(a) = f
                    .candidates(k)
                    .get((id - CANDIDATE) as usize)
                    .cloned()
                    .cloned()
                else {
                    return vec![];
                };
                if k == TERMINAL {
                    change(move |sys| {
                        let path = terminal_list(sys);
                        let old = crate::sys::read_if_there(sys, &path)
                            .map_err(|e| format!("The terminal wasn't changed: {e}."))?
                            .unwrap_or_default();
                        sys.write_atomic(&path, &terminal_first(&old, &a.id))
                            .map_err(|e| format!("The terminal wasn't changed: {e}."))
                    })
                } else {
                    // Only the types this app says it opens (the first always).
                    let mut mimes: Vec<&str> = KINDS[k]
                        .1
                        .iter()
                        .copied()
                        .filter(|m| a.mime.iter().any(|x| x == m))
                        .collect();
                    if mimes.is_empty() {
                        mimes.push(KINDS[k].1[0]);
                    }
                    let mimes: Vec<String> = mimes.into_iter().map(String::from).collect();
                    change(move |sys| {
                        let mut args = vec!["default", a.id.as_str()];
                        args.extend(mimes.iter().map(String::as_str));
                        sys.run("xdg-mime", &args)
                            .map(|_| ())
                            .map_err(|e| format!("The default wasn't changed. {}", e.sentence()))
                    })
                }
            }
            Event::Click(id) if (STARTUP..PICK).contains(&id) => {
                let Some(s) = f.startups.get((id - STARTUP) as usize).cloned() else {
                    return vec![];
                };
                change(move |sys| toggle(sys, &s, !s.on))
            }
            Event::RowBead(id, 0) if (STARTUP..PICK).contains(&id) => {
                let Some(s) = f.startups.get((id - STARTUP) as usize).cloned() else {
                    return vec![];
                };
                if s.system {
                    return vec![];
                }
                change(move |sys| {
                    sys.remove_file(&user_autostart(sys).join(&s.file))
                        .map_err(|e| format!("{} wasn't removed: {e}.", s.name))
                })
            }
            Event::Click(ADD) => {
                self.adding = true;
                return vec![];
            }
            Event::Edit(SEARCH, t) | Event::Submit(SEARCH, t) => {
                self.search = t;
                return vec![];
            }
            Event::Click(id) | Event::RowBead(id, _) if id >= PICK => {
                let Some(a) = f
                    .addable(&self.search)
                    .get((id - PICK) as usize)
                    .cloned()
                    .cloned()
                else {
                    return vec![];
                };
                self.adding = false;
                self.search.clear();
                change(move |sys| {
                    let text = sys
                        .read(&a.path)
                        .map_err(|e| format!("{} can't be read: {e}.", a.name))?;
                    sys.write_atomic(&user_autostart(sys).join(&a.id), &text)
                        .map_err(|e| format!("{} wasn't added: {e}.", a.name))
                })
            }
            _ => return vec![],
        };
        self.status = None;
        vec![job]
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Facts(f) => self.facts = Some(*f),
            Msg::Done(r) => {
                self.status = r.err();
                return vec![read_job()];
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Web browser",
            "Default browser",
            "Mail",
            "Terminal",
            "Start at login",
            "Autostart",
            "Startup apps",
            "PDF",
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

    const APPS: &str = "/usr/share/applications";
    const MINE: &str = "/fake/home/.config/autostart";

    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.file(
            format!("{APPS}/org.mozilla.firefox.desktop"),
            "[Desktop Entry]\nType=Application\nName=Firefox\nName[de]=Feuerfuchs\nMimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;\n[Desktop Action new]\nName=New window\n",
        );
        sys.file(
            format!("{APPS}/kitty.desktop"),
            "[Desktop Entry]\nType=Application\nName=kitty\nCategories=System;TerminalEmulator;\n",
        );
        sys.file(
            format!("{APPS}/hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden\nNoDisplay=true\nMimeType=text/html;\n",
        );
        sys.file(
            "/fake/home/.local/share/flatpak/exports/share/applications/org.gnome.Epiphany.desktop",
            "[Desktop Entry]\nType=Application\nName=Web\nMimeType=x-scheme-handler/http;\n",
        );
        sys.file(
            format!("{SYSTEM_AUTOSTART}/kaccess.desktop"),
            "[Desktop Entry]\nName=Accessibility\nType=Application\nOnlyShowIn=KDE;\n",
        );
        sys.file(
            format!("{SYSTEM_AUTOSTART}/xdg-user-dirs.desktop"),
            "[Desktop Entry]\nType=Application\nName=User folders\nExec=xdg-user-dirs-update\n",
        );
        sys.file(
            format!("{SYSTEM_AUTOSTART}/gone.desktop"),
            "[Desktop Entry]\nType=Application\nName=Gone\nHidden=true\n",
        );
        sys.answer(
            "xdg-mime query default x-scheme-handler/http",
            "org.mozilla.firefox.desktop\n",
        );
        sys.answer("xdg-terminal-exec --print-id", "kitty.desktop\n");
        sys
    }

    fn rows(v: &[Widget]) -> Vec<(String, String, bool)> {
        v.iter()
            .filter_map(|w| match w {
                Widget::Row {
                    text,
                    detail,
                    chosen,
                    ..
                } => Some((text.clone(), detail.clone(), *chosen)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn parsing_and_editing_entries() {
        let e = entry("[Desktop Entry]\nName=A\nName[fr]=B\n[Other]\nName=C\n");
        assert_eq!(e.get("Name").map(String::as_str), Some("A"));
        let t = "[Desktop Entry]\nName=A\nHidden=false\n[Desktop Action x]\nExec=y\n";
        assert_eq!(
            set_key(t, "Hidden", Some("true")),
            "[Desktop Entry]\nName=A\nHidden=true\n[Desktop Action x]\nExec=y\n"
        );
        assert_eq!(
            set_key("[Desktop Entry]\nName=A\n", "Hidden", Some("true")),
            "[Desktop Entry]\nName=A\nHidden=true\n"
        );
        assert_eq!(
            set_key(t, "Hidden", None),
            "[Desktop Entry]\nName=A\n[Desktop Action x]\nExec=y\n"
        );
        assert_eq!(
            terminal_first("foot.desktop\nkitty.desktop\n", "kitty.desktop"),
            "kitty.desktop\nfoot.desktop\n"
        );
    }

    #[test]
    fn defaults_show_and_change() {
        let sys = fake();
        sys.answer(
            "xdg-mime default org.gnome.Epiphany.desktop x-scheme-handler/http",
            "",
        );
        let cx = Cx::now();
        let mut p = Apps::default();
        opened(&mut p, &sys, &cx);
        let r = rows(&p.view(&cx));
        assert_eq!(r[0], ("Web browser".into(), "Firefox".into(), false));
        assert_eq!(r[1], ("Mail".into(), "None".into(), false));
        assert_eq!(r[8], ("Terminal".into(), "kitty".into(), false));
        send(&mut p, Event::Click(KIND), &sys, &cx);
        let r = rows(&p.view(&cx));
        // NoDisplay apps aren't offered.
        assert_eq!(r[1], ("   Firefox".into(), "".into(), true));
        assert_eq!(r[2], ("   Web".into(), "".into(), false));
        assert_eq!(r[3].0, "Mail");
        send(&mut p, Event::Click(CANDIDATE + 1), &sys, &cx);
        assert!(sys.ran().contains(
            &"xdg-mime default org.gnome.Epiphany.desktop x-scheme-handler/http".to_string()
        ));
        assert_eq!(p.status, None);
        // The terminal goes to xdg-terminals.list.
        sys.file("/fake/home/.config/xdg-terminals.list", "foot.desktop\n");
        send(&mut p, Event::Click(KIND + TERMINAL as Id), &sys, &cx);
        send(&mut p, Event::Click(CANDIDATE), &sys, &cx);
        assert_eq!(
            sys.read_file("/fake/home/.config/xdg-terminals.list")
                .unwrap(),
            "kitty.desktop\nfoot.desktop\n"
        );
    }

    #[test]
    fn startup_toggle_add_remove() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Apps::default();
        opened(&mut p, &sys, &cx);
        let startups = |p: &Apps| rows(&p.view(&cx)).into_iter().skip(9).collect::<Vec<_>>();
        // KDE-only and Hidden system entries are left out.
        assert_eq!(startups(&p), [("User folders".into(), "On".into(), true)]);
        send(&mut p, Event::Click(STARTUP), &sys, &cx);
        let mine = format!("{MINE}/xdg-user-dirs.desktop");
        assert!(sys.read_file(&mine).unwrap().contains("Hidden=true"));
        assert_eq!(startups(&p), [("User folders".into(), "Off".into(), false)]);
        send(&mut p, Event::Click(STARTUP), &sys, &cx);
        assert_eq!(sys.read_file(&mine), None, "the override is gone");
        assert_eq!(startups(&p)[0].1, "On");
        // Add Firefox, turn it off and on, then remove it.
        send(&mut p, Event::Click(ADD), &sys, &cx);
        send(&mut p, Event::Edit(SEARCH, "fire".into()), &sys, &cx);
        send(&mut p, Event::Click(PICK), &sys, &cx);
        let ff = format!("{MINE}/org.mozilla.firefox.desktop");
        assert!(
            sys.read_file(&ff)
                .unwrap()
                .starts_with("[Desktop Entry]\nType=Application\nName=Firefox")
        );
        assert_eq!(
            startups(&p)[0],
            ("Firefox".into(), "On, added by you".into(), true)
        );
        send(&mut p, Event::Click(STARTUP), &sys, &cx);
        assert_eq!(startups(&p)[0].1, "Off, added by you");
        send(&mut p, Event::Click(STARTUP), &sys, &cx);
        assert!(!sys.read_file(&ff).unwrap().contains("Hidden"));
        send(&mut p, Event::RowBead(STARTUP, 0), &sys, &cx);
        assert_eq!(sys.read_file(&ff), None);
        assert_eq!(startups(&p).len(), 1);
        // A system entry can't be removed, only turned off.
        send(&mut p, Event::RowBead(STARTUP, 0), &sys, &cx);
        assert!(
            sys.read_file(format!("{SYSTEM_AUTOSTART}/xdg-user-dirs.desktop"))
                .is_some()
        );
    }
}
