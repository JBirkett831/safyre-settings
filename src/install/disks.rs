//! Which disks may be offered to erase: whole disks only, big enough, not
//! the one Safyre booted from.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 20 GB, decimal.
pub const MIN_DISK_BYTES: u64 = 20_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub path: String,
    /// e.g. `QEMU disk · 69 GB`.
    pub label: String,
    pub bytes: u64,
}

/// `lsblk` prints numbers and flags as numbers/bools or as strings,
/// depending on its version; take either.
fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn flag(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_u64() == Some(1),
        Value::String(s) => s.trim() == "1" || s.trim() == "true",
        _ => false,
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}

/// This device or anything under it is one of `boot_devices`, or holds the
/// live medium's mount.
fn in_use(dev: &Value, boot_devices: &[String]) -> bool {
    if boot_devices.iter().any(|b| b == text(&dev["path"])) {
        return true;
    }
    let mounted_live = dev["mountpoints"].as_array().is_some_and(|m| {
        m.iter().any(|p| {
            p.as_str()
                .is_some_and(|p| p.starts_with("/run/initramfs/live"))
        })
    });
    mounted_live
        || dev["children"]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| in_use(c, boot_devices)))
}

fn label(model: &str, bytes: u64) -> String {
    let name = if model.eq_ignore_ascii_case("QEMU HARDDISK") {
        "QEMU disk"
    } else if model.is_empty() {
        "Disk"
    } else {
        model
    };
    format!("{name} · {} GB", (bytes + 500_000_000) / 1_000_000_000)
}

/// The disks in `lsblk -J -b -o NAME,PATH,TYPE,SIZE,MODEL,VENDOR,RM,RO,TRAN,
/// PKNAME,MOUNTPOINTS` output that may be erased. `boot_devices` are the
/// paths of the device(s) holding `/run/initramfs/live`. Unreadable input
/// gives no disks.
pub fn eligible_disks(lsblk_json: &str, boot_devices: &[String]) -> Vec<Disk> {
    let Ok(root) = serde_json::from_str::<Value>(lsblk_json) else {
        return Vec::new();
    };
    let Some(devs) = root["blockdevices"].as_array() else {
        return Vec::new();
    };
    devs.iter()
        .filter(|d| text(&d["type"]) == "disk" && !flag(&d["ro"]))
        .filter(|d| {
            let name = text(&d["name"]);
            !["zram", "loop", "ram", "sr", "fd"]
                .iter()
                .any(|p| name.starts_with(p))
        })
        .filter(|d| !in_use(d, boot_devices))
        .filter_map(|d| {
            let bytes = num(&d["size"])?;
            let path = text(&d["path"]);
            (bytes >= MIN_DISK_BYTES && path.starts_with("/dev/")).then(|| Disk {
                path: path.to_string(),
                label: label(text(&d["model"]), bytes),
                bytes,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE_BOX: &str = include_str!("../../tests/fixtures/lsblk-nvme-live.json");
    const USB: &str = include_str!("../../tests/fixtures/lsblk-usb-boot.json");
    const SIZES: &str = include_str!("../../tests/fixtures/lsblk-sizes.json");

    fn paths(d: &[Disk]) -> Vec<&str> {
        d.iter().map(|d| d.path.as_str()).collect()
    }

    #[test]
    fn lists_whole_disks_only() {
        let d = eligible_disks(LIVE_BOX, &[]);
        assert_eq!(paths(&d), ["/dev/nvme0n1"]);
        assert_eq!(d[0].label, "APPLE SSD AP0512Q · 500 GB");
    }

    #[test]
    fn excludes_boot_medium() {
        // Told which device is the boot medium, even with nothing mounted.
        let idle = USB.replace("\"/run/initramfs/live\"", "null");
        assert_eq!(paths(&eligible_disks(&idle, &[])), ["/dev/sda", "/dev/sdb"]);
        let d = eligible_disks(&idle, &["/dev/sda".to_string()]);
        assert_eq!(paths(&d), ["/dev/sdb"]);
        // The helper may name the partition the live medium sits on.
        let d = eligible_disks(&idle, &["/dev/sda1".to_string()]);
        assert_eq!(paths(&d), ["/dev/sdb"]);
    }

    #[test]
    fn excludes_disk_holding_live_mount_even_if_not_told() {
        assert_eq!(paths(&eligible_disks(USB, &[])), ["/dev/sdb"]);
    }

    #[test]
    fn excludes_small_disks() {
        let d = eligible_disks(SIZES, &[]);
        assert_eq!(paths(&d), ["/dev/vdb", "/dev/vdc"]);
    }

    #[test]
    fn excludes_read_only() {
        assert!(!paths(&eligible_disks(SIZES, &[])).contains(&"/dev/vdd"));
    }

    #[test]
    fn qemu_label() {
        let d = eligible_disks(SIZES, &[]);
        assert_eq!(d[0].label, "QEMU disk · 20 GB");
        let json = r#"{"blockdevices":[{"name":"vda","path":"/dev/vda","type":"disk",
            "size":68719476736,"model":"QEMU HARDDISK   ","ro":false}]}"#;
        assert_eq!(eligible_disks(json, &[])[0].label, "QEMU disk · 69 GB");
    }

    #[test]
    fn missing_model_is_disk() {
        let d = eligible_disks(SIZES, &[]);
        assert_eq!(d[1].label, "Disk · 128 GB");
    }

    #[test]
    fn garbage_is_no_disks() {
        assert!(eligible_disks("", &[]).is_empty());
        assert!(eligible_disks("{}", &[]).is_empty());
        assert!(eligible_disks("not json", &[]).is_empty());
    }
}
