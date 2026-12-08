//! The [`Page`] trait every settings page implements, and [`Job`]: work a
//! page hands to the worker thread (running a command, editing the
//! settings file). A job gets a `&dyn Sys` and returns any value; that value
//! comes back to the same page's [`Page::on_reply`], where the page
//! downcasts it to its own message type.
//!
//! ```ignore
//! enum Msg { Loaded(Result<bool, String>) }
//!
//! fn open(&mut self, _: &Cx) -> Vec<Job> {
//!     vec![Job::new(|sys| Msg::Loaded(settings::load(sys).map(|s| ...)))]
//! }
//! fn on_reply(&mut self, reply: Reply, _: &Cx) -> Vec<Job> {
//!     let Ok(msg) = reply.downcast::<Msg>() else { return vec![] };
//!     match *msg { Msg::Loaded(r) => ... }
//!     vec![]
//! }
//! ```

use std::{any::Any, time::Instant};

use crate::{
    sys::Sys,
    ui::{Event, Widget},
};

/// What a job sends back: the page's own message, boxed.
pub type Reply = Box<dyn Any + Send>;

/// Work for the worker thread. Jobs run one at a time, in order, so two
/// edits of the settings file never race.
pub struct Job(Box<Work>);

type Work = dyn FnOnce(&dyn Sys) -> Reply + Send;

impl Job {
    pub fn new<M: Any + Send>(f: impl FnOnce(&dyn Sys) -> M + Send + 'static) -> Job {
        Job(Box::new(move |sys| Box::new(f(sys)) as Reply))
    }

    pub fn run(self, sys: &dyn Sys) -> Reply {
        (self.0)(sys)
    }
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Job")
    }
}

/// What a page may know about the world when called.
#[derive(Debug, Clone, Copy)]
pub struct Cx {
    pub now: Instant,
}

impl Cx {
    pub fn now() -> Cx {
        Cx {
            now: Instant::now(),
        }
    }
}

/// One settings page. Everything but `view` has a do-nothing default.
pub trait Page {
    /// The page was opened (each time): load what it shows.
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        Vec::new()
    }

    /// The page was left (home, or another page opened): stop refreshing.
    fn close(&mut self) {}

    /// What the page shows now, top to bottom.
    fn view(&self, cx: &Cx) -> Vec<Widget>;

    /// The person did something to one of this page's widgets.
    fn on_event(&mut self, _ev: Event, _cx: &Cx) -> Vec<Job> {
        Vec::new()
    }

    /// One of this page's jobs finished.
    fn on_reply(&mut self, _reply: Reply, _cx: &Cx) -> Vec<Job> {
        Vec::new()
    }

    /// Time passed (called for every page, open or not, at least as
    /// often as [`Page::wake_at`] asks).
    fn tick(&mut self, _cx: &Cx) -> Vec<Job> {
        Vec::new()
    }

    /// When this page next needs a [`Page::tick`] (a countdown).
    fn wake_at(&self) -> Option<Instant> {
        None
    }

    /// A field this page wants typed into now (it just asked for
    /// something); asked once after each event and reply.
    fn take_focus(&mut self) -> Option<crate::ui::Id> {
        None
    }

    /// Extra words search should find this page by (its widget labels are
    /// searched too, but only once it has loaded).
    fn words(&self) -> &'static [&'static str] {
        &[]
    }
}

/// Run `jobs` right here against `sys`, feeding each reply back to `page`,
/// until no jobs are left. For tests (with a `FakeSys`).
pub fn settle(page: &mut dyn Page, jobs: Vec<Job>, sys: &dyn Sys, cx: &Cx) {
    let mut queue: std::collections::VecDeque<Job> = jobs.into();
    let mut rounds = 0;
    while let Some(job) = queue.pop_front() {
        rounds += 1;
        assert!(rounds < 1000, "jobs keep making jobs");
        let reply = job.run(sys);
        queue.extend(page.on_reply(reply, cx));
    }
}

/// `open` then `settle`: the page as the person first sees it.
pub fn opened(page: &mut dyn Page, sys: &dyn Sys, cx: &Cx) {
    let jobs = page.open(cx);
    settle(page, jobs, sys, cx);
}

/// Send `ev` and settle its jobs.
pub fn send(page: &mut dyn Page, ev: Event, sys: &dyn Sys, cx: &Cx) {
    let jobs = page.on_event(ev, cx);
    settle(page, jobs, sys, cx);
}
