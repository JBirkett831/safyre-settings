//! Every page, in the order they sit round the home ring.
//!
//! To add a page: write `src/pages/<name>.rs` with a type implementing
//! [`crate::page::Page`] (see `touch.rs` for a small one), add `pub mod
//! <name>;` below, and point its entry in [`ALL`] at its constructor
//! instead of `soon`.

pub mod about;
pub mod apps;
pub mod bus;
pub mod datetime;
pub mod display;
pub mod keyboard;
pub mod look;
pub mod power;
pub mod region;
pub mod soon;
pub mod touch;
pub mod users;

use crate::page::Page;

/// A page's name, icon and maker.
pub struct Entry {
    pub name: &'static str,
    /// A system icon name (Adwaita / Breeze), drawn on its home bead.
    pub icon: &'static str,
    pub make: fn() -> Box<dyn Page>,
}

fn soon() -> Box<dyn Page> {
    Box::new(soon::Soon)
}

pub const ALL: &[Entry] = &[
    Entry {
        name: "Wi-Fi & Network",
        icon: "network-wireless",
        make: soon,
    },
    Entry {
        name: "Bluetooth",
        icon: "bluetooth",
        make: soon,
    },
    Entry {
        name: "Sound",
        icon: "audio-volume-high",
        make: soon,
    },
    Entry {
        name: "Display",
        icon: "video-display",
        make: || Box::new(display::Display::default()),
    },
    Entry {
        name: "Battery & Power",
        icon: "battery",
        make: || Box::new(power::Power::default()),
    },
    Entry {
        name: "Keyboard",
        icon: "input-keyboard",
        make: || Box::new(keyboard::Keyboard::default()),
    },
    Entry {
        name: "Touchpad & Mouse",
        icon: "input-touchpad",
        make: || Box::new(touch::Touch::default()),
    },
    Entry {
        name: "Wallpaper & Look",
        icon: "preferences-desktop-wallpaper",
        make: || Box::new(look::Look::default()),
    },
    Entry {
        name: "Notifications",
        icon: "preferences-desktop-notification",
        make: soon,
    },
    Entry {
        name: "Lock & Users",
        icon: "system-users",
        make: || Box::new(users::Users::default()),
    },
    Entry {
        name: "Date & Time",
        icon: "preferences-system-time",
        make: || Box::new(datetime::DateTime::default()),
    },
    Entry {
        name: "Language & Region",
        icon: "preferences-desktop-locale",
        make: || Box::new(region::Region::default()),
    },
    Entry {
        name: "Default & Startup Apps",
        icon: "applications-system",
        make: || Box::new(apps::Apps::default()),
    },
    Entry {
        name: "Printers",
        icon: "printer",
        make: soon,
    },
    Entry {
        name: "About",
        icon: "help-about",
        make: || Box::new(about::About::default()),
    },
];

/// The page called `name` (any case, `&` and spaces optional: "display",
/// "wallpaper-look"), for `--page`.
pub fn find(name: &str) -> Option<usize> {
    let squash = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let want = squash(name);
    ALL.iter()
        .position(|e| squash(e.name) == want)
        .or_else(|| ALL.iter().position(|e| squash(e.name).starts_with(&want)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifteen_pages_all_make() {
        assert_eq!(ALL.len(), 15);
        let cx = crate::page::Cx::now();
        for e in ALL {
            assert!(!(e.make)().view(&cx).is_empty(), "{}", e.name);
        }
    }

    #[test]
    fn find_by_loose_name() {
        assert_eq!(find("display"), Some(3));
        assert_eq!(find("wallpaper-look"), Some(7));
        assert_eq!(find("touch"), Some(6));
        assert_eq!(find("nope"), None);
    }
}
