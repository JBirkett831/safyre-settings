//! The helper's protocol: one JSON value per line, requests on its stdin,
//! replies on its stdout.

use serde::{Deserialize, Serialize};

use super::{Disk, Progress};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    List,
    Start { disk: String },
    Status,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Disks(Vec<Disk>),
    Started,
    /// An install is already running; `Start` does not begin a second.
    Busy,
    Status(Progress),
    /// No install has been started since the live system came up.
    Idle,
    Error(String),
}

/// One message as a single line, without the newline.
pub fn encode<T: Serialize>(msg: &T) -> String {
    serde_json::to_string(msg).unwrap_or_default()
}

/// One message from a line; `None` if it is not a valid message.
pub fn decode<T: for<'a> Deserialize<'a>>(line: &str) -> Option<T> {
    serde_json::from_str(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_as_one_line() {
        for req in [
            Request::List,
            Request::Start {
                disk: "/dev/vda".into(),
            },
            Request::Status,
            Request::Restart,
        ] {
            let line = encode(&req);
            assert!(!line.contains('\n'));
            assert_eq!(decode::<Request>(&line), Some(req));
        }
    }

    #[test]
    fn replies_round_trip_as_one_line() {
        for rep in [
            Reply::Disks(vec![Disk {
                path: "/dev/vda".into(),
                label: "QEMU disk · 69 GB".into(),
                bytes: 68_719_476_736,
            }]),
            Reply::Started,
            Reply::Busy,
            Reply::Idle,
            Reply::Status(Progress::Step { percent: 40 }),
            Reply::Status(Progress::Done),
            Reply::Status(Progress::Failed { wrote_disk: true }),
            Reply::Error("line\nbreak".into()),
        ] {
            let line = encode(&rep);
            assert!(!line.contains('\n'));
            assert_eq!(decode::<Reply>(&line), Some(rep));
        }
    }

    #[test]
    fn garbage_is_not_a_message() {
        assert_eq!(decode::<Request>("nonsense"), None);
        assert_eq!(decode::<Request>(r#"{"Start":{}}"#), None);
    }
}
