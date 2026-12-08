//! The widget kit. A page describes itself as a list of [`Widget`]s
//! (pure data, rebuilt every frame); the scene lays them out down the
//! oval and draws them; clicks, drags and typing on them come back to the
//! page as [`Event`]s carrying the widget's [`Id`].
//!
//! Ids are the page's own business: any `u32` unique on that page. For a
//! list, add the row's index to a base (`LAYOUT + i`).

/// A widget's id, unique within its page.
pub type Id = u32;

#[derive(Debug, Clone, PartialEq)]
pub enum Widget {
    /// A small grey title over a group of controls.
    Heading(String),
    /// A plain grey sentence (wrapped).
    Note(String),
    /// What happened: a sentence that matters (an error, or a question
    /// waiting for an answer, which glows gold).
    Status { text: String, tone: Tone },
    /// A fact: label on the left, value on the right.
    Info { label: String, value: String },
    /// On/off: a bead that fills with water when on.
    Switch { id: Id, label: String, on: bool },
    /// A glass tube with a water level; drag or scroll it. `text` says the
    /// value in words ("400 ms").
    Slider {
        id: Id,
        label: String,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        text: String,
    },
    /// One of a few: a row of pills, the chosen one filled.
    Choice {
        id: Id,
        label: String,
        options: Vec<String>,
        chosen: Option<usize>,
    },
    /// A list row: a pill with a name, a grey detail and small action
    /// beads. `click`: the row itself can be clicked; `chosen`: marked as
    /// the current one.
    Row {
        id: Id,
        text: String,
        detail: String,
        chosen: bool,
        click: bool,
        beads: Vec<RowBead>,
    },
    /// A text field: a pill with a caret when focused. Enter sends
    /// [`Event::Submit`]; every key sends [`Event::Edit`].
    Field {
        id: Id,
        label: String,
        text: String,
        hint: String,
        password: bool,
    },
    /// One or more buttons side by side: dark pills.
    Buttons(Vec<Button>),
    /// Colours to pick from: small coloured beads.
    Swatches {
        id: Id,
        colours: Vec<[f32; 3]>,
        chosen: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Plain grey.
    Info,
    /// Something didn't work: dark, on a white pill.
    Error,
    /// Waiting on the person: glows gold.
    NeedsYou,
}

/// A small action bead at the end of a list row.
#[derive(Debug, Clone, PartialEq)]
pub struct RowBead {
    /// A system icon name, e.g. `list-remove`.
    pub icon: &'static str,
    /// Greyed out and not clickable when false.
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub id: Id,
    pub label: String,
    /// Glows gold: the thing to press now.
    pub glow: bool,
}

/// What the person did to a widget.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A switch was flipped to `on`.
    Toggle(Id, bool),
    /// A slider moved; `done` once the drag ends (or for each wheel step).
    /// Pages that write a file usually wait for `done`.
    Slide { id: Id, value: f64, done: bool },
    /// Option `n` of a choice was picked.
    Choose(Id, usize),
    /// A clickable row or a button.
    Click(Id),
    /// Action bead `n` of a row.
    RowBead(Id, usize),
    /// A field's text changed to this.
    Edit(Id, String),
    /// Enter in a field.
    Submit(Id, String),
    /// Colour `n` of a swatch row.
    Swatch(Id, usize),
}

impl Widget {
    /// The words a search can find this widget by.
    pub fn label(&self) -> Option<&str> {
        match self {
            Widget::Heading(t) => Some(t),
            Widget::Info { label, .. }
            | Widget::Switch { label, .. }
            | Widget::Slider { label, .. }
            | Widget::Choice { label, .. }
            | Widget::Field { label, .. } => Some(label),
            _ => None,
        }
        .filter(|l| !l.is_empty())
        .map(|l| l.as_str())
    }

    pub fn id(&self) -> Option<Id> {
        match self {
            Widget::Switch { id, .. }
            | Widget::Slider { id, .. }
            | Widget::Choice { id, .. }
            | Widget::Row { id, .. }
            | Widget::Field { id, .. }
            | Widget::Swatches { id, .. } => Some(*id),
            _ => None,
        }
    }
}

// Short builders, so a page's `view` reads like the page.

pub fn heading(text: impl Into<String>) -> Widget {
    Widget::Heading(text.into())
}

pub fn note(text: impl Into<String>) -> Widget {
    Widget::Note(text.into())
}

pub fn error(text: impl Into<String>) -> Widget {
    Widget::Status {
        text: text.into(),
        tone: Tone::Error,
    }
}

pub fn info_line(text: impl Into<String>) -> Widget {
    Widget::Status {
        text: text.into(),
        tone: Tone::Info,
    }
}

pub fn ask(text: impl Into<String>) -> Widget {
    Widget::Status {
        text: text.into(),
        tone: Tone::NeedsYou,
    }
}

pub fn info(label: impl Into<String>, value: impl Into<String>) -> Widget {
    Widget::Info {
        label: label.into(),
        value: value.into(),
    }
}

pub fn switch(id: Id, label: impl Into<String>, on: bool) -> Widget {
    Widget::Switch {
        id,
        label: label.into(),
        on,
    }
}

pub fn slider(
    id: Id,
    label: impl Into<String>,
    value: f64,
    (min, max, step): (f64, f64, f64),
    text: impl Into<String>,
) -> Widget {
    Widget::Slider {
        id,
        label: label.into(),
        value,
        min,
        max,
        step,
        text: text.into(),
    }
}

pub fn choice<S: Into<String>>(
    id: Id,
    label: impl Into<String>,
    options: impl IntoIterator<Item = S>,
    chosen: Option<usize>,
) -> Widget {
    Widget::Choice {
        id,
        label: label.into(),
        options: options.into_iter().map(Into::into).collect(),
        chosen,
    }
}

/// A plain list row (not clickable, no beads); chain [`RowExt`] to add.
pub fn row(id: Id, text: impl Into<String>, detail: impl Into<String>) -> Widget {
    Widget::Row {
        id,
        text: text.into(),
        detail: detail.into(),
        chosen: false,
        click: false,
        beads: Vec::new(),
    }
}

pub fn field(id: Id, label: impl Into<String>, text: impl Into<String>) -> Widget {
    Widget::Field {
        id,
        label: label.into(),
        text: text.into(),
        hint: String::new(),
        password: false,
    }
}

pub fn button(id: Id, label: impl Into<String>) -> Widget {
    Widget::Buttons(vec![Button {
        id,
        label: label.into(),
        glow: false,
    }])
}

pub fn buttons(list: &[(Id, &str, bool)]) -> Widget {
    Widget::Buttons(
        list.iter()
            .map(|&(id, label, glow)| Button {
                id,
                label: label.into(),
                glow,
            })
            .collect(),
    )
}

/// Builder tweaks for rows and fields.
pub trait RowExt {
    fn clickable(self) -> Self;
    fn chosen(self, on: bool) -> Self;
    fn bead(self, icon: &'static str, enabled: bool) -> Self;
    fn hint(self, hint: &str) -> Self;
    fn password(self) -> Self;
}

impl RowExt for Widget {
    fn clickable(mut self) -> Self {
        if let Widget::Row { click, .. } = &mut self {
            *click = true;
        }
        self
    }

    fn chosen(mut self, on: bool) -> Self {
        if let Widget::Row { chosen, .. } = &mut self {
            *chosen = on;
        }
        self
    }

    fn bead(mut self, icon: &'static str, enabled: bool) -> Self {
        if let Widget::Row { beads, .. } = &mut self {
            beads.push(RowBead { icon, enabled });
        }
        self
    }

    fn hint(mut self, h: &str) -> Self {
        if let Widget::Field { hint, .. } = &mut self {
            *hint = h.to_string();
        }
        self
    }

    fn password(mut self) -> Self {
        if let Widget::Field { password, .. } = &mut self {
            *password = true;
        }
        self
    }
}

/// `value` snapped to the slider's steps and kept in range.
pub fn snap(value: f64, min: f64, max: f64, step: f64) -> f64 {
    let v = if step > 0.0 {
        min + ((value - min) / step).round() * step
    } else {
        value
    };
    // Kill float dust (0.30000000000000004).
    (v.clamp(min, max) * 1e6).round() / 1e6
}

/// `#rrggbb` → RGB 0..1.
pub fn parse_colour(s: &str) -> Option<[f32; 3]> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let c = |i: usize| {
        u8::from_str_radix(&h[i..i + 2], 16)
            .ok()
            .map(|v| v as f32 / 255.0)
    };
    Some([c(0)?, c(2)?, c(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping() {
        assert_eq!(snap(0.3333, 0.0, 1.0, 0.1), 0.3);
        assert_eq!(snap(2.13, 1.0, 3.0, 0.25), 2.25);
        assert_eq!(snap(9.0, 1.0, 3.0, 0.25), 3.0);
        assert_eq!(snap(417.0, 150.0, 1000.0, 10.0), 420.0);
    }

    #[test]
    fn colours() {
        assert_eq!(parse_colour("#ff0000"), Some([1.0, 0.0, 0.0]));
        assert_eq!(parse_colour("ff0000"), None);
        assert_eq!(parse_colour("#ff00"), None);
    }

    #[test]
    fn builders() {
        let r = row(3, "US", "English")
            .clickable()
            .bead("list-remove", true);
        let Widget::Row { click, beads, .. } = &r else {
            panic!()
        };
        assert!(*click && beads.len() == 1);
        assert_eq!(switch(1, "Tap", true).label(), Some("Tap"));
        assert_eq!(r.id(), Some(3));
    }
}
