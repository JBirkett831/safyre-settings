//! Everything that touches the computer: running commands, reading and
//! writing files. Pages never do this themselves; they hand the worker a
//! [`crate::page::Job`] that gets a `&dyn Sys`. The app gives it [`RealSys`];
//! tests give it [`FakeSys`], so they never run real commands or touch the
//! real settings.

use std::{
    collections::HashMap,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Why a command didn't do its job, said so a person can read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The program isn't on this computer.
    Missing(String),
    /// It ran and said no: the program and the first thing it said.
    Failed { program: String, said: String },
}

impl Failure {
    /// One plain sentence for the page.
    pub fn sentence(&self) -> String {
        match self {
            Failure::Missing(p) => format!("{p} isn't installed."),
            Failure::Failed { program, said } if said.is_empty() => {
                format!("{program} didn't work.")
            }
            Failure::Failed { program, said } => {
                let said = said.trim_end_matches('.');
                format!("{program} didn't work: {said}.")
            }
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence())
    }
}

pub trait Sys: Send + Sync {
    /// Run `program` with `args`; what it printed, if it worked.
    fn run(&self, program: &str, args: &[&str]) -> Result<String, Failure>;
    /// Like [`Sys::run`], but hands each line it prints (stdout and
    /// stderr) to `line` as it comes, and waits up to `timeout`: for slow
    /// commands whose progress matters (a Bluetooth passkey). The default
    /// runs it and then hands over the lines (what [`FakeSys`] does).
    fn run_lines(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
        line: &mut dyn FnMut(&str),
    ) -> Result<String, Failure> {
        let _ = timeout;
        let out = self.run(program, args);
        if let Ok(text) = &out {
            text.lines().for_each(&mut *line);
        }
        out
    }
    fn read(&self, path: &Path) -> std::io::Result<String>;
    /// Replace `path` with `text` all at once (temp file + rename), making
    /// its folder if needed.
    fn write_atomic(&self, path: &Path, text: &str) -> std::io::Result<()>;
    /// What's in a folder (full paths, any order).
    fn list(&self, dir: &Path) -> std::io::Result<Vec<PathBuf>>;
    fn is_dir(&self, path: &Path) -> bool;
    /// `$XDG_CONFIG_HOME`, else `~/.config`.
    fn config_dir(&self) -> PathBuf;
    /// `$XDG_RUNTIME_DIR`.
    fn runtime_dir(&self) -> Option<PathBuf>;
    fn home(&self) -> PathBuf;
    /// Like `run`, for something that may wait on the person: allowed two
    /// minutes (a password dialog may be up). With `answers` it runs on a
    /// pseudo-terminal of its own and types one answer at each prompt
    /// (`passwd`); answers are never echoed or logged.
    fn converse(&self, program: &str, args: &[&str], answers: &[&str]) -> Result<String, Failure>;
    fn remove_file(&self, path: &Path) -> std::io::Result<()>;
}

/// `program`, set to speak untranslated English: pages read what tools
/// print (`lpstat`, nmcli's errors, `passwd`), which a chosen language
/// would otherwise translate.
pub fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env("LC_ALL", "C.UTF-8").env_remove("LANGUAGE");
    c
}

/// A file's text, `None` if there's no such file. Any other failure (no
/// permission, not UTF-8) is an error, so a caller doesn't take a file it
/// couldn't read for an empty one and write over it.
pub fn read_if_there(sys: &dyn Sys, path: &Path) -> std::io::Result<Option<String>> {
    match sys.read(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A command that doesn't finish in this long is stopped.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The real computer.
pub struct RealSys {
    config: PathBuf,
    runtime: Option<PathBuf>,
    home: PathBuf,
}

impl RealSys {
    pub fn from_env() -> RealSys {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let abs = |v: Option<std::ffi::OsString>| v.map(PathBuf::from).filter(|p| p.is_absolute());
        RealSys {
            config: abs(std::env::var_os("XDG_CONFIG_HOME"))
                .unwrap_or_else(|| home.join(".config")),
            runtime: abs(std::env::var_os("XDG_RUNTIME_DIR")),
            home,
        }
    }
}

/// The first line worth showing of what a program said.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}

impl RealSys {
    /// Run `program`, stopping it after `timeout`.
    fn run_for(program: &str, args: &[&str], timeout: Duration) -> Result<String, Failure> {
        let mut child = match command(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Failure::Missing(program.to_string()));
            }
            Err(e) => {
                return Err(Failure::Failed {
                    program: program.to_string(),
                    said: e.to_string(),
                });
            }
        };
        // Read both pipes on their own threads so a chatty program can't
        // fill one and stall.
        let pipe = |r: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut s = Vec::new();
                if let Some(mut r) = r {
                    let _ = r.read_to_end(&mut s);
                }
                String::from_utf8_lossy(&s).into_owned()
            })
        };
        let out = pipe(child.stdout.take().map(|p| Box::new(p) as _));
        let err = pipe(child.stderr.take().map(|p| Box::new(p) as _));
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if start.elapsed() > timeout => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break None,
            }
        };
        let out = out.join().unwrap_or_default();
        let err = err.join().unwrap_or_default();
        match status {
            Some(s) if s.success() => Ok(out),
            Some(_) => Err(Failure::Failed {
                program: program.to_string(),
                said: first_line(if err.trim().is_empty() { &out } else { &err }),
            }),
            None => Err(Failure::Failed {
                program: program.to_string(),
                said: "it took too long and was stopped".into(),
            }),
        }
    }
}

impl Sys for RealSys {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, Failure> {
        RealSys::run_for(program, args, TIMEOUT)
    }

    fn converse(&self, program: &str, args: &[&str], answers: &[&str]) -> Result<String, Failure> {
        if answers.is_empty() {
            RealSys::run_for(program, args, crate::pty::LONG)
        } else {
            crate::pty::converse(program, args, answers)
        }
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }

    fn read(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn run_lines(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
        line: &mut dyn FnMut(&str),
    ) -> Result<String, Failure> {
        run_lines(program, args, timeout, line)
    }

    fn write_atomic(&self, path: &Path, text: &str) -> std::io::Result<()> {
        write_atomic(path, text)
    }

    fn list(&self, dir: &Path) -> std::io::Result<Vec<PathBuf>> {
        std::fs::read_dir(dir)?
            .map(|e| e.map(|e| e.path()))
            .collect()
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn config_dir(&self) -> PathBuf {
        self.config.clone()
    }

    fn runtime_dir(&self) -> Option<PathBuf> {
        self.runtime.clone()
    }

    fn home(&self) -> PathBuf {
        self.home.clone()
    }
}

/// [`Sys::run_lines`] for real: both pipes feed one channel of lines.
fn run_lines(
    program: &str,
    args: &[&str],
    timeout: Duration,
    line: &mut dyn FnMut(&str),
) -> Result<String, Failure> {
    use std::io::BufRead as _;
    let failed = |said: String| Failure::Failed {
        program: program.to_string(),
        said,
    };
    let mut child = match command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Failure::Missing(program.to_string()));
        }
        Err(e) => return Err(failed(e.to_string())),
    };
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let pipe = |r: Box<dyn std::io::Read + Send>| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for l in std::io::BufReader::new(r).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        })
    };
    let readers = [
        child.stdout.take().map(|p| pipe(Box::new(p))),
        child.stderr.take().map(|p| pipe(Box::new(p))),
    ];
    drop(tx);
    let start = Instant::now();
    let mut all = String::new();
    let mut take = |l: String, all: &mut String| {
        line(&l);
        all.push_str(&l);
        all.push('\n');
    };
    let status = loop {
        while let Ok(l) = rx.try_recv() {
            take(l, &mut all);
        }
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    for r in readers.into_iter().flatten() {
        let _ = r.join();
    }
    for l in rx.try_iter() {
        take(l, &mut all);
    }
    match status {
        Some(s) if s.success() => Ok(all),
        Some(_) => Err(failed(first_line(&all))),
        None => Err(failed("it took too long and was stopped".into())),
    }
}

/// Write `text` to a temp file beside `path`, flush it to disk, then
/// rename it over `path`: readers see the old file or the new, never half.
/// A `path` that is a link (dotfiles kept elsewhere) has the file it
/// points at replaced, not the link.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let real = std::fs::canonicalize(path).ok();
    let path = real.as_deref().unwrap_or(path);
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// A pretend computer for tests: canned command answers, files in memory,
/// and a log of every command run.
#[derive(Default)]
pub struct FakeSys {
    /// `"program arg arg"` → answer. A command with no answer here fails
    /// as not installed.
    pub answers: Mutex<HashMap<String, Result<String, Failure>>>,
    pub files: Mutex<HashMap<PathBuf, String>>,
    /// Every command run, as `"program arg arg"`.
    pub ran: Mutex<Vec<String>>,
    /// The answers given to each [`Sys::converse`], in order.
    pub typed: Mutex<Vec<Vec<String>>>,
}

impl FakeSys {
    pub fn new() -> FakeSys {
        FakeSys::default()
    }

    /// Answer `command` (`"program arg arg"`) with `out`.
    pub fn answer(&self, command: &str, out: &str) -> &Self {
        self.answers
            .lock()
            .unwrap()
            .insert(command.to_string(), Ok(out.to_string()));
        self
    }

    /// `command` fails, saying `said`.
    pub fn refuse(&self, command: &str, said: &str) -> &Self {
        let program = command.split(' ').next().unwrap_or("").to_string();
        self.answers.lock().unwrap().insert(
            command.to_string(),
            Err(Failure::Failed {
                program,
                said: said.to_string(),
            }),
        );
        self
    }

    pub fn file(&self, path: impl Into<PathBuf>, text: &str) -> &Self {
        self.files
            .lock()
            .unwrap()
            .insert(path.into(), text.to_string());
        self
    }

    pub fn read_file(&self, path: impl AsRef<Path>) -> Option<String> {
        self.files.lock().unwrap().get(path.as_ref()).cloned()
    }

    pub fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap().clone()
    }

    /// Where its settings file lives.
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir().join("safyre/settings.toml")
    }
}

impl Sys for FakeSys {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, Failure> {
        let mut line = program.to_string();
        for a in args {
            line.push(' ');
            line.push_str(a);
        }
        self.ran.lock().unwrap().push(line.clone());
        self.answers
            .lock()
            .unwrap()
            .get(&line)
            .cloned()
            .unwrap_or_else(|| Err(Failure::Missing(program.to_string())))
    }

    /// Like the default, but a refused command also hands over what it said
    /// as lines, as a real one prints its error before it exits.
    fn run_lines(
        &self,
        program: &str,
        args: &[&str],
        _timeout: Duration,
        line: &mut dyn FnMut(&str),
    ) -> Result<String, Failure> {
        let out = self.run(program, args);
        match &out {
            Ok(text) => text.lines().for_each(&mut *line),
            Err(Failure::Failed { said, .. }) => said.lines().for_each(&mut *line),
            Err(Failure::Missing(_)) => {}
        }
        out
    }

    fn converse(&self, program: &str, args: &[&str], answers: &[&str]) -> Result<String, Failure> {
        let typed = answers.iter().map(|a| a.to_string()).collect();
        self.typed.lock().unwrap().push(typed);
        self.run(program, args)
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        match self.files.lock().unwrap().remove(path) {
            Some(_) => Ok(()),
            None => Err(std::io::ErrorKind::NotFound.into()),
        }
    }

    fn read(&self, path: &Path) -> std::io::Result<String> {
        self.read_file(path)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }

    fn write_atomic(&self, path: &Path, text: &str) -> std::io::Result<()> {
        self.file(path, text);
        Ok(())
    }

    fn list(&self, dir: &Path) -> std::io::Result<Vec<PathBuf>> {
        let files = self.files.lock().unwrap();
        let mut out: Vec<PathBuf> = Vec::new();
        for p in files.keys() {
            // Direct children, files or folders holding files.
            if let Ok(rest) = p.strip_prefix(dir)
                && let Some(first) = rest.components().next()
            {
                let child = dir.join(first);
                if !out.contains(&child) {
                    out.push(child);
                }
            }
        }
        if out.is_empty() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        out.sort();
        Ok(out)
    }

    fn is_dir(&self, path: &Path) -> bool {
        let files = self.files.lock().unwrap();
        files.keys().any(|p| p != path && p.starts_with(path))
    }

    fn config_dir(&self) -> PathBuf {
        PathBuf::from("/fake/home/.config")
    }

    fn runtime_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from("/fake/run"))
    }

    fn home(&self) -> PathBuf {
        PathBuf::from("/fake/home")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_program_is_said_plainly() {
        let sys = RealSys::from_env();
        let e = sys.run("no-such-program-safyre", &[]).unwrap_err();
        assert_eq!(e.sentence(), "no-such-program-safyre isn't installed.");
    }

    #[test]
    fn real_run_returns_output_and_failure() {
        let sys = RealSys::from_env();
        assert_eq!(sys.run("echo", &["hi"]).unwrap(), "hi\n");
        let e = sys.run("sh", &["-c", "echo nope >&2; exit 3"]).unwrap_err();
        assert_eq!(e.sentence(), "sh didn't work: nope.");
    }

    #[test]
    fn commands_speak_untranslated() {
        let sys = RealSys::from_env();
        let out = sys
            .run("sh", &["-c", "echo \"$LC_ALL|${LANGUAGE-unset}\""])
            .unwrap();
        assert_eq!(out, "C.UTF-8|unset\n");
    }

    #[test]
    fn real_run_lines_streams() {
        let sys = RealSys::from_env();
        let mut seen = Vec::new();
        let out = sys
            .run_lines(
                "sh",
                &["-c", "echo one; echo two >&2"],
                Duration::from_secs(5),
                &mut |l| seen.push(l.to_string()),
            )
            .unwrap();
        seen.sort();
        assert_eq!(seen, ["one", "two"]);
        assert_eq!(out.lines().count(), 2);
    }

    #[test]
    fn unreadable_is_not_missing() {
        let d = tempfile::tempdir().unwrap();
        let sys = RealSys::from_env();
        assert_eq!(read_if_there(&sys, &d.path().join("none")).unwrap(), None);
        let bad = d.path().join("bad");
        std::fs::write(&bad, b"\xff\xfe").unwrap();
        assert!(read_if_there(&sys, &bad).is_err());
    }

    #[test]
    fn atomic_write_keeps_a_link() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("dotfiles/config");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "old").unwrap();
        let link = d.path().join("config");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, "new").unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/settings.toml");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn fake_logs_and_answers() {
        let sys = FakeSys::new();
        sys.answer("a b", "out");
        assert_eq!(sys.run("a", &["b"]).unwrap(), "out");
        assert_eq!(sys.run("c", &[]), Err(Failure::Missing("c".into())));
        assert_eq!(sys.ran(), vec!["a b", "c"]);
        sys.file("/x/y/z.png", "");
        assert_eq!(
            sys.list(Path::new("/x")).unwrap(),
            vec![PathBuf::from("/x/y")]
        );
        assert!(sys.is_dir(Path::new("/x/y")));
    }
}
