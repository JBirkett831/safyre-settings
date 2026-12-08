//! One thread that runs pages' jobs, in order, and hands back what they
//! said. The event loop is woken for each answer.

use std::sync::mpsc::{self, Receiver, Sender};

use crate::{
    page::{Job, Reply},
    sys::Sys,
};

pub struct Worker {
    jobs: Sender<(usize, Job)>,
    replies: Receiver<(usize, Reply)>,
}

impl Worker {
    /// Start the thread; `wake` is called after each job.
    pub fn start(sys: Box<dyn Sys>, wake: impl Fn() + Send + 'static) -> Worker {
        let (jobs, inbox) = mpsc::channel::<(usize, Job)>();
        let (outbox, replies) = mpsc::channel();
        std::thread::Builder::new()
            .name("settings-worker".into())
            .spawn(move || {
                for (page, job) in inbox {
                    let reply = job.run(sys.as_ref());
                    if outbox.send((page, reply)).is_err() {
                        break;
                    }
                    wake();
                }
            })
            .expect("can start a thread");
        Worker { jobs, replies }
    }

    pub fn send(&self, jobs: Vec<(usize, Job)>) {
        for j in jobs {
            let _ = self.jobs.send(j);
        }
    }

    pub fn try_recv(&self) -> Option<(usize, Reply)> {
        self.replies.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    #[test]
    fn runs_jobs_in_order_and_wakes() {
        let (tx, rx) = mpsc::channel();
        let w = Worker::start(Box::new(FakeSys::new()), move || {
            let _ = tx.send(());
        });
        w.send(vec![
            (1, Job::new(|_| 10u32)),
            (2, Job::new(|sys| sys.run("x", &[]).is_err())),
        ]);
        rx.recv().unwrap();
        rx.recv().unwrap();
        let (p, r) = w.try_recv().unwrap();
        assert_eq!((p, *r.downcast::<u32>().unwrap()), (1, 10));
        let (p, r) = w.try_recv().unwrap();
        assert_eq!((p, *r.downcast::<bool>().unwrap()), (2, true));
    }
}
