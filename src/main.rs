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
    // One Settings: the first start claims it; a later plain start hands
    // its request to that one. (`SAFYRE_SETTINGS_PAGE`, `--search` and
    // `--scroll` are for screenshots: those start locally when another runs.)
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from);
    let claim = match runtime.as_deref().map(single::claim) {
        Some(Ok(c)) => c,
        Some(Err(e)) => {
            eprintln!("safyre-settings: not listening for a second start: {e}");
            None
        }
        None => None,
    };
    let plain = !from_env && start.search.is_none() && start.scroll == 0.0;
    if claim.is_none()
        && plain
        && let Some(dir) = &runtime
    {
        let ask = match asked {
            Some(name) => single::Ask::Page(name),
            None => single::Ask::Show,
        };
        let sock = single::socket_path(dir);
        if single::forward_patiently(&sock, &ask, std::time::Duration::from_secs(3)) {
            return;
        }
    }
    if let Err(e) = app::run(start, claim) {
        eprintln!("safyre-settings: {e:#}");
        std::process::exit(1);
    }
}
