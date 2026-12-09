//! Talking to polkit's agent helper, the program that runs PAM for us.
//!
//! Read from polkit 127, `src/polkitagent/polkitagentsession.c`
//! (`polkit_agent_session_initiate`, `io_watch_have_data`,
//! `polkit_agent_session_response`) and `polkitagenthelper-pam.c`.
//!
//! Handshake, socket (preferred, used when `/run/polkit/agent-helper.socket`
//! exists and connects): connect as a stream unix socket, then write
//! `<user>\n` followed by `<cookie>\n`. The helper (socket-activated, started
//! with `--socket-activated`) reads the user name as its first line and the
//! cookie as its second; it learns our uid and pid from the socket itself.
//!
//! Handshake, spawned (fallback, setuid
//! `/usr/lib/polkit-1/polkit-agent-helper-1`): run it with `argv[1] = <user>`
//! (stdin must not be a tty), then write `<cookie>\n` to its stdin.
//!
//! Helper to agent, one line per message, `\n` terminated, with the text
//! escaped by `g_strescape` (agent side `g_strcompress`):
//! `PAM_PROMPT_ECHO_OFF <prompt> `, `PAM_PROMPT_ECHO_ON <prompt> `,
//! `PAM_ERROR_MSG <text>`, `PAM_TEXT_INFO <text>`, `SUCCESS`, `FAILURE`.
//! Any other line, or end of the stream, ends the session as failure.
//!
//! Agent to helper: one line per answer, the raw reply then `\n` (no
//! escaping; polkit skips the `\n` only if the reply already ends in one).
//! The helper reads it with `fgets` and strips the one trailing `\n`.
//!
//! A check can be stopped from another thread ([`Canceller`]): that shuts
//! the socket or kills the spawned helper, so a blocked [`HelperSession::next`]
//! returns `Failure` at once instead of waiting for PAM.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};

const SOCKET: &str = "/run/polkit/agent-helper.socket";
const SETUID_HELPER: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

/// One thing the helper said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperLine {
    Ask { echo: bool, text: String },
    Error(String),
    Info(String),
    Success,
    Failure,
}

/// `g_strcompress`: undo `g_strescape` (octal escapes are raw bytes).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 >= b.len() {
            if b[i] != b'\\' {
                out.push(b[i]);
            }
            i += 1;
            continue;
        }
        i += 1;
        match b[i] {
            b'0'..=b'7' => {
                let mut v: u32 = 0;
                let mut n = 0;
                while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + u32::from(b[i] - b'0');
                    i += 1;
                    n += 1;
                }
                out.push(v as u8);
                continue;
            }
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(11),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse one helper line (without its newline); `None` if unrecognised.
pub fn parse_line(line: &str) -> Option<HelperLine> {
    let line = unescape(line);
    let rest = |tok: &str| -> Option<String> {
        let r = line.strip_prefix(tok)?;
        (r.is_empty() || r.starts_with(' ')).then(|| r.trim().to_string())
    };
    if let Some(t) = rest("PAM_PROMPT_ECHO_OFF") {
        Some(HelperLine::Ask {
            echo: false,
            text: t,
        })
    } else if let Some(t) = rest("PAM_PROMPT_ECHO_ON") {
        Some(HelperLine::Ask {
            echo: true,
            text: t,
        })
    } else if let Some(t) = rest("PAM_ERROR_MSG") {
        Some(HelperLine::Error(t))
    } else if let Some(t) = rest("PAM_TEXT_INFO") {
        Some(HelperLine::Info(t))
    } else if line.starts_with("SUCCESS") {
        Some(HelperLine::Success)
    } else if line.starts_with("FAILURE") {
        Some(HelperLine::Failure)
    } else {
        None
    }
}

/// The way to end a session from outside: its socket or its helper process.
enum Stop {
    Socket(UnixStream),
    Child(Arc<Mutex<Child>>),
}

impl Stop {
    fn stop(&self) {
        match self {
            Stop::Socket(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Stop::Child(c) => {
                // Child remembers a reaped status, so this never signals a reused pid.
                let _ = lock(c).kill();
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    stop: Option<Stop>,
}

/// Stops a check from another thread, whether or not its session has
/// started yet. Clones share the same check.
#[derive(Clone, Default)]
pub struct Canceller(Arc<Mutex<CancelState>>);

impl Canceller {
    /// End the check: its session (now or once started) is stopped and
    /// reads `Failure`.
    pub fn cancel(&self) {
        let mut g = lock(&self.0);
        g.cancelled = true;
        if let Some(s) = g.stop.take() {
            s.stop();
        }
    }

    /// Let this canceller stop `session`; stops it at once if already cancelled.
    pub fn watch(&self, session: &HelperSession) -> io::Result<()> {
        let stop = session.stopper()?;
        let mut g = lock(&self.0);
        if g.cancelled {
            stop.stop();
        } else {
            g.stop = Some(stop);
        }
        Ok(())
    }
}

/// A running authentication conversation with the helper.
pub struct HelperSession {
    reader: BufReader<Box<dyn Read + Send>>,
    writer: Box<dyn Write + Send>,
    sock: Option<UnixStream>,
    child: Option<Arc<Mutex<Child>>>,
    done: bool,
}

impl HelperSession {
    /// Open a session for `user`, presenting polkit's `cookie`.
    pub fn start(user: &str, cookie: &str) -> io::Result<HelperSession> {
        if Path::new(SOCKET).exists() {
            match UnixStream::connect(SOCKET) {
                Ok(sock) => {
                    let mut writer = sock.try_clone()?;
                    writer.write_all(format!("{user}\n{cookie}\n").as_bytes())?;
                    let mut s = Self::new(Box::new(sock.try_clone()?), Box::new(writer), None);
                    s.sock = Some(sock);
                    return Ok(s);
                }
                Err(e) => eprintln!("polkit helper socket unusable ({e}); using setuid helper"),
            }
        }
        Self::spawn(Command::new(SETUID_HELPER), user, cookie)
    }

    /// Run `cmd` as the setuid helper: user in argv, cookie on stdin.
    fn spawn(mut cmd: Command, user: &str, cookie: &str) -> io::Result<HelperSession> {
        let mut child = cmd
            .arg(user)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        stdin.write_all(format!("{cookie}\n").as_bytes())?;
        Ok(Self::new(Box::new(stdout), Box::new(stdin), Some(child)))
    }

    fn new(r: Box<dyn Read + Send>, w: Box<dyn Write + Send>, child: Option<Child>) -> Self {
        HelperSession {
            reader: BufReader::new(r),
            writer: w,
            sock: None,
            child: child.map(|c| Arc::new(Mutex::new(c))),
            done: false,
        }
    }

    fn stopper(&self) -> io::Result<Stop> {
        match (&self.sock, &self.child) {
            (Some(s), _) => Ok(Stop::Socket(s.try_clone()?)),
            (None, Some(c)) => Ok(Stop::Child(c.clone())),
            (None, None) => Err(io::Error::other("helper session has nothing to stop")),
        }
    }

    /// Block for the next line. End of stream, an unreadable line or an
    /// unknown line is `Failure`, as polkit itself treats them.
    #[allow(clippy::should_implement_trait)] // name fixed by the agent plan
    pub fn next(&mut self) -> io::Result<HelperLine> {
        if self.done {
            return Ok(HelperLine::Failure);
        }
        let mut line = String::new();
        let got = match self.reader.read_line(&mut line) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => 0,
            Err(e) => return Err(e),
        };
        let parsed = if got == 0 {
            None
        } else {
            parse_line(line.trim_end_matches('\n'))
        };
        let out = parsed.unwrap_or(HelperLine::Failure);
        if matches!(out, HelperLine::Success | HelperLine::Failure) {
            self.done = true;
        }
        Ok(out)
    }

    /// Send the answer to the last `Ask`.
    pub fn answer(&mut self, reply: &str) -> io::Result<()> {
        self.writer.write_all(reply.as_bytes())?;
        if !reply.ends_with('\n') {
            self.writer.write_all(b"\n")?;
        }
        self.writer.flush()
    }
}

impl Drop for HelperSession {
    fn drop(&mut self) {
        if let Some(c) = self.child.take() {
            let mut c = lock(&c);
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// What PAM still wants after the password, when it wants more than one.
pub const MORE_THAN_A_PASSWORD: &str = "This needs more than a password";

/// Talk one session through: the first hidden question gets `password`;
/// anything else asked (a visible question, or a second one such as a
/// code or a new password) ends the session as a failure with the note
/// [`MORE_THAN_A_PASSWORD`]. PAM's own messages go to `note`.
pub fn converse(
    session: &mut HelperSession,
    password: &str,
    mut note: impl FnMut(String),
) -> io::Result<bool> {
    let mut answered = false;
    loop {
        match session.next()? {
            HelperLine::Ask { echo: false, .. } if !answered => {
                answered = true;
                session.answer(password)?;
            }
            HelperLine::Ask { .. } => {
                note(MORE_THAN_A_PASSWORD.to_string());
                return Ok(false);
            }
            HelperLine::Info(text) | HelperLine::Error(text) => note(text),
            HelperLine::Success => return Ok(true),
            HelperLine::Failure => return Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_session(out: &std::path::Path, mode: &str) -> HelperSession {
        let mut cmd = Command::new(format!(
            "{}/tests/fake-helper.sh",
            env!("CARGO_MANIFEST_DIR")
        ));
        cmd.env("FAKE_OUT", out).env("FAKE_MODE", mode);
        HelperSession::spawn(cmd, "safyre", "cookie-1").unwrap()
    }

    #[test]
    fn parses_every_helper_line() {
        assert_eq!(
            parse_line("PAM_PROMPT_ECHO_OFF Password: "),
            Some(HelperLine::Ask {
                echo: false,
                text: "Password:".into()
            })
        );
        assert_eq!(
            parse_line("PAM_PROMPT_ECHO_ON Login: "),
            Some(HelperLine::Ask {
                echo: true,
                text: "Login:".into()
            })
        );
        assert_eq!(
            parse_line("PAM_ERROR_MSG Account locked"),
            Some(HelperLine::Error("Account locked".into()))
        );
        assert_eq!(
            parse_line("PAM_TEXT_INFO Touch the key"),
            Some(HelperLine::Info("Touch the key".into()))
        );
        assert_eq!(parse_line("SUCCESS"), Some(HelperLine::Success));
        assert_eq!(parse_line("FAILURE"), Some(HelperLine::Failure));
        assert_eq!(parse_line("garbage"), None);
    }

    #[test]
    fn helper_text_is_unescaped_like_g_strcompress() {
        assert_eq!(
            parse_line(r#"PAM_TEXT_INFO say \"hi\"\tp\303\244\\"#),
            Some(HelperLine::Info("say \"hi\"\tpä\\".into()))
        );
    }

    #[test]
    fn a_session_asks_takes_the_answer_byte_exact_and_succeeds() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "ok");
        assert!(matches!(
            s.next().unwrap(),
            HelperLine::Ask { echo: false, .. }
        ));
        s.answer("pä ss word").unwrap();
        assert_eq!(s.next().unwrap(), HelperLine::Success);
        assert_eq!(s.next().unwrap(), HelperLine::Failure, "done stays done");
        let rec = std::fs::read_to_string(out.path()).unwrap();
        assert_eq!(rec, "user=safyre\ncookie=cookie-1\nanswer=pä ss word\n");
    }

    #[test]
    fn a_wrong_answer_fails() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "ok");
        s.next().unwrap();
        s.answer("nope").unwrap();
        assert_eq!(s.next().unwrap(), HelperLine::Failure);
    }

    #[test]
    fn converse_answers_the_one_hidden_question() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "ok");
        let mut notes = vec![];
        assert!(converse(&mut s, "pä ss word", |n| notes.push(n)).unwrap());
        assert!(notes.is_empty());
    }

    #[test]
    fn converse_passes_pam_messages_on() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "locked");
        let mut notes = vec![];
        assert!(!converse(&mut s, "pä ss word", |n| notes.push(n)).unwrap());
        assert_eq!(notes, ["Account locked"]);
    }

    #[test]
    fn a_visible_question_never_gets_the_password() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "echo-on");
        let mut notes = vec![];
        assert!(!converse(&mut s, "pä ss word", |n| notes.push(n)).unwrap());
        assert_eq!(notes, [MORE_THAN_A_PASSWORD]);
        drop(s);
        let rec = std::fs::read_to_string(out.path()).unwrap();
        assert!(!rec.contains("answer"), "{rec}");
    }

    #[test]
    fn a_second_question_never_gets_the_password() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "two-asks");
        let mut notes = vec![];
        assert!(!converse(&mut s, "pä ss word", |n| notes.push(n)).unwrap());
        assert_eq!(notes, [MORE_THAN_A_PASSWORD]);
        drop(s);
        let rec = std::fs::read_to_string(out.path()).unwrap();
        assert_eq!(rec.matches("answer=").count(), 1, "{rec}");
    }

    #[test]
    fn cancelling_stops_a_hung_helper() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "hang");
        let c = Canceller::default();
        c.watch(&s).unwrap();
        let t = std::time::Instant::now();
        let c2 = c.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            c2.cancel();
        });
        assert!(!converse(&mut s, "pä ss word", |_| {}).unwrap());
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        stopper.join().unwrap();
    }

    #[test]
    fn a_check_cancelled_before_it_starts_stops_at_once() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let c = Canceller::default();
        c.cancel();
        let mut s = fake_session(out.path(), "hang");
        c.watch(&s).unwrap();
        // The helper may have asked before it was killed; it never finishes.
        let mut line = s.next().unwrap();
        if matches!(line, HelperLine::Ask { .. }) {
            line = s.next().unwrap();
        }
        assert_eq!(line, HelperLine::Failure);
    }

    #[test]
    fn cancelling_shuts_a_socket_session() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut s = HelperSession::new(
            Box::new(ours.try_clone().unwrap()),
            Box::new(ours.try_clone().unwrap()),
            None,
        );
        s.sock = Some(ours);
        let c = Canceller::default();
        c.watch(&s).unwrap();
        c.cancel();
        assert_eq!(s.next().unwrap(), HelperLine::Failure);
        drop(theirs);
    }

    #[test]
    fn a_helper_that_dies_counts_as_failure() {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut s = fake_session(out.path(), "die");
        assert_eq!(s.next().unwrap(), HelperLine::Failure);
    }
}
