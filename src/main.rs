//! `safyre-settings [--page NAME] [--search TEXT] [--scroll PX]`
//!
//! `--page` opens a page straight away (e.g. `--page display`); the
//! `SAFYRE_SETTINGS_PAGE` variable does the same. Handy for screenshots.

use safyre_settings::{app, pages, single};

const USAGE: &str = "usage: safyre-settings [--page NAME] [--search TEXT] [--scroll PX]";

fn main() {
    let mut start = app::Start::default();
    let mut asked = None;
    let mut from_env = false;
    let page_name = |name: &str| {
        pages::find(name).unwrap_or_else(|| {
            eprintln!("safyre-settings: no page called {name}");
            std::process::exit(2);
        })
    };
    if let Ok(p) = std::env::var("SAFYRE_SETTINGS_PAGE")
        && !p.is_empty()
    {
        start.page = Some(page_name(&p));
        asked = Some(p);
        from_env = true;
    }
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || {
            args.next().unwrap_or_else(|| {
                eprintln!("safyre-settings: {a} needs a value\n{USAGE}");
                std::process::exit(2);
            })
        };
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            "--page" => {
                let name = value();
                start.page = Some(page_name(&name));
                asked = Some(name);
                from_env = false;
            }
            "--search" => start.search = Some(value()),
            "--scroll" => start.scroll = value().parse().unwrap_or(0.0),
            _ => {
                eprintln!("safyre-settings: unknown option {a}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    // One Settings: hand a plain start to the open window, if there is one.
    // (`SAFYRE_SETTINGS_PAGE` is the screenshot path: start locally.)
    if !from_env
        && start.search.is_none()
        && start.scroll == 0.0
        && let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
    {
        let ask = match asked {
            Some(name) => single::Ask::Page(name),
            None => single::Ask::Show,
        };
        if single::forward(&single::socket_path(std::path::Path::new(&dir)), &ask) {
            return;
        }
    }
    if let Err(e) = app::run(start) {
        eprintln!("safyre-settings: {e:#}");
        std::process::exit(1);
    }
}
