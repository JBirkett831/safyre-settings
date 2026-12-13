//! The font: IBM Plex (as mako uses), else Inter, else fontconfig's sans.
//! The Install drop asks for Inter first ([`prefer_inter`]), like setup.
//! Loaded once; the scene measures with it, the renderer draws with it.

use std::{
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

const FONTS: [&str; 3] = [
    "/usr/share/fonts/ibm-plex-sans-fonts/IBMPlexSans-Regular.otf",
    "/usr/share/fonts/ibm-plex-mono-fonts/IBMPlexMono-Regular.otf",
    INTER,
];
const INTER: &str = "/usr/share/fonts/rsms-inter-fonts/Inter-Regular.ttf";
static PREFER_INTER: AtomicBool = AtomicBool::new(false);

/// Use Inter (setup's font) before IBM Plex. Call before the first [`font`].
pub fn prefer_inter() {
    PREFER_INTER.store(true, Ordering::Relaxed);
}

/// A rasterised string: white RGBA pixels with coverage in alpha.
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The font files to try, in order.
fn candidates(inter_first: bool) -> impl Iterator<Item = &'static str> {
    inter_first.then_some(INTER).into_iter().chain(FONTS)
}

pub fn font() -> Option<&'static fontdue::Font> {
    static FONT: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    FONT.get_or_init(|| {
        let path = candidates(PREFER_INTER.load(Ordering::Relaxed))
            .map(|p| p.to_string())
            .find(|p| Path::new(p).is_file())
            .or_else(|| {
                Command::new("fc-match")
                    .args(["-f", "%{file}", "sans"])
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8(o.stdout).ok())
                    .filter(|p| Path::new(p).is_file())
            });
        let font = path.and_then(|p| {
            let bytes = std::fs::read(&p).ok()?;
            fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
        });
        if font.is_none() {
            eprintln!("safyre-settings: no font found, text won't show");
        }
        font
    })
    .as_ref()
}

/// How wide `text` is at `size` logical px.
pub fn width(text: &str, size: f32) -> f32 {
    let Some(f) = font() else {
        return text.chars().count() as f32 * size * 0.6;
    };
    let mut w = 0.0;
    let mut prev = None;
    for c in text.chars() {
        if let Some(p) = prev {
            w += f.horizontal_kern(p, c, size).unwrap_or(0.0);
        }
        w += f.metrics(c, size).advance_width;
        prev = Some(c);
    }
    w
}

/// `text` cut to fit `max_w` at `size`, with "…" when cut.
pub fn fit(text: &str, size: f32, max_w: f32) -> String {
    if width(text, size) <= max_w {
        return text.to_string();
    }
    let mut out: String = text.to_string();
    while !out.is_empty() {
        out.pop();
        let t = format!("{}…", out.trim_end());
        if width(&t, size) <= max_w {
            return t;
        }
    }
    String::new()
}

/// `text` broken into lines no wider than `max_w`, at spaces.
pub fn wrap(text: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let try_ = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if width(&try_, size) <= max_w || line.is_empty() {
            line = try_;
        } else {
            lines.push(std::mem::take(&mut line));
            line = word.to_string();
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `text` at `px` physical pixels.
pub fn raster(text: &str, px: f32) -> Option<Raster> {
    let font = font()?;
    let lm = font.horizontal_line_metrics(px)?;
    let baseline = lm.ascent.ceil() + 1.0;
    let height = (lm.ascent - lm.descent).ceil() as usize + 2;
    let mut width = 0.0;
    let mut prev = None;
    let mut glyphs = Vec::new();
    for c in text.chars() {
        if let Some(p) = prev {
            width += font.horizontal_kern(p, c, px).unwrap_or(0.0);
        }
        let (m, bitmap) = font.rasterize(c, px);
        glyphs.push((width, m, bitmap));
        width += m.advance_width;
        prev = Some(c);
    }
    let width = width.ceil() as usize + 2;
    if width <= 2 {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    for (pen, m, bitmap) in glyphs {
        let x0 = (pen + m.xmin as f32).round() as i64 + 1;
        let y0 = (baseline - (m.height as f32 + m.ymin as f32)) as i64;
        for gy in 0..m.height {
            for gx in 0..m.width {
                let (x, y) = (x0 + gx as i64, y0 + gy as i64);
                if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
                    continue;
                }
                let a = bitmap[gy * m.width + gx];
                let i = (y as usize * width + x as usize) * 4;
                let a = rgba[i + 3].saturating_add(a);
                rgba[i..i + 4].copy_from_slice(&[a, a, a, a]);
            }
        }
    }
    Some(Raster {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasters_and_measures() {
        if font().is_none() {
            return;
        }
        let r = raster("Display", 24.0).unwrap();
        assert!(r.width > 50 && r.height >= 24);
        assert!(r.rgba.chunks(4).any(|p| p[3] > 200));
        assert!(raster("", 24.0).is_none());
        assert!(width("Display", 12.0) > width("Disp", 12.0));
    }

    #[test]
    fn wraps_and_fits() {
        let lines = wrap(
            "one two three four five six",
            12.0,
            width("one two three", 12.0) + 0.5,
        );
        assert_eq!(lines, vec!["one two three", "four five six"]);
        let f = fit("a long sentence here", 12.0, width("a long…", 12.0) + 0.1);
        assert_eq!(f, "a long…");
    }
}

#[cfg(test)]
mod font_order_tests {
    use super::*;

    #[test]
    fn settings_reads_plex_first() {
        assert!(candidates(false).next().unwrap().contains("IBMPlex"));
    }

    #[test]
    fn install_drop_reads_inter_first() {
        assert_eq!(candidates(true).next(), Some(INTER));
    }
}
