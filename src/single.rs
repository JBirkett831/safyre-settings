//! One Settings window: a second start hands its request to the first over
//! `$XDG_RUNTIME_DIR/safyre-settings.sock` and exits.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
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

/// Answer requests on `path`, one line per connection, on a thread.
pub fn listen(path: &Path, on: impl Fn(Ask) + Send + 'static) -> std::io::Result<()> {
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(std::io::ErrorKind::AddrInUse.into());
        }
        std::fs::remove_file(path)?;
    }
    let l = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let mut text = String::new();
            if BufReader::new(s.take(128)).read_line(&mut text).is_ok()
                && let Some(a) = parse(&text)
            {
                on(a);
            }
        }
    });
    Ok(())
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
        let (tx, rx) = std::sync::mpsc::channel();
        listen(&p, move |a| {
            let _ = tx.send(a);
        })
        .unwrap();
        assert!(forward(&p, &Ask::Page("updates".into())));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Ask::Page("updates".into())
        );
    }

    #[test]
    fn a_stale_socket_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = socket_path(d.path());
        drop(UnixListener::bind(&p).unwrap());
        assert!(p.exists());
        let (tx, rx) = std::sync::mpsc::channel();
        listen(&p, move |a| {
            let _ = tx.send(a);
        })
        .unwrap();
        assert!(forward(&p, &Ask::Show));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Ask::Show);
    }

    #[test]
    fn a_live_socket_is_not_taken() {
        let d = tempfile::tempdir().unwrap();
        let p = socket_path(d.path());
        listen(&p, |_| {}).unwrap();
        assert!(listen(&p, |_| {}).is_err());
    }
}
