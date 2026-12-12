//! The Install drop, pure: what it shows for each answer from the helper,
//! what a click does, and the scene that draws it as one round drop.
//! The binary (`src/bin/safyre-install.rs`) only carries requests and
//! replies and puts the scene on screen.

use std::time::{Duration, Instant};

use super::{Disk, Progress, Reply, Request, helper::LOG_DIR};
use crate::{
    scene::{Area, FRAME, HOME_TITLE, Item, Oval, SMALL, Scene, TEXT, TITLE},
    state::Target,
    text::{fit, width, wrap},
};

// The drop's words (the plan's Global Constraints: exactly these).
pub const TITLE_TEXT: &str = "Install Safyre OS";
pub const WARNING: &str = "Everything on this disk will be erased.";
pub const INSTALL: &str = "Install";
pub const NO_DISK: &str = "No disk big enough to install Safyre";
pub const DONE: &str = "Safyre is installed.";
pub const RESTART: &str = "Restart";
pub const FAILED_UNTOUCHED: &str = "Install didn't finish. Nothing else was changed.";
pub const FAILED: &str = "Install didn't finish.";
pub const DETAILS: &str = "Details";
pub const TRY_AGAIN: &str = "Try again";

/// How often the drop asks how the install is going.
pub const POLL: Duration = Duration::from_millis(500);

// Button ids in the scene's targets; disk rows are `Target::Row(i)`.
const B_INSTALL: u32 = 1;
const B_RESTART: u32 = 2;
const B_DETAILS: u32 = 3;
const B_TRY_AGAIN: u32 = 4;

const DARK: f32 = 0.1;
const MID: f32 = 0.42;
const WHITE: f32 = 0.98;
const ROW_H: f32 = 40.0;
/// A ripple crosses the water's surface this often.
const RIPPLE: Duration = Duration::from_millis(1800);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Asked the helper; no answer yet (a password may be on screen).
    Waiting,
    Pick {
        disks: Vec<Disk>,
        chosen: Option<usize>,
    },
    NoDisk,
    Installing {
        percent: u8,
    },
    Done,
    Failed {
        wrote_disk: bool,
    },
}

/// What the binary should do after a click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Send(Request),
    /// Open the log folder in Files.
    OpenLogs,
}

#[derive(Debug, Clone)]
pub struct InstallDrop {
    pub phase: Phase,
    /// Something the helper said went wrong, shown small.
    pub note: Option<String>,
    /// Install here without a click, then restart (the CI hook).
    pub auto: Option<String>,
    /// The `auto` install has been started.
    auto_started: bool,
    /// The disk last picked, kept across a fresh list.
    picked: Option<String>,
    /// Restart was refused (the helper was still tidying up): ask again.
    restart_due: bool,
}

impl InstallDrop {
    pub fn new() -> InstallDrop {
        InstallDrop {
            phase: Phase::Waiting,
            note: None,
            auto: None,
            auto_started: false,
            picked: None,
            restart_due: false,
        }
    }

    /// What to ask at each poll.
    pub fn poll_request(&self) -> Request {
        if self.restart_due {
            Request::Restart
        } else {
            Request::Status
        }
    }

    /// The first thing to ask the helper: is an install already going?
    pub fn first(&self) -> Request {
        Request::Status
    }

    /// Keep asking for the status every [`POLL`].
    pub fn polling(&self) -> bool {
        matches!(self.phase, Phase::Installing { .. }) || self.restart_due
    }

    /// Take the helper's answer; what to ask it next, if anything.
    /// `auto_disk` picks the disk for the autoinstall hook from a list.
    pub fn reply(
        &mut self,
        r: Reply,
        auto_disk: impl Fn(&[Disk]) -> Option<String>,
    ) -> Option<Request> {
        match r {
            Reply::Idle => Some(Request::List),
            Reply::Disks(disks) => {
                if !self.auto_started
                    && let Some(d) = auto_disk(&disks)
                {
                    self.auto = Some(d.clone());
                    self.auto_started = true;
                    self.phase = Phase::Installing { percent: 0 };
                    return Some(Request::Start { disk: d });
                }
                self.phase = if disks.is_empty() {
                    Phase::NoDisk
                } else {
                    let chosen = self
                        .picked
                        .as_ref()
                        .and_then(|p| disks.iter().position(|d| &d.path == p))
                        .or((disks.len() == 1).then_some(0));
                    Phase::Pick { disks, chosen }
                };
                None
            }
            Reply::Started if matches!(self.phase, Phase::Done | Phase::Failed { .. }) => {
                self.restart_due = false;
                None
            }
            Reply::Started => {
                self.phase = Phase::Installing { percent: 0 };
                None
            }
            // Done, but the install is still being tidied up: Restart
            // again at the next poll.
            Reply::Busy if self.phase == Phase::Done => {
                self.restart_due = true;
                None
            }
            // Another drop's install is going: show it.
            Reply::Busy => {
                self.phase = Phase::Installing { percent: 0 };
                Some(Request::Status)
            }
            Reply::Status(Progress::Step { percent }) => {
                self.phase = Phase::Installing {
                    percent: percent.min(99),
                };
                None
            }
            Reply::Status(Progress::Done) => {
                let first = self.phase != Phase::Done;
                self.phase = Phase::Done;
                (first && self.auto.is_some()).then_some(Request::Restart)
            }
            Reply::Status(Progress::Failed { wrote_disk }) => {
                self.phase = Phase::Failed { wrote_disk };
                None
            }
            Reply::Error(text) => {
                self.note = Some(text);
                match self.phase {
                    Phase::Done | Phase::Failed { .. } => None,
                    // A start that didn't happen: look at the disks again.
                    _ => {
                        self.phase = Phase::Waiting;
                        Some(Request::List)
                    }
                }
            }
        }
    }

    /// The person clicked `target` in the last scene.
    pub fn click(&mut self, target: Target) -> Option<Action> {
        match (&mut self.phase, target) {
            (Phase::Pick { chosen, disks }, Target::Row(i)) if (i as usize) < disks.len() => {
                *chosen = Some(i as usize);
                self.picked = Some(disks[i as usize].path.clone());
                None
            }
            (
                Phase::Pick {
                    disks,
                    chosen: Some(i),
                },
                Target::Button(B_INSTALL),
            ) => {
                let disk = disks[*i].path.clone();
                self.picked = Some(disk.clone());
                self.note = None;
                self.phase = Phase::Installing { percent: 0 };
                Some(Action::Send(Request::Start { disk }))
            }
            (Phase::Done | Phase::Failed { wrote_disk: true }, Target::Button(B_RESTART)) => {
                Some(Action::Send(Request::Restart))
            }
            (Phase::Failed { .. }, Target::Button(B_DETAILS)) => Some(Action::OpenLogs),
            // Back to the disks (the helper refuses while one still runs).
            // Only when the disk was untouched: otherwise only a restart helps.
            (Phase::Failed { wrote_disk: false }, Target::Button(B_TRY_AGAIN)) => {
                self.note = None;
                self.phase = Phase::Waiting;
                Some(Action::Send(Request::List))
            }
            _ => None,
        }
    }

    pub fn scene(&self, w: f32, h: f32, now: Instant) -> Scene {
        let mut scene = Scene::default();
        let (cx, cy) = (w / 2.0, h / 2.0);
        let r = w.min(h) / 2.0 * FRAME;
        let frame = Oval {
            cx,
            cy,
            rx: r,
            ry: r,
        };
        scene.frame = Some(frame);
        let k = r / 200.0;
        let title_y = cy - 0.62 * r;

        // Installing: the drop fills with water as it goes, ripples
        // crossing its surface.
        let mut surface = f32::INFINITY;
        if let Phase::Installing { percent } = self.phase {
            let fill = (percent as f32 / 100.0).clamp(0.0, 1.0);
            // Clipped to the drop: the bead's shadow would show its square.
            scene.items.push(Item::Clip(Some(frame)));
            scene.items.push(Item::Switch {
                x: cx,
                y: cy,
                r,
                fill: fill.max(0.02),
                alpha: 1.0,
            });
            scene.items.push(Item::Clip(None));
            surface = cy + r * (1.0 - 2.0 * fill.max(0.02));
            let chord = frame.half_chord(surface - cy);
            let phase = (now_secs(now) / RIPPLE.as_secs_f32()).fract();
            if chord > 8.0 {
                let rx = chord * 0.15 + chord * 0.8 * phase;
                scene.items.push(Item::Ring {
                    cx,
                    cy: surface,
                    rx,
                    ry: rx * 0.12,
                    strength: 0.5 * (1.0 - phase),
                    alpha: 1.0 - phase,
                });
            }
            scene.animating = true;
        }
        // Text on the water is white, above it dark.
        let ink = |y: f32| if y > surface { WHITE } else { DARK };

        centred(
            &mut scene.items,
            cx,
            title_y,
            TITLE_TEXT,
            TITLE,
            ink(title_y),
        );

        match &self.phase {
            Phase::Waiting => {}
            Phase::NoDisk => centred(&mut scene.items, cx, cy, NO_DISK, TEXT, DARK),
            Phase::Pick { disks, chosen } => {
                let shown = disks.len().min(5);
                let row_w = (1.5 * r).min(340.0 * k.max(1.0));
                let top = cy - 0.12 * r - (shown as f32 - 1.0) * ROW_H / 2.0;
                let labels: Vec<String> = disks
                    .iter()
                    .take(shown)
                    .map(|d| fit(&d.label, TEXT, row_w - 50.0))
                    .collect();
                // One column: beads under each other, centred as a block.
                let block = labels.iter().map(|l| width(l, TEXT)).fold(0.0, f32::max) + 34.0;
                let x0 = cx - block / 2.0;
                for (i, label) in labels.into_iter().enumerate() {
                    let y = top + i as f32 * ROW_H;
                    let on = *chosen == Some(i);
                    scene.items.push(Item::Switch {
                        x: x0 + 11.0,
                        y,
                        r: 11.0,
                        fill: if on { 1.0 } else { 0.0 },
                        alpha: 1.0,
                    });
                    scene.items.push(Item::Text {
                        x: x0 + 34.0,
                        y,
                        text: label,
                        size: TEXT,
                        grey: DARK,
                        alpha: 1.0,
                    });
                    scene.targets.push((
                        rect(cx - row_w / 2.0, y - ROW_H / 2.0, row_w, ROW_H),
                        Target::Row(i as u32),
                        false,
                    ));
                }
                let wy = cy + 0.30 * r;
                centred(&mut scene.items, cx, wy, WARNING, TEXT, DARK);
                button(
                    &mut scene,
                    cx,
                    cy + 0.52 * r,
                    INSTALL,
                    B_INSTALL,
                    chosen.is_some(),
                );
            }
            Phase::Installing { percent } => {
                let s = format!("{percent}%");
                centred(&mut scene.items, cx, cy, &s, HOME_TITLE, ink(cy));
            }
            Phase::Done => {
                centred(&mut scene.items, cx, cy - 0.08 * r, DONE, TITLE - 2.0, DARK);
                button(&mut scene, cx, cy + 0.30 * r, RESTART, B_RESTART, true);
            }
            Phase::Failed { wrote_disk } => {
                let said = if *wrote_disk {
                    FAILED
                } else {
                    FAILED_UNTOUCHED
                };
                let lines = wrap(said, TEXT + 1.0, 1.4 * r);
                let y0 = cy - 0.30 * r - (lines.len() as f32 - 1.0) * 9.0;
                for (i, l) in lines.iter().enumerate() {
                    centred(
                        &mut scene.items,
                        cx,
                        y0 + i as f32 * 18.0,
                        l,
                        TEXT + 1.0,
                        DARK,
                    );
                }
                let ty = cy - 0.06 * r;
                if *wrote_disk {
                    button(&mut scene, cx, ty, RESTART, B_RESTART, true);
                } else {
                    button(&mut scene, cx, ty, TRY_AGAIN, B_TRY_AGAIN, true);
                }
                // The Details bead: opens the logs in Files.
                let by = ty + 62.0;
                scene.items.push(Item::Drop {
                    x: cx,
                    y: by,
                    w: 44.0,
                    h: 44.0,
                    glow: 0.0,
                    alpha: 1.0,
                });
                scene.items.push(Item::Icon {
                    x: cx,
                    y: by,
                    size: 18.0,
                    name: "folder-open",
                    grey: 0.2,
                    alpha: 1.0,
                });
                centred(&mut scene.items, cx, by + 36.0, DETAILS, TEXT, DARK);
                centred(
                    &mut scene.items,
                    cx,
                    by + 56.0,
                    &format!("{LOG_DIR}/"),
                    SMALL,
                    MID,
                );
                scene.targets.push((
                    rect(cx - 50.0, by - 26.0, 100.0, 92.0),
                    Target::Button(B_DETAILS),
                    false,
                ));
            }
        }

        if let Some(n) = &self.note {
            let y = cy + 0.74 * r;
            for (i, l) in wrap(n, SMALL, 1.1 * r).iter().take(2).enumerate() {
                centred(&mut scene.items, cx, y + i as f32 * 15.0, l, SMALL, ink(y));
            }
        }

        scene.items.push(Item::Ring {
            cx,
            cy,
            rx: r,
            ry: r,
            strength: 1.0,
            alpha: 1.0,
        });
        scene
    }
}

impl Default for InstallDrop {
    fn default() -> Self {
        InstallDrop::new()
    }
}

/// Seconds on a clock shared by every frame (for the ripple's phase).
fn now_secs(now: Instant) -> f32 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(|| now);
    now.saturating_duration_since(start).as_secs_f32()
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Area {
    Area::Rect { x, y, w, h }
}

fn centred(items: &mut Vec<Item>, cx: f32, y: f32, s: &str, size: f32, grey: f32) {
    if !s.is_empty() {
        items.push(Item::Text {
            x: cx - width(s, size) / 2.0,
            y,
            text: s.to_string(),
            size,
            grey,
            alpha: 1.0,
        });
    }
}

/// A dark pill button; dimmed and not clickable when `on` is false.
fn button(scene: &mut Scene, cx: f32, y: f32, label: &str, id: u32, on: bool) {
    let bw = width(label, TEXT) + 52.0;
    let alpha = if on { 1.0 } else { 0.35 };
    scene.items.push(Item::Pill {
        x: cx,
        y,
        w: bw,
        h: 36.0,
        tone: 1.0,
        glow: if on { 1.0 } else { 0.0 },
        focus: false,
        alpha,
    });
    centred(&mut scene.items, cx, y, label, TEXT, WHITE);
    if let Some(Item::Text { alpha: a, .. }) = scene.items.last_mut() {
        *a = alpha;
    }
    if on {
        scene.targets.push((
            rect(cx - bw / 2.0, y - 18.0, bw, 36.0),
            Target::Button(id),
            false,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::hit;

    fn disk(path: &str, label: &str) -> Disk {
        Disk {
            path: path.into(),
            label: label.into(),
            bytes: 64_000_000_000,
        }
    }

    fn texts(s: &Scene) -> Vec<String> {
        s.items
            .iter()
            .filter_map(|i| match i {
                Item::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn no_auto(_: &[Disk]) -> Option<String> {
        None
    }

    fn scene(d: &InstallDrop) -> Scene {
        d.scene(440.0, 440.0, Instant::now())
    }

    /// Where `target` can be clicked.
    fn spot(s: &Scene, target: Target) -> (f32, f32) {
        s.targets
            .iter()
            .find_map(|(a, t, _)| match (a, *t == target) {
                (Area::Rect { x, y, w, h }, true) => Some((x + w / 2.0, y + h / 2.0)),
                _ => None,
            })
            .expect("target on screen")
    }

    #[test]
    fn opening_asks_status_then_lists() {
        let mut d = InstallDrop::new();
        assert_eq!(d.first(), Request::Status);
        assert_eq!(d.reply(Reply::Idle, no_auto), Some(Request::List));
        assert_eq!(texts(&scene(&d)), [TITLE_TEXT]);
    }

    #[test]
    fn list_shows_disks_warning_and_install() {
        let mut d = InstallDrop::new();
        let disks = vec![
            disk("/dev/nvme0n1", "Samsung SSD 980 · 500 GB"),
            disk("/dev/vda", "QEMU disk · 64 GB"),
        ];
        d.reply(Reply::Disks(disks), no_auto);
        let s = scene(&d);
        assert_eq!(
            texts(&s),
            [
                TITLE_TEXT,
                "Samsung SSD 980 · 500 GB",
                "QEMU disk · 64 GB",
                WARNING,
                INSTALL
            ]
        );
        assert!(texts(&s).iter().all(|t| !t.contains("/dev")));
        // Nothing chosen: Install can't be pressed.
        assert!(!s.targets.iter().any(|t| t.1 == Target::Button(B_INSTALL)));
        let (x, y) = spot(&s, Target::Row(1));
        assert_eq!(d.click(hit(&s, x, y)), None);
        let s = scene(&d);
        let (x, y) = spot(&s, Target::Button(B_INSTALL));
        assert_eq!(
            d.click(hit(&s, x, y)),
            Some(Action::Send(Request::Start {
                disk: "/dev/vda".into()
            }))
        );
        assert_eq!(d.phase, Phase::Installing { percent: 0 });
        assert!(d.polling());
    }

    #[test]
    fn one_disk_is_preselected() {
        let mut d = InstallDrop::new();
        d.reply(
            Reply::Disks(vec![disk("/dev/vda", "QEMU disk · 64 GB")]),
            no_auto,
        );
        assert!(matches!(
            d.phase,
            Phase::Pick {
                chosen: Some(0),
                ..
            }
        ));
        let s = scene(&d);
        assert!(s.targets.iter().any(|t| t.1 == Target::Button(B_INSTALL)));
        assert!(
            s.items
                .iter()
                .any(|i| matches!(i, Item::Switch { fill, r, .. } if *fill == 1.0 && *r < 20.0))
        );
    }

    #[test]
    fn none_found_says_only_that() {
        let mut d = InstallDrop::new();
        d.reply(Reply::Disks(vec![]), no_auto);
        assert_eq!(texts(&scene(&d)), [TITLE_TEXT, NO_DISK]);
        assert!(scene(&d).targets.is_empty());
    }

    #[test]
    fn progress_fills_the_drop() {
        let mut d = InstallDrop::new();
        d.reply(Reply::Status(Progress::Step { percent: 40 }), no_auto);
        let s = scene(&d);
        assert_eq!(texts(&s), [TITLE_TEXT, "40%"]);
        assert!(
            s.items
                .iter()
                .any(|i| matches!(i, Item::Switch { fill, .. } if (*fill - 0.4).abs() < 1e-6))
        );
        assert!(s.animating);
        assert!(d.polling());
    }

    #[test]
    fn success_offers_restart() {
        let mut d = InstallDrop::new();
        d.reply(Reply::Status(Progress::Step { percent: 99 }), no_auto);
        assert_eq!(d.reply(Reply::Status(Progress::Done), no_auto), None);
        let s = scene(&d);
        assert_eq!(texts(&s), [TITLE_TEXT, DONE, RESTART]);
        assert!(!d.polling());
        let (x, y) = spot(&s, Target::Button(B_RESTART));
        assert_eq!(d.click(hit(&s, x, y)), Some(Action::Send(Request::Restart)));
        // Restart's answer leaves it as it is.
        d.reply(Reply::Started, no_auto);
        assert_eq!(d.phase, Phase::Done);
    }

    #[test]
    fn failure_words_depend_on_the_disk() {
        let mut d = InstallDrop::new();
        d.reply(
            Reply::Status(Progress::Failed { wrote_disk: false }),
            no_auto,
        );
        let s = scene(&d);
        let all = texts(&s).join(" ");
        assert!(all.contains("Install didn't finish."), "{all}");
        assert!(all.contains("Nothing else was changed."), "{all}");
        assert!(texts(&s).contains(&DETAILS.to_string()));
        assert!(texts(&s).contains(&"/tmp/safyre-install/".to_string()));
        let (x, y) = spot(&s, Target::Button(B_DETAILS));
        assert_eq!(d.click(hit(&s, x, y)), Some(Action::OpenLogs));

        d.reply(
            Reply::Status(Progress::Failed { wrote_disk: true }),
            no_auto,
        );
        let t = texts(&scene(&d));
        assert_eq!(t[1], FAILED);
        assert!(!t.join(" ").contains("Nothing else"));
    }

    #[test]
    fn failure_can_be_tried_again() {
        let mut d = InstallDrop::new();
        d.reply(
            Reply::Disks(vec![
                disk("/dev/vda", "A · 64 GB"),
                disk("/dev/vdb", "B · 64 GB"),
            ]),
            no_auto,
        );
        let s = scene(&d);
        let (x, y) = spot(&s, Target::Row(1));
        d.click(hit(&s, x, y));
        let s = scene(&d);
        let (x, y) = spot(&s, Target::Button(B_INSTALL));
        d.click(hit(&s, x, y));
        d.reply(
            Reply::Status(Progress::Failed { wrote_disk: false }),
            no_auto,
        );
        d.reply(Reply::Error("Something went wrong.".into()), no_auto);
        let s = scene(&d);
        assert!(texts(&s).contains(&TRY_AGAIN.to_string()));
        assert!(!texts(&s).contains(&RESTART.to_string()));
        let (x, y) = spot(&s, Target::Button(B_TRY_AGAIN));
        assert_eq!(d.click(hit(&s, x, y)), Some(Action::Send(Request::List)));
        assert_eq!(d.phase, Phase::Waiting);
        assert_eq!(d.note, None);
        d.reply(
            Reply::Disks(vec![
                disk("/dev/vda", "A · 64 GB"),
                disk("/dev/vdb", "B · 64 GB"),
            ]),
            no_auto,
        );
        assert!(
            matches!(
                d.phase,
                Phase::Pick {
                    chosen: Some(1),
                    ..
                }
            ),
            "{:?}",
            d.phase
        );
    }

    #[test]
    fn try_again_hidden_after_disk_written() {
        // A failed install that wrote to the disk can only be retried after
        // a restart (the crashed installer leaves mounts and state behind).
        let mut d = InstallDrop::new();
        d.reply(
            Reply::Status(Progress::Failed { wrote_disk: true }),
            no_auto,
        );
        let s = scene(&d);
        let t = texts(&s);
        assert!(!t.contains(&TRY_AGAIN.to_string()), "{t:?}");
        assert!(!s.targets.iter().any(|t| t.1 == Target::Button(B_TRY_AGAIN)));
        assert!(t.contains(&RESTART.to_string()), "{t:?}");
        assert!(t.contains(&DETAILS.to_string()));
        assert_eq!(d.click(Target::Button(B_TRY_AGAIN)), None);
        let (x, y) = spot(&s, Target::Button(B_RESTART));
        assert_eq!(d.click(hit(&s, x, y)), Some(Action::Send(Request::Restart)));
        // Restart's answer leaves it as it is.
        d.reply(Reply::Started, no_auto);
        assert_eq!(d.phase, Phase::Failed { wrote_disk: true });
        assert!(!d.polling());
    }

    #[test]
    fn reopened_during_an_install_shows_it() {
        let mut d = InstallDrop::new();
        assert_eq!(
            d.reply(Reply::Status(Progress::Step { percent: 63 }), no_auto),
            None
        );
        assert_eq!(d.phase, Phase::Installing { percent: 63 });
        // A start refused because one is going: follow that one.
        let mut d = InstallDrop::new();
        d.reply(
            Reply::Disks(vec![disk("/dev/vda", "QEMU disk · 64 GB")]),
            no_auto,
        );
        assert_eq!(d.reply(Reply::Busy, no_auto), Some(Request::Status));
        assert!(d.polling());
    }

    #[test]
    fn error_lists_again_and_keeps_the_pick() {
        let mut d = InstallDrop::new();
        let two = vec![disk("/dev/sda", "A · 64 GB"), disk("/dev/sdb", "B · 64 GB")];
        d.reply(Reply::Disks(two.clone()), no_auto);
        d.click(Target::Row(1));
        d.click(Target::Button(B_INSTALL));
        assert_eq!(
            d.reply(
                Reply::Error("That disk isn't there any more.".into()),
                no_auto
            ),
            Some(Request::List)
        );
        d.reply(Reply::Disks(two), no_auto);
        assert!(matches!(
            d.phase,
            Phase::Pick {
                chosen: Some(1),
                ..
            }
        ));
        assert!(texts(&scene(&d)).contains(&"That disk isn't there any more.".to_string()));
    }

    #[test]
    fn autoinstall_starts_and_restarts_without_a_click() {
        let mut d = InstallDrop::new();
        let pick = |d: &[Disk]| (d.len() == 1).then(|| d[0].path.clone());
        assert_eq!(
            d.reply(
                Reply::Disks(vec![disk("/dev/vda", "QEMU disk · 64 GB")]),
                pick
            ),
            Some(Request::Start {
                disk: "/dev/vda".into()
            })
        );
        assert_eq!(d.reply(Reply::Started, pick), None);
        assert_eq!(
            d.reply(Reply::Status(Progress::Done), pick),
            Some(Request::Restart)
        );
        assert_eq!(d.reply(Reply::Status(Progress::Done), pick), None);
    }

    #[test]
    fn restart_refused_while_finishing_is_asked_again() {
        let mut d = InstallDrop::new();
        let pick = |d: &[Disk]| (d.len() == 1).then(|| d[0].path.clone());
        d.reply(
            Reply::Disks(vec![disk("/dev/vda", "QEMU disk · 64 GB")]),
            pick,
        );
        assert_eq!(
            d.reply(Reply::Status(Progress::Done), pick),
            Some(Request::Restart)
        );
        // The helper is still tidying up: Busy. Ask again at the next poll.
        assert_eq!(d.reply(Reply::Busy, pick), None);
        assert_eq!(d.phase, Phase::Done);
        assert!(d.polling());
        assert_eq!(d.poll_request(), Request::Restart);
        assert_eq!(d.reply(Reply::Busy, pick), None);
        assert_eq!(d.poll_request(), Request::Restart);
        assert_eq!(d.reply(Reply::Started, pick), None);
        assert!(!d.polling());
        assert_eq!(d.phase, Phase::Done);

        // The same for a Restart click.
        let mut d = InstallDrop::new();
        d.reply(Reply::Status(Progress::Done), no_auto);
        assert_eq!(
            d.click(Target::Button(B_RESTART)),
            Some(Action::Send(Request::Restart))
        );
        d.reply(Reply::Busy, no_auto);
        assert!(d.polling());
        assert_eq!(d.poll_request(), Request::Restart);
    }
}
