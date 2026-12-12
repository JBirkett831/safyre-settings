//! Installing Safyre OS to a disk, the pure half: which disks may be
//! offered, the kickstart text, Anaconda's progress, and the one-line
//! JSON protocol between the Install drop and its root helper. Nothing
//! here runs a command or touches a disk.

pub mod disks;
pub mod kickstart;
pub mod progress;
pub mod proto;

pub use disks::{Disk, MIN_DISK_BYTES, eligible_disks};
pub use kickstart::{Keyboard, KsError, KsInput, kickstart};
pub use progress::{Progress, ProgressState, parse_anaconda_line};
pub use proto::{Reply, Request};
