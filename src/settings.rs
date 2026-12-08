//! `$XDG_CONFIG_HOME/safyre/settings.toml`, the file meniscus reads (see
//! the settings contract in safyre-os). Edits change one key and keep
//! everything else — keys this app doesn't know, comments, order — and the
//! file is replaced atomically.

use std::path::PathBuf;

use toml_edit::{DocumentMut, Item, Table, Value};

use crate::{
    page::{Job, Reply},
    sys::Sys,
};

pub fn path(sys: &dyn Sys) -> PathBuf {
    sys.config_dir().join("safyre/settings.toml")
}

/// The settings file, parsed.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    doc: DocumentMut,
}

impl Settings {
    pub fn parse(text: &str) -> Result<Settings, String> {
        text.parse::<DocumentMut>()
            .map(|doc| Settings { doc })
            .map_err(|e| {
                let line = e
                    .span()
                    .map(|s| text[..s.start.min(text.len())].lines().count().max(1));
                match line {
                    Some(n) => format!("has a mistake on line {n}"),
                    None => "has a mistake".to_string(),
                }
            })
    }

    pub fn get(&self, path: &[&str]) -> Option<&Item> {
        let (last, parents) = path.split_last()?;
        let mut t: &dyn toml_edit::TableLike = self.doc.as_table();
        for k in parents {
            t = t.get(k)?.as_table_like()?;
        }
        t.get(last)
    }

    pub fn bool(&self, path: &[&str]) -> Option<bool> {
        self.get(path)?.as_bool()
    }

    /// A number, written with or without a decimal point.
    pub fn float(&self, path: &[&str]) -> Option<f64> {
        let i = self.get(path)?;
        i.as_float().or_else(|| i.as_integer().map(|n| n as f64))
    }

    pub fn int(&self, path: &[&str]) -> Option<i64> {
        self.get(path)?.as_integer()
    }

    pub fn str(&self, path: &[&str]) -> Option<&str> {
        self.get(path)?.as_str()
    }

    pub fn strings(&self, path: &[&str]) -> Option<Vec<String>> {
        let a = self.get(path)?.as_array()?;
        a.iter().map(|v| v.as_str().map(str::to_string)).collect()
    }

    pub fn ints(&self, path: &[&str]) -> Option<Vec<i64>> {
        let a = self.get(path)?.as_array()?;
        a.iter().map(|v| v.as_integer()).collect()
    }

    /// The names under a table, e.g. the connectors under `display`.
    pub fn keys(&self, path: &[&str]) -> Vec<String> {
        let mut t: Option<&dyn toml_edit::TableLike> = Some(self.doc.as_table());
        for k in path {
            t = t.and_then(|t| t.get(k)).and_then(Item::as_table_like);
        }
        t.map(|t| t.iter().map(|(k, _)| k.to_string()).collect())
            .unwrap_or_default()
    }

    /// Set one key, making its tables if needed; a comment on the old
    /// value stays.
    pub fn set(&mut self, path: &[&str], value: impl Into<Value>) {
        let Some((last, parents)) = path.split_last() else {
            return;
        };
        let mut t: &mut dyn toml_edit::TableLike = self.doc.as_table_mut();
        for k in parents {
            let fresh = || {
                let mut t = Table::new();
                // `[display."eDP-1"]`, not an empty `[display]` too.
                t.set_implicit(true);
                Item::Table(t)
            };
            let entry = t.entry(k).or_insert_with(fresh);
            if entry.as_table_like().is_none() {
                *entry = fresh();
            }
            t = entry.as_table_like_mut().expect("made a table above");
        }
        let mut value = value.into();
        match t.get_mut(last).and_then(Item::as_value_mut) {
            Some(old) => {
                let decor = old.decor().clone();
                *value.decor_mut() = decor;
                *old = value;
            }
            None => {
                t.insert(last, Item::Value(value));
            }
        }
    }

    pub fn remove(&mut self, path: &[&str]) {
        let Some((last, parents)) = path.split_last() else {
            return;
        };
        let mut t: &mut dyn toml_edit::TableLike = self.doc.as_table_mut();
        for k in parents {
            match t.get_mut(k).and_then(Item::as_table_like_mut) {
                Some(next) => t = next,
                None => return,
            }
        }
        t.remove(last);
    }
}

impl std::fmt::Display for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.doc)
    }
}

/// A float rounded to `places` decimals, so a slider's 0.30000001 is
/// written 0.3.
pub fn round(v: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    (v * k).round() / k
}

/// The settings now (an empty file when there is none yet).
pub fn load(sys: &dyn Sys) -> Result<Settings, String> {
    match sys.read(&path(sys)) {
        Ok(text) => Settings::parse(&text)
            .map_err(|e| format!("Your settings file (~/.config/safyre/settings.toml) {e}.")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(format!("Your settings file can't be read: {e}.")),
    }
}

/// Read the file, change it with `f`, write it back atomically. A file
/// with a mistake in it is left alone (writing it would lose what's there).
pub fn edit(sys: &dyn Sys, f: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
    let mut s = load(sys).map_err(|e| format!("{e} Nothing was changed."))?;
    f(&mut s);
    sys.write_atomic(&path(sys), &s.to_string())
        .map_err(|e| format!("Couldn't save the setting: {e}."))?;
    Ok(s)
}

/// The reply of [`load_job`].
pub struct Loaded(pub Result<Settings, String>);
/// The reply of [`set_job`] and [`edit_job`]: the file as written, or why not.
pub struct Edited(pub Result<Settings, String>);

/// A job reading the settings file; replies [`Loaded`].
pub fn load_job() -> Job {
    Job::new(|sys| Loaded(load(sys)))
}

/// A job setting one key; replies [`Edited`].
pub fn set_job(path: &[&str], value: impl Into<Value>) -> Job {
    let path: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    let value = value.into();
    edit_job(move |s| {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        s.set(&p, value);
    })
}

/// A job making any change; replies [`Edited`].
pub fn edit_job(f: impl FnOnce(&mut Settings) + Send + 'static) -> Job {
    Job::new(move |sys| Edited(edit(sys, f)))
}

/// A page's copy of the settings file: shown at once when changed, written
/// by a job, replaced by what was really written when the job replies.
#[derive(Debug, Clone, Default)]
pub struct Local {
    pub s: Settings,
    /// Why the last read or write failed.
    pub error: Option<String>,
    pub loaded: bool,
}

impl Local {
    /// Take a [`Loaded`] or [`Edited`] reply; any other reply is handed
    /// back for the page to look at.
    pub fn take(&mut self, reply: Reply) -> Result<(), Reply> {
        let r = match reply.downcast::<Loaded>() {
            Ok(l) => l.0,
            Err(reply) => reply.downcast::<Edited>()?.0,
        };
        match r {
            Ok(s) => {
                self.s = s;
                self.error = None;
                self.loaded = true;
            }
            Err(e) => self.error = Some(e),
        }
        Ok(())
    }

    /// Change a key here now, and return the job that writes it.
    pub fn set(&mut self, path: &[&str], value: impl Into<Value> + Clone) -> Job {
        self.s.set(path, value.clone());
        set_job(path, value)
    }

    /// Make a change here now, and return the job that writes it.
    pub fn edit(&mut self, f: impl Fn(&mut Settings) + Send + 'static) -> Job {
        f(&mut self.s);
        edit_job(move |s| f(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    #[test]
    fn edits_keep_unknown_keys_and_comments() {
        let sys = FakeSys::new();
        sys.file(
            sys.settings_path(),
            "# mine\n[touchpad]\ntap_to_click = true # yes please\nfuture = 3\n\n[other]\nx = \"y\"\n",
        );
        edit(&sys, |s| s.set(&["touchpad", "tap_to_click"], false)).unwrap();
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert_eq!(
            text,
            "# mine\n[touchpad]\ntap_to_click = false # yes please\nfuture = 3\n\n[other]\nx = \"y\"\n"
        );
    }

    #[test]
    fn new_file_and_nested_tables() {
        let sys = FakeSys::new();
        let s = edit(&sys, |s| {
            s.set(&["display", "eDP-1", "scale"], 2.0);
            s.set(&["display", "eDP-1", "mode"], "2560x1600@60.000");
        })
        .unwrap();
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert!(text.contains("[display.eDP-1]"), "{text}");
        assert!(!text.contains("[display]\n"), "{text}");
        assert_eq!(s.float(&["display", "eDP-1", "scale"]), Some(2.0));
        assert_eq!(
            Settings::parse(&text).unwrap().keys(&["display"]),
            vec!["eDP-1"]
        );
    }

    #[test]
    fn broken_file_is_not_overwritten() {
        let sys = FakeSys::new();
        sys.file(sys.settings_path(), "[keyboard\nlayouts = 1");
        let e = edit(&sys, |s| s.set(&["keyboard", "repeat_rate"], 30)).unwrap_err();
        assert!(e.contains("line 1"), "{e}");
        assert!(e.ends_with("Nothing was changed."), "{e}");
        assert_eq!(
            sys.read_file(sys.settings_path()).unwrap(),
            "[keyboard\nlayouts = 1"
        );
    }

    #[test]
    fn typed_getters() {
        let s = Settings::parse(
            "[keyboard]\nlayouts = [\"us\", \"de\"]\nrepeat_rate = 30\n[look]\nspeed = 1\n[display.\"HDMI-A-1\"]\nposition = [2560, 0]\n",
        )
        .unwrap();
        assert_eq!(
            s.strings(&["keyboard", "layouts"]),
            Some(vec!["us".into(), "de".into()])
        );
        assert_eq!(s.int(&["keyboard", "repeat_rate"]), Some(30));
        assert_eq!(s.float(&["look", "speed"]), Some(1.0));
        assert_eq!(
            s.ints(&["display", "HDMI-A-1", "position"]),
            Some(vec![2560, 0])
        );
        assert_eq!(s.bool(&["nope", "x"]), None);
    }

    #[test]
    fn remove_and_round() {
        let mut s = Settings::parse("[a]\nb = 1\nc = 2\n").unwrap();
        s.remove(&["a", "b"]);
        assert_eq!(s.to_string(), "[a]\nc = 2\n");
        assert_eq!(round(0.30000001, 2), 0.3);
    }
}
