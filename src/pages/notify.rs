//! Notifications: do-not-disturb and per-app silence, for mako.
//!
//! Safyre's own mako config (`/usr/share/safyre/mako/config`) has no
//! do-not-disturb mode, so this page keeps a user config,
//! `~/.config/mako/config`, that includes Safyre's and adds
//! `[mode=do-not-disturb] invisible=1` and one `[app-name="X"]
//! invisible=1` section per silenced app. Anything else in that file is
//! kept. Do-not-disturb itself is mako's mode (`makoctl mode -a/-r`);
//! config changes are applied with `makoctl reload`.
//!
//! mako only reads this file if it was started with it (or with no `-c`):
//! meniscus has to do that for these settings to take effect.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, Widget, error, heading, note, switch},
};

const DND: Id = 1;
/// Per-app switches: `APP + i`.
const APP: Id = 100;

pub const SAFYRE_CONFIG: &str = "/usr/share/safyre/mako/config";
const MODE: &str = "do-not-disturb";
const HEADER: &str = "# Written by Safyre Settings (Notifications). Sections marked\n\
                      # `invisible=1` below are its own; anything else you add is kept.\n";

pub fn user_config(sys: &dyn Sys) -> PathBuf {
    sys.config_dir().join("mako/config")
}

fn app_header(name: &str) -> String {
    let q = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("[app-name=\"{q}\"]")
}

/// Whether an app name can go in a one-line `[app-name="X"]` header.
fn fits_header(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(char::is_control)
}

/// The app a `[app-name="X"]` header names.
fn app_of(header: &str) -> Option<String> {
    let inner = header
        .trim()
        .strip_prefix("[app-name=")?
        .strip_suffix(']')?;
    let inner = inner.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
}

/// A config split into the lines before any section, and sections
/// (header line, body lines).
fn sections(text: &str) -> (Vec<&str>, Vec<(&str, Vec<&str>)>) {
    let mut top = Vec::new();
    let mut secs: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            secs.push((line, Vec::new()));
        } else if let Some((_, body)) = secs.last_mut() {
            body.push(line);
        } else {
            top.push(line);
        }
    }
    (top, secs)
}

/// Whether a section is one this page writes: only `invisible=1` in it.
fn ours(header: &str, body: &[&str]) -> bool {
    let h = header.trim();
    let real: Vec<&str> = body
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    (h == format!("[mode={MODE}]") || app_of(h).is_some()) && real == ["invisible=1"]
}

/// The apps a user config silences.
pub fn silenced(config: &str) -> Vec<String> {
    let (_, secs) = sections(config);
    secs.iter()
        .filter(|(h, b)| ours(h, b))
        .filter_map(|(h, _)| app_of(h))
        .collect()
}

/// The user config with these apps silenced and the do-not-disturb mode
/// defined, keeping everything in `old` this page didn't write.
pub fn config(old: Option<&str>, include_safyre: bool, apps: &[String]) -> String {
    let old = old.unwrap_or("");
    let (top, secs) = sections(old);
    let mut out = String::new();
    if old.trim().is_empty() {
        out.push_str(HEADER);
    }
    let has_include = top.iter().any(|l| l.trim_start().starts_with("include="));
    if include_safyre && !has_include {
        out.push_str(&format!("include={SAFYRE_CONFIG}\n"));
    }
    for l in &top {
        out.push_str(l);
        out.push('\n');
    }
    for (h, body) in &secs {
        if ours(h, body) {
            continue;
        }
        out.push_str(h);
        out.push('\n');
        for l in body {
            out.push_str(l);
            out.push('\n');
        }
    }
    let ends_blank = |s: &str| s.is_empty() || s.ends_with("\n\n");
    for a in apps.iter().filter(|a| fits_header(a)) {
        if !ends_blank(&out) {
            out.push('\n');
        }
        out.push_str(&format!("{}\ninvisible=1\n", app_header(a)));
    }
    if !ends_blank(&out) {
        out.push('\n');
    }
    out.push_str(&format!("[mode={MODE}]\ninvisible=1\n"));
    out
}

/// Every `app_name` in `makoctl list -j` / `history -j` output (either
/// mako's newer plain JSON or the older `{"data": …}` wrapping).
pub fn app_names(json: &str) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if k == "app_name" {
                        let name = v.as_str().or_else(|| v.get("data").and_then(Value::as_str));
                        // A name with a line break in it would write
                        // its own lines (`on-notify=exec …`) into the config.
                        if let Some(n) = name.filter(|n| fits_header(n))
                            && !out.iter().any(|o| o == n)
                        {
                            out.push(n.to_string());
                        }
                    } else {
                        walk(v, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<Value>(json) {
        walk(&v, &mut out);
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    /// None: mako isn't answering (`error` says why).
    pub dnd: Option<bool>,
    /// Apps seen lately and apps silenced, sorted.
    pub apps: Vec<String>,
    pub silenced: Vec<String>,
    pub error: Option<String>,
}

pub fn read(sys: &dyn Sys) -> Snap {
    let mut snap = Snap::default();
    match sys.run("makoctl", &["mode"]) {
        Ok(m) => snap.dnd = Some(m.lines().any(|l| l.trim() == MODE)),
        Err(e) => snap.error = Some(e.sentence()),
    }
    let mut apps = Vec::new();
    for what in ["history", "list"] {
        if let Ok(j) = sys.run("makoctl", &[what, "-j"]) {
            apps.extend(app_names(&j));
        }
    }
    if let Ok(c) = sys.read(&user_config(sys)) {
        snap.silenced = silenced(&c);
    }
    apps.extend(snap.silenced.iter().cloned());
    apps.sort_by_key(|a| a.to_lowercase());
    apps.dedup();
    snap.apps = apps;
    snap
}

/// Write the user config for `silenced` (if it changed) and reload mako.
fn apply(sys: &dyn Sys, silenced: &[String]) -> Result<(), String> {
    let path = user_config(sys);
    let old = crate::sys::read_if_there(sys, &path).map_err(|e| {
        format!(
            "{} can't be read ({e}), so it wasn't changed.",
            path.display()
        )
    })?;
    let safyre = sys.read(Path::new(SAFYRE_CONFIG)).is_ok();
    let new = config(old.as_deref(), safyre, silenced);
    if old.as_deref() != Some(new.as_str()) {
        sys.write_atomic(&path, &new)
            .map_err(|e| format!("Couldn't save {}: {e}.", path.display()))?;
    }
    sys.run("makoctl", &["reload"])
        .map(drop)
        .map_err(|e| e.sentence())
}

enum Msg {
    Loaded(Box<Snap>),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Notify {
    snap: Option<Snap>,
    status: Option<String>,
}

impl Notify {
    fn load() -> Job {
        Job::new(|sys| Msg::Loaded(Box::new(read(sys))))
    }
}

impl Page for Notify {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        self.status = None;
        vec![Self::load()]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        let Some(s) = &self.snap else {
            v.push(heading("Notifications"));
            return v;
        };
        if let Some(e) = self.status.as_ref().or(s.error.as_ref()) {
            v.push(error(e));
        }
        v.push(switch(DND, "Do not disturb", s.dnd.unwrap_or(false)));
        v.push(note("While it's on, notifications don't pop up."));
        v.push(heading("Show notifications from"));
        if s.apps.is_empty() {
            v.push(note("Apps show up here once they've sent a notification."));
        }
        for (i, a) in s.apps.iter().enumerate() {
            v.push(switch(APP + i as Id, a, !s.silenced.contains(a)));
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        let Some(s) = &mut self.snap else {
            return vec![];
        };
        self.status = None;
        match ev {
            Event::Toggle(DND, on) => {
                s.dnd = Some(on);
                let silenced = s.silenced.clone();
                vec![
                    Job::new(move |sys| {
                        let r = if on {
                            apply(sys, &silenced).and_then(|_| {
                                sys.run("makoctl", &["mode", "-a", MODE])
                                    .map(drop)
                                    .map_err(|e| e.sentence())
                            })
                        } else {
                            sys.run("makoctl", &["mode", "-r", MODE])
                                .map(drop)
                                .map_err(|e| e.sentence())
                        };
                        Msg::Done(r)
                    }),
                    Self::load(),
                ]
            }
            Event::Toggle(id, show) if id >= APP => {
                let Some(app) = s.apps.get((id - APP) as usize).cloned() else {
                    return vec![];
                };
                s.silenced.retain(|a| a != &app);
                if !show {
                    s.silenced.push(app);
                }
                let silenced = s.silenced.clone();
                vec![
                    Job::new(move |sys| Msg::Done(apply(sys, &silenced))),
                    Self::load(),
                ]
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
            Msg::Done(r) => self.status = r.err(),
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &["Do not disturb", "Notifications", "Silence", "mako"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
    };

    const HISTORY: &str = r#"[{"id":3,"app_name":"kitty","summary":"Claude Code"},
                               {"id":2,"app_name":"kitty"},{"id":1,"app_name":"Firefox"}]"#;

    fn sys() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer("makoctl mode", "default\n")
            .answer("makoctl history -j", HISTORY)
            .answer(
                "makoctl list -j",
                r#"{"type":"aa{sv}","data":[[{"app_name":{"type":"s","data":"Slack"}}]]}"#,
            )
            .answer("makoctl reload", "")
            .answer("makoctl mode -a do-not-disturb", "do-not-disturb\n")
            .file(SAFYRE_CONFIG, "font=IBM Plex Mono 11\n");
        sys
    }

    #[test]
    fn config_round_trip_keeps_the_rest() {
        let old = "font=Sans 10\n\n[urgency=high]\nborder-size=3\n\n[app-name=\"Old\"]\ninvisible=1\n\n[app-name=\"Mine\"]\ninvisible=1\nborder-size=9\n";
        let new = config(Some(old), true, &["Say \"hi\"".into()]);
        assert!(
            new.starts_with("include=/usr/share/safyre/mako/config\nfont=Sans 10\n"),
            "{new}"
        );
        assert!(new.contains("[urgency=high]\nborder-size=3\n"));
        assert!(
            new.contains("[app-name=\"Mine\"]\ninvisible=1\nborder-size=9\n"),
            "not ours: kept"
        );
        assert!(!new.contains("\"Old\""));
        assert!(
            new.ends_with(
                "[app-name=\"Say \\\"hi\\\"\"]\ninvisible=1\n\n[mode=do-not-disturb]\ninvisible=1\n"
            ),
            "{new}"
        );
        assert_eq!(silenced(&new), ["Say \"hi\""]);
        assert_eq!(
            config(Some(&new), true, &["Say \"hi\"".into()]),
            new,
            "stable"
        );
    }

    #[test]
    fn fresh_config() {
        let c = config(None, true, &[]);
        assert_eq!(
            c,
            format!("{HEADER}include={SAFYRE_CONFIG}\n\n[mode=do-not-disturb]\ninvisible=1\n")
        );
    }

    #[test]
    fn apps_from_both_json_shapes() {
        assert_eq!(app_names(HISTORY), ["kitty", "Firefox"]);
        assert_eq!(
            app_names(r#"{"data":[[{"app_name":{"data":"Slack"}}]]}"#),
            ["Slack"]
        );
    }

    #[test]
    fn app_names_cant_write_lines_of_their_own() {
        let evil =
            r#"[{"app_name":"x\"]\non-notify=exec rm -rf ~\n[app-name=\"y"},{"app_name":"ok"}]"#;
        assert_eq!(app_names(evil), ["ok"]);
        let c = config(None, false, &["a\nb=1".into(), "ok".into()]);
        assert!(!c.contains("b=1"), "{c}");
        assert!(c.contains("[app-name=\"ok\"]"), "{c}");
    }

    #[test]
    fn do_not_disturb_writes_config_then_sets_mode() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Notify::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], switch(DND, "Do not disturb", false));
        assert!(v.contains(&switch(APP + 2, "Slack", true)));
        send(&mut p, Event::Toggle(DND, true), &sys, &cx);
        let written = sys.read_file("/fake/home/.config/mako/config").unwrap();
        assert!(written.contains("include=/usr/share/safyre/mako/config"));
        assert!(written.contains("[mode=do-not-disturb]"));
        let ran = sys.ran();
        let reload = ran.iter().position(|c| c == "makoctl reload").unwrap();
        let mode = ran
            .iter()
            .position(|c| c == "makoctl mode -a do-not-disturb")
            .unwrap();
        assert!(reload < mode);
        assert!(p.status.is_none(), "{:?}", p.status);
    }

    #[test]
    fn silencing_an_app() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Notify::default();
        opened(&mut p, &sys, &cx);
        // Sorted: Firefox, kitty, Slack.
        send(&mut p, Event::Toggle(APP + 1, false), &sys, &cx);
        let written = sys.read_file("/fake/home/.config/mako/config").unwrap();
        assert!(
            written.contains("[app-name=\"kitty\"]\ninvisible=1\n"),
            "{written}"
        );
        assert!(p.view(&cx).contains(&switch(APP + 1, "kitty", false)));
        send(&mut p, Event::Toggle(APP + 1, true), &sys, &cx);
        let written = sys.read_file("/fake/home/.config/mako/config").unwrap();
        assert!(!written.contains("kitty"));
    }

    #[test]
    fn no_mako() {
        let cx = Cx::now();
        let mut p = Notify::default();
        opened(&mut p, &FakeSys::new(), &cx);
        assert_eq!(p.view(&cx)[0], error("makoctl isn't installed."));
    }
}
