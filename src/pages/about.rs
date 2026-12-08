//! About: what this computer is, what it runs, and its name.

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, RowExt, Widget, error, field, heading, info, info_line},
};

const NAME: Id = 1;
pub const PACKAGES: [&str; 5] = [
    "meniscus",
    "safyre-files",
    "safyre-battery",
    "safyre-session",
    "safyre-settings",
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub name: String,
    pub model: String,
    pub chip: String,
    pub memory: String,
    pub storage: String,
    pub system: String,
    pub kernel: String,
    /// (package, version or "not installed")
    pub packages: Vec<(String, String)>,
}

enum Msg {
    Facts(Box<Facts>),
    Renamed(Result<String, String>),
}

#[derive(Default)]
pub struct About {
    facts: Option<Facts>,
    /// The name as being typed.
    name: Option<String>,
    status: Option<(String, bool)>,
}

/// Apple's chip from the device tree's `compatible` list.
pub fn chip(compatible: &str) -> Option<&'static str> {
    const CHIPS: [(&str, &str); 8] = [
        ("apple,t8103", "Apple M1"),
        ("apple,t6000", "Apple M1 Pro"),
        ("apple,t6001", "Apple M1 Max"),
        ("apple,t6002", "Apple M1 Ultra"),
        ("apple,t8112", "Apple M2"),
        ("apple,t6020", "Apple M2 Pro"),
        ("apple,t6021", "Apple M2 Max"),
        ("apple,t6022", "Apple M2 Ultra"),
    ];
    compatible
        .split(['\0', '\n'])
        .find_map(|c| CHIPS.iter().find(|(k, _)| *k == c.trim()).map(|(_, n)| *n))
}

/// "8 GB" from /proc/meminfo (the kernel keeps a little; round up).
pub fn memory(meminfo: &str) -> Option<String> {
    let kb: f64 = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(format!("{} GB", (kb / 1024.0 / 1024.0).ceil()))
}

/// "251 GB, 13 GB free" from `df -B1 --output=size,avail /`.
pub fn storage(df: &str) -> Option<String> {
    let line = df.lines().nth(1)?;
    let mut n = line.split_whitespace().map(|s| s.parse::<f64>().ok());
    let (size, avail) = (n.next()??, n.next()??);
    Some(format!(
        "{} GB, {} GB free",
        (size / 1e9).round(),
        (avail / 1e9).round()
    ))
}

fn os_name(release: &str) -> Option<String> {
    release.lines().find_map(|l| {
        l.strip_prefix("PRETTY_NAME=")
            .map(|v| v.trim().trim_matches('"').to_string())
    })
}

pub fn read_facts(sys: &dyn Sys) -> Facts {
    let read = |p: &str| sys.read(std::path::Path::new(p)).ok();
    let unknown = || "Unknown".to_string();
    let name = sys
        .run("hostnamectl", &["hostname"])
        .ok()
        .or_else(|| read("/etc/hostname"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(unknown);
    let model = read("/proc/device-tree/model")
        .map(|m| m.trim_matches(['\0', ' ', '\n']).to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(unknown);
    let chip = read("/proc/device-tree/compatible")
        .and_then(|c| chip(&c).map(str::to_string))
        .unwrap_or_else(unknown);
    let memory = read("/proc/meminfo")
        .and_then(|m| memory(&m))
        .unwrap_or_else(unknown);
    let storage = sys
        .run("df", &["-B1", "--output=size,avail", "/"])
        .ok()
        .and_then(|d| storage(&d))
        .unwrap_or_else(unknown);
    let system = read("/etc/os-release")
        .and_then(|r| os_name(&r))
        .unwrap_or_else(unknown);
    let kernel = read("/proc/sys/kernel/osrelease")
        .map(|k| k.trim().to_string())
        .unwrap_or_else(unknown);
    let packages = PACKAGES
        .iter()
        .map(|p| {
            let v = sys
                .run("rpm", &["-q", "--qf", "%{VERSION}-%{RELEASE}", p])
                .map(|v| v.trim().to_string())
                .unwrap_or_else(|_| "not installed".into());
            (p.to_string(), v)
        })
        .collect();
    Facts {
        name,
        model,
        chip,
        memory,
        storage,
        system,
        kernel,
        packages,
    }
}

impl Page for About {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        self.status = None;
        vec![Job::new(|sys| Msg::Facts(Box::new(read_facts(sys))))]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        if let Some((s, bad)) = &self.status {
            v.push(if *bad { error(s) } else { info_line(s) });
        }
        let Some(f) = &self.facts else {
            v.push(heading("This computer"));
            return v;
        };
        v.push(
            field(
                NAME,
                "Computer name",
                self.name.clone().unwrap_or_else(|| f.name.clone()),
            )
            .hint("press Enter to rename"),
        );
        v.push(heading("This computer"));
        v.push(info("Model", &f.model));
        v.push(info("Chip", &f.chip));
        v.push(info("Memory", &f.memory));
        v.push(info("Storage", &f.storage));
        v.push(heading("Software"));
        v.push(info("System", &f.system));
        v.push(info("Kernel", &f.kernel));
        for (p, ver) in &f.packages {
            v.push(info(p, ver));
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Edit(NAME, t) => {
                self.name = Some(t);
                vec![]
            }
            Event::Submit(NAME, t) => {
                let t = t.trim().to_string();
                if t.is_empty() || t.chars().count() > 64 {
                    self.status = Some(("A name has 1 to 64 letters.".into(), true));
                    return vec![];
                }
                if self.facts.as_ref().is_some_and(|f| f.name == t) {
                    self.name = None;
                    return vec![];
                }
                self.status = Some(("Renaming…".into(), false));
                vec![Job::new(move |sys| {
                    Msg::Renamed(
                        sys.converse("hostnamectl", &["set-hostname", "--", &t], &[])
                            .map(|_| t)
                            .map_err(|e| e.sentence()),
                    )
                })]
            }
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        if let Ok(msg) = reply.downcast::<Msg>() {
            match *msg {
                Msg::Facts(f) => self.facts = Some(*f),
                Msg::Renamed(Ok(n)) => {
                    self.status = Some((format!("This computer is now called {n}."), false));
                    self.name = None;
                    if let Some(f) = &mut self.facts {
                        f.name = n;
                    }
                }
                Msg::Renamed(Err(e)) => self.status = Some((e, true)),
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Computer name",
            "Model",
            "Chip",
            "Memory",
            "Storage",
            "Version",
            "Kernel",
            "Hostname",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
    };

    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer("hostnamectl hostname", "Safyre\n");
        sys.file(
            "/proc/device-tree/model",
            "Apple MacBook Pro (13-inch, M2, 2022)\0",
        );
        sys.file(
            "/proc/device-tree/compatible",
            "apple,j493\0apple,t8112\0apple,arm-platform\0",
        );
        sys.file(
            "/proc/meminfo",
            "MemTotal:        7672960 kB\nMemFree: 1 kB\n",
        );
        sys.answer(
            "df -B1 --output=size,avail /",
            "     1B-blocks        Avail\n 251000193024 13000000000\n",
        );
        sys.file(
            "/etc/os-release",
            "NAME=\"Fedora\"\nPRETTY_NAME=\"Fedora Linux Asahi Remix 45\"\n",
        );
        sys.file("/proc/sys/kernel/osrelease", "7.3.4\n");
        sys.answer(
            "rpm -q --qf %{VERSION}-%{RELEASE} meniscus",
            "0.1.0-0.17.fc45",
        );
        sys.refuse(
            "rpm -q --qf %{VERSION}-%{RELEASE} safyre-settings",
            "package safyre-settings is not installed",
        );
        sys
    }

    #[test]
    fn facts() {
        let sys = fake();
        let f = read_facts(&sys);
        assert_eq!(f.name, "Safyre");
        assert_eq!(f.model, "Apple MacBook Pro (13-inch, M2, 2022)");
        assert_eq!(f.chip, "Apple M2");
        assert_eq!(f.memory, "8 GB");
        assert_eq!(f.storage, "251 GB, 13 GB free");
        assert_eq!(f.system, "Fedora Linux Asahi Remix 45");
        assert_eq!(f.kernel, "7.3.4");
        assert_eq!(f.packages[0], ("meniscus".into(), "0.1.0-0.17.fc45".into()));
        assert_eq!(f.packages[4].1, "not installed");
    }

    #[test]
    fn rename() {
        let sys = fake();
        let cx = Cx::now();
        let mut p = About::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Submit(NAME, "  ".into()), &sys, &cx);
        assert!(p.status.as_ref().unwrap().1);
        // Not answered by the fake: refused as missing.
        send(&mut p, Event::Submit(NAME, "Lake".into()), &sys, &cx);
        assert_eq!(
            p.status,
            Some(("hostnamectl isn't installed.".into(), true))
        );
        sys.answer("hostnamectl set-hostname -- Lake", "");
        send(&mut p, Event::Submit(NAME, "Lake".into()), &sys, &cx);
        assert_eq!(
            p.status,
            Some(("This computer is now called Lake.".into(), false))
        );
        assert_eq!(p.facts.as_ref().unwrap().name, "Lake");
    }
}
