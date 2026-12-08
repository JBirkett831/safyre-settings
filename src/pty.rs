//! Talking to a program that asks questions (`passwd`): run it on a
//! pseudo-terminal of its own and type an answer at each prompt. Echo is
//! off on that terminal, so what's typed never comes back in its output;
//! answers are never logged or written anywhere.

use std::{
    io::{Read as _, Write as _},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use rustix::{
    pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt},
    termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr},
};

use crate::sys::Failure;

/// A program waiting for a password dialog may take this long.
pub const LONG: Duration = Duration::from_secs(120);
/// Output that ends in `:` and then goes quiet this long is a prompt.
const QUIET: Duration = Duration::from_millis(150);

fn failed(program: &str, said: impl Into<String>) -> Failure {
    Failure::Failed {
        program: program.to_string(),
        said: said.into(),
    }
}

/// Is `text` (output since the last answer) waiting at a prompt?
pub fn at_prompt(text: &str) -> bool {
    text.trim_end_matches([' ', '\t']).ends_with(':')
}

/// The line that best says why it stopped: the last one in `text` that
/// isn't a prompt (or the last prompt, if that's all there is).
pub fn reason(text: &str) -> String {
    let lines: Vec<&str> = text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines
        .iter()
        .rev()
        .find(|l| !at_prompt(l))
        .or(lines.last())
        .map(|l| l.chars().take(160).collect())
        .unwrap_or_default()
}

/// Run `program args` on a fresh pseudo-terminal (its controlling one,
/// via `setsid --ctty`), typing `answers` one per prompt. Stops it if it
/// prompts once more than there are answers, or after [`LONG`].
pub fn converse(program: &str, args: &[&str], answers: &[&str]) -> Result<String, Failure> {
    let io = |e: std::io::Error| failed(program, e.to_string());
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
        .map_err(|e| io(e.into()))?;
    grantpt(&master).map_err(|e| io(e.into()))?;
    unlockpt(&master).map_err(|e| io(e.into()))?;
    let slave = ioctl_tiocgptpeer(&master, OpenptFlags::RDWR | OpenptFlags::NOCTTY)
        .map_err(|e| io(e.into()))?;
    let mut t = tcgetattr(&slave).map_err(|e| io(e.into()))?;
    t.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&slave, OptionalActions::Now, &t).map_err(|e| io(e.into()))?;
    let slave = std::fs::File::from(slave);
    let mut child = {
        let mut cmd = Command::new("setsid");
        cmd.arg("--ctty")
            .arg(program)
            .args(args)
            .stdin(Stdio::from(slave.try_clone().map_err(io)?))
            .stdout(Stdio::from(slave.try_clone().map_err(io)?))
            .stderr(Stdio::from(slave));
        // The Command (and its copies of the terminal) is dropped here, so
        // reading stops once the program exits.
        match cmd.spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Failure::Missing("setsid".into()));
            }
            Err(e) => return Err(io(e)),
        }
    };
    let mut master = std::fs::File::from(master);
    let reader = master.try_clone().map_err(io)?;
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut buf = [0u8; 1024];
        // EIO once the program and everything it started has exited.
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            if tx
                .send(String::from_utf8_lossy(&buf[..n]).into_owned())
                .is_err()
            {
                break;
            }
        }
    });
    let start = Instant::now();
    let mut answers = answers.iter();
    let mut all = String::new();
    let mut since = String::new();
    let stop = |child: &mut Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    loop {
        match rx.recv_timeout(QUIET) {
            Ok(chunk) => {
                all.push_str(&chunk);
                since.push_str(&chunk);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if start.elapsed() > LONG {
            stop(&mut child);
            return Err(failed(program, "it took too long and was stopped"));
        }
        if let Ok(Some(_)) = child.try_wait() {
            // Wait for the last words, then finish below.
            while let Ok(chunk) = rx.recv_timeout(QUIET) {
                all.push_str(&chunk);
            }
            break;
        }
        if at_prompt(&since) {
            match answers.next() {
                Some(a) => {
                    let typed = master
                        .write_all(a.as_bytes())
                        .and_then(|_| master.write_all(b"\n"));
                    if let Err(e) = typed {
                        stop(&mut child);
                        return Err(io(e));
                    }
                    since.clear();
                }
                None => {
                    stop(&mut child);
                    return Err(failed(program, reason(&since)));
                }
            }
        }
    }
    let status = child.wait().map_err(io)?;
    let all = all.replace("\r\n", "\n");
    if status.success() {
        Ok(all)
    } else {
        Err(failed(program, reason(&all)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_and_reasons() {
        assert!(at_prompt("Changing password.\nCurrent password: "));
        assert!(!at_prompt("done\n"));
        assert_eq!(
            reason("BAD PASSWORD: it is too short\r\nNew password: "),
            "BAD PASSWORD: it is too short"
        );
        assert_eq!(reason("Password: "), "Password:");
    }

    #[test]
    fn answers_each_prompt_without_echo() {
        let out = converse(
            "sh",
            &[
                "-c",
                "printf 'Name: '; read a; printf 'Again: '; read b; echo \"got ${#a} ${#b}\"",
            ],
            &["secret", "secret2"],
        )
        .unwrap();
        assert!(out.contains("got 6 7"), "{out:?}");
        assert!(!out.contains("secret"), "echo is off: {out:?}");
    }

    #[test]
    fn too_many_prompts_stop_it() {
        let e = converse(
            "sh",
            &[
                "-c",
                "printf 'A: '; read a; echo 'BAD: too short'; printf 'A: '; read a",
            ],
            &["x"],
        )
        .unwrap_err();
        assert_eq!(e.sentence(), "sh didn't work: BAD: too short.");
        let e = converse("sh", &["-c", "echo nope; exit 2"], &[]).unwrap_err();
        assert_eq!(e.sentence(), "sh didn't work: nope.");
    }
}
