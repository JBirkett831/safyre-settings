//! The pure waiting line of authentication requests: one is shown, the rest wait.

use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub cookie: String,
    pub message: String,
    pub user: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelEffect {
    CloseShown,
    DropWaiting,
    Unknown,
}

#[derive(Debug, Default)]
pub struct Queue {
    shown: Option<Request>,
    waiting: VecDeque<Request>,
}

impl Queue {
    /// True when the request should be shown right now.
    pub fn push(&mut self, req: Request) -> bool {
        if self.shown.is_none() {
            self.shown = Some(req);
            true
        } else {
            self.waiting.push_back(req);
            false
        }
    }

    /// After `CloseShown` the caller must call `finish()` to move on to the next request.
    pub fn cancel(&mut self, cookie: &str) -> CancelEffect {
        if self.shown.as_ref().is_some_and(|r| r.cookie == cookie) {
            return CancelEffect::CloseShown;
        }
        match self.waiting.iter().position(|r| r.cookie == cookie) {
            Some(i) => {
                self.waiting.remove(i);
                CancelEffect::DropWaiting
            }
            None => CancelEffect::Unknown,
        }
    }

    /// The shown request is over; returns the next one to show, if any.
    pub fn finish(&mut self) -> Option<Request> {
        self.shown = self.waiting.pop_front();
        self.shown.clone()
    }

    pub fn shown(&self) -> Option<&Request> {
        self.shown.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(c: &str) -> Request {
        Request {
            cookie: c.into(),
            message: "m".into(),
            user: "u".into(),
        }
    }

    #[test]
    fn second_request_waits_until_the_first_finishes() {
        let mut q = Queue::default();
        assert!(q.push(req("a")));
        assert!(!q.push(req("b")));
        assert_eq!(q.shown().unwrap().cookie, "a");
        assert_eq!(q.finish().unwrap().cookie, "b");
        assert!(q.finish().is_none());
    }

    #[test]
    fn cancelling_the_shown_one_closes_it_and_a_waiting_one_is_dropped() {
        let mut q = Queue::default();
        q.push(req("a"));
        q.push(req("b"));
        assert_eq!(q.cancel("b"), CancelEffect::DropWaiting);
        assert_eq!(q.cancel("a"), CancelEffect::CloseShown);
        assert_eq!(q.cancel("zz"), CancelEffect::Unknown);
        assert!(q.finish().is_none());
    }
}
