//! Lock & Users: when the screen locks (`[power] lock_after`, the same key
//! as on Battery & Power), and your account through accountsservice: your
//! name, your picture, your password (`passwd` driven on a pseudo-terminal;
//! the passwords live only in this page's fields until it's sent, and are
//! cleared right after).

use std::path::{Path, PathBuf};

use crate::{
    page::{Cx, Job, Page, Reply},
    pages::{
        bus,
        power::{LOCK_DEFAULT, idle_choice, idle_secs},
    },
    settings::{Local, load_job},
    sys::{Failure, Sys},
    ui::{
        Event, Id, RowExt, Widget, ask, button, error, field, heading, info, info_line, note, row,
    },
};

const LOCK: Id = 1;
const NAME: Id = 2;
const CURRENT: Id = 3;
const NEW: Id = 4;
const REPEAT: Id = 5;
const CHANGE: Id = 6;
const PICTURE: Id = 100;

const ACCOUNTS: &str = "org.freedesktop.Accounts";
const USER_IFACE: &str = "org.freedesktop.Accounts.User";
/// Folders of ready-made pictures.
const FACES: [&str; 2] = ["/usr/share/pixmaps/faces", "/usr/share/plasma/avatars"];
/// At most this many of your own pictures are offered.
const MAX_OWN: usize = 24;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Account {
    pub login: String,
    /// accountsservice's object for this user.
    pub path: String,
    pub real_name: String,
    pub icon: String,
}

enum Msg {
    Account(Result<Account, String>, Vec<PathBuf>),
    Named(Result<String, String>),
    Pictured(Result<String, String>),
    Password(Result<(), String>),
}

#[derive(Default)]
pub struct Users {
    local: Local,
    account: Option<Result<Account, String>>,
    pictures: Vec<PathBuf>,
    /// The name as being typed.
    name: Option<String>,
    current: String,
    new: String,
    repeat: String,
    changing: bool,
    /// How the last password change went: (sentence, went wrong).
    pw_status: Option<(String, bool)>,
    /// What happened last: (sentence, went wrong).
    status: Option<(String, bool)>,
}

fn is_picture(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"))
}

/// Pictures to choose from: yours in ~/Pictures, then the ready-made ones.
pub fn pictures(sys: &dyn Sys) -> Vec<PathBuf> {
    let sorted = |dir: &Path| {
        let mut v: Vec<PathBuf> = sys
            .list(dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| is_picture(p))
            .collect();
        v.sort();
        v
    };
    let mut out = sorted(&sys.home().join("Pictures"));
    out.truncate(MAX_OWN);
    for f in FACES {
        out.extend(sorted(Path::new(f)));
    }
    out
}

pub fn read_account(sys: &dyn Sys) -> Result<Account, String> {
    let login = sys
        .run("id", &["-un"])
        .map_err(|e| e.sentence())?
        .trim()
        .to_string();
    let found = bus::call(
        sys,
        ACCOUNTS,
        "/org/freedesktop/Accounts",
        ACCOUNTS,
        "FindUserByName",
        "s",
        &[&login],
    )
    .map_err(|e| format!("Your account can't be read. {}", e.sentence()))?;
    let path = found
        .first()
        .and_then(|p| p.as_str())
        .ok_or("Your account can't be found.")?
        .to_string();
    let v = bus::props(sys, ACCOUNTS, &path, USER_IFACE, &["RealName", "IconFile"])
        .map_err(|e| format!("Your account can't be read. {}", e.sentence()))?;
    Ok(Account {
        login,
        path,
        real_name: v[0].as_str().unwrap_or("").to_string(),
        icon: v[1].as_str().unwrap_or("").to_string(),
    })
}

/// What `passwd` said, in plain words.
pub fn password_refused(e: &Failure) -> String {
    let said = match e {
        Failure::Missing(_) => return e.sentence(),
        Failure::Failed { said, .. } => said.as_str(),
    };
    if said.contains("manipulation error") || said.contains("Authentication failure") {
        "The current password isn't right, so nothing was changed.".into()
    } else if let Some(why) = said.strip_prefix("BAD PASSWORD:") {
        let why = why.trim().trim_end_matches('.');
        format!("That new password was turned down: {why}. Nothing was changed.")
    } else if said.is_empty() {
        "The password wasn't changed.".into()
    } else {
        let said = said.trim_end_matches('.');
        format!("The password wasn't changed: {said}.")
    }
}

fn name_of(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Users {
    fn account(&self) -> Option<&Account> {
        self.account.as_ref()?.as_ref().ok()
    }

    fn change_password(&mut self) -> Vec<Job> {
        if self.changing {
            return vec![];
        }
        let problem = if self.current.is_empty() {
            Some("Type your current password first.")
        } else if self.new.is_empty() {
            Some("Type a new password.")
        } else if self.new != self.repeat {
            Some("The new password and its repeat don't match.")
        } else if self.new == self.current {
            Some("The new password is the same as the current one.")
        } else {
            None
        };
        if let Some(p) = problem {
            self.pw_status = Some((p.into(), true));
            return vec![];
        }
        self.changing = true;
        self.pw_status = None;
        let (current, new) = (
            std::mem::take(&mut self.current),
            std::mem::take(&mut self.new),
        );
        self.repeat.clear();
        vec![Job::new(move |sys: &dyn Sys| {
            // passwd asks: current, new, retype.
            let r = sys.converse("passwd", &[], &[&current, &new, &new]);
            Msg::Password(r.map(|_| ()).map_err(|e| password_refused(&e)))
        })]
    }
}

impl Page for Users {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        vec![
            load_job(),
            Job::new(|sys: &dyn Sys| Msg::Account(read_account(sys), pictures(sys))),
        ]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        if let Some(e) = &self.local.error {
            v.push(error(e));
        }
        v.push(heading("Lock"));
        let lock = self
            .local
            .s
            .int(&["power", "lock_after"])
            .unwrap_or(LOCK_DEFAULT);
        v.push(idle_choice(LOCK, "Lock the screen after", lock));
        v.push(note("The same setting as on Battery & Power."));

        v.push(heading("Your account"));
        if let Some((s, bad)) = &self.status {
            v.push(if *bad { error(s) } else { info_line(s) });
        }
        match &self.account {
            None => v.push(note("Reading your account…")),
            Some(Err(e)) => v.push(error(e)),
            Some(Ok(a)) => {
                v.push(info("User name", &a.login));
                let name = self.name.as_deref().unwrap_or(&a.real_name);
                v.push(field(NAME, "Your name", name).hint("Press Enter to save"));
            }
        }

        v.push(heading("Password"));
        v.push(field(CURRENT, "Current password", &self.current).password());
        v.push(field(NEW, "New password", &self.new).password());
        v.push(field(REPEAT, "Repeat new password", &self.repeat).password());
        if self.changing {
            v.push(ask("Changing your password…"));
        } else {
            v.push(button(CHANGE, "Change password"));
        }
        if let Some((s, bad)) = &self.pw_status {
            v.push(if *bad { error(s) } else { info_line(s) });
        }
        if let Some(a) = self.account() {
            v.push(heading("Picture"));
            let now = match name_of(Path::new(&a.icon)) {
                _ if a.icon.is_empty() => "None".to_string(),
                n if n.starts_with('.') || n == a.login => "Your own".to_string(),
                n => n,
            };
            v.push(info("Now", now));
            if self.pictures.is_empty() {
                v.push(note(
                    "Put a picture (PNG or JPEG) in your Pictures folder to use it here.",
                ));
            }
            for (i, p) in self.pictures.iter().enumerate() {
                let place = if FACES.iter().any(|f| p.starts_with(f)) {
                    "Ready-made"
                } else {
                    "Your Pictures"
                };
                v.push(
                    row(PICTURE + i as Id, name_of(p), place)
                        .clickable()
                        .chosen(p.to_string_lossy() == a.icon),
                );
            }
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Choose(LOCK, n) => match idle_secs(n) {
                Some(s) => vec![self.local.set(&["power", "lock_after"], s)],
                None => vec![],
            },
            Event::Edit(NAME, t) => {
                self.name = Some(t);
                vec![]
            }
            Event::Submit(NAME, t) => {
                let Some(a) = self.account() else {
                    return vec![];
                };
                let (path, name) = (a.path.clone(), t.trim().to_string());
                self.name = Some(name.clone());
                vec![Job::new(move |sys: &dyn Sys| {
                    let r = bus::call(
                        sys,
                        ACCOUNTS,
                        &path,
                        USER_IFACE,
                        "SetRealName",
                        "s",
                        &[&name],
                    );
                    Msg::Named(r.map(|_| name).map_err(|e| e.sentence()))
                })]
            }
            Event::Click(id) if id >= PICTURE => {
                let (Some(a), Some(p)) =
                    (self.account(), self.pictures.get((id - PICTURE) as usize))
                else {
                    return vec![];
                };
                let (path, file) = (a.path.clone(), p.to_string_lossy().into_owned());
                vec![Job::new(move |sys: &dyn Sys| {
                    let r = bus::call(
                        sys,
                        ACCOUNTS,
                        &path,
                        USER_IFACE,
                        "SetIconFile",
                        "s",
                        &[&file],
                    );
                    Msg::Pictured(r.map(|_| file).map_err(|e| e.sentence()))
                })]
            }
            Event::Edit(CURRENT, t) => {
                self.current = t;
                vec![]
            }
            Event::Edit(NEW, t) => {
                self.new = t;
                vec![]
            }
            Event::Edit(REPEAT, t) => {
                self.repeat = t;
                vec![]
            }
            Event::Click(CHANGE) | Event::Submit(REPEAT, _) => self.change_password(),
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
            Msg::Account(a, pics) => {
                self.account = Some(a);
                self.pictures = pics;
            }
            Msg::Named(Ok(n)) => {
                if let Some(Ok(a)) = &mut self.account {
                    a.real_name = n;
                }
                self.name = None;
                self.status = Some(("Your name was saved.".into(), false));
            }
            Msg::Named(Err(e)) => {
                self.status = Some((format!("Your name wasn't changed. {e}"), true));
            }
            Msg::Pictured(r) => {
                // accountsservice keeps its own copy; read back where.
                self.status = r
                    .err()
                    .map(|e| (format!("Your picture wasn't changed. {e}"), true));
                return vec![Job::new(|sys: &dyn Sys| {
                    Msg::Account(read_account(sys), pictures(sys))
                })];
            }
            Msg::Password(r) => {
                self.changing = false;
                self.pw_status = Some(match r {
                    Ok(()) => ("Your password was changed.".into(), false),
                    Err(e) => (e, true),
                });
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Password",
            "Change password",
            "Your name",
            "Picture",
            "Avatar",
            "Lock the screen after",
            "Account",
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
        sys.answer("id -un", "safyre\n");
        sys.answer(
            "busctl --json=short --timeout=120 -- call org.freedesktop.Accounts /org/freedesktop/Accounts org.freedesktop.Accounts FindUserByName s safyre",
            "{\"type\":\"o\",\"data\":[\"/org/freedesktop/Accounts/User1000\"]}\n",
        );
        sys.answer(
            "busctl --json=short get-property org.freedesktop.Accounts /org/freedesktop/Accounts/User1000 org.freedesktop.Accounts.User RealName IconFile",
            "{\"type\":\"s\",\"data\":\"Safyre\"}\n{\"type\":\"s\",\"data\":\"/home/safyre/.face\"}\n",
        );
        sys.file("/fake/home/Pictures/me.jpg", "");
        sys.file("/fake/home/Pictures/notes.txt", "");
        sys.file("/usr/share/plasma/avatars/Konqi.png", "");
        sys
    }

    #[test]
    fn shows_account_and_pictures() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = Users::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(v.contains(&info("User name", "safyre")), "{v:#?}");
        assert!(v.iter().any(|w| matches!(w,
            Widget::Field { id: NAME, text, .. } if text == "Safyre")));
        assert!(v.contains(&info("Now", "Your own")));
        let rows: Vec<_> = v
            .iter()
            .filter_map(|w| match w {
                Widget::Row { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rows, ["me", "Konqi"]);
        assert!(v.contains(&idle_choice(LOCK, "Lock the screen after", 600)));
    }

    #[test]
    fn sets_name_picture_and_lock() {
        let sys = fake();
        sys.answer(
            "busctl --json=short --timeout=120 -- call org.freedesktop.Accounts /org/freedesktop/Accounts/User1000 org.freedesktop.Accounts.User SetRealName s Sam Safyre",
            "",
        );
        sys.answer(
            "busctl --json=short --timeout=120 -- call org.freedesktop.Accounts /org/freedesktop/Accounts/User1000 org.freedesktop.Accounts.User SetIconFile s /fake/home/Pictures/me.jpg",
            "",
        );
        let cx = Cx::now();
        let mut p = Users::default();
        opened(&mut p, &sys, &cx);
        send(
            &mut p,
            Event::Submit(NAME, " Sam Safyre ".into()),
            &sys,
            &cx,
        );
        assert!(p.view(&cx).contains(&info_line("Your name was saved.")));
        send(&mut p, Event::Click(PICTURE), &sys, &cx);
        assert!(
            sys.ran()
                .iter()
                .any(|c| c.ends_with("SetIconFile s /fake/home/Pictures/me.jpg"))
        );
        assert!(p.status.is_none(), "{:?}", p.status);
        send(&mut p, Event::Choose(LOCK, 0), &sys, &cx);
        let text = sys.read_file(sys.settings_path()).unwrap();
        assert_eq!(text, "[power]\nlock_after = 0\n");
    }

    #[test]
    fn passwd_gets_the_answers_and_fields_clear() {
        let sys = fake();
        sys.answer(
            "passwd",
            "passwd: all authentication tokens updated successfully.\n",
        );
        let cx = Cx::now();
        let mut p = Users::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Edit(CURRENT, "old pw".into()), &sys, &cx);
        send(&mut p, Event::Edit(NEW, "new pw!".into()), &sys, &cx);
        send(&mut p, Event::Edit(REPEAT, "new pw?".into()), &sys, &cx);
        let v = p.view(&cx);
        assert!(v.iter().any(|w| matches!(
            w,
            Widget::Field {
                id: NEW,
                password: true,
                ..
            }
        )));
        send(&mut p, Event::Click(CHANGE), &sys, &cx);
        assert!(
            p.view(&cx)
                .contains(&error("The new password and its repeat don't match."))
        );
        send(&mut p, Event::Edit(REPEAT, "new pw!".into()), &sys, &cx);
        send(&mut p, Event::Submit(REPEAT, String::new()), &sys, &cx);
        assert_eq!(
            sys.typed.lock().unwrap().last().unwrap(),
            &["old pw", "new pw!", "new pw!"]
        );
        assert!(
            !sys.ran().iter().any(|c| c.contains("pw")),
            "never in a command line"
        );
        assert!(p.current.is_empty() && p.new.is_empty() && p.repeat.is_empty());
        assert!(
            p.view(&cx)
                .contains(&info_line("Your password was changed."))
        );
    }

    #[test]
    fn passwd_errors_in_plain_words() {
        let f = |said: &str| Failure::Failed {
            program: "passwd".into(),
            said: said.into(),
        };
        assert_eq!(
            password_refused(&f("passwd: Authentication token manipulation error")),
            "The current password isn't right, so nothing was changed."
        );
        assert_eq!(
            password_refused(&f(
                "BAD PASSWORD: The password is shorter than 8 characters"
            )),
            "That new password was turned down: The password is shorter than 8 characters. Nothing was changed."
        );
    }
}
