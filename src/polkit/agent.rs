//! The polkit authentication agent on the system bus. It only receives
//! requests and hands them to the UI; the UI runs the helper and answers
//! through [`reply`].

use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

use super::queue::Request;

const AGENT_PATH: &str = "/org/safyre/PolicyKit1/AuthenticationAgent";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Cancelled,
}

#[derive(Debug)]
pub enum UiEvent {
    Show(Request),
    Close { cookie: String },
}

type Pending = Mutex<HashMap<String, Sender<Outcome>>>;

fn pending() -> &'static Pending {
    static P: OnceLock<Pending> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// The UI's answer for a request: it was authenticated, or it was cancelled.
pub fn reply(cookie: &str, outcome: Outcome) {
    if let Some(tx) = pending().lock().unwrap().remove(cookie) {
        let _ = tx.send(outcome);
    }
}

/// The current user's uid if listed as a `unix-user`, else the first `unix-user`.
pub fn pick_user(identities: &[(String, HashMap<String, OwnedValue>)], my_uid: u32) -> Option<u32> {
    let uids: Vec<u32> = identities
        .iter()
        .filter(|(kind, _)| kind == "unix-user")
        .filter_map(|(_, d)| d.get("uid").and_then(|v| u32::try_from(v).ok()))
        .collect();
    if uids.contains(&my_uid) {
        Some(my_uid)
    } else {
        uids.first().copied()
    }
}

/// `getent passwd <uid>`, first field.
fn user_name(uid: u32) -> Option<String> {
    let out = std::process::Command::new("getent")
        .args(["passwd", &uid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let name = text.split(':').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    Cancelled(String),
}

struct Agent {
    ui: Sender<UiEvent>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        _action_id: String,
        message: String,
        _icon_name: String,
        _details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedValue>)>,
    ) -> Result<(), AgentError> {
        let my_uid = rustix::process::getuid().as_raw();
        let user = pick_user(&identities, my_uid)
            .and_then(user_name)
            .ok_or_else(|| AgentError::Failed("no user to authenticate as".into()))?;
        let (tx, rx) = mpsc::channel();
        pending().lock().unwrap().insert(cookie.clone(), tx);
        let req = Request {
            cookie: cookie.clone(),
            message,
            user,
        };
        if self.ui.send(UiEvent::Show(req)).is_err() {
            pending().lock().unwrap().remove(&cookie);
            return Err(AgentError::Failed("the prompt is gone".into()));
        }
        // Wait for the UI without blocking the connection's executor.
        let (done_tx, done_rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = done_tx.send_blocking(rx.recv().unwrap_or(Outcome::Cancelled));
        });
        match done_rx.recv().await.unwrap_or(Outcome::Cancelled) {
            Outcome::Done => Ok(()),
            Outcome::Cancelled => Err(AgentError::Cancelled("cancelled".into())),
        }
    }

    fn cancel_authentication(&self, cookie: String) {
        // Finish the blocked BeginAuthentication first; a later UI reply is a no-op.
        reply(&cookie, Outcome::Cancelled);
        let _ = self.ui.send(UiEvent::Close { cookie });
    }
}

/// The subject polkit registers us for: our login session.
fn session_id(conn: &Connection) -> Result<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID")
        && !id.is_empty()
    {
        return Ok(id);
    }
    let path: zbus::zvariant::OwnedObjectPath = conn
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetSessionByPID",
            &(std::process::id(),),
        )
        .context("logind GetSessionByPID")?
        .body()
        .deserialize()?;
    // /org/freedesktop/login1/session/_32 -> "2" (escaped: _3x is the char 0x3x)
    let last = path.rsplit('/').next().unwrap_or_default();
    Ok(unescape_bus_label(last))
}

fn unescape_bus_label(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'_'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v as char);
            i += 3;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

/// Serve the agent and register it with polkit for our session.
pub fn register(ui: Sender<UiEvent>) -> Result<Connection> {
    let conn = Connection::system().context("system bus")?;
    conn.object_server()
        .at(AGENT_PATH, Agent { ui })
        .context("serve agent")?;
    let session = session_id(&conn)?;
    let locale = std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into());
    let subject = (
        "unix-session",
        HashMap::from([("session-id", Value::from(session))]),
    );
    conn.call_method(
        Some("org.freedesktop.PolicyKit1"),
        "/org/freedesktop/PolicyKit1/Authority",
        Some("org.freedesktop.PolicyKit1.Authority"),
        "RegisterAuthenticationAgent",
        &(subject, locale, AGENT_PATH),
    )
    .context("register with polkit")?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ident(kind: &str, uid: Option<u32>) -> (String, HashMap<String, OwnedValue>) {
        let mut d = HashMap::new();
        if let Some(u) = uid {
            d.insert(
                "uid".to_string(),
                OwnedValue::try_from(Value::from(u)).unwrap(),
            );
        }
        (kind.to_string(), d)
    }

    #[test]
    fn picks_me_when_i_am_listed_else_the_first_user() {
        let ids = vec![
            ident("unix-group", Some(10)),
            ident("unix-user", Some(1001)),
            ident("unix-user", Some(1000)),
        ];
        assert_eq!(pick_user(&ids, 1000), Some(1000));
        assert_eq!(pick_user(&ids, 5), Some(1001));
        assert_eq!(pick_user(&[ident("unix-group", Some(10))], 5), None);
    }

    #[test]
    fn cancelling_completes_the_pending_begin() {
        let (tx, rx) = mpsc::channel();
        pending().lock().unwrap().insert("cancel-me".into(), tx);
        let (ui, _ui_rx) = mpsc::channel();
        Agent { ui }.cancel_authentication("cancel-me".into());
        assert_eq!(rx.try_recv().unwrap(), Outcome::Cancelled);
        assert!(!pending().lock().unwrap().contains_key("cancel-me"));
    }

    #[test]
    fn bus_labels_unescape() {
        assert_eq!(unescape_bus_label("_32"), "2");
        assert_eq!(unescape_bus_label("_31_30"), "10");
    }
}
