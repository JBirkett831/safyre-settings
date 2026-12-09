//! The password prompt: pure state (what was typed, how checking went)
//! and the scene that draws it as a round drop.

use std::time::{Duration, Instant};

use crate::{
    scene::{FRAME, Item, Oval, SMALL, Scene, TEXT, TITLE},
    text::{fit, width, wrap},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptState {
    Typing,
    Checking,
    Wrong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Backspace,
    Enter,
    Escape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Submit(String),
    Cancel,
}

pub struct Prompt {
    pub message: String,
    pub user: String,
    typed: String,
    pub state: PromptState,
    /// The last thing PAM said, kept until the person types or submits again.
    pub note: Option<String>,
    ripple_at: Option<Instant>,
}

/// How long the ring ripples after a wrong password.
const RIPPLE: Duration = Duration::from_millis(600);
const DARK: f32 = 0.1;
const MID: f32 = 0.42;
const FIELD_W: f32 = 220.0;
const FIELD_H: f32 = 40.0;
const DOT_R: f32 = 4.5;
const DOT_GAP: f32 = 14.0;
const LINE: f32 = 17.0;

/// Overwrite a secret's bytes with zeros, then leave it empty.
pub fn wipe(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

impl Prompt {
    pub fn new(message: &str, user: &str) -> Prompt {
        Prompt {
            message: message.to_string(),
            user: user.to_string(),
            // Room enough that typing never moves the secret around in memory.
            typed: String::with_capacity(256),
            state: PromptState::Typing,
            note: None,
            ripple_at: None,
        }
    }

    pub fn key(&mut self, k: Key) -> Action {
        if self.state == PromptState::Checking {
            // Only a way out: a check can hang on PAM.
            return if k == Key::Escape {
                Action::Cancel
            } else {
                Action::None
            };
        }
        match k {
            Key::Char(c) => {
                self.typed.push(c);
                self.state = PromptState::Typing;
                self.note = None;
                Action::None
            }
            Key::Backspace => {
                let n = self.typed.chars().count().saturating_sub(1);
                let mut shorter = String::with_capacity(self.typed.capacity());
                shorter.extend(self.typed.chars().take(n));
                wipe(&mut self.typed);
                self.typed = shorter;
                Action::None
            }
            Key::Enter if self.typed.is_empty() => Action::None,
            Key::Enter => {
                let password = self.typed.clone();
                wipe(&mut self.typed);
                self.typed.reserve(256);
                self.state = PromptState::Checking;
                self.note = None;
                Action::Submit(password)
            }
            Key::Escape => Action::Cancel,
        }
    }

    /// The password was wrong: ripple, say so (keeping any note from
    /// PAM, such as a locked account), and take typing again.
    pub fn wrong(&mut self, now: Instant) {
        self.state = PromptState::Wrong;
        self.ripple_at = Some(now);
    }

    /// Something PAM wants the person to read.
    pub fn note(&mut self, text: &str) {
        self.note = Some(text.to_string());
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
        let items = &mut scene.items;
        let k = r / 170.0;

        centred(items, cx, cy - 100.0 * k, "Password needed", TITLE, DARK);
        let mut lines = wrap(&self.message, TEXT, 250.0 * k);
        if lines.len() > 3 {
            let rest = lines.split_off(2).join(" ");
            lines.push(fit(&rest, TEXT, 250.0 * k));
        }
        let mut y = cy - 66.0 * k;
        for line in &lines {
            centred(items, cx, y, line, TEXT, DARK);
            y += LINE;
        }
        centred(items, cx, cy + 4.0 * k, &self.user, TEXT, MID);

        let fy = cy + 38.0 * k;
        let checking = self.state == PromptState::Checking;
        items.push(Item::Pill {
            x: cx,
            y: fy,
            w: FIELD_W,
            h: FIELD_H,
            tone: 0.0,
            glow: 0.0,
            focus: !checking,
            alpha: 1.0,
        });
        if checking {
            centred(items, cx, fy, "Checking…", TEXT, MID);
        } else {
            let max = ((FIELD_W - 30.0) / DOT_GAP) as usize;
            let n = self.typed.chars().count().min(max);
            let x0 = cx - (n.saturating_sub(1)) as f32 * DOT_GAP / 2.0;
            for i in 0..n {
                items.push(Item::Bead {
                    x: x0 + i as f32 * DOT_GAP,
                    y: fy,
                    r: DOT_R,
                    alpha: 1.0,
                });
            }
        }

        let mut below = fy + FIELD_H / 2.0 + 18.0;
        match (&self.state, &self.note) {
            (PromptState::Wrong, _) => {
                centred(items, cx, below, "Try again", TEXT, DARK);
                below += 18.0;
            }
            (PromptState::Typing, None) => centred(
                items,
                cx,
                below,
                "Enter to confirm, Esc to cancel",
                SMALL,
                MID,
            ),
            _ => {}
        }
        if let Some(t) = &self.note {
            for (i, line) in wrap(t, SMALL, 230.0 * k).iter().take(2).enumerate() {
                centred(items, cx, below + i as f32 * 15.0, line, SMALL, DARK);
            }
        }

        // A wrong password: a ring spreads from the field to the edge.
        if let Some(at) = self.ripple_at {
            let e = now.saturating_duration_since(at).as_secs_f32() / RIPPLE.as_secs_f32();
            if e < 1.0 {
                let (rx, ry) = (FIELD_W / 2.0, FIELD_H / 2.0);
                items.push(Item::Ring {
                    cx,
                    cy: fy + (cy - fy) * e,
                    rx: rx + (r - rx) * e,
                    ry: ry + (r - ry) * e,
                    strength: 1.0 - e,
                    alpha: 1.0 - e,
                });
                scene.animating = true;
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

impl Drop for Prompt {
    fn drop(&mut self) {
        wipe(&mut self.typed);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn count_beads(s: &Scene) -> usize {
        s.items
            .iter()
            .filter(|i| matches!(i, Item::Bead { .. }))
            .count()
    }

    fn scene_text(s: &Scene) -> String {
        s.items
            .iter()
            .filter_map(|i| match i {
                Item::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn typing_shows_beads_not_letters_and_enter_submits_then_clears() {
        let mut p = Prompt::new("Install Discord.rpm", "safyre");
        for c in "pä ss".chars() {
            assert_eq!(p.key(Key::Char(c)), Action::None);
        }
        let s = p.scene(360.0, 360.0, Instant::now());
        assert_eq!(count_beads(&s), 5);
        assert!(!scene_text(&s).contains("pä"));
        assert_eq!(p.key(Key::Enter), Action::Submit("pä ss".into()));
        assert_eq!(p.state, PromptState::Checking);
        assert_eq!(count_beads(&p.scene(360.0, 360.0, Instant::now())), 0);
    }

    #[test]
    fn empty_enter_does_nothing_and_escape_cancels() {
        let mut p = Prompt::new("m", "u");
        assert_eq!(p.key(Key::Enter), Action::None);
        assert_eq!(p.state, PromptState::Typing);
        assert_eq!(p.key(Key::Escape), Action::Cancel);
    }

    #[test]
    fn keys_are_ignored_while_checking() {
        let mut p = Prompt::new("m", "u");
        p.key(Key::Char('a'));
        p.key(Key::Enter);
        assert_eq!(p.key(Key::Char('b')), Action::None);
        assert_eq!(p.key(Key::Enter), Action::None);
        assert_eq!(count_beads(&p.scene(360.0, 360.0, Instant::now())), 0);
    }

    #[test]
    fn escape_cancels_a_check_that_hangs() {
        let mut p = Prompt::new("m", "u");
        p.key(Key::Char('a'));
        p.key(Key::Enter);
        assert_eq!(p.state, PromptState::Checking);
        assert_eq!(p.key(Key::Escape), Action::Cancel);
    }

    #[test]
    fn a_note_during_the_check_survives_the_wrong_password() {
        let mut p = Prompt::new("m", "u");
        p.key(Key::Char('x'));
        p.key(Key::Enter);
        p.note("Account locked");
        assert_eq!(
            p.state,
            PromptState::Checking,
            "a note doesn't end the check"
        );
        assert!(scene_text(&p.scene(360.0, 360.0, Instant::now())).contains("Account locked"));
        p.wrong(Instant::now());
        let t = scene_text(&p.scene(360.0, 360.0, Instant::now()));
        assert!(
            t.contains("Try again") && t.contains("Account locked"),
            "{t}"
        );
        // Typing again clears it; submitting again clears it too.
        p.key(Key::Char('y'));
        assert_eq!(p.note, None);
        p.note("Touch the key");
        p.key(Key::Enter);
        assert_eq!(p.note, None);
    }

    #[test]
    fn backspace_takes_one_bead_away() {
        let mut p = Prompt::new("m", "u");
        p.key(Key::Char('a'));
        p.key(Key::Char('é'));
        p.key(Key::Backspace);
        assert_eq!(count_beads(&p.scene(360.0, 360.0, Instant::now())), 1);
        assert_eq!(p.key(Key::Enter), Action::Submit("a".into()));
    }

    #[test]
    fn wrong_password_ripples_and_says_try_again() {
        let mut p = Prompt::new("m", "u");
        p.key(Key::Char('x'));
        p.key(Key::Enter);
        let now = Instant::now();
        p.wrong(now);
        assert_eq!(p.state, PromptState::Wrong);
        let s = p.scene(360.0, 360.0, now + Duration::from_millis(100));
        assert!(scene_text(&s).contains("Try again"));
        assert!(s.animating);
        assert!(
            !p.scene(360.0, 360.0, now + Duration::from_secs(1))
                .animating
        );
        // Typing again works and clears the complaint.
        assert_eq!(p.key(Key::Char('y')), Action::None);
        assert_eq!(p.state, PromptState::Typing);
    }

    #[test]
    fn notes_from_pam_are_shown() {
        let mut p = Prompt::new("m", "u");
        p.note("Your password has expired");
        assert!(scene_text(&p.scene(360.0, 360.0, Instant::now())).contains("expired"));
    }

    #[test]
    fn the_message_and_user_are_shown() {
        let p = Prompt::new("Install Discord.rpm", "safyre");
        let s = p.scene(360.0, 360.0, Instant::now());
        let t = scene_text(&s);
        assert!(t.contains("Install Discord.rpm"));
        assert!(t.contains("safyre"));
        let f = s.frame.unwrap();
        assert_eq!(f.rx, f.ry);
    }
}
