//! App icons, read from PNG or SVG files into premultiplied RGBA.

use std::path::Path;

use crate::text::Raster;

/// The icon file at `path`, `size` pixels square (SVG drawn at that size,
/// PNG as it is).
pub fn load(path: &Path, size: u32) -> Option<Raster> {
    match path.extension()?.to_str()? {
        "svg" => svg(path, size),
        "png" => png(path),
        _ => None,
    }
}

fn svg(path: &Path, size: u32) -> Option<Raster> {
    let data = std::fs::read(path).ok()?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let s = tree.size();
    let scale = size as f32 / s.width().max(s.height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(Raster {
        width: size,
        height: size,
        rgba: pixmap.take(),
    })
}

fn png(path: &Path) -> Option<Raster> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let pixels = &buf[..info.buffer_size()];
    let mut rgba = Vec::with_capacity((info.width * info.height * 4) as usize);
    let push = |rgba: &mut Vec<u8>, r: u8, g: u8, b: u8, a: u8| {
        // Premultiply.
        let m = |c: u8| ((c as u16 * a as u16 + 127) / 255) as u8;
        rgba.extend_from_slice(&[m(r), m(g), m(b), a]);
    };
    match info.color_type {
        png::ColorType::Rgba => pixels
            .chunks(4)
            .for_each(|p| push(&mut rgba, p[0], p[1], p[2], p[3])),
        png::ColorType::Rgb => pixels
            .chunks(3)
            .for_each(|p| push(&mut rgba, p[0], p[1], p[2], 255)),
        png::ColorType::GrayscaleAlpha => pixels
            .chunks(2)
            .for_each(|p| push(&mut rgba, p[0], p[0], p[0], p[1])),
        png::ColorType::Grayscale => pixels.iter().for_each(|&p| push(&mut rgba, p, p, p, 255)),
        png::ColorType::Indexed => return None,
    }
    Some(Raster {
        width: info.width,
        height: info.height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_is_drawn_at_size() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("i.svg");
        std::fs::write(
            &p,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>"#,
        )
        .unwrap();
        let r = load(&p, 32).unwrap();
        assert_eq!((r.width, r.height), (32, 32));
        assert_eq!(&r.rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn garbage_is_none() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("i.png");
        std::fs::write(&p, "not a png").unwrap();
        assert!(load(&p, 32).is_none());
    }
}
