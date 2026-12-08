//! What to draw this frame, and what each spot on screen does when
//! clicked. Logical pixels, origin top left.
//!
//! Home: the page beads on a ring round "Settings" (or search results).
//! A page: its title and back bead at the top, its widgets in one column
//! that follows the oval (rows narrower near the top and bottom), scrolling,
//! fading out at the oval's edge.

use std::time::Instant;

use crate::{
    page::Cx,
    pages,
    state::{Screen, State, Target},
    text::{fit, width, wrap},
    ui::{Tone, Widget},
};

/// An oval, in logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oval {
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
}

impl Oval {
    /// Half the oval's width at `dy` from its centre (0 outside it).
    pub fn half_chord(&self, dy: f32) -> f32 {
        let t = dy / self.ry;
        if t.abs() >= 1.0 {
            0.0
        } else {
            self.rx * (1.0 - t * t).sqrt()
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        ((x - self.cx) / self.rx).powi(2) + ((y - self.cy) / self.ry).powi(2) <= 1.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// Items after this fade out at this oval's edge (None: not).
    Clip(Option<Oval>),
    Ring {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        strength: f32,
        alpha: f32,
    },
    /// A white water drop: centre and size.
    Drop {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        glow: f32,
        alpha: f32,
    },
    /// Dark glass: centre and radius.
    Bead { x: f32, y: f32, r: f32, alpha: f32 },
    /// A system icon `size` px square; symbolic ones drawn in `grey`.
    Icon {
        x: f32,
        y: f32,
        size: f32,
        name: &'static str,
        grey: f32,
        alpha: f32,
    },
    /// Text from `x` (left), its middle at `y`.
    Text {
        x: f32,
        y: f32,
        text: String,
        size: f32,
        grey: f32,
        alpha: f32,
    },
    /// A pill: `tone` 0 white, 0.5 water (chosen), 1 dark (a button).
    Pill {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        tone: f32,
        glow: f32,
        focus: bool,
        alpha: f32,
    },
    /// A glass bead holding water to `fill` (a switch).
    Switch {
        x: f32,
        y: f32,
        r: f32,
        fill: f32,
        alpha: f32,
    },
    /// A glass tube holding water to `fill` from the left (a slider).
    Tube {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        fill: f32,
        alpha: f32,
    },
    Swatch {
        x: f32,
        y: f32,
        r: f32,
        rgb: [f32; 3],
        chosen: bool,
        alpha: f32,
    },
    /// A solid bar (the caret): centre and size.
    Bar {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        grey: f32,
        alpha: f32,
    },
}

/// A clickable area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Area {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// The band within `width` of an oval's outline.
    Band {
        oval: Oval,
        width: f32,
    },
}

impl Area {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        match *self {
            Area::Rect { x, y, w, h } => px >= x && px <= x + w && py >= y && py <= y + h,
            Area::Band { oval: o, width } => {
                let (dx, dy) = (px - o.cx, py - o.cy);
                let r = ((dx / o.rx).powi(2) + (dy / o.ry).powi(2)).sqrt();
                if r < 1e-6 {
                    return false;
                }
                let dist = (dx * dx + dy * dy).sqrt();
                (dist * (1.0 - 1.0 / r)).abs() <= width
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub items: Vec<Item>,
    /// Topmost last; `true`: only where it's inside `clip`.
    pub targets: Vec<(Area, Target, bool)>,
    /// Something moves: keep drawing frames.
    pub animating: bool,
    /// The page's scrolling column fades out past this.
    pub clip: Option<Oval>,
    /// The window's oval.
    pub frame: Option<Oval>,
}

/// What's under (x, y).
pub fn hit(scene: &Scene, x: f32, y: f32) -> Target {
    if scene.frame.is_some_and(|f| !f.contains(x, y)) {
        return Target::Outside;
    }
    for (area, target, clipped) in scene.targets.iter().rev() {
        if *clipped && scene.clip.is_some_and(|c| !c.contains(x, y)) {
            continue;
        }
        if area.contains(x, y) {
            return *target;
        }
    }
    Target::Empty
}

/// The window's oval is shrunk by this, leaving room for meniscus's edge.
pub const FRAME: f32 = 0.94;
pub const HOME_TITLE: f32 = 26.0;
pub const TITLE: f32 = 20.0;
pub const TEXT: f32 = 13.0;
pub const SMALL: f32 = 11.5;
pub const BEAD_R: f32 = 25.0;
/// The column's widest and narrowest.
pub const MAX_W: f32 = 540.0;
pub const MIN_W: f32 = 240.0;
const GAP: f32 = 8.0;
const LINE: f32 = 17.0;
const PILL_H: f32 = 36.0;

const DARK: f32 = 0.1;
const MID: f32 = 0.42;

fn text(items: &mut Vec<Item>, x: f32, y: f32, s: &str, size: f32, grey: f32, alpha: f32) {
    if !s.is_empty() {
        items.push(Item::Text {
            x,
            y,
            text: s.to_string(),
            size,
            grey,
            alpha,
        });
    }
}

fn centred(items: &mut Vec<Item>, cx: f32, y: f32, s: &str, size: f32, grey: f32, alpha: f32) {
    text(items, cx - width(s, size) / 2.0, y, s, size, grey, alpha);
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Area {
    Area::Rect { x, y, w, h }
}

pub fn build(state: &mut State, w: f32, h: f32, now: Instant) -> Scene {
    let mut scene = Scene::default();
    let (cx, cy) = (w / 2.0, h / 2.0);
    let frame = Oval {
        cx,
        cy,
        rx: w / 2.0 * FRAME,
        ry: h / 2.0 * FRAME,
    };
    scene.frame = Some(frame);
    let e = state.zoom_progress(now);
    scene.animating = state.zoom.is_some() && e < 1.0;
    if !scene.animating {
        state.zoom = None;
    }
    match state.screen {
        Screen::Home => home(state, &mut scene, frame, e),
        Screen::Page(i) => page(state, &mut scene, frame, i, e, now),
    }
    scene
}

/// Where page `i`'s bead sits on the home ring.
pub fn bead_at(frame: Oval, i: usize) -> (f32, f32) {
    let n = pages::ALL.len() as f32;
    let t = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * i as f32 / n;
    (
        frame.cx + frame.rx * 0.76 * t.cos(),
        frame.cy - 10.0 + frame.ry * 0.70 * t.sin(),
    )
}

fn home(state: &mut State, scene: &mut Scene, frame: Oval, e: f32) {
    let (cx, cy) = (frame.cx, frame.cy);
    let items = &mut scene.items;
    // Coming back from a page: the ring settles in, the page's drop
    // shrinks back into its bead.
    let back = state.zoom.filter(|z| !z.inward);
    let (alpha, grow) = match back {
        Some(_) => (e, 1.15 - 0.15 * e),
        None => (1.0, 1.0),
    };

    if let Some(q) = state.search.clone() {
        let cxx = Cx::now();
        let hits = state.hits(&cxx);
        let wid = (frame.rx * 1.1).min(460.0);
        let top = cy - frame.ry * 0.62;
        items.push(Item::Pill {
            x: cx,
            y: top,
            w: wid,
            h: 40.0,
            tone: 0.0,
            glow: 0.0,
            focus: true,
            alpha,
        });
        items.push(Item::Icon {
            x: cx - wid / 2.0 + 22.0,
            y: top,
            size: 16.0,
            name: "edit-find",
            grey: MID,
            alpha,
        });
        let tx = cx - wid / 2.0 + 40.0;
        let shown = fit(&q, TEXT + 1.0, wid - 60.0);
        text(items, tx, top, &shown, TEXT + 1.0, DARK, alpha);
        items.push(Item::Bar {
            x: tx + width(&shown, TEXT + 1.0) + 2.0,
            y: top,
            w: 1.3,
            h: 18.0,
            grey: DARK,
            alpha,
        });
        if hits.is_empty() {
            centred(
                items,
                cx,
                top + 56.0,
                &format!("Nothing called “{}”.", q.trim()),
                TEXT,
                MID,
                alpha,
            );
        }
        let mut y = top + 54.0;
        for (n, hit) in hits.iter().enumerate() {
            let entry = &pages::ALL[hit.page];
            let ww = wid - 20.0;
            items.push(Item::Pill {
                x: cx,
                y,
                w: ww,
                h: PILL_H,
                tone: if n == state.pick { 0.5 } else { 0.0 },
                glow: 0.0,
                focus: false,
                alpha,
            });
            let x0 = cx - ww / 2.0;
            items.push(Item::Icon {
                x: x0 + 22.0,
                y,
                size: 17.0,
                name: entry.icon,
                grey: 0.25,
                alpha,
            });
            let (main, detail) = match &hit.label {
                Some(l) => (l.as_str(), entry.name),
                None => (entry.name, ""),
            };
            let dw = width(detail, SMALL);
            text(
                items,
                x0 + 42.0,
                y,
                &fit(main, TEXT, ww - dw - 70.0),
                TEXT,
                DARK,
                alpha,
            );
            text(items, x0 + ww - 16.0 - dw, y, detail, SMALL, MID, alpha);
            scene.targets.push((
                rect(x0, y - PILL_H / 2.0, ww, PILL_H),
                Target::Hit(n),
                false,
            ));
            y += PILL_H + 6.0;
        }
        return;
    }

    let title = state.clock.as_deref().unwrap_or("Settings");
    centred(items, cx, cy - 18.0, title, HOME_TITLE, 0.08, alpha);
    centred(items, cx, cy + 14.0, "Type to search", SMALL, 0.55, alpha);
    for (i, entry) in pages::ALL.iter().enumerate() {
        let (bx, by) = bead_at(frame, i);
        let (bx, by) = (cx + (bx - cx) * grow, cy + (by - cy) * grow);
        let r = BEAD_R;
        items.push(Item::Drop {
            x: bx,
            y: by,
            w: r * 2.0,
            h: r * 2.0,
            glow: 0.0,
            alpha,
        });
        items.push(Item::Icon {
            x: bx,
            y: by,
            size: r * 0.9,
            name: entry.icon,
            grey: 0.2,
            alpha,
        });
        let lines = wrap(entry.name, SMALL, 104.0);
        for (k, l) in lines.iter().enumerate() {
            centred(
                items,
                bx,
                by + r + 12.0 + k as f32 * 14.0,
                l,
                SMALL,
                0.18,
                alpha,
            );
        }
        let lh = lines.len() as f32 * 14.0;
        scene.targets.push((
            rect(bx - 52.0, by - r - 4.0, 104.0, r * 2.0 + lh + 12.0),
            Target::Page(i),
            false,
        ));
    }
    if let Some(z) = back {
        let (bx, by) = bead_at(frame, z.page);
        let k = e;
        items.push(Item::Drop {
            x: frame.cx + (bx - frame.cx) * k,
            y: frame.cy + (by - frame.cy) * k,
            w: frame.rx * 2.0 + (BEAD_R * 2.0 - frame.rx * 2.0) * k,
            h: frame.ry * 2.0 + (BEAD_R * 2.0 - frame.ry * 2.0) * k,
            glow: 0.0,
            alpha: 0.6 * (1.0 - k),
        });
    }
}

/// How tall a widget is at `w` wide.
fn height(wd: &Widget, w: f32) -> f32 {
    match wd {
        Widget::Heading(_) => 34.0,
        Widget::Note(t) => wrap(t, TEXT - 0.5, w - 12.0).len().max(1) as f32 * LINE + 6.0,
        Widget::Status { text, tone } => {
            let lines = wrap(text, TEXT, w - 36.0).len().max(1) as f32;
            match tone {
                Tone::Info => lines * LINE + 8.0,
                _ => lines * LINE + 22.0,
            }
        }
        Widget::Info { .. } => 28.0,
        Widget::Switch { .. } => 46.0,
        Widget::Slider { .. } => 62.0,
        Widget::Choice { options, .. } => 24.0 + pill_rows(options, w).len() as f32 * 38.0,
        Widget::Row { .. } => 44.0,
        Widget::Field { .. } => 46.0,
        Widget::Buttons(_) => 46.0,
        Widget::Swatches { .. } => 46.0,
    }
}

/// Choice pills broken into rows that fit `w`: (index, pill width).
fn pill_rows(options: &[String], w: f32) -> Vec<Vec<(usize, f32)>> {
    let mut rows: Vec<Vec<(usize, f32)>> = vec![vec![]];
    let mut used = 0.0;
    for (i, o) in options.iter().enumerate() {
        let pw = (width(o, TEXT - 0.5) + 30.0).min(w);
        let last = rows.last_mut().expect("one row");
        if !last.is_empty() && used + pw > w {
            rows.push(vec![(i, pw)]);
            used = pw + 8.0;
        } else {
            last.push((i, pw));
            used += pw + 8.0;
        }
    }
    rows
}

fn page(state: &mut State, scene: &mut Scene, frame: Oval, i: usize, e: f32, now: Instant) {
    let (cx, cy) = (frame.cx, frame.cy);
    let cxx = Cx { now };
    let inward = state.zoom.is_some_and(|z| z.inward);
    let alpha = if inward { 0.2 + 0.8 * e } else { 1.0 };

    // Zooming in: the bead's drop grows to fill the window and fades.
    if inward && e < 1.0 {
        let (bx, by) = bead_at(frame, i);
        let k = 1.0 - e;
        scene.items.push(Item::Drop {
            x: frame.cx + (bx - frame.cx) * k,
            y: frame.cy + (by - frame.cy) * k,
            w: frame.rx * 2.0 + (BEAD_R * 2.0 - frame.rx * 2.0) * k,
            h: frame.ry * 2.0 + (BEAD_R * 2.0 - frame.ry * 2.0) * k,
            glow: 0.0,
            alpha: 0.6 * k,
        });
    }

    // The outer ring: click it to go home.
    scene.items.push(Item::Ring {
        cx,
        cy,
        rx: frame.rx,
        ry: frame.ry,
        strength: 1.0,
        alpha,
    });
    scene.targets.push((
        Area::Band {
            oval: frame,
            width: 12.0,
        },
        Target::Ring,
        false,
    ));

    // Title and back bead.
    let name = pages::ALL[i].name;
    let ty = cy - frame.ry * 0.80;
    let tw = width(name, TITLE);
    text(
        &mut scene.items,
        cx - tw / 2.0 + 14.0,
        ty,
        name,
        TITLE,
        0.08,
        alpha,
    );
    let bx = cx - tw / 2.0 - 16.0;
    scene.items.push(Item::Drop {
        x: bx,
        y: ty,
        w: 28.0,
        h: 28.0,
        glow: 0.0,
        alpha,
    });
    scene.items.push(Item::Icon {
        x: bx,
        y: ty,
        size: 14.0,
        name: "go-previous",
        grey: 0.2,
        alpha,
    });
    scene
        .targets
        .push((rect(bx - 18.0, ty - 18.0, 36.0, 36.0), Target::Back, false));

    // The column.
    let top = ty + 22.0;
    let bottom = cy + frame.ry * 0.985;
    let co = Oval {
        cx,
        cy: (top + bottom) / 2.0,
        rx: frame.rx * 0.97,
        ry: (bottom - top) / 2.0,
    };
    scene.clip = Some(co);
    let start = top + co.ry * 0.16;
    let end = bottom - co.ry * 0.20;
    let view = state.view(&cxx);
    let mid_w = (2.0 * co.rx * 0.86 - 24.0).clamp(MIN_W, MAX_W);
    let heights: Vec<f32> = view.iter().map(|wd| height(wd, mid_w)).collect();
    let total: f32 = heights.iter().map(|h| h + GAP).sum();
    state.max_scroll = (total - (end - start)).max(0.0);
    if let Some(label) = state.seek.take() {
        let mut y = 0.0;
        for (wd, h) in view.iter().zip(&heights) {
            if wd.label() == Some(label.as_str()) {
                state.scroll = (y - (end - start) * 0.3).clamp(0.0, state.max_scroll);
                break;
            }
            y += h + GAP;
        }
    }
    state.scroll = state.scroll.clamp(0.0, state.max_scroll);

    scene.items.push(Item::Clip(Some(co)));
    let mut y = start - state.scroll;
    for wd in &view {
        let guess = height(wd, mid_w);
        let dy = (y - co.cy).abs().max((y + guess - co.cy).abs());
        let ww = (2.0 * co.half_chord(dy) * 0.86 - 24.0).clamp(MIN_W, MAX_W);
        let hh = height(wd, ww);
        if y + hh > co.cy - co.ry - 40.0 && y < co.cy + co.ry + 40.0 {
            widget(scene, state.focus, wd, cx - ww / 2.0, y, ww, hh, alpha);
        }
        y += hh + GAP;
    }
    scene.items.push(Item::Clip(None));
}

/// Draw one widget in the box at (x0, top), `w`×`h`.
#[allow(clippy::too_many_arguments)]
fn widget(
    scene: &mut Scene,
    focus: Option<u32>,
    wd: &Widget,
    x0: f32,
    top: f32,
    w: f32,
    h: f32,
    alpha: f32,
) {
    let items = &mut scene.items;
    let targets = &mut scene.targets;
    let cx = x0 + w / 2.0;
    let mid = top + h / 2.0;
    let pill = |items: &mut Vec<Item>, y: f32, ph: f32, tone: f32, glow: f32, focus: bool| {
        items.push(Item::Pill {
            x: cx,
            y,
            w,
            h: ph,
            tone,
            glow,
            focus,
            alpha,
        });
    };
    match wd {
        Widget::Heading(t) => {
            text(items, x0 + 6.0, top + h - 10.0, t, SMALL, MID, alpha);
        }
        Widget::Note(t) => {
            for (k, l) in wrap(t, TEXT - 0.5, w - 12.0).iter().enumerate() {
                text(
                    items,
                    x0 + 6.0,
                    top + 11.0 + k as f32 * LINE,
                    l,
                    TEXT - 0.5,
                    MID,
                    alpha,
                );
            }
        }
        Widget::Status { text: t, tone } => {
            let lines = wrap(t, TEXT, w - 36.0);
            let (pad, grey) = match tone {
                Tone::Info => (6.0, 0.25),
                _ => {
                    let glow = if *tone == Tone::NeedsYou { 1.0 } else { 0.0 };
                    pill(items, mid, h - 4.0, 0.0, glow, false);
                    (18.0, DARK)
                }
            };
            let ty = mid - (lines.len() as f32 - 1.0) * LINE / 2.0;
            for (k, l) in lines.iter().enumerate() {
                text(items, x0 + pad, ty + k as f32 * LINE, l, TEXT, grey, alpha);
            }
        }
        Widget::Info { label, value } => {
            let lw = width(label, TEXT - 0.5);
            text(items, x0 + 6.0, mid, label, TEXT - 0.5, MID, alpha);
            let v = fit(value, TEXT - 0.5, w - lw - 30.0);
            let vw = width(&v, TEXT - 0.5);
            text(items, x0 + w - 6.0 - vw, mid, &v, TEXT - 0.5, DARK, alpha);
        }
        Widget::Switch { id, label, on } => {
            pill(items, mid, PILL_H + 2.0, 0.0, 0.0, false);
            text(
                items,
                x0 + 18.0,
                mid,
                &fit(label, TEXT, w - 70.0),
                TEXT,
                DARK,
                alpha,
            );
            items.push(Item::Switch {
                x: x0 + w - 24.0,
                y: mid,
                r: 12.0,
                fill: if *on { 1.0 } else { 0.0 },
                alpha,
            });
            targets.push((
                rect(x0, mid - PILL_H / 2.0, w, PILL_H),
                crate::state::Target::Toggle(*id, !on),
                true,
            ));
        }
        Widget::Slider {
            id,
            label,
            value,
            min,
            max,
            text: said,
            ..
        } => {
            let ly = top + 12.0;
            let sw = width(said, SMALL);
            text(
                items,
                x0 + 6.0,
                ly,
                &fit(label, TEXT, w - sw - 24.0),
                TEXT,
                DARK,
                alpha,
            );
            text(items, x0 + w - 6.0 - sw, ly, said, SMALL, MID, alpha);
            let fill = if max > min {
                ((value - min) / (max - min)).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let (tx0, tw, ty) = (x0 + 10.0, w - 20.0, top + 40.0);
            items.push(Item::Tube {
                x: tx0 + tw / 2.0,
                y: ty,
                w: tw,
                h: 16.0,
                fill,
                alpha,
            });
            // A small drop marks the level: grab it.
            items.push(Item::Drop {
                x: tx0 + 8.0 + (tw - 16.0) * fill,
                y: ty,
                w: 20.0,
                h: 20.0,
                glow: 0.0,
                alpha,
            });
            targets.push((
                rect(x0, ty - 16.0, w, 32.0),
                crate::state::Target::Tube {
                    id: *id,
                    x0: tx0 + 8.0,
                    w: tw - 16.0,
                },
                true,
            ));
        }
        Widget::Choice {
            id,
            label,
            options,
            chosen,
        } => {
            text(items, x0 + 6.0, top + 10.0, label, SMALL, MID, alpha);
            let mut y = top + 24.0 + 17.0;
            for row in pill_rows(options, w) {
                let mut x = x0;
                for (n, pw) in row {
                    let on = *chosen == Some(n);
                    items.push(Item::Pill {
                        x: x + pw / 2.0,
                        y,
                        w: pw,
                        h: 30.0,
                        tone: if on { 0.5 } else { 0.0 },
                        glow: 0.0,
                        focus: false,
                        alpha,
                    });
                    let t = fit(&options[n], TEXT - 0.5, pw - 20.0);
                    let tw = width(&t, TEXT - 0.5);
                    text(items, x + (pw - tw) / 2.0, y, &t, TEXT - 0.5, DARK, alpha);
                    targets.push((
                        rect(x, y - 15.0, pw, 30.0),
                        crate::state::Target::Choice(*id, n),
                        true,
                    ));
                    x += pw + 8.0;
                }
                y += 38.0;
            }
        }
        Widget::Row {
            id,
            text: t,
            detail,
            chosen,
            click,
            beads,
        } => {
            pill(
                items,
                mid,
                PILL_H + 2.0,
                if *chosen { 0.5 } else { 0.0 },
                0.0,
                false,
            );
            if *click {
                targets.push((
                    rect(x0, mid - PILL_H / 2.0, w, PILL_H),
                    crate::state::Target::Row(*id),
                    true,
                ));
            }
            let beads_w = beads.len() as f32 * 28.0;
            let dw = width(detail, SMALL).min(w * 0.4);
            let main = fit(t, TEXT, w - beads_w - dw - 48.0);
            text(items, x0 + 18.0, mid, &main, TEXT, DARK, alpha);
            let d = fit(detail, SMALL, w * 0.4);
            text(
                items,
                x0 + w - 18.0 - beads_w - width(&d, SMALL),
                mid,
                &d,
                SMALL,
                MID,
                alpha,
            );
            for (n, b) in beads.iter().enumerate() {
                let bx = x0 + w - 22.0 - (beads.len() - 1 - n) as f32 * 28.0;
                let a = if b.enabled { alpha } else { alpha * 0.3 };
                items.push(Item::Drop {
                    x: bx,
                    y: mid,
                    w: 22.0,
                    h: 22.0,
                    glow: 0.0,
                    alpha: a,
                });
                items.push(Item::Icon {
                    x: bx,
                    y: mid,
                    size: 12.0,
                    name: b.icon,
                    grey: 0.2,
                    alpha: a,
                });
                if b.enabled {
                    targets.push((
                        rect(bx - 13.0, mid - 13.0, 26.0, 26.0),
                        crate::state::Target::RowBead(*id, n),
                        true,
                    ));
                }
            }
        }
        Widget::Field {
            id,
            label,
            text: t,
            hint,
            password,
        } => {
            let focused = focus == Some(*id);
            pill(items, mid, PILL_H + 2.0, 0.0, 0.0, focused);
            let lw = if label.is_empty() {
                0.0
            } else {
                width(label, SMALL) + 14.0
            };
            text(items, x0 + 18.0, mid, label, SMALL, MID, alpha);
            let tx = x0 + 18.0 + lw;
            let shown = if *password {
                "•".repeat(t.chars().count())
            } else {
                t.clone()
            };
            let room = w - lw - 40.0;
            // Too long: show its end, where the caret is.
            let mut s = shown.clone();
            while width(&s, TEXT) > room && !s.is_empty() {
                s.remove(0);
            }
            if s.is_empty() && !focused {
                text(items, tx, mid, &fit(hint, TEXT, room), TEXT, 0.62, alpha);
            } else {
                text(items, tx, mid, &s, TEXT, DARK, alpha);
            }
            if focused {
                items.push(Item::Bar {
                    x: tx + width(&s, TEXT) + 1.5,
                    y: mid,
                    w: 1.3,
                    h: 17.0,
                    grey: DARK,
                    alpha,
                });
            }
            targets.push((
                rect(x0, mid - PILL_H / 2.0, w, PILL_H),
                crate::state::Target::Field(*id),
                true,
            ));
        }
        Widget::Buttons(list) => {
            let ws: Vec<f32> = list.iter().map(|b| width(&b.label, TEXT) + 44.0).collect();
            let total = ws.iter().sum::<f32>() + 12.0 * (list.len().max(1) - 1) as f32;
            let mut x = cx - total / 2.0;
            for (b, bw) in list.iter().zip(ws) {
                items.push(Item::Pill {
                    x: x + bw / 2.0,
                    y: mid,
                    w: bw,
                    h: 34.0,
                    tone: 1.0,
                    glow: if b.glow { 1.0 } else { 0.0 },
                    focus: false,
                    alpha,
                });
                text(items, x + 22.0, mid, &b.label, TEXT, 0.98, alpha);
                targets.push((
                    rect(x, mid - 17.0, bw, 34.0),
                    crate::state::Target::Button(b.id),
                    true,
                ));
                x += bw + 12.0;
            }
        }
        Widget::Swatches {
            id,
            colours,
            chosen,
        } => {
            let n = colours.len() as f32;
            let pitch = 40.0;
            let mut x = cx - (n - 1.0) * pitch / 2.0;
            for (k, c) in colours.iter().enumerate() {
                items.push(Item::Swatch {
                    x,
                    y: mid,
                    r: 14.0,
                    rgb: *c,
                    chosen: *chosen == Some(k),
                    alpha,
                });
                targets.push((
                    rect(x - 18.0, mid - 18.0, 36.0, 36.0),
                    crate::state::Target::Swatch(*id, k),
                    true,
                ));
                x += pitch;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(state: &mut State) -> Scene {
        build(state, 900.0, 700.0, Instant::now())
    }

    #[test]
    fn home_has_every_page_bead_clickable() {
        let mut s = State::default();
        let scene = built(&mut s);
        let frame = scene.frame.unwrap();
        for i in 0..pages::ALL.len() {
            let (x, y) = bead_at(frame, i);
            assert_eq!(hit(&scene, x, y), Target::Page(i), "bead {i}");
        }
        assert_eq!(hit(&scene, 2.0, 2.0), Target::Outside);
    }

    fn has_text(scene: &Scene, want: &str) -> bool {
        scene
            .items
            .iter()
            .any(|i| matches!(i, Item::Text { text, .. } if text == want))
    }

    #[test]
    fn home_title_is_the_time_or_settings() {
        let mut s = State::default();
        s.clock = Some("3:42 PM".into());
        let scene = built(&mut s);
        assert!(has_text(&scene, "3:42 PM"));
        assert!(!has_text(&scene, "Settings"));
        assert!(has_text(&scene, "Type to search"));
        s.clock = None;
        assert!(has_text(&built(&mut s), "Settings"));
    }

    struct Many;
    impl crate::page::Page for Many {
        fn view(&self, _cx: &Cx) -> Vec<Widget> {
            (0..30)
                .map(|i| crate::ui::switch(i, format!("Thing {i}"), i % 2 == 0))
                .collect()
        }
    }

    #[test]
    fn rows_follow_the_oval_and_scroll() {
        let now = Instant::now();
        let mut pages: Vec<Box<dyn crate::page::Page>> =
            pages::ALL.iter().map(|e| (e.make)()).collect();
        pages[0] = Box::new(Many);
        let mut s = State::new(pages);
        s.open(0, now);
        s.zoom = None;
        let scene = built(&mut s);
        let widths: Vec<(f32, f32)> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Pill { y, w, .. } => Some((*y, *w)),
                _ => None,
            })
            .collect();
        let near_top = widths.first().unwrap().1;
        let widest = widths.iter().map(|p| p.1).fold(0.0, f32::max);
        assert!(near_top < widest, "{widths:?}");
        assert!(s.max_scroll > 0.0);
        // A switch in the middle is clickable; one far below is not drawn.
        let (y, _) = widths[widths.len() / 2];
        assert!(matches!(hit(&scene, 450.0, y), Target::Toggle(_, _)));
        assert!(widths.len() < 30);
        // Scrolled to the end, the last one shows.
        s.wheel(Target::Empty, 1e5, now);
        let scene = built(&mut s);
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Text { text, .. } if text == "Thing 29"))
        );
    }

    #[test]
    fn pills_wrap() {
        let opts: Vec<String> = (0..9).map(|i| format!("{}0 %", i + 10)).collect();
        let rows = pill_rows(&opts, 300.0);
        assert!(rows.len() > 1);
        assert_eq!(rows.iter().map(Vec::len).sum::<usize>(), 9);
    }

    #[test]
    fn ring_band_goes_home() {
        let mut s = State::default();
        s.open(3, Instant::now());
        let scene = built(&mut s);
        let f = scene.frame.unwrap();
        assert_eq!(hit(&scene, f.cx + f.rx - 2.0, f.cy), Target::Ring);
    }

    #[test]
    fn search_results_replace_the_ring() {
        let now = Instant::now();
        let mut s = State::default();
        s.type_text("key", now);
        let scene = built(&mut s);
        assert!(scene.targets.iter().any(|t| t.1 == Target::Hit(0)));
        assert!(!scene.targets.iter().any(|t| matches!(t.1, Target::Page(_))));
    }
}
