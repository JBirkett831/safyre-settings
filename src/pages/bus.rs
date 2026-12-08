//! D-Bus through `busctl --json=short` (part of systemd, always here), so
//! pages stay testable with `FakeSys` answers.

use serde_json::Value;

use crate::sys::{Failure, Sys};

fn values(out: &str) -> Vec<Value> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|mut v| v["data"].take())
        .collect()
}

/// The `names` properties of `iface` on `path` of system service
/// `service`, in order (`Null` for one that didn't parse).
pub fn props(
    sys: &dyn Sys,
    service: &str,
    path: &str,
    iface: &str,
    names: &[&str],
) -> Result<Vec<Value>, Failure> {
    let mut args = vec!["--json=short", "get-property", service, path, iface];
    args.extend_from_slice(names);
    let mut v = values(&sys.run("busctl", &args)?);
    v.resize(names.len(), Value::Null);
    Ok(v)
}

/// Call `method` (arguments typed by `signature`); what it returned.
/// Allowed to wait for a password dialog.
pub fn call(
    sys: &dyn Sys,
    service: &str,
    path: &str,
    iface: &str,
    method: &str,
    signature: &str,
    args: &[&str],
) -> Result<Vec<Value>, Failure> {
    let mut a = vec![
        "--json=short",
        "--timeout=120",
        // Values may start with `-` (a name like "-x"): not options.
        "--",
        "call",
        service,
        path,
        iface,
        method,
        signature,
    ];
    a.extend_from_slice(args);
    let out = sys.converse("busctl", &a, &[])?;
    // `call` prints one line: {"type":"o","data":[...]}.
    Ok(match values(&out).into_iter().next() {
        Some(Value::Array(v)) => v,
        _ => Vec::new(),
    })
}

/// Set a string property.
pub fn set_str(
    sys: &dyn Sys,
    service: &str,
    path: &str,
    iface: &str,
    name: &str,
    value: &str,
) -> Result<(), Failure> {
    sys.converse(
        "busctl",
        &[
            "--timeout=120",
            "--",
            "set-property",
            service,
            path,
            iface,
            name,
            "s",
            value,
        ],
        &[],
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    #[test]
    fn reads_props_and_calls() {
        let sys = FakeSys::new();
        sys.answer(
            "busctl --json=short get-property s /p i A B C",
            "{\"type\":\"d\",\"data\":1.0e+02}\n{\"type\":\"s\",\"data\":\"x\"}\n",
        );
        let v = props(&sys, "s", "/p", "i", &["A", "B", "C"]).unwrap();
        assert_eq!(v[0].as_f64(), Some(100.0));
        assert_eq!(v[1].as_str(), Some("x"));
        assert!(v[2].is_null());
        sys.answer(
            "busctl --json=short --timeout=120 -- call s /p i M s me",
            "{\"type\":\"o\",\"data\":[\"/u/1\"]}\n",
        );
        let r = call(&sys, "s", "/p", "i", "M", "s", &["me"]).unwrap();
        assert_eq!(r[0].as_str(), Some("/u/1"));
        sys.answer(
            "busctl --json=short --timeout=120 -- call s /p i M s -x",
            "",
        );
        assert!(call(&sys, "s", "/p", "i", "M", "s", &["-x"]).is_ok());
    }
}
