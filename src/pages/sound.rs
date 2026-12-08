//! Sound: which speakers and microphone, their volume and mute, and each
//! app's volume. Read with `pactl -f json` (PipeWire's Pulse side), set
//! with `pactl`. Volume drags apply as they go, one command at a time
//! (the newest value wins), like Display's brightness.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, RowExt, Widget, error, heading, note, row, slider, switch},
};

const OUT_VOL: Id = 1;
const OUT_MUTE: Id = 2;
const IN_VOL: Id = 3;
const IN_MUTE: Id = 4;
/// Output devices: `OUT + i`.
const OUT: Id = 100;
/// Input devices: `IN + i`.
const IN: Id = 300;
/// App volumes: `APP + i`.
const APP: Id = 500;

const REFRESH: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub name: String,
    pub label: String,
    /// 0..=100 (or more, if something boosted it).
    pub volume: f64,
    pub mute: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppSound {
    pub index: u64,
    pub name: String,
    pub volume: f64,
    pub mute: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub apps: Vec<AppSound>,
    pub default_out: String,
    pub default_in: String,
}

/// The average of a pactl `volume` object's channels, in percent.
fn percent(v: &Value) -> f64 {
    let Some(ch) = v.get("volume").and_then(Value::as_object) else {
        return 0.0;
    };
    let vals: Vec<f64> = ch
        .values()
        .filter_map(|c| c.get("value").and_then(Value::as_f64))
        .collect();
    if vals.is_empty() {
        return 0.0;
    }
    (vals.iter().sum::<f64>() / vals.len() as f64 / 65536.0 * 100.0).round()
}

fn prop<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get("properties")?.get(key)?.as_str()
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// `pactl -f json list sinks|sources`: real devices (no monitors).
pub fn parse_devices(json: &str) -> Result<Vec<Device>, String> {
    let list: Vec<Value> = serde_json::from_str(json).map_err(|_| "pactl said something odd")?;
    Ok(list
        .iter()
        .filter(|d| {
            let name = text(d, "name");
            !name.ends_with(".monitor")
                && prop(d, "device.class") != Some("monitor")
                && !d.get("monitor_of_sink").is_some_and(|m| m.is_string())
        })
        .map(|d| Device {
            name: text(d, "name"),
            label: Some(text(d, "description"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| text(d, "name")),
            volume: percent(d),
            mute: d.get("mute").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect())
}

/// `pactl -f json list sink-inputs`: apps playing (not PipeWire's own
/// filter streams).
pub fn parse_apps(json: &str) -> Result<Vec<AppSound>, String> {
    let list: Vec<Value> = serde_json::from_str(json).map_err(|_| "pactl said something odd")?;
    Ok(list
        .iter()
        .filter(|s| prop(s, "node.virtual") != Some("true"))
        .filter_map(|s| {
            let name = prop(s, "application.name")?.to_string();
            Some(AppSound {
                index: s.get("index")?.as_u64()?,
                name,
                volume: percent(s),
                mute: s.get("mute").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect())
}

pub fn read(sys: &dyn Sys) -> Result<Snap, String> {
    let run = |what: &[&str]| {
        let args = [&["-f", "json"][..], what].concat();
        sys.run("pactl", &args).map_err(|e| e.sentence())
    };
    let info: Value =
        serde_json::from_str(&run(&["info"])?).map_err(|_| "pactl said something odd")?;
    Ok(Snap {
        default_out: text(&info, "default_sink_name"),
        default_in: text(&info, "default_source_name"),
        outputs: parse_devices(&run(&["list", "sinks"])?)?,
        inputs: parse_devices(&run(&["list", "sources"])?)?,
        apps: parse_apps(&run(&["list", "sink-inputs"])?)?,
    })
}

/// Which volume a slider sets.
#[derive(Debug, Clone, PartialEq)]
enum Target {
    Sink(String),
    Source(String),
    App(u64),
}

impl Target {
    fn set(&self, sys: &dyn Sys, percent: f64) -> Result<(), String> {
        let p = format!("{}%", percent.round() as i64);
        let (verb, who) = match self {
            Target::Sink(n) => ("set-sink-volume", n.clone()),
            Target::Source(n) => ("set-source-volume", n.clone()),
            Target::App(i) => ("set-sink-input-volume", i.to_string()),
        };
        sys.run("pactl", &[verb, &who, &p])
            .map(drop)
            .map_err(|e| e.sentence())
    }
}

enum Msg {
    Loaded(Result<Snap, String>),
    /// A volume was set.
    Set(Result<(), String>),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Sound {
    snap: Option<Result<Snap, String>>,
    loading: bool,
    next: Option<Instant>,
    /// A volume command is running; newer values wait here.
    vol_busy: bool,
    vol_want: Vec<(Target, f64)>,
    dragging: bool,
    status: Option<String>,
}

impl Sound {
    fn load(&mut self) -> Vec<Job> {
        if self.loading {
            return vec![];
        }
        self.loading = true;
        vec![Job::new(|sys| Msg::Loaded(read(sys)))]
    }

    fn snap(&self) -> Option<&Snap> {
        self.snap.as_ref().and_then(|s| s.as_ref().ok())
    }

    fn snap_mut(&mut self) -> Option<&mut Snap> {
        self.snap.as_mut().and_then(|s| s.as_mut().ok())
    }

    fn current(list: &[Device], name: &str) -> Option<usize> {
        list.iter().position(|d| d.name == name)
    }

    /// Set a volume now, or after the one running (coalescing a drag).
    fn volume(&mut self, t: Target, percent: f64) -> Vec<Job> {
        if let Some(s) = self.snap_mut() {
            match &t {
                Target::Sink(n) => s
                    .outputs
                    .iter_mut()
                    .filter(|d| &d.name == n)
                    .for_each(|d| d.volume = percent),
                Target::Source(n) => s
                    .inputs
                    .iter_mut()
                    .filter(|d| &d.name == n)
                    .for_each(|d| d.volume = percent),
                Target::App(i) => s
                    .apps
                    .iter_mut()
                    .filter(|a| a.index == *i)
                    .for_each(|a| a.volume = percent),
            }
        }
        if self.vol_busy {
            self.vol_want.retain(|(w, _)| w != &t);
            self.vol_want.push((t, percent));
            return vec![];
        }
        self.vol_busy = true;
        vec![Job::new(move |sys| Msg::Set(t.set(sys, percent)))]
    }

    fn run(&mut self, args: Vec<String>) -> Vec<Job> {
        self.status = None;
        vec![Job::new(move |sys| {
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            Msg::Done(sys.run("pactl", &a).map(drop).map_err(|e| e.sentence()))
        })]
    }

    fn device_part(
        v: &mut Vec<Widget>,
        list: &[Device],
        default: &str,
        base: Id,
        ids: (Id, Id),
        mute: &str,
    ) {
        for (i, d) in list.iter().enumerate() {
            v.push(
                row(base + i as Id, &d.label, "")
                    .chosen(d.name == default)
                    .clickable(),
            );
        }
        if let Some(d) = list.iter().find(|d| d.name == default) {
            v.push(slider(
                ids.0,
                "Volume",
                d.volume,
                (0.0, 100.0, 1.0),
                format!("{} %", d.volume),
            ));
            v.push(switch(ids.1, mute, d.mute));
        }
    }
}

impl Page for Sound {
    fn open(&mut self, cx: &Cx) -> Vec<Job> {
        self.next = Some(cx.now + REFRESH);
        self.status = None;
        self.load()
    }

    fn close(&mut self) {
        self.next = None;
        self.dragging = false;
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let mut v = Vec::new();
        if let Some(e) = &self.status {
            v.push(error(e));
        }
        let s = match &self.snap {
            None => {
                v.push(heading("Output"));
                return v;
            }
            Some(Err(e)) => {
                v.push(error(e));
                return v;
            }
            Some(Ok(s)) => s,
        };
        v.push(heading("Output"));
        if s.outputs.is_empty() {
            v.push(note("No speakers or headphones found."));
        }
        Self::device_part(
            &mut v,
            &s.outputs,
            &s.default_out,
            OUT,
            (OUT_VOL, OUT_MUTE),
            "Mute",
        );
        v.push(heading("Input"));
        if s.inputs.is_empty() {
            v.push(note("No microphone found."));
        }
        Self::device_part(
            &mut v,
            &s.inputs,
            &s.default_in,
            IN,
            (IN_VOL, IN_MUTE),
            "Mute microphone",
        );
        v.push(heading("Apps"));
        if s.apps.is_empty() {
            v.push(note("No app is playing sound right now."));
        }
        for (i, a) in s.apps.iter().enumerate() {
            let words = if a.mute {
                "muted".to_string()
            } else {
                format!("{} %", a.volume)
            };
            v.push(slider(
                APP + i as Id,
                &a.name,
                a.volume,
                (0.0, 100.0, 1.0),
                words,
            ));
        }
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        let Some(s) = self.snap().cloned() else {
            return vec![];
        };
        if let Event::Slide { done, .. } = ev {
            self.dragging = !done;
        }
        match ev {
            Event::Slide {
                id: OUT_VOL, value, ..
            } => self.volume(Target::Sink(s.default_out.clone()), value.round()),
            Event::Slide {
                id: IN_VOL, value, ..
            } => self.volume(Target::Source(s.default_in.clone()), value.round()),
            Event::Slide { id, value, .. } if id >= APP => match s.apps.get((id - APP) as usize) {
                Some(a) => self.volume(Target::App(a.index), value.round()),
                None => vec![],
            },
            Event::Toggle(OUT_MUTE, on) => {
                if let Some(i) = Self::current(&s.outputs, &s.default_out) {
                    self.snap_mut().unwrap().outputs[i].mute = on;
                }
                self.run(vec![
                    "set-sink-mute".into(),
                    s.default_out,
                    (on as u8).to_string(),
                ])
            }
            Event::Toggle(IN_MUTE, on) => {
                if let Some(i) = Self::current(&s.inputs, &s.default_in) {
                    self.snap_mut().unwrap().inputs[i].mute = on;
                }
                self.run(vec![
                    "set-source-mute".into(),
                    s.default_in,
                    (on as u8).to_string(),
                ])
            }
            Event::Click(id) if (OUT..IN).contains(&id) => match s.outputs.get((id - OUT) as usize)
            {
                Some(d) => {
                    self.snap_mut().unwrap().default_out = d.name.clone();
                    self.run(vec!["set-default-sink".into(), d.name.clone()])
                }
                None => vec![],
            },
            Event::Click(id) if (IN..APP).contains(&id) => match s.inputs.get((id - IN) as usize) {
                Some(d) => {
                    self.snap_mut().unwrap().default_in = d.name.clone();
                    self.run(vec!["set-default-source".into(), d.name.clone()])
                }
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Loaded(r) => {
                self.loading = false;
                // Don't jump a slider back while it's being moved.
                if !(self.dragging || self.vol_busy) {
                    self.snap = Some(r);
                }
                vec![]
            }
            Msg::Set(r) => {
                self.vol_busy = false;
                self.status = r.err();
                if !self.vol_want.is_empty() {
                    let (t, p) = self.vol_want.remove(0);
                    return self.volume(t, p);
                }
                vec![]
            }
            Msg::Done(r) => {
                self.status = r.err();
                self.load()
            }
        }
    }

    fn tick(&mut self, cx: &Cx) -> Vec<Job> {
        if self.next.is_none() {
            return vec![];
        }
        self.next = Some(cx.now + REFRESH);
        if self.dragging || self.vol_busy {
            return vec![];
        }
        self.load()
    }

    fn wake_at(&self) -> Option<Instant> {
        self.next
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Volume",
            "Speakers",
            "Headphones",
            "Microphone",
            "Mute",
            "Output",
            "Input",
            "Audio",
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
    };

    const SINKS: &str = r#"[
      {"index":57,"name":"alsa_output.platform-sound.HiFi__Headphones__sink","description":"Built-in Audio Headphones","mute":false,
       "volume":{"front-left":{"value":65536,"value_percent":"100%"},"front-right":{"value":65536,"value_percent":"100%"}},
       "properties":{"media.class":"Audio/Sink"}},
      {"index":76,"name":"audio_effect.j493-convolver","description":"MacBook Pro J493 Speakers","mute":true,
       "volume":{"front-left":{"value":39322},"front-right":{"value":39322}},"properties":{"media.class":"Audio/Sink"}}
    ]"#;
    const SOURCES: &str = r#"[
      {"index":57,"name":"alsa_output.platform-sound.HiFi__Headphones__sink.monitor","description":"Monitor of Built-in Audio Headphones","mute":false,
       "volume":{"front-left":{"value":65536}},"monitor_of_sink":"alsa_output.platform-sound.HiFi__Headphones__sink","properties":{"device.class":"monitor"}},
      {"index":64,"name":"effect_output.j493-mic","description":"MacBook Pro J493 Microphone","mute":false,
       "volume":{"mono":{"value":45875}},"properties":{"media.class":"Audio/Source"}}
    ]"#;
    const APPS: &str = r#"[
      {"index":77,"sink":4294967295,"mute":false,"volume":{"aux0":{"value":65536}},
       "properties":{"node.name":"effect_output.j493-convolver","node.virtual":"true"}},
      {"index":91,"sink":76,"mute":false,"volume":{"front-left":{"value":32768},"front-right":{"value":32768}},
       "properties":{"application.name":"Firefox","media.name":"AudioStream"}}
    ]"#;

    fn sys() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer(
            "pactl -f json info",
            r#"{"default_sink_name":"audio_effect.j493-convolver","default_source_name":"effect_output.j493-mic"}"#,
        )
        .answer("pactl -f json list sinks", SINKS)
        .answer("pactl -f json list sources", SOURCES)
        .answer("pactl -f json list sink-inputs", APPS);
        sys
    }

    #[test]
    fn parses_real_shapes() {
        let s = read(&sys()).unwrap();
        assert_eq!(s.outputs.len(), 2);
        assert_eq!((s.outputs[1].volume, s.outputs[1].mute), (60.0, true));
        assert_eq!(s.inputs.len(), 1, "monitor left out");
        assert_eq!(s.inputs[0].volume, 70.0);
        assert_eq!(
            s.apps,
            [AppSound {
                index: 91,
                name: "Firefox".into(),
                volume: 50.0,
                mute: false
            }]
        );
    }

    #[test]
    fn view_shows_devices_volume_and_apps() {
        let sys = sys();
        let cx = Cx::now();
        let mut p = Sound::default();
        opened(&mut p, &sys, &cx);
        let v = p.view(&cx);
        assert!(
            v.contains(
                &row(OUT + 1, "MacBook Pro J493 Speakers", "")
                    .chosen(true)
                    .clickable()
            )
        );
        assert!(v.contains(&slider(OUT_VOL, "Volume", 60.0, (0.0, 100.0, 1.0), "60 %")));
        assert!(v.contains(&switch(OUT_MUTE, "Mute", true)));
        assert!(v.contains(&slider(APP, "Firefox", 50.0, (0.0, 100.0, 1.0), "50 %")));
    }

    #[test]
    fn volume_drag_is_coalesced() {
        let sys = sys();
        for p in [30, 45] {
            sys.answer(
                &format!("pactl set-sink-volume audio_effect.j493-convolver {p}%"),
                "",
            );
        }
        let cx = Cx::now();
        let mut p = Sound::default();
        opened(&mut p, &sys, &cx);
        let slide = |value, done| Event::Slide {
            id: OUT_VOL,
            value,
            done,
        };
        let first = p.on_event(slide(30.0, false), &cx);
        assert_eq!(first.len(), 1);
        assert!(p.on_event(slide(40.0, false), &cx).is_empty());
        assert!(p.on_event(slide(45.0, true), &cx).is_empty());
        crate::page::settle(&mut p, first, &sys, &cx);
        let sets: Vec<_> = sys
            .ran()
            .into_iter()
            .filter(|c| c.contains("set-sink-volume"))
            .collect();
        assert_eq!(
            sets,
            [
                "pactl set-sink-volume audio_effect.j493-convolver 30%",
                "pactl set-sink-volume audio_effect.j493-convolver 45%"
            ]
        );
        assert!(p.status.is_none());
    }

    #[test]
    fn choose_mute_and_app_volume() {
        let sys = sys();
        sys.answer(
            "pactl set-default-sink alsa_output.platform-sound.HiFi__Headphones__sink",
            "",
        )
        .answer("pactl set-source-mute effect_output.j493-mic 1", "")
        .answer("pactl set-sink-input-volume 91 80%", "");
        let cx = Cx::now();
        let mut p = Sound::default();
        opened(&mut p, &sys, &cx);
        send(&mut p, Event::Click(OUT), &sys, &cx);
        send(&mut p, Event::Toggle(IN_MUTE, true), &sys, &cx);
        send(
            &mut p,
            Event::Slide {
                id: APP,
                value: 80.0,
                done: true,
            },
            &sys,
            &cx,
        );
        assert!(p.status.is_none(), "{:?}", p.status);
        assert!(
            sys.ran()
                .contains(&"pactl set-sink-input-volume 91 80%".to_string())
        );
    }

    #[test]
    fn no_pactl() {
        let cx = Cx::now();
        let mut p = Sound::default();
        opened(&mut p, &FakeSys::new(), &cx);
        assert_eq!(p.view(&cx), [error("pactl isn't installed.")]);
    }
}
