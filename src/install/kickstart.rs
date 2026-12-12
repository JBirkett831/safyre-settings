//! The kickstart Anaconda is run with. Every value that reaches the text
//! is checked against a small alphabet first, so a name with a quote, a
//! space or a newline can never add a line to it.

/// How the installed system's files are taken from the live image. The
/// spike showed `--liveinst` ignores the kickstart, so this is `liveimg`.
pub const LIVE_PAYLOAD: &str = "liveimg --url=file:///run/initramfs/live/LiveOS/squashfs.img";

/// How the helper runs Anaconda; the kickstart path goes last.
pub const ANACONDA_ARGV: [&str; 3] = ["anaconda", "--cmdline", "--kickstart"];

/// Shipped in the live image, copied into the target.
pub const POST_SCRIPT: &str = "/usr/libexec/safyre-install-post";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyboard {
    pub vc_keymap: String,
    pub x_layouts: String,
    pub x_variant: String,
    pub x_options: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KsInput {
    /// The whole disk, e.g. `/dev/vda`.
    pub disk: String,
    pub keyboard: Keyboard,
    /// e.g. `en_US.UTF-8`.
    pub lang: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KsError {
    /// The named field holds something the kickstart must not carry.
    BadField(&'static str),
}

impl std::fmt::Display for KsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KsError::BadField(name) => write!(f, "{name} has characters not allowed"),
        }
    }
}

impl std::error::Error for KsError {}

fn plain(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "_.,:+@/-".contains(c))
}

/// `^/dev/[A-Za-z0-9/_-]+$`, and a last part to name the disk by.
fn disk_name(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/dev/")?;
    let ok = !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_-".contains(c));
    let name = rest.rsplit('/').next()?;
    (ok && !name.is_empty()).then_some(name)
}

/// `^[a-z]{2,3}(_[A-Z]{2})?(\.UTF-8)?$`
fn lang_ok(s: &str) -> bool {
    let s = s.strip_suffix(".UTF-8").unwrap_or(s);
    let (base, region) = match s.split_once('_') {
        Some((b, r)) => (b, Some(r)),
        None => (s, None),
    };
    (2..=3).contains(&base.len())
        && base.chars().all(|c| c.is_ascii_lowercase())
        && region.is_none_or(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase()))
}

pub fn kickstart(input: &KsInput) -> Result<String, KsError> {
    let disk = disk_name(&input.disk).ok_or(KsError::BadField("disk"))?;
    let kb = &input.keyboard;
    if kb.vc_keymap.is_empty() || !plain(&kb.vc_keymap) {
        return Err(KsError::BadField("vc_keymap"));
    }
    if kb.x_layouts.is_empty() || !plain(&kb.x_layouts) {
        return Err(KsError::BadField("x_layouts"));
    }
    if !plain(&kb.x_variant) {
        return Err(KsError::BadField("x_variant"));
    }
    if !plain(&kb.x_options) {
        return Err(KsError::BadField("x_options"));
    }
    if !lang_ok(&input.lang) {
        return Err(KsError::BadField("lang"));
    }

    let mut keyboard = format!(
        "keyboard --vckeymap={} --xlayouts={}",
        kb.vc_keymap, kb.x_layouts
    );
    if !kb.x_variant.is_empty() {
        keyboard.push_str(&format!(" --xvariant={}", kb.x_variant));
    }
    // x_options is checked but not written: Anaconda rejects some xkb
    // options (e.g. terminate:ctrl_alt_bksp) and fails the install.

    Ok(format!(
        "cmdline\n\
         {LIVE_PAYLOAD}\n\
         ignoredisk --only-use={disk}\n\
         clearpart --all --initlabel --drives={disk}\n\
         zerombr\n\
         autopart --type=btrfs --nohome\n\
         bootloader\n\
         {keyboard}\n\
         lang {lang}\n\
         timezone UTC --utc\n\
         rootpw --lock\n\
         firstboot --disable\n\
         selinux --enforcing\n\
         %post\n\
         {POST_SCRIPT}\n\
         %end\n",
        lang = input.lang
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> KsInput {
        KsInput {
            disk: "/dev/vda".into(),
            keyboard: Keyboard {
                vc_keymap: "us".into(),
                x_layouts: "us".into(),
                x_variant: String::new(),
                x_options: String::new(),
            },
            lang: "en_US.UTF-8".into(),
        }
    }

    #[test]
    fn kickstart_has_no_user_or_repo() {
        let ks = kickstart(&input()).unwrap();
        for line in ks.lines() {
            for bad in ["user", "url", "repo", "network", "reboot"] {
                assert!(!line.starts_with(bad), "{line}");
            }
        }
        assert!(ks.lines().any(|l| l == LIVE_PAYLOAD));
        assert_eq!(
            LIVE_PAYLOAD,
            "liveimg --url=file:///run/initramfs/live/LiveOS/squashfs.img"
        );
    }

    #[test]
    fn kickstart_targets_only_picked_disk() {
        let ks = kickstart(&input()).unwrap();
        assert!(ks.contains("\nignoredisk --only-use=vda\n"));
        assert!(ks.contains("\nclearpart --all --initlabel --drives=vda\n"));
        let mut nv = input();
        nv.disk = "/dev/nvme0n1".into();
        assert!(
            kickstart(&nv)
                .unwrap()
                .contains("ignoredisk --only-use=nvme0n1\n")
        );
    }

    #[test]
    fn kickstart_order_and_end() {
        let ks = kickstart(&input()).unwrap();
        let lines: Vec<&str> = ks.lines().collect();
        assert_eq!(lines[0], "cmdline");
        assert_eq!(lines[1], LIVE_PAYLOAD);
        assert_eq!(lines[lines.len() - 3], "%post");
        assert_eq!(lines[lines.len() - 2], POST_SCRIPT);
        assert_eq!(lines[lines.len() - 1], "%end");
        assert!(ks.contains("\nkeyboard --vckeymap=us --xlayouts=us\n"));
        assert!(ks.contains("\nlang en_US.UTF-8\n"));
        assert!(ks.contains("\nrootpw --lock\n"));
    }

    #[test]
    fn keyboard_variant_when_set_and_options_never_emitted() {
        let mut i = input();
        i.keyboard.x_layouts = "us,de".into();
        i.keyboard.x_variant = "intl".into();
        i.keyboard.x_options = "terminate:ctrl_alt_bksp".into();
        let ks = kickstart(&i).unwrap();
        assert!(ks.contains("\nkeyboard --vckeymap=us --xlayouts=us,de --xvariant=intl\n"));
        assert!(!ks.contains("xoptions"));
    }

    #[test]
    fn kickstart_rejects_injection() {
        let evil = "us\n%post\nrm -rf /";
        let mut i = input();
        i.keyboard.x_layouts = evil.into();
        assert!(kickstart(&i).is_err());
        let mut i = input();
        i.keyboard.vc_keymap = evil.into();
        assert!(kickstart(&i).is_err());
        let mut i = input();
        i.keyboard.x_variant = "a b".into();
        assert!(kickstart(&i).is_err());
        let mut i = input();
        i.keyboard.x_options = "a'b".into();
        assert!(kickstart(&i).is_err());
        let mut i = input();
        i.lang = "en_US.UTF-8\n%post".into();
        assert!(kickstart(&i).is_err());
        for d in [
            "/dev/vda\nclearpart",
            "vda",
            "/dev/",
            "/dev/vda ",
            "/tmp/x",
            "/dev/../x",
        ] {
            let mut i = input();
            i.disk = d.into();
            assert!(kickstart(&i).is_err(), "{d:?}");
        }
    }

    #[test]
    fn lang_forms() {
        for ok in ["en_US.UTF-8", "en_US", "de", "fil_PH.UTF-8", "C"] {
            assert_eq!(lang_ok(ok), ok != "C", "{ok}");
        }
        for bad in ["", "EN_us", "en_US.utf8", "en-US", "e"] {
            assert!(!lang_ok(bad), "{bad}");
        }
    }
}
