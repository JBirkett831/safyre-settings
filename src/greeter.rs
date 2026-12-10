//! `/etc/safyre/greeter.toml`: the login screen's keyboard layouts and
//! screen scales, in settings.toml's format (`meniscus --greeter` reads it,
//! and watches it). It is root's file, so it is written through pkexec,
//! which asks for the password; the parts Settings doesn't touch are kept.

use std::path::Path;

use crate::{
    page::Job,
    settings::Settings,
    sys::{Failure, Sys},
};

pub const PATH: &str = "/etc/safyre/greeter.toml";

/// Run as root by pkexec, the new file as `$1`: replaced atomically,
/// readable by the greeter.
const WRITE: &str = "mkdir -p /etc/safyre && printf '%s' \"$1\" > /etc/safyre/greeter.toml.new && chmod 644 /etc/safyre/greeter.toml.new && mv -f /etc/safyre/greeter.toml.new /etc/safyre/greeter.toml";

/// The reply of [`edit_job`]: written, or why not.
pub struct Saved(pub Result<(), String>);

/// Read greeter.toml, change it with `f`, write it back as root.
pub fn edit(sys: &dyn Sys, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let mut s = match sys.read(Path::new(PATH)) {
        Ok(text) => Settings::parse(&text).map_err(|e| {
            format!("The login screen's settings ({PATH}) {e}. Nothing was changed.")
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(format!("The login screen's settings can't be read: {e}.")),
    };
    f(&mut s);
    let text = s.to_string();
    sys.converse("pkexec", &["sh", "-c", WRITE, "sh", &text], &[])
        .map(|_| ())
        .map_err(|e| refused(&e))
}

/// A job doing [`edit`]; replies [`Saved`].
pub fn edit_job(f: impl FnOnce(&mut Settings) + Send + 'static) -> Job {
    Job::new(move |sys| Saved(edit(sys, f)))
}

fn refused(e: &Failure) -> String {
    let said = e.sentence();
    if said.contains("Not authorized") || said.contains("dismissed") || said.contains("126") {
        "The login screen wasn't changed: permission was refused.".into()
    } else {
        format!("The login screen wasn't changed. {said}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    fn command(text: &str) -> String {
        format!("pkexec sh -c {WRITE} sh {text}")
    }

    #[test]
    fn keeps_what_it_doesnt_change_and_writes_through_pkexec() {
        let sys = FakeSys::new();
        sys.file(PATH, "[look]\nwallpaper = \"/w.png\"\n");
        let want = "[look]\nwallpaper = \"/w.png\"\n\n[keyboard]\nlayouts = [\"de\"]\n";
        sys.answer(&command(want), "");
        let r = edit(&sys, |s| {
            s.set(
                &["keyboard", "layouts"],
                ["de"].into_iter().collect::<toml_edit::Array>(),
            )
        });
        assert_eq!(r, Ok(()));
        assert_eq!(sys.ran(), [command(want)]);
    }

    #[test]
    fn no_file_yet_and_a_refusal() {
        let sys = FakeSys::new();
        let want = "[display.eDP-1]\nscale = 1.5\n";
        sys.refuse(
            &command(want),
            "Error executing command as another user: Not authorized",
        );
        let r = edit(&sys, |s| s.set(&["display", "eDP-1", "scale"], 1.5));
        assert_eq!(
            r,
            Err("The login screen wasn't changed: permission was refused.".into())
        );
    }
}
