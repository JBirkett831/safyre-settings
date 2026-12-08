//! Wi-Fi & Network: the Wi-Fi radio, nearby networks (join with a
//! password, or a user name and password; forget; a hidden one), wired status and VPNs (on/off, import), all through
//! `nmcli` in its terse, escaped form. Refreshes every few seconds while
//! open.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{
        Event, Id, RowExt, Widget, ask, buttons, error, field, heading, info, info_line, note, row,
        switch,
    },
};

const RADIO: Id = 1;
const PASSWORD: Id = 2;
const JOIN: Id = 3;
const CANCEL: Id = 4;
const OTHER: Id = 5;
const OTHER_NAME: Id = 6;
const OTHER_PASS: Id = 7;
const OTHER_JOIN: Id = 8;
const IMPORT: Id = 9;
const USER: Id = 10;
/// Nearby networks: `NET + i`.
const NET: Id = 100;
/// Saved networks not nearby: `SAVED + i`.
const SAVED: Id = 300;
/// VPNs: `VPN + i`.
const VPN: Id = 500;

/// How often the lists are read again while the page is open.
const REFRESH: Duration = Duration::from_secs(5);
/// Every this many refreshes, ask NetworkManager to look again.
const RESCAN_EVERY: u32 = 6;
/// How long nmcli waits for a connection (under the worker's 20 s limit).
const WAIT: &str = "15";

/// Split one line of `nmcli -t --escape yes` output: `:` separates, `\`
/// escapes the next character (`\:` and `\\`).
pub fn fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    out.last_mut().unwrap().push(n);
                }
            }
            ':' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Net {
    pub ssid: String,
    pub signal: u8,
    /// What `SECURITY` said ("WPA2", "WPA1 WPA2 802.1X"); empty if open.
    pub security: String,
    pub connected: bool,
}

impl Net {
    fn secure(&self) -> bool {
        !self.security.is_empty()
    }

    fn enterprise(&self) -> bool {
        self.security.contains("802.1X")
    }
}

/// `nmcli -t --escape yes -f IN-USE,SSID,SIGNAL,SECURITY device wifi list`:
/// one entry per name (the strongest), hidden ones left out, connected
/// first then strongest first.
pub fn parse_nets(text: &str) -> Vec<Net> {
    let mut out: Vec<Net> = Vec::new();
    for line in text.lines() {
        let f = fields(line);
        if f.len() < 4 || f[1].is_empty() {
            continue;
        }
        let security = match f[3].trim() {
            "--" => String::new(),
            s => s.to_string(),
        };
        let net = Net {
            ssid: f[1].clone(),
            signal: f[2].trim().parse().unwrap_or(0),
            security,
            connected: f[0].trim() == "*",
        };
        match out.iter_mut().find(|n| n.ssid == net.ssid) {
            Some(n) => {
                n.connected |= net.connected;
                if net.signal > n.signal {
                    n.signal = net.signal;
                    n.security = net.security;
                }
            }
            None => out.push(net),
        }
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    out
}

/// A saved connection.
#[derive(Debug, Clone, PartialEq)]
pub struct Conn {
    pub name: String,
    pub uuid: String,
    pub kind: String,
    pub active: bool,
}

impl Conn {
    fn is_wifi(&self) -> bool {
        self.kind == "802-11-wireless" || self.kind == "wifi"
    }

    fn is_vpn(&self) -> bool {
        self.kind == "vpn" || self.kind == "wireguard"
    }
}

/// `nmcli -t --escape yes -f NAME,UUID,TYPE,ACTIVE connection show`.
pub fn parse_conns(text: &str) -> Vec<Conn> {
    text.lines()
        .map(fields)
        .filter(|f| f.len() >= 4 && !f[1].is_empty())
        .map(|f| Conn {
            name: f[0].clone(),
            uuid: f[1].clone(),
            kind: f[2].clone(),
            active: f[3] == "yes",
        })
        .collect()
}

/// A network device (only wired ones are kept).
#[derive(Debug, Clone, PartialEq)]
pub struct Wired {
    pub device: String,
    pub state: String,
    pub connection: String,
}

/// `nmcli -t --escape yes -f DEVICE,TYPE,STATE,CONNECTION device`: the
/// ethernet ones.
pub fn parse_wired(text: &str) -> Vec<Wired> {
    text.lines()
        .map(fields)
        .filter(|f| f.len() >= 4 && f[1] == "ethernet")
        .map(|f| Wired {
            device: f[0].clone(),
            state: f[2].clone(),
            connection: f[3].clone(),
        })
        .collect()
}

fn wired_words(w: &Wired) -> String {
    match w.state.as_str() {
        "connected" if !w.connection.is_empty() => format!("Connected ({})", w.connection),
        "connected" => "Connected".into(),
        "unavailable" => "Cable not plugged in".into(),
        "disconnected" => "Not connected".into(),
        "unmanaged" => "Not managed here".into(),
        s if s.starts_with("connecting") => "Connecting…".into(),
        s => s.to_string(),
    }
}

fn signal_words(s: u8) -> &'static str {
    match s {
        70.. => "Strong signal",
        40.. => "Good signal",
        _ => "Weak signal",
    }
}

/// Everything the page shows, read in one go.
#[derive(Debug, Clone, Default)]
pub struct Snap {
    /// None: nmcli isn't there or NetworkManager isn't running.
    pub radio: Option<bool>,
    pub nets: Vec<Net>,
    pub conns: Vec<Conn>,
    pub wired: Vec<Wired>,
    /// Saved Wi-Fi connection uuid → its network name.
    pub ssids: HashMap<String, String>,
    pub error: Option<String>,
}

/// Read it all. `known` holds the uuid → name pairs read before (they
/// don't change), so only new connections cost a call.
pub fn read(sys: &dyn Sys, known: HashMap<String, String>, rescan: bool) -> Snap {
    let mut snap = Snap {
        ssids: known,
        ..Snap::default()
    };
    let radio = match sys.run("nmcli", &["-t", "-f", "WIFI", "radio"]) {
        Ok(r) => r,
        Err(e) => {
            snap.error = Some(e.sentence());
            return snap;
        }
    };
    snap.radio = Some(radio.trim() == "enabled");
    if rescan && snap.radio == Some(true) {
        // Only asks; the answer shows up on a later refresh.
        let _ = sys.run("nmcli", &["device", "wifi", "rescan"]);
    }
    let t = ["-t", "--escape", "yes"];
    let mut problems = Vec::new();
    if snap.radio == Some(true) {
        let args = [
            &t[..],
            &[
                "-f",
                "IN-USE,SSID,SIGNAL,SECURITY",
                "device",
                "wifi",
                "list",
                "--rescan",
                "no",
            ],
        ]
        .concat();
        match sys.run("nmcli", &args) {
            Ok(o) => snap.nets = parse_nets(&o),
            Err(e) => problems.push(e.sentence()),
        }
    }
    let args = [
        &t[..],
        &["-f", "NAME,UUID,TYPE,ACTIVE", "connection", "show"],
    ]
    .concat();
    match sys.run("nmcli", &args) {
        Ok(o) => snap.conns = parse_conns(&o),
        Err(e) => problems.push(e.sentence()),
    }
    let args = [&t[..], &["-f", "DEVICE,TYPE,STATE,CONNECTION", "device"]].concat();
    match sys.run("nmcli", &args) {
        Ok(o) => snap.wired = parse_wired(&o),
        Err(e) => problems.push(e.sentence()),
    }
    snap.ssids
        .retain(|u, _| snap.conns.iter().any(|c| &c.uuid == u));
    for c in snap.conns.iter().filter(|c| c.is_wifi()) {
        if snap.ssids.contains_key(&c.uuid) {
            continue;
        }
        let args = [
            &t[..],
            &[
                "-g",
                "802-11-wireless.ssid",
                "connection",
                "show",
                "uuid",
                &c.uuid,
            ],
        ]
        .concat();
        if let Ok(o) = sys.run("nmcli", &args) {
            // One field: escaped or not, put any split colons back.
            let name = fields(o.trim_end_matches('\n')).join(":");
            if !name.is_empty() {
                snap.ssids.insert(c.uuid.clone(), name);
            }
        }
    }
    snap.error = problems.into_iter().next();
    snap
}

/// The uuid in nmcli's "Connection 'x' (uuid) successfully added."
fn added_uuid(said: &str) -> Option<String> {
    let start = said.rfind('(')? + 1;
    let end = start + said[start..].find(')')?;
    Some(said[start..end].to_string())
}

/// What an nmcli failure means for a join.
fn needs_password(said: &str) -> bool {
    let s = said.to_lowercase();
    s.contains("secrets were required") || s.contains("password") || s.contains("psk")
}

enum Msg {
    Loaded(Box<Snap>),
    /// An action finished: what to say if it failed.
    Done(Result<(), String>),
    /// Joining `ssid` failed for want of the right password.
    Rejected(String),
}

#[derive(Default)]
pub struct Wifi {
    snap: Option<Snap>,
    loading: bool,
    /// Some while open: when to read again.
    next: Option<Instant>,
    refreshes: u32,
    /// Something running ("Joining “Home”…").
    busy: Option<String>,
    status: Option<String>,
    /// Asking for this network's password.
    asking: Option<String>,
    /// The ask says the last try was wrong.
    wrong: bool,
    /// The asked-for network wants a user name too (802.1X).
    enterprise: bool,
    user: String,
    password: String,
    /// A field to type into next (taken by the app).
    focus: Option<Id>,
    /// The "Other network…" form is open.
    other: bool,
    other_name: String,
    other_pass: String,
    import: String,
}

impl Wifi {
    fn load(&mut self, rescan: bool) -> Vec<Job> {
        if self.loading {
            return vec![];
        }
        self.loading = true;
        let known = self
            .snap
            .as_ref()
            .map(|s| s.ssids.clone())
            .unwrap_or_default();
        vec![Job::new(move |sys| {
            Msg::Loaded(Box::new(read(sys, known, rescan)))
        })]
    }

    fn nets(&self) -> &[Net] {
        self.snap.as_ref().map_or(&[], |s| &s.nets)
    }

    /// The saved connection for network `ssid`.
    fn saved(&self, ssid: &str) -> Option<&Conn> {
        let s = self.snap.as_ref()?;
        let named = |c: &&Conn| s.ssids.get(&c.uuid).map_or(c.name == ssid, |n| n == ssid);
        s.conns.iter().filter(|c| c.is_wifi()).find(named)
    }

    /// Saved Wi-Fi networks that aren't nearby.
    fn away(&self) -> Vec<&Conn> {
        let Some(s) = &self.snap else { return vec![] };
        s.conns
            .iter()
            .filter(|c| c.is_wifi())
            .filter(|c| {
                let name = s.ssids.get(&c.uuid).unwrap_or(&c.name);
                !s.nets.iter().any(|n| &n.ssid == name)
            })
            .collect()
    }

    fn vpns(&self) -> Vec<&Conn> {
        self.snap
            .as_ref()
            .map(|s| s.conns.iter().filter(|c| c.is_vpn()).collect())
            .unwrap_or_default()
    }

    /// Run an action, then read everything again.
    fn act(&mut self, doing: String, f: impl FnOnce(&dyn Sys) -> Msg + Send + 'static) -> Vec<Job> {
        self.busy = Some(doing);
        self.status = None;
        vec![Job::new(f)]
    }

    fn join(&mut self, i: usize) -> Vec<Job> {
        let Some(net) = self.nets().get(i).cloned() else {
            return vec![];
        };
        if net.connected {
            return vec![];
        }
        if let Some(c) = self.saved(&net.ssid) {
            let uuid = c.uuid.clone();
            let ssid = net.ssid.clone();
            return self.act(
                format!("Joining “{}”…", net.ssid),
                move |sys| match sys.run(
                    "nmcli",
                    &["--wait", WAIT, "connection", "up", "uuid", &uuid],
                ) {
                    Ok(_) => Msg::Done(Ok(())),
                    Err(e) if needs_password(&e.sentence()) => Msg::Rejected(ssid),
                    Err(e) => Msg::Done(Err(e.sentence())),
                },
            );
        }
        if net.secure() {
            self.ask(net.ssid, false);
            return vec![];
        }
        let ssid = net.ssid.clone();
        self.act(format!("Joining “{ssid}”…"), move |sys| {
            Msg::Done(
                sys.run(
                    "nmcli",
                    &["--wait", WAIT, "device", "wifi", "connect", &ssid],
                )
                .map(drop)
                .map_err(|e| e.sentence()),
            )
        })
    }

    fn ask(&mut self, ssid: String, wrong: bool) {
        self.enterprise = self
            .nets()
            .iter()
            .find(|n| n.ssid == ssid)
            .is_some_and(Net::enterprise);
        self.asking = Some(ssid);
        self.wrong = wrong;
        self.password.clear();
        if !self.enterprise {
            self.user.clear();
        }
        self.other = false;
        self.status = None;
        self.focus = Some(if self.enterprise && self.user.is_empty() {
            USER
        } else {
            PASSWORD
        });
    }

    fn join_with_password(&mut self) -> Vec<Job> {
        let Some(ssid) = self.asking.clone() else {
            return vec![];
        };
        let user = self.user.trim().to_string();
        if self.enterprise && user.is_empty() {
            self.focus = Some(USER);
            return vec![];
        }
        if self.password.is_empty() {
            self.focus = Some(PASSWORD);
            return vec![];
        }
        let pw = std::mem::take(&mut self.password);
        self.asking = None;
        let enterprise = self.enterprise;
        let saved = self.saved(&ssid).map(|c| c.uuid.clone());
        self.act(format!("Joining “{ssid}”…"), move |sys| {
            let up = |uuid: &str| {
                sys.run(
                    "nmcli",
                    &["--wait", WAIT, "connection", "up", "uuid", uuid],
                )
            };
            let r = match saved {
                // Already saved with a wrong password: fix it, then join.
                Some(uuid) => {
                    let fix: &[&str] = if enterprise {
                        &["802-1x.identity", &user, "802-1x.password", &pw]
                    } else {
                        &["wifi-sec.psk", &pw]
                    };
                    let args = [&["connection", "modify", "uuid", &uuid][..], fix].concat();
                    sys.run("nmcli", &args).and_then(|_| up(&uuid))
                }
                // A user name and password: the usual PEAP/MSCHAPv2 setup.
                None if enterprise => sys
                    .run(
                        "nmcli",
                        &[
                            "connection",
                            "add",
                            "type",
                            "wifi",
                            "ifname",
                            "*",
                            "con-name",
                            &ssid,
                            "ssid",
                            &ssid,
                            "wifi-sec.key-mgmt",
                            "wpa-eap",
                            "802-1x.eap",
                            "peap",
                            "802-1x.phase2-auth",
                            "mschapv2",
                            "802-1x.identity",
                            &user,
                            "802-1x.password",
                            &pw,
                        ],
                    )
                    .and_then(|said| match added_uuid(&said) {
                        Some(uuid) => up(&uuid),
                        None => up(&ssid),
                    }),
                None => sys.run(
                    "nmcli",
                    &[
                        "--wait", WAIT, "device", "wifi", "connect", &ssid, "password", &pw,
                    ],
                ),
            };
            match r {
                Ok(_) => Msg::Done(Ok(())),
                Err(e) if needs_password(&e.sentence()) => Msg::Rejected(ssid),
                Err(e) => Msg::Done(Err(e.sentence())),
            }
        })
    }

    fn join_other(&mut self) -> Vec<Job> {
        let ssid = self.other_name.trim().to_string();
        if ssid.is_empty() {
            self.status = Some("Type the network's name first.".into());
            return vec![];
        }
        let pw = std::mem::take(&mut self.other_pass);
        self.other = false;
        self.other_name.clear();
        self.act(format!("Joining “{ssid}”…"), move |sys| {
            let mut args = vec!["--wait", WAIT, "device", "wifi", "connect", &ssid];
            if !pw.is_empty() {
                args.extend(["password", &pw]);
            }
            args.extend(["hidden", "yes"]);
            Msg::Done(sys.run("nmcli", &args).map(drop).map_err(|e| e.sentence()))
        })
    }

    fn forget(&mut self, uuid: String, name: String) -> Vec<Job> {
        self.act(format!("Forgetting “{name}”…"), move |sys| {
            Msg::Done(
                sys.run("nmcli", &["connection", "delete", "uuid", &uuid])
                    .map(drop)
                    .map_err(|e| e.sentence()),
            )
        })
    }

    fn import(&mut self, path: String) -> Vec<Job> {
        let path = path.trim().to_string();
        let kind = if path.ends_with(".ovpn") {
            "openvpn"
        } else if path.ends_with(".conf") {
            "wireguard"
        } else {
            self.status = Some("Pick a .ovpn (OpenVPN) or .conf (WireGuard) file.".into());
            return vec![];
        };
        self.import.clear();
        self.act("Adding the VPN…".into(), move |sys| {
            let path = match path.strip_prefix("~/") {
                Some(rest) => sys.home().join(rest).to_string_lossy().into_owned(),
                None => path,
            };
            Msg::Done(
                sys.run(
                    "nmcli",
                    &["connection", "import", "type", kind, "file", &path],
                )
                .map(drop)
                .map_err(|e| e.sentence()),
            )
        })
    }

    fn vpn_switch(&mut self, i: usize) -> Vec<Job> {
        let Some(c) = self.vpns().get(i).map(|c| (*c).clone()) else {
            return vec![];
        };
        let (verb, doing) = if c.active {
            ("down", format!("Turning off “{}”…", c.name))
        } else {
            ("up", format!("Turning on “{}”…", c.name))
        };
        self.act(doing, move |sys| {
            Msg::Done(
                sys.run(
                    "nmcli",
                    &["--wait", WAIT, "connection", verb, "uuid", &c.uuid],
                )
                .map(drop)
                .map_err(|e| {
                    if needs_password(&e.sentence()) {
                        format!(
                            "“{}” asks for a password, which can't be typed here yet.",
                            c.name
                        )
                    } else {
                        e.sentence()
                    }
                }),
            )
        })
    }
}

impl Page for Wifi {
    fn open(&mut self, cx: &Cx) -> Vec<Job> {
        self.next = Some(cx.now + REFRESH);
        self.status = None;
        self.refreshes = 0;
        self.load(true)
    }

    fn close(&mut self) {
        self.next = None;
        self.asking = None;
        self.focus = None;
        self.password.clear();
        self.other_pass.clear();
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        let Some(s) = &self.snap else {
            v.push(heading("Wi-Fi"));
            return v;
        };
        if let Some(b) = &self.busy {
            v.push(info_line(b));
        }
        if let Some(e) = self.status.as_ref().or(s.error.as_ref()) {
            v.push(error(e));
        }
        let Some(radio) = s.radio else {
            v.push(note("Networks can't be shown without NetworkManager."));
            return v;
        };
        if let Some(ssid) = &self.asking {
            v.push(ask(match (self.wrong, self.enterprise) {
                (true, _) => format!("That didn't work for “{ssid}”. Try again?"),
                (false, true) => format!("“{ssid}” needs a user name and password."),
                (false, false) => format!("“{ssid}” needs its password."),
            }));
            if self.enterprise {
                v.push(field(USER, "User name", &self.user));
            }
            v.push(
                field(PASSWORD, "Password", &self.password)
                    .password()
                    .hint("press Enter to join"),
            );
            v.push(buttons(&[(JOIN, "Join", true), (CANCEL, "Cancel", false)]));
        }
        v.push(switch(RADIO, "Wi-Fi", radio));
        if radio {
            v.push(heading("Networks nearby"));
            if s.nets.is_empty() {
                v.push(note("No networks found yet."));
            }
            for (i, n) in s.nets.iter().enumerate() {
                let mut detail = Vec::new();
                if n.connected {
                    detail.push("Connected");
                } else {
                    detail.push(if n.secure() { "Secured" } else { "Open" });
                }
                detail.push(signal_words(n.signal));
                let saved = self.saved(&n.ssid).is_some();
                let mut r = row(NET + i as Id, &n.ssid, detail.join(" · "))
                    .chosen(n.connected)
                    .clickable();
                if saved {
                    r = r.bead("list-remove", true);
                }
                v.push(r);
            }
            if self.other {
                v.push(field(OTHER_NAME, "Network name", &self.other_name));
                v.push(
                    field(OTHER_PASS, "Password", &self.other_pass)
                        .password()
                        .hint("leave empty if it has none"),
                );
                v.push(buttons(&[
                    (OTHER_JOIN, "Join", false),
                    (CANCEL, "Cancel", false),
                ]));
            } else {
                v.push(buttons(&[(OTHER, "Other network…", false)]));
            }
            let away = self.away();
            if !away.is_empty() {
                v.push(heading("Saved, not nearby"));
                for (i, c) in away.iter().enumerate() {
                    let name = s.ssids.get(&c.uuid).unwrap_or(&c.name);
                    v.push(row(SAVED + i as Id, name, "").bead("list-remove", true));
                }
            }
        }
        v.push(heading("Wired"));
        if s.wired.is_empty() {
            v.push(note("No wired network adapter is plugged in."));
        }
        for w in &s.wired {
            v.push(info(&w.device, wired_words(w)));
        }
        v.push(heading("VPN"));
        if self.vpns().is_empty() {
            v.push(note(
                "No VPNs yet. Add one from its .ovpn (OpenVPN) or .conf (WireGuard) file.",
            ));
        }
        for (i, c) in self.vpns().iter().enumerate() {
            let kind = if c.kind == "wireguard" {
                "WireGuard"
            } else {
                "VPN"
            };
            let state = if c.active { "On" } else { "Off" };
            v.push(
                row(VPN + i as Id, &c.name, format!("{kind} · {state}"))
                    .chosen(c.active)
                    .clickable()
                    .bead("list-remove", true),
            );
        }
        v.push(field(IMPORT, "Add a VPN from a file", &self.import).hint(".ovpn or .conf path"));
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        match ev {
            Event::Toggle(RADIO, on) => {
                let doing = if on {
                    "Turning Wi-Fi on…"
                } else {
                    "Turning Wi-Fi off…"
                };
                self.act(doing.into(), move |sys| {
                    let arg = if on { "on" } else { "off" };
                    Msg::Done(
                        sys.run("nmcli", &["radio", "wifi", arg])
                            .map(drop)
                            .map_err(|e| e.sentence()),
                    )
                })
            }
            Event::Click(id) if (NET..SAVED).contains(&id) => self.join((id - NET) as usize),
            Event::RowBead(id, 0) if (NET..SAVED).contains(&id) => {
                let ssid = match self.nets().get((id - NET) as usize) {
                    Some(n) => n.ssid.clone(),
                    None => return vec![],
                };
                match self.saved(&ssid).map(|c| c.uuid.clone()) {
                    Some(uuid) => self.forget(uuid, ssid),
                    None => vec![],
                }
            }
            Event::RowBead(id, 0) if (SAVED..VPN).contains(&id) => {
                let Some(c) = self.away().get((id - SAVED) as usize).map(|c| (*c).clone()) else {
                    return vec![];
                };
                let name = self
                    .snap
                    .as_ref()
                    .and_then(|s| s.ssids.get(&c.uuid).cloned())
                    .unwrap_or(c.name);
                self.forget(c.uuid, name)
            }
            Event::Click(id) if id >= VPN => self.vpn_switch((id - VPN) as usize),
            Event::RowBead(id, 0) if id >= VPN => {
                let Some(c) = self.vpns().get((id - VPN) as usize).map(|c| (*c).clone()) else {
                    return vec![];
                };
                self.forget(c.uuid, c.name)
            }
            Event::Edit(USER, t) => {
                self.user = t;
                vec![]
            }
            Event::Submit(USER, t) => {
                self.user = t;
                self.focus = Some(PASSWORD);
                vec![]
            }
            Event::Edit(PASSWORD, t) => {
                self.password = t;
                vec![]
            }
            Event::Submit(PASSWORD, t) => {
                self.password = t;
                self.join_with_password()
            }
            Event::Click(JOIN) => self.join_with_password(),
            Event::Click(CANCEL) => {
                self.asking = None;
                self.password.clear();
                self.other = false;
                self.other_pass.clear();
                vec![]
            }
            Event::Click(OTHER) => {
                self.other = true;
                self.asking = None;
                self.focus = Some(OTHER_NAME);
                vec![]
            }
            Event::Edit(OTHER_NAME, t) => {
                self.other_name = t;
                vec![]
            }
            Event::Edit(OTHER_PASS, t) => {
                self.other_pass = t;
                vec![]
            }
            Event::Submit(OTHER_NAME | OTHER_PASS, _) | Event::Click(OTHER_JOIN) => {
                self.join_other()
            }
            Event::Edit(IMPORT, t) => {
                self.import = t;
                vec![]
            }
            Event::Submit(IMPORT, t) => self.import(t),
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Loaded(snap) => {
                self.loading = false;
                self.snap = Some(*snap);
                vec![]
            }
            Msg::Done(r) => {
                self.busy = None;
                self.status = r.err();
                self.load(false)
            }
            Msg::Rejected(ssid) => {
                self.busy = None;
                self.ask(ssid, true);
                self.load(false)
            }
        }
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        if self.next.is_none() {
            return vec![];
        }
        self.next = Some(cx.now + REFRESH);
        if self.busy.is_some() {
            return vec![];
        }
        self.refreshes += 1;
        self.load(self.refreshes.is_multiple_of(RESCAN_EVERY))
    }

    fn wake_at(&self) -> Option<Instant> {
        self.next
    }

    fn take_focus(&mut self) -> Option<Id> {
        self.focus.take()
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Wi-Fi",
            "Wireless",
            "Network",
            "Ethernet",
            "Wired",
            "VPN",
            "WireGuard",
            "OpenVPN",
            "Hidden network",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
        ui::Tone,
    };

    const LIST: &str =
        "nmcli -t --escape yes -f IN-USE,SSID,SIGNAL,SECURITY device wifi list --rescan no";
    const CONNS: &str = "nmcli -t --escape yes -f NAME,UUID,TYPE,ACTIVE connection show";
    const DEVS: &str = "nmcli -t --escape yes -f DEVICE,TYPE,STATE,CONNECTION device";

    fn sys() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer("nmcli -t -f WIFI radio", "enabled\n")
            .answer("nmcli device wifi rescan", "")
            .answer(
                LIST,
                "*:Velocity Wi-Fi:57:WPA2\n\
                 :Velocity Wi-Fi:80:WPA2\n\
                 :Caf\\:e Libre:40:\n\
                 :Corp:90:WPA2 802.1X\n\
                 :Neighbour:20:WPA1 WPA2\n\
                 ::70:WPA2\n",
            )
            .answer(
                CONNS,
                "Velocity Wi-Fi:f856:802-11-wireless:yes\n\
                 Old Hotel:aa11:802-11-wireless:no\n\
                 lo:8e29:loopback:yes\n\
                 Work:bb22:vpn:no\n",
            )
            .answer(
                DEVS,
                "wld0:wifi:connected:Velocity Wi-Fi\nenp1:ethernet:unavailable:\nlo:loopback:connected (externally):lo\n",
            )
            .answer(
                "nmcli -t --escape yes -g 802-11-wireless.ssid connection show uuid f856",
                "Velocity Wi-Fi\n",
            )
            .answer(
                "nmcli -t --escape yes -g 802-11-wireless.ssid connection show uuid aa11",
                "Old Hotel\n",
            );
        sys
    }

    fn rows(v: &[Widget]) -> Vec<(String, String)> {
        v.iter()
            .filter_map(|w| match w {
                Widget::Row { text, detail, .. } => Some((text.clone(), detail.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn escaped_fields() {
        assert_eq!(fields(r"a\:b:c\\d:"), ["a:b", r"c\d", ""]);
        assert_eq!(fields("*:Velocity Wi-Fi:57:WPA2").len(), 4);
    }

    #[test]
    fn nets_merge_by_name_and_sort() {
        let n = parse_nets("*:A:30:WPA2\n:B:90:\n:A:60:WPA2\n:B:10:--\n");
        assert_eq!(n.len(), 2);
        assert_eq!(
            (n[0].ssid.as_str(), n[0].signal, n[0].connected),
            ("A", 60, true)
        );
        assert!(!n[1].secure());
    }

    #[test]
    fn shows_networks_wired_and_vpn() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], switch(RADIO, "Wi-Fi", true));
        let r = rows(&v);
        assert_eq!(
            r[0],
            ("Velocity Wi-Fi".into(), "Connected · Strong signal".into())
        );
        assert_eq!(r[1].0, "Corp");
        assert_eq!(r[2], ("Caf:e Libre".into(), "Open · Good signal".into()));
        assert!(r.iter().any(|(t, _)| t == "Old Hotel"), "saved, away");
        assert!(r.iter().any(|(t, d)| t == "Work" && d == "VPN · Off"));
        assert!(v.contains(&info("enp1", "Cable not plugged in")));
        assert!(sys.ran().contains(&"nmcli device wifi rescan".to_string()));
        // The saved name is only looked up once.
        let jobs = p.tick(&Cx {
            now: cx.now + REFRESH,
        });
        crate::page::settle(&mut p, jobs, &sys, &cx);
        let jobs = p.tick(&Cx {
            now: cx.now + REFRESH * 2,
        });
        crate::page::settle(&mut p, jobs, &sys, &cx);
        let lookups = sys.ran().iter().filter(|c| c.contains("-g 802")).count();
        assert_eq!(lookups, 2);
    }

    #[test]
    fn secured_network_asks_for_password_then_joins() {
        let sys = sys();
        sys.answer(
            "nmcli --wait 15 device wifi connect Neighbour password hunter22",
            "",
        );
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        let i = p.nets().iter().position(|n| n.ssid == "Neighbour").unwrap();
        send(&mut p, Event::Click(NET + i as Id), &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], ask("“Neighbour” needs its password."));
        assert!(matches!(&v[1], Widget::Field { password: true, .. }));
        send(&mut p, Event::Edit(PASSWORD, "hunter22".into()), &sys, &cx);
        send(
            &mut p,
            Event::Submit(PASSWORD, "hunter22".into()),
            &sys,
            &cx,
        );
        assert!(
            sys.ran().contains(
                &"nmcli --wait 15 device wifi connect Neighbour password hunter22".into()
            )
        );
        assert!(p.asking.is_none() && p.busy.is_none() && p.status.is_none());
    }

    #[test]
    fn asking_focuses_the_password() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        let i = p.nets().iter().position(|n| n.ssid == "Neighbour").unwrap();
        send(&mut p, Event::Click(NET + i as Id), &sys, &cx);
        assert_eq!(p.take_focus(), Some(PASSWORD));
        assert_eq!(p.take_focus(), None, "taken once");
        send(&mut p, Event::Click(OTHER), &sys, &cx);
        assert_eq!(p.take_focus(), Some(OTHER_NAME));
    }

    #[test]
    fn enterprise_asks_user_and_password_then_joins() {
        let sys = sys();
        let add = "nmcli connection add type wifi ifname * con-name Corp ssid Corp \
                   wifi-sec.key-mgmt wpa-eap 802-1x.eap peap 802-1x.phase2-auth mschapv2 \
                   802-1x.identity ana 802-1x.password s3cret";
        sys.answer(
            add,
            "Connection 'Corp' (c0ffee-1) successfully added.\n",
        )
        .answer("nmcli --wait 15 connection up uuid c0ffee-1", "");
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        let i = p.nets().iter().position(|n| n.ssid == "Corp").unwrap();
        send(&mut p, Event::Click(NET + i as Id), &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], ask("“Corp” needs a user name and password."));
        assert!(matches!(&v[1], Widget::Field { id: USER, .. }));
        assert_eq!(p.take_focus(), Some(USER));
        // Enter on the user name moves on to the password.
        send(&mut p, Event::Submit(USER, "ana".into()), &sys, &cx);
        assert_eq!(p.take_focus(), Some(PASSWORD));
        send(&mut p, Event::Submit(PASSWORD, "s3cret".into()), &sys, &cx);
        let ran = sys.ran();
        assert!(ran.contains(&add.to_string()), "{ran:?}");
        assert!(ran.contains(&"nmcli --wait 15 connection up uuid c0ffee-1".to_string()));
        assert!(p.asking.is_none() && p.status.is_none(), "{:?}", p.status);
    }

    #[test]
    fn added_uuid_reads_nmcli() {
        assert_eq!(
            added_uuid("Connection 'A (b)' (1-2-3) successfully added.").as_deref(),
            Some("1-2-3")
        );
        assert_eq!(added_uuid("nothing"), None);
    }

    #[test]
    fn wrong_password_asks_again() {
        let sys = sys();
        sys.refuse(
            "nmcli --wait 15 device wifi connect Neighbour password nope",
            "Error: Connection activation failed: Secrets were required, but not provided",
        );
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        p.ask("Neighbour".into(), false);
        send(&mut p, Event::Submit(PASSWORD, "nope".into()), &sys, &cx);
        let v = p.view(&cx);
        let Widget::Status { tone, text } = &v[0] else {
            panic!("{v:?}")
        };
        assert_eq!(*tone, Tone::NeedsYou);
        assert!(text.contains("didn't work"), "{text}");
    }

    #[test]
    fn forget_hidden_vpn_and_radio() {
        let sys = sys();
        sys.answer("nmcli connection delete uuid aa11", "")
            .answer(
                "nmcli --wait 15 device wifi connect Attic password pw hidden yes",
                "",
            )
            .answer("nmcli --wait 15 connection up uuid bb22", "")
            .answer(
                "nmcli connection import type openvpn file /fake/home/w.ovpn",
                "",
            )
            .answer("nmcli radio wifi off", "");
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::RowBead(SAVED, 0), &sys, &cx);
        send(&mut p, Event::Click(OTHER), &sys, &cx);
        send(&mut p, Event::Edit(OTHER_NAME, "Attic".into()), &sys, &cx);
        send(&mut p, Event::Edit(OTHER_PASS, "pw".into()), &sys, &cx);
        send(&mut p, Event::Click(OTHER_JOIN), &sys, &cx);
        send(&mut p, Event::Click(VPN), &sys, &cx);
        send(&mut p, Event::Submit(IMPORT, "~/w.ovpn".into()), &sys, &cx);
        send(&mut p, Event::Toggle(RADIO, false), &sys, &cx);
        let ran = sys.ran();
        for c in [
            "nmcli connection delete uuid aa11",
            "nmcli --wait 15 device wifi connect Attic password pw hidden yes",
            "nmcli --wait 15 connection up uuid bb22",
            "nmcli connection import type openvpn file /fake/home/w.ovpn",
            "nmcli radio wifi off",
        ] {
            assert!(ran.contains(&c.to_string()), "{c}");
        }
        assert!(p.status.is_none(), "{:?}", p.status);
        send(
            &mut p,
            Event::Submit(IMPORT, "/x/vpn.zip".into()),
            &sys,
            &cx,
        );
        assert!(p.status.as_deref().unwrap().contains(".ovpn"));
    }

    #[test]
    fn refreshes_only_while_open() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        assert_eq!(p.wake_at(), Some(cx.now + REFRESH));
        assert_eq!(
            p.tick(&Cx {
                now: cx.now + REFRESH
            })
            .len(),
            1
        );
        p.close();
        assert_eq!(p.wake_at(), None);
    }

    #[test]
    fn no_nmcli_says_so() {
        let sys = FakeSys::new();
        let cx = Cx::now();
        let mut p = Wifi::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert_eq!(v[0], error("nmcli isn't installed."));
    }
}
