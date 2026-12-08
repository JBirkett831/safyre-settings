//! Language & Region: the system language (`localectl set-locale`, for
//! everyone) and your own formats — dates, numbers, money, measurements,
//! paper — written to `~/.config/locale.conf`. Both apply after logging
//! out and back in.

use std::path::PathBuf;

use crate::{
    page::{Cx, Job, Page, Reply},
    sys::Sys,
    ui::{Event, Id, RowExt, Widget, ask, error, field, heading, info, info_line, note, row},
};

const LANG_SEARCH: Id = 1;
const FMT_SEARCH: Id = 2;
const SAME: Id = 3;
const LANG_ROW: Id = 100;
const FMT_ROW: Id = 300;

const MAX_HITS: usize = 12;
/// The format settings written to locale.conf.
pub const FORMATS: [&str; 5] = [
    "LC_TIME",
    "LC_NUMERIC",
    "LC_MONETARY",
    "LC_MEASUREMENT",
    "LC_PAPER",
];

const LANGUAGES: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("ast", "Asturian"),
    ("az", "Azerbaijani"),
    ("be", "Belarusian"),
    ("bg", "Bulgarian"),
    ("bn", "Bangla"),
    ("bo", "Tibetan"),
    ("br", "Breton"),
    ("bs", "Bosnian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("eo", "Esperanto"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fil", "Filipino"),
    ("fo", "Faroese"),
    ("fr", "French"),
    ("fy", "Frisian"),
    ("ga", "Irish"),
    ("gd", "Scottish Gaelic"),
    ("gl", "Galician"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("hy", "Armenian"),
    ("ia", "Interlingua"),
    ("id", "Indonesian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ka", "Georgian"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("ku", "Kurdish"),
    ("ky", "Kyrgyz"),
    ("lb", "Luxembourgish"),
    ("lo", "Lao"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("mi", "Māori"),
    ("mk", "Macedonian"),
    ("ml", "Malayalam"),
    ("mn", "Mongolian"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("mt", "Maltese"),
    ("my", "Burmese"),
    ("nb", "Norwegian Bokmål"),
    ("ne", "Nepali"),
    ("nl", "Dutch"),
    ("nn", "Norwegian Nynorsk"),
    ("oc", "Occitan"),
    ("pa", "Punjabi"),
    ("pl", "Polish"),
    ("ps", "Pashto"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("rw", "Kinyarwanda"),
    ("sd", "Sindhi"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("so", "Somali"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("tg", "Tajik"),
    ("th", "Thai"),
    ("tk", "Turkmen"),
    ("tl", "Tagalog"),
    ("tr", "Turkish"),
    ("tt", "Tatar"),
    ("ug", "Uyghur"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("wa", "Walloon"),
    ("xh", "Xhosa"),
    ("yi", "Yiddish"),
    ("yo", "Yoruba"),
    ("yue", "Cantonese"),
    ("zh", "Chinese"),
    ("zu", "Zulu"),
];

const PLACES: &[(&str, &str)] = &[
    ("AD", "Andorra"),
    ("AE", "United Arab Emirates"),
    ("AF", "Afghanistan"),
    ("AG", "Antigua & Barbuda"),
    ("AL", "Albania"),
    ("AM", "Armenia"),
    ("AR", "Argentina"),
    ("AT", "Austria"),
    ("AU", "Australia"),
    ("AW", "Aruba"),
    ("AZ", "Azerbaijan"),
    ("BA", "Bosnia & Herzegovina"),
    ("BD", "Bangladesh"),
    ("BE", "Belgium"),
    ("BG", "Bulgaria"),
    ("BH", "Bahrain"),
    ("BO", "Bolivia"),
    ("BR", "Brazil"),
    ("BT", "Bhutan"),
    ("BW", "Botswana"),
    ("BY", "Belarus"),
    ("CA", "Canada"),
    ("CD", "Congo (DRC)"),
    ("CH", "Switzerland"),
    ("CL", "Chile"),
    ("CN", "China"),
    ("CO", "Colombia"),
    ("CR", "Costa Rica"),
    ("CU", "Cuba"),
    ("CW", "Curaçao"),
    ("CY", "Cyprus"),
    ("CZ", "Czechia"),
    ("DE", "Germany"),
    ("DJ", "Djibouti"),
    ("DK", "Denmark"),
    ("DO", "Dominican Republic"),
    ("DZ", "Algeria"),
    ("EC", "Ecuador"),
    ("EE", "Estonia"),
    ("EG", "Egypt"),
    ("ER", "Eritrea"),
    ("ES", "Spain"),
    ("ET", "Ethiopia"),
    ("FI", "Finland"),
    ("FJ", "Fiji"),
    ("FO", "Faroe Islands"),
    ("FR", "France"),
    ("GB", "United Kingdom"),
    ("GE", "Georgia"),
    ("GH", "Ghana"),
    ("GL", "Greenland"),
    ("GR", "Greece"),
    ("GT", "Guatemala"),
    ("HK", "Hong Kong"),
    ("HN", "Honduras"),
    ("HR", "Croatia"),
    ("HT", "Haiti"),
    ("HU", "Hungary"),
    ("ID", "Indonesia"),
    ("IE", "Ireland"),
    ("IL", "Israel"),
    ("IN", "India"),
    ("IQ", "Iraq"),
    ("IR", "Iran"),
    ("IS", "Iceland"),
    ("IT", "Italy"),
    ("JO", "Jordan"),
    ("JP", "Japan"),
    ("KE", "Kenya"),
    ("KG", "Kyrgyzstan"),
    ("KH", "Cambodia"),
    ("KR", "South Korea"),
    ("KW", "Kuwait"),
    ("KZ", "Kazakhstan"),
    ("LA", "Laos"),
    ("LB", "Lebanon"),
    ("LI", "Liechtenstein"),
    ("LK", "Sri Lanka"),
    ("LT", "Lithuania"),
    ("LU", "Luxembourg"),
    ("LV", "Latvia"),
    ("LY", "Libya"),
    ("MA", "Morocco"),
    ("ME", "Montenegro"),
    ("MG", "Madagascar"),
    ("MK", "North Macedonia"),
    ("MM", "Myanmar"),
    ("MN", "Mongolia"),
    ("MT", "Malta"),
    ("MU", "Mauritius"),
    ("MV", "Maldives"),
    ("MX", "Mexico"),
    ("MY", "Malaysia"),
    ("NG", "Nigeria"),
    ("NI", "Nicaragua"),
    ("NL", "Netherlands"),
    ("NO", "Norway"),
    ("NP", "Nepal"),
    ("NU", "Niue"),
    ("NZ", "New Zealand"),
    ("OM", "Oman"),
    ("PA", "Panama"),
    ("PE", "Peru"),
    ("PG", "Papua New Guinea"),
    ("PH", "Philippines"),
    ("PK", "Pakistan"),
    ("PL", "Poland"),
    ("PR", "Puerto Rico"),
    ("PT", "Portugal"),
    ("PY", "Paraguay"),
    ("QA", "Qatar"),
    ("RO", "Romania"),
    ("RS", "Serbia"),
    ("RU", "Russia"),
    ("RW", "Rwanda"),
    ("SA", "Saudi Arabia"),
    ("SC", "Seychelles"),
    ("SD", "Sudan"),
    ("SE", "Sweden"),
    ("SG", "Singapore"),
    ("SI", "Slovenia"),
    ("SK", "Slovakia"),
    ("SN", "Senegal"),
    ("SO", "Somalia"),
    ("SS", "South Sudan"),
    ("SV", "El Salvador"),
    ("SY", "Syria"),
    ("TH", "Thailand"),
    ("TJ", "Tajikistan"),
    ("TM", "Turkmenistan"),
    ("TN", "Tunisia"),
    ("TO", "Tonga"),
    ("TR", "Türkiye"),
    ("TW", "Taiwan"),
    ("TZ", "Tanzania"),
    ("UA", "Ukraine"),
    ("UG", "Uganda"),
    ("US", "United States"),
    ("UY", "Uruguay"),
    ("UZ", "Uzbekistan"),
    ("VE", "Venezuela"),
    ("VN", "Vietnam"),
    ("VU", "Vanuatu"),
    ("WS", "Samoa"),
    ("YE", "Yemen"),
    ("ZA", "South Africa"),
    ("ZM", "Zambia"),
    ("ZW", "Zimbabwe"),
];

/// "en_US.UTF-8" → "English (United States)"; unknown parts stay codes.
pub fn locale_words(locale: &str) -> String {
    if locale == "C" || locale.starts_with("C.") || locale == "POSIX" {
        return "Plain (C)".into();
    }
    let base = locale.split(['.', '@']).next().unwrap_or(locale);
    let (lang, place) = match base.split_once('_') {
        Some((l, p)) => (l, Some(p)),
        None => (base, None),
    };
    let name = |table: &[(&str, &str)], code: &str| {
        table
            .iter()
            .find(|(c, _)| *c == code)
            .map_or(code.to_string(), |(_, n)| n.to_string())
    };
    let mut s = name(LANGUAGES, lang);
    if let Some(p) = place {
        s.push_str(&format!(" ({})", name(PLACES, p)));
    }
    if let Some((_, variant)) = locale.split_once('@') {
        s.push_str(&format!(", {variant}"));
    }
    s
}

/// `LANG` from `localectl status`.
pub fn system_lang(status: &str) -> Option<String> {
    status
        .split_whitespace()
        .find_map(|w| w.strip_prefix("LANG="))
        .map(str::to_string)
}

/// `KEY=value` lines of a locale.conf.
pub fn conf_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.trim().split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_string())
    })
}

/// locale.conf with the format keys set to `locale`, or removed when
/// `None`; other lines kept.
pub fn with_formats(text: &str, locale: Option<&str>) -> String {
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| {
            let k = l.split('=').next().unwrap_or("").trim();
            !FORMATS.contains(&k)
        })
        .map(str::to_string)
        .collect();
    if let Some(l) = locale {
        out.extend(FORMATS.iter().map(|k| format!("{k}={l}")));
    }
    let mut s = out.join("\n");
    if !s.is_empty() {
        s.push('\n');
    }
    s
}

/// Locales whose code or name has every word of `query`.
pub fn search<'a>(locales: &'a [String], query: &str) -> Vec<&'a String> {
    let q = query.to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    locales
        .iter()
        .filter(|l| {
            let hay = format!("{} {}", l, locale_words(l)).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .take(MAX_HITS)
        .collect()
}

fn conf_path(sys: &dyn Sys) -> PathBuf {
    sys.config_dir().join("locale.conf")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub lang: Result<String, String>,
    pub locales: Vec<String>,
    /// Your formats locale, if you chose one.
    pub formats: Option<String>,
}

enum Msg {
    Facts(Box<Facts>),
    Done(Result<(), String>),
}

#[derive(Default)]
pub struct Region {
    facts: Option<Facts>,
    lang_search: String,
    fmt_search: String,
    busy: bool,
    status: Option<(String, bool)>,
}

fn read_job() -> Job {
    Job::new(|sys: &dyn Sys| {
        let lang = sys
            .run("localectl", &["status"])
            .map_err(|e| e.sentence())
            .and_then(|s| system_lang(&s).ok_or("No system language is set.".into()));
        let locales = sys
            .run("localectl", &["list-locales"])
            .map(|t| {
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let formats = sys
            .read(&conf_path(sys))
            .ok()
            .and_then(|t| conf_value(&t, "LC_TIME"));
        Msg::Facts(Box::new(Facts {
            lang,
            locales,
            formats,
        }))
    })
}

const LATER: &str = "It applies after you log out and back in.";

impl Page for Region {
    fn open(&mut self, _cx: &Cx) -> Vec<Job> {
        vec![read_job()]
    }

    fn view(&self, _cx: &Cx) -> Vec<Widget> {
        let Some(f) = &self.facts else {
            return vec![note("Reading languages…")];
        };
        let mut v = Vec::new();
        if self.busy {
            v.push(ask("Changing it… (it may ask for your password)"));
        }
        if let Some((s, bad)) = &self.status {
            v.push(if *bad { error(s) } else { info_line(s) });
        }
        let lang = f.lang.as_ref().ok();
        v.push(heading("Language"));
        match &f.lang {
            Ok(l) => v.push(info("System language", locale_words(l))),
            Err(e) => v.push(error(e)),
        }
        v.push(field(LANG_SEARCH, "Search", &self.lang_search).hint("Type a language or country"));
        self.hits(&mut v, &self.lang_search, LANG_ROW, lang);
        v.push(note(format!(
            "The language of menus and messages, for everyone on this computer. {LATER}"
        )));

        v.push(heading("Formats"));
        let now = match (&f.formats, lang) {
            (Some(l), _) => locale_words(l),
            (None, Some(l)) => format!("Same as language ({})", locale_words(l)),
            (None, None) => "Same as language".into(),
        };
        v.push(info("Current", now));
        v.push(field(FMT_SEARCH, "Search", &self.fmt_search).hint("Type a country or language"));
        self.hits(&mut v, &self.fmt_search, FMT_ROW, f.formats.as_ref());
        if f.formats.is_some() {
            v.push(row(SAME, "Same as language", "").clickable());
        }
        v.push(note(format!(
            "How dates, times, numbers, money and measurements are written, just for you. {LATER}"
        )));
        v
    }

    fn on_event(&mut self, ev: Event, _cx: &Cx) -> Vec<Job> {
        if self.busy {
            return vec![];
        }
        let Some(f) = &self.facts else {
            return vec![];
        };
        let job = match ev {
            Event::Edit(LANG_SEARCH, t) | Event::Submit(LANG_SEARCH, t) => {
                self.lang_search = t;
                return vec![];
            }
            Event::Edit(FMT_SEARCH, t) | Event::Submit(FMT_SEARCH, t) => {
                self.fmt_search = t;
                return vec![];
            }
            Event::Click(id) if (LANG_ROW..FMT_ROW).contains(&id) => {
                let Some(l) = search(&f.locales, &self.lang_search)
                    .get((id - LANG_ROW) as usize)
                    .map(|l| l.to_string())
                else {
                    return vec![];
                };
                self.lang_search.clear();
                Job::new(move |sys: &dyn Sys| {
                    let arg = format!("LANG={l}");
                    Msg::Done(
                        sys.converse("localectl", &["set-locale", &arg], &[])
                            .map(|_| ())
                            .map_err(|e| format!("The language wasn't changed. {}", e.sentence())),
                    )
                })
            }
            Event::Click(id) if id >= FMT_ROW => {
                let Some(l) = search(&f.locales, &self.fmt_search)
                    .get((id - FMT_ROW) as usize)
                    .map(|l| l.to_string())
                else {
                    return vec![];
                };
                self.fmt_search.clear();
                formats_job(Some(l))
            }
            Event::Click(SAME) => formats_job(None),
            _ => return vec![],
        };
        self.busy = true;
        self.status = None;
        vec![job]
    }

    fn on_reply(&mut self, reply: Reply, _cx: &Cx) -> Vec<Job> {
        let Ok(msg) = reply.downcast::<Msg>() else {
            return vec![];
        };
        match *msg {
            Msg::Facts(f) => self.facts = Some(*f),
            Msg::Done(r) => {
                self.busy = false;
                self.status = Some(match r {
                    Ok(()) => (format!("Saved. {LATER}"), false),
                    Err(e) => (e, true),
                });
                return vec![read_job()];
            }
        }
        vec![]
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "Language", "Formats", "Region", "Locale", "Units", "Currency",
        ]
    }
}

impl Region {
    fn hits(&self, v: &mut Vec<Widget>, query: &str, base: Id, now: Option<&String>) {
        let Some(f) = &self.facts else { return };
        let hits = search(&f.locales, query);
        if !query.trim().is_empty() && hits.is_empty() {
            v.push(note("Nothing matches that."));
        }
        for (i, l) in hits.into_iter().enumerate() {
            v.push(
                row(base + i as Id, locale_words(l), l.as_str())
                    .clickable()
                    .chosen(Some(l) == now),
            );
        }
    }
}

fn formats_job(locale: Option<String>) -> Job {
    Job::new(move |sys: &dyn Sys| {
        let path = conf_path(sys);
        let saved = crate::sys::read_if_there(sys, &path).and_then(|old| {
            let old = old.unwrap_or_default();
            sys.write_atomic(&path, &with_formats(&old, locale.as_deref()))
        });
        Msg::Done(saved.map_err(|e| format!("Your formats weren't saved: {e}.")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page::{opened, send},
        sys::FakeSys,
    };

    fn fake() -> FakeSys {
        let sys = FakeSys::new();
        sys.answer(
            "localectl status",
            "System Locale: LANG=en_US.UTF-8\n    VC Keymap: us\n   X11 Layout: us\n",
        );
        sys.answer(
            "localectl list-locales",
            "C.UTF-8\nde_DE.UTF-8\nen_GB.UTF-8\nen_US.UTF-8\nsr_RS.UTF-8@latin\n",
        );
        sys
    }

    #[test]
    fn names() {
        assert_eq!(locale_words("en_US.UTF-8"), "English (United States)");
        assert_eq!(locale_words("sr_RS.UTF-8@latin"), "Serbian (Serbia), latin");
        assert_eq!(locale_words("xx_QQ.UTF-8"), "xx (QQ)");
        assert_eq!(locale_words("C.UTF-8"), "Plain (C)");
        let l: Vec<String> = ["de_DE.UTF-8".into(), "en_GB.UTF-8".into()].to_vec();
        assert_eq!(search(&l, "united king"), [&l[1]]);
        assert_eq!(search(&l, "de_"), [&l[0]]);
    }

    #[test]
    fn formats_go_to_locale_conf() {
        let sys = fake();
        let path = "/fake/home/.config/locale.conf";
        sys.file(path, "# mine\nLANGUAGE=en\nLC_TIME=xx\n");
        let cx = Cx::now();
        let mut p = Region::default();
        opened(&mut p, &sys, &cx);
        assert!(p.view(&cx).contains(&info("Current", "xx")));
        send(&mut p, Event::Edit(FMT_SEARCH, "germany".into()), &sys, &cx);
        let v = p.view(&cx);
        assert!(v.contains(&row(FMT_ROW, "German (Germany)", "de_DE.UTF-8").clickable()));
        send(&mut p, Event::Click(FMT_ROW), &sys, &cx);
        assert_eq!(
            sys.read_file(path).unwrap(),
            "# mine\nLANGUAGE=en\nLC_TIME=de_DE.UTF-8\nLC_NUMERIC=de_DE.UTF-8\nLC_MONETARY=de_DE.UTF-8\nLC_MEASUREMENT=de_DE.UTF-8\nLC_PAPER=de_DE.UTF-8\n"
        );
        let v = p.view(&cx);
        assert!(v.contains(&info("Current", "German (Germany)")), "{v:#?}");
        assert!(v.contains(&info_line(format!("Saved. {LATER}"))));
        send(&mut p, Event::Click(SAME), &sys, &cx);
        assert_eq!(sys.read_file(path).unwrap(), "# mine\nLANGUAGE=en\n");
        assert!(p.view(&cx).contains(&info(
            "Current",
            "Same as language (English (United States))"
        )));
        assert!(!sys.ran().iter().any(|c| c.contains("set-locale")));
    }

    #[test]
    fn system_language_through_localectl() {
        let sys = fake();
        sys.refuse("localectl set-locale LANG=en_GB.UTF-8", "Access denied");
        let cx = Cx::now();
        let mut p = Region::default();
        opened(&mut p, &sys, &cx);
        assert!(
            p.view(&cx)
                .contains(&info("System language", "English (United States)"))
        );
        send(
            &mut p,
            Event::Edit(LANG_SEARCH, "kingdom".into()),
            &sys,
            &cx,
        );
        send(&mut p, Event::Click(LANG_ROW), &sys, &cx);
        assert!(
            sys.ran()
                .contains(&"localectl set-locale LANG=en_GB.UTF-8".into())
        );
        assert!(p.view(&cx).contains(&error(
            "The language wasn't changed. localectl didn't work: Access denied."
        )));
    }
}
