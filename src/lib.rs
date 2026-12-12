//! Safyre Settings: every setting of a meniscus session, drawn as drops.
//!
//! `state` (pure, tested) → `scene` (items + click targets) → `render`
//! (GL, the only place `unsafe` is allowed). Pages live in `pages/`, one
//! module each, built from the widget kit in `ui`; anything that touches
//! the computer goes through `sys` on the `worker` thread.

pub mod app;
pub mod clock;
pub mod greeter;
pub mod install;
pub mod meniscus;
pub mod page;
pub mod pages;
pub mod polkit;
pub mod pty;
pub mod render;
pub mod scene;
pub mod settings;
pub mod single;
pub mod state;
pub mod sys;
pub mod text;
pub mod ui;
pub mod updates;
pub mod worker;
