//! What meniscus tells the app: the screens it drives
//! (`$XDG_RUNTIME_DIR/meniscus/outputs.json`) and its shortcuts
//! (`meniscus --list-bindings`). See the settings contract in safyre-os.

use serde::Deserialize;

use crate::sys::Sys;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Output {
    pub name: String,
    #[serde(default)]
    pub make: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub physical_mm: Option<[u32; 2]>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub position: [i32; 2],
    #[serde(default)]
    pub modes: Vec<String>,
}

fn yes() -> bool {
    true
}

fn one() -> f64 {
    1.0
}

impl Output {
    /// "Built-in display", or the monitor's make and model.
    pub fn title(&self) -> String {
        if self.name.starts_with("eDP") || self.name.starts_with("LVDS") || self.name == "DSI-1" {
            return "Built-in display".into();
        }
        let m = format!("{} {}", self.make, self.model);
        let m = m.trim();
        if m.is_empty() {
            self.name.clone()
        } else {
            m.to_string()
        }
    }
}

#[derive(Deserialize)]
struct File {
    outputs: Vec<Output>,
}

/// A mode written `WxH@Hz`, e.g. `2560x1600@60.000`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub hz: f64,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        let (size, hz) = s.split_once('@')?;
        let (w, h) = size.split_once('x')?;
        Some(Mode {
            w: w.trim().parse().ok()?,
            h: h.trim().parse().ok()?,
            hz: hz.trim().parse().ok()?,
        })
    }

    /// "2560 × 1600, 60 Hz".
    pub fn label(&self) -> String {
        let hz = if (self.hz - self.hz.round()).abs() < 0.05 {
            format!("{}", self.hz.round())
        } else {
            format!("{:.2}", self.hz)
        };
        format!("{} × {}, {hz} Hz", self.w, self.h)
    }
}

/// The screens meniscus drives. An empty list with a sentence when it
/// hasn't said (an older meniscus, or not running).
pub fn outputs(sys: &dyn Sys) -> Result<Vec<Output>, String> {
    let Some(run) = sys.runtime_dir() else {
        return Err("XDG_RUNTIME_DIR isn't set, so the screens can't be found.".into());
    };
    let path = run.join("meniscus/outputs.json");
    let text = sys.read(&path).map_err(|_| {
        "meniscus hasn't said which screens are connected (it may be older than this app)."
            .to_string()
    })?;
    parse_outputs(&text)
}

pub fn parse_outputs(text: &str) -> Result<Vec<Output>, String> {
    serde_json::from_str::<File>(text)
        .map(|f| f.outputs)
        .map_err(|_| "meniscus's list of screens can't be read.".to_string())
}

/// One shortcut: its keys and what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub keys: String,
    pub does: String,
}

pub fn bindings(sys: &dyn Sys) -> Result<Vec<Binding>, String> {
    let out = sys
        .run("meniscus", &["--list-bindings"])
        .map_err(|e| match e {
            crate::sys::Failure::Missing(_) => e.sentence(),
            _ => "meniscus can't list its shortcuts (it may be older than this app).".to_string(),
        })?;
    Ok(parse_bindings(&out))
}

pub fn parse_bindings(text: &str) -> Vec<Binding> {
    text.lines()
        .filter_map(|l| {
            let (k, d) = l.split_once('\t')?;
            let (k, d) = (k.trim(), d.trim());
            (!k.is_empty()).then(|| Binding {
                keys: k.to_string(),
                does: d.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::FakeSys;

    const SAMPLE: &str = r#"{"outputs":[{"name":"eDP-1","make":"Apple","model":"Built-in","physical_mm":[286,179],
  "enabled":true,"current":"2560x1600@60.000","scale":2.0,"position":[0,0],
  "modes":["2560x1600@60.000","1920x1200@60.000"]}]}"#;

    #[test]
    fn reads_the_contract_example() {
        let o = parse_outputs(SAMPLE).unwrap();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].name, "eDP-1");
        assert_eq!(o[0].modes.len(), 2);
        assert_eq!(o[0].scale, 2.0);
        assert_eq!(o[0].title(), "Built-in display");
    }

    #[test]
    fn missing_file_is_a_sentence() {
        let sys = FakeSys::new();
        assert!(outputs(&sys).unwrap_err().contains("meniscus hasn't said"));
        sys.file("/fake/run/meniscus/outputs.json", SAMPLE);
        assert_eq!(outputs(&sys).unwrap().len(), 1);
    }

    #[test]
    fn modes() {
        let m = Mode::parse("2560x1600@60.000").unwrap();
        assert_eq!(m.label(), "2560 × 1600, 60 Hz");
        assert_eq!(Mode::parse("1x1@59.94").unwrap().label(), "1 × 1, 59.94 Hz");
        assert!(Mode::parse("junk").is_none());
    }

    #[test]
    fn bindings_parse_and_fail_plainly() {
        let sys = FakeSys::new();
        assert_eq!(bindings(&sys).unwrap_err(), "meniscus isn't installed.");
        sys.answer(
            "meniscus --list-bindings",
            "Super+Enter\tOpen Safyre Terminal\nbad line\nSuper+Q\tClose\n",
        );
        let b = bindings(&sys).unwrap();
        assert_eq!(b.len(), 2);
        assert_eq!(b[1].does, "Close");
    }
}
