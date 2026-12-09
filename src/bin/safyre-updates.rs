//! `safyre-updates daily|check|apply`: looks for updates, downloads them
//! and (for `apply`) updates apps. Run by the daily timer and by the
//! Updates page; one run at a time (a lock in the runtime folder).

use std::{
    fs::{File, OpenOptions, TryLockError},
    process::{Command, ExitCode, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use safyre_settings::{
    sys::{RealSys, Sys},
    updates::engine::{Mode, Outcome, run},
};

const USAGE: &str = "usage: safyre-updates daily|check|apply";

/// Show the notice and wait for a click; a click opens the Updates page.
/// It goes through systemd-run because this service's processes are
/// killed when it ends; we wait for systemd-run (it returns once the unit is
/// queued, not when Settings closes) so it isn't killed before that.
fn notify(sys: &dyn Sys, body: &str) {
    let text = format!("{body}. Click to see them.");
    let mut clicked = false;
    let _ = sys.run_lines(
        "notify-send",
        &[
            "--app-name=Updates",
            "--icon=software-update-available-symbolic",
            "--expire-time=0",
            "--action=default=Open",
            "--wait",
            "Updates are ready",
            &text,
        ],
        Duration::from_secs(20 * 3600),
        &mut |l| clicked |= l.trim() == "default",
    );
    if clicked {
        let _ = Command::new("systemd-run")
            .args([
                "--user",
                "--collect",
                "--quiet",
                "--",
                "safyre-settings",
                "--page",
                "updates",
            ])
            .stdin(Stdio::null())
            .status();
    }
}

fn lock(sys: &dyn Sys, wait: bool) -> Result<Option<File>, std::io::Error> {
    let dir = sys.runtime_dir().unwrap_or_else(std::env::temp_dir);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("safyre-updates.lock"))?;
    if wait {
        file.lock()?;
        return Ok(Some(file));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn main() -> ExitCode {
    let arg = std::env::args().nth(1);
    if matches!(arg.as_deref(), Some("-h" | "--help")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let Some(mode) = arg.as_deref().and_then(Mode::parse) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let sys = RealSys::from_env();
    let lock = match lock(&sys, mode != Mode::Daily) {
        Ok(Some(f)) => f,
        Ok(None) => {
            println!("safyre-updates: another run is going, nothing to do");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("safyre-updates: can't lock: {e}");
            return ExitCode::FAILURE;
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match run(&sys, mode, now, std::process::id()) {
        Outcome::Skipped(why) => println!("safyre-updates: skipped ({why})"),
        Outcome::Done { notice } => {
            // The notice can wait for hours for a click: don't hold the lock.
            drop(lock);
            if let Some(body) = notice {
                notify(&sys, &body);
            }
        }
        Outcome::Failed(why) => {
            eprintln!("safyre-updates: {why}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
