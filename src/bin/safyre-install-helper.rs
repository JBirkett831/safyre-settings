//! `safyre-install-helper`: the Install drop's root half, run as
//! `pkexec /usr/libexec/safyre-install-helper` (polkit action
//! `org.safyre.install`). Reads one JSON request per line on stdin and
//! answers each with one line on stdout (`install::proto`). Started with
//! `--supervise` (by itself, through systemd-run) it runs Anaconda on the
//! written kickstart to the end; see `install::helper`.

use std::io::{BufRead as _, Write as _};

use safyre_settings::{
    install::{
        Reply, Request,
        helper::{Config, HelperState, handle, supervise},
        proto::{decode, encode},
    },
    sys::RealSys,
};

const USAGE: &str = "usage: safyre-install-helper [--supervise]

The Install Safyre OS drop's helper; run by the drop through pkexec.";

fn main() {
    let root = rustix::process::geteuid().is_root();
    let exe = std::env::current_exe().unwrap_or_default();
    let cfg = Config::from_env(root, &exe);
    match std::env::args().nth(1).as_deref() {
        None => serve(cfg),
        Some("--supervise") => {
            // Refused (none asked for, or one is going): nothing was run.
            match supervise(&cfg) {
                Some(end) => println!("safyre-install-helper: {end:?}"),
                None => std::process::exit(1),
            }
        }
        Some("-h" | "--help") => println!("{USAGE}"),
        Some(a) => {
            eprintln!("safyre-install-helper: unknown option {a}\n{USAGE}");
            std::process::exit(2);
        }
    }
}

fn serve(cfg: Config) {
    let sys = RealSys::from_env();
    let mut st = HelperState { cfg };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match decode::<Request>(&line) {
            Some(req) => handle(req, &mut st, &sys),
            None => Reply::Error("The helper didn't understand that.".into()),
        };
        if writeln!(out, "{}", encode(&reply))
            .and_then(|()| out.flush())
            .is_err()
        {
            break;
        }
    }
}
