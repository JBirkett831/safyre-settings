//! Installing Safyre OS to a disk. The pure half: which disks may be
//! offered, the kickstart text, Anaconda's progress, the one-line JSON
//! protocol between the Install drop and its root helper, and the drop
//! itself (`view`). `helper` is the root half that runs Anaconda.

pub mod disks;
pub mod helper;
pub mod kickstart;
pub mod progress;
pub mod proto;
pub mod view;

pub use disks::{Disk, MIN_DISK_BYTES, eligible_disks};
pub use kickstart::{Keyboard, KsError, KsInput, kickstart};
pub use progress::{Progress, ProgressState, parse_anaconda_line};
pub use proto::{Reply, Request};
