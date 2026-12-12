//! Reading Anaconda's `--cmdline` output, line by line, as progress. The
//! lines come from real runs (tests/fixtures/anaconda-*.log).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Progress {
    Step {
        percent: u8,
    },
    Done,
    /// `wrote_disk`: the disk may have been changed before it failed (it
    /// had reached the storage step, in this or an earlier try this boot).
    Failed {
        wrote_disk: bool,
    },
}

#[derive(Debug, Clone, Default)]
pub struct ProgressState {
    percent: u8,
    wrote_disk: bool,
    /// How it ended, once it has.
    end: Option<Progress>,
}

impl ProgressState {
    /// Where the install stands now: its outcome once it has ended, else
    /// the last step (none before the first).
    pub fn current(&self) -> Option<Progress> {
        self.end.or((self.percent > 0).then_some(Progress::Step {
            percent: self.percent,
        }))
    }

    /// The storage step has begun: the disk may no longer be as it was.
    pub fn wrote_disk(&self) -> bool {
        self.wrote_disk
    }

    fn step(&mut self, percent: u8) -> Option<Progress> {
        if percent <= self.percent {
            return None;
        }
        self.percent = percent;
        Some(Progress::Step { percent })
    }

    fn fail(&mut self) -> Option<Progress> {
        let end = Progress::Failed {
            wrote_disk: self.wrote_disk,
        };
        self.end = Some(end);
        Some(end)
    }
}

/// What one output line means. Partitioning is 5-15 %, copying the
/// payload 15-85 %, boot loader and post steps 85-99 %. A step only ever
/// moves forward; a failure line ends it at once, `Complete!` ends it as
/// done, and nothing is reported after that.
pub fn parse_anaconda_line(line: &str, state: &mut ProgressState) -> Option<Progress> {
    if state.end.is_some() {
        return None;
    }
    let line = line.trim();
    if line.starts_with("An error occurred during reading the kickstart file")
        || line.starts_with("The exact error message is")
        || line.starts_with("There was an error running the kickstart script")
    {
        return state.fail();
    }
    if line == "Complete!" {
        state.end = Some(Progress::Done);
        return Some(Progress::Done);
    }
    if let Some(n) = line
        .strip_prefix("Installing software ")
        .and_then(|r| r.strip_suffix('%'))
        .and_then(|n| n.trim().parse::<u32>().ok())
    {
        return state.step(15 + (n.min(100) * 70 / 100) as u8);
    }
    // From the first storage step on, the disk may have been changed
    // (partitions can be written before "Creating disklabel on" shows).
    if line == "Configuring storage" || line.starts_with("Creating disklabel on") {
        state.wrote_disk = true;
    }
    let percent = match line {
        "Configuring storage" if state.percent < 15 => 5,
        l if l.starts_with("Creating disklabel on") => 8,
        l if l.starts_with("Creating ") && l.contains(" on /dev/") => 12,
        "Running pre-installation scripts" | "Running pre-installation tasks" => 14,
        "Installing the software" => 15,
        "Installing boot loader" => 86,
        "Performing post-installation setup tasks" => 90,
        "Generating initramfs" => 94,
        "Running post-installation scripts" => 97,
        "Finalizing installation" => 99,
        _ => return None,
    };
    state.step(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = include_str!("../../tests/fixtures/anaconda-ok.log");
    const EARLY: &str = include_str!("../../tests/fixtures/anaconda-fail-early.log");
    const LATE: &str = include_str!("../../tests/fixtures/anaconda-fail-late.log");
    const POST: &str = include_str!("../../tests/fixtures/anaconda-fail-post.log");

    fn run(log: &str) -> Vec<Progress> {
        let mut st = ProgressState::default();
        log.lines()
            .filter_map(|l| parse_anaconda_line(l, &mut st))
            .collect()
    }

    #[test]
    fn progress_never_goes_backwards() {
        let all = run(OK);
        let mut last = 0;
        for p in &all {
            if let Progress::Step { percent } = p {
                assert!(*percent > last, "{percent} after {last}");
                assert!(*percent <= 99);
                last = *percent;
            }
        }
        assert!(last >= 90, "reached {last}");
        // The second "Configuring storage" (after the copy) is not a step back.
        let mut st = ProgressState::default();
        assert_eq!(
            parse_anaconda_line("Installing software 92%", &mut st),
            Some(Progress::Step { percent: 79 })
        );
        assert_eq!(parse_anaconda_line("Configuring storage", &mut st), None);
    }

    #[test]
    fn ok_log_ends_done() {
        let all = run(OK);
        assert_eq!(all.last(), Some(&Progress::Done));
        assert_eq!(
            all.iter().filter(|p| **p == Progress::Done).count(),
            1,
            "Done once"
        );
        assert!(all.iter().all(|p| !matches!(p, Progress::Failed { .. })));
        assert!(
            all.iter()
                .any(|p| matches!(p, Progress::Step { percent } if (15..=85).contains(percent)))
        );
    }

    #[test]
    fn failure_before_partitioning_reports_wrote_disk_false() {
        let all = run(EARLY);
        assert_eq!(all, [Progress::Failed { wrote_disk: false }]);
    }

    #[test]
    fn failure_after_partitioning_reports_wrote_disk_true() {
        let all = run(LATE);
        assert_eq!(all.last(), Some(&Progress::Failed { wrote_disk: true }));
        assert!(!all.contains(&Progress::Done));
    }

    #[test]
    fn failed_post_script_is_a_failure() {
        // `%post --erroronfail` failing, as Anaconda really printed it.
        let all = run(POST);
        assert_eq!(all.last(), Some(&Progress::Failed { wrote_disk: true }));
        assert!(!all.contains(&Progress::Done));
    }

    #[test]
    fn failure_is_reported_at_the_failure_line_not_later() {
        let mut st = ProgressState::default();
        let mut hit = None;
        for (i, l) in LATE.lines().enumerate() {
            if let Some(Progress::Failed { .. }) = parse_anaconda_line(l, &mut st) {
                hit = Some(i);
                break;
            }
        }
        let i = hit.unwrap();
        assert!(LATE.lines().nth(i).unwrap().contains("exact error message"));
        assert!(i < LATE.lines().count() - 1);
    }

    #[test]
    fn nothing_after_the_end() {
        let mut st = ProgressState::default();
        parse_anaconda_line("The exact error message is:", &mut st);
        assert_eq!(parse_anaconda_line("Complete!", &mut st), None);
        assert_eq!(parse_anaconda_line("Installing boot loader", &mut st), None);
    }

    #[test]
    fn current_is_the_outcome_once_over() {
        let mut st = ProgressState::default();
        assert_eq!(st.current(), None);
        parse_anaconda_line("Installing boot loader", &mut st);
        assert_eq!(st.current(), Some(Progress::Step { percent: 86 }));
        parse_anaconda_line("Complete!", &mut st);
        assert_eq!(st.current(), Some(Progress::Done));
        let mut st = ProgressState::default();
        for l in LATE.lines() {
            parse_anaconda_line(l, &mut st);
        }
        assert_eq!(st.current(), Some(Progress::Failed { wrote_disk: true }));
        assert!(st.wrote_disk());
    }

    #[test]
    fn disk_is_written_from_the_first_storage_step() {
        // Anaconda may write partitions in "Configuring storage" before it
        // ever prints "Creating disklabel on" (a retry on a used disk did).
        let mut st = ProgressState::default();
        parse_anaconda_line("Checking storage configuration...", &mut st);
        assert_eq!(
            parse_anaconda_line("The exact error message is:", &mut st),
            Some(Progress::Failed { wrote_disk: false })
        );
        let mut st = ProgressState::default();
        parse_anaconda_line("Configuring storage", &mut st);
        assert!(st.wrote_disk());
        assert_eq!(
            parse_anaconda_line("The exact error message is:", &mut st),
            Some(Progress::Failed { wrote_disk: true })
        );
        let mut st = ProgressState::default();
        parse_anaconda_line("Creating disklabel on /dev/vda", &mut st);
        assert_eq!(
            parse_anaconda_line("The exact error message is:", &mut st),
            Some(Progress::Failed { wrote_disk: true })
        );
    }

    #[test]
    fn partitions_written_in_storage_step_is_not_untouched() {
        // The real fifth attempt in one live boot (mac-final/forcepost).
        let log = "Progress\n\nSetting up the installation environment\n.\nConfiguring storage\n\
                   Running in cmdline mode, no interactive debugging allowed.\n\
                   The exact error message is: \n\n\
                   Partition(s) 3 on /dev/vda have been written, but we have been unable to inform the kernel of the change, probably because it/they are in use.\n";
        assert_eq!(
            run(log).last(),
            Some(&Progress::Failed { wrote_disk: true })
        );
    }
}
