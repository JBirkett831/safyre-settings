//! One Settings window: a second start hands its request to the first over
//! `$XDG_RUNTIME_DIR/safyre-settings.sock` and exits.
//!
//! Which start is the first is settled by a lock on
//! `$XDG_RUNTIME_DIR/safyre-settings.lock`, taken before anything else and
//! held for the life of the process, so two starts close together (a
//! second click while the first is still starting) can't both win.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What a second start asks of the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Show,
    Page(String),
}

pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("safyre-settings.sock")
}

/// The first start's hold on the socket: the lock and the bound listener
/// (requests wait in its queue until [`listen`] answers them).
pub struct Claim {
    _lock: std::fs::File,
    listener: UnixListener,
}

/// Become the one Settings: `Ok(None)` when another start already is.
pub fn claim(runtime: &Path) -> std::io::Result<Option<Claim>> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(runtime.join("safyre-settings.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    // Ours alone now: any socket left is from a start that died.
    let path = socket_path(runtime);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Some(Claim {
        _lock: lock,
        listener,
    }))
}

/// [`forward`], trying again for up to `wait`: the first start may have
/// taken the lock but not yet bound the socket.
pub fn forward_patiently(path: &Path, a: &Ask, wait: Duration) -> bool {
    let end = std::time::Instant::now() + wait;
    loop {
        if forward(path, a) {
            return true;
        }
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn parse(line: &str) -> Option<Ask> {
    let line = line.trim();
    if line == "show" {
        return Some(Ask::Show);
    }
    match line.strip_prefix("page ") {
        Some(name) if !name.is_empty() => Some(Ask::Page(name.to_string())),
        _ => None,
    }
}

pub fn line(a: &Ask) -> String {
    match a {
        Ask::Show => "show\n".into(),
        Ask::Page(n) => format!("page {n}\n"),
    }
}

/// Send `a` to a running Settings. True if it was written. Gives up after
/// 1 s (connect and write together), so a stuck first instance can't hang a
/// second start.
pub fn forward(path: &Path, a: &Ask) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let (path, text) = (path.to_path_buf(), line(a));
    std::thread::spawn(move || {
        let sent = UnixStream::connect(path)
            .and_then(|mut s| s.write_all(text.as_bytes()))
            .is_ok();
        let _ = tx.send(sent);
    });
    rx.recv_timeout(Duration::from_secs(1)).unwrap_or(false)
}

/// Answer requests to the claimed socket, one line per connection, on a
/// thread (which keeps the lock for the life of the process).
pub fn listen(claim: Claim, on: impl Fn(Ask) + Send + 'static) {
    std::thread::spawn(move || {
        let Claim { _lock, listener } = claim;
        for s in listener.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let mut text = String::new();
            if BufReader::new(s.take(128)).read_line(&mut text).is_ok()
                && let Some(a) = parse(&text)
            {
                on(a);
            }
        }
        drop(_lock);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_round_trip() {
        assert_eq!(parse("page updates"), Some(Ask::Page("updates".into())));
        assert_eq!(parse("show"), Some(Ask::Show));
        assert_eq!(parse("rm -rf"), None);
        assert_eq!(
            parse(&line(&Ask::Page("updates".into()))),
            Some(Ask::Page("updates".into()))
        );
    }

    #[test]
    fn a_second_start_reaches_the_first() {
        let d = tempfile::tempdir().unwrap();
        let p = socket_path(d.path());
        assert!(!forward(&p, &Ask::Show), "nobody there yet");
        let first = claim(d.path()).unwrap().expect("the first start wins");
        // A second start, even before the first answers, loses the claim...
        assert!(claim(d.path()).unwrap().is_none());
        // ...and what it sends waits for the first.
        assert!(forward(&p, &Ask::Page("updates".into())));
        let (tx, rx) = std::sync::mpsc::channel();
        listen(first, move |a| {
            let _ = tx.send(a);
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Ask::Page("updates".into())
        );
        assert!(claim(d.path()).unwrap().is_none(), "held while running");
    }

    #[test]
    fn a_stale_socket_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = socket_path(d.path());
        drop(UnixListener::bind(&p).unwrap());
        assert!(p.exists());
        let (tx, rx) = std::sync::mpsc::channel();
        listen(claim(d.path()).unwrap().unwrap(), move |a| {
            let _ = tx.send(a);
        });
        assert!(forward_patiently(&p, &Ask::Show, Duration::from_secs(1)));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Ask::Show);
    }

    #[test]
    fn a_dead_first_start_lets_go() {
        let d = tempfile::tempdir().unwrap();
        drop(claim(d.path()).unwrap().unwrap());
        assert!(claim(d.path()).unwrap().is_some());
    }
}
