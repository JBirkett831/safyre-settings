//! Drawing a [`Scene`] with OpenGL ES 3: one quad per item, one shader
//! (from Safyre Files, with the controls added).
//!
//! GL calls are `unsafe` in glow; they are allowed in this module only.
#![allow(unsafe_code)]

pub mod gpu;
pub mod icons;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, anyhow};
use glow::HasContext;

use crate::{
    scene::{Item, Scene},
    text::{self, Raster},
};

/// A texture and its logical size.
struct Tex {
    tex: glow::Texture,
    w: f32,
    h: f32,
}

struct Uniforms {
    screen: Option<glow::UniformLocation>,
    center: Option<glow::UniformLocation>,
    half_quad: Option<glow::UniformLocation>,
    kind: Option<glow::UniformLocation>,
    shape: Option<glow::UniformLocation>,
    px: Option<glow::UniformLocation>,
    glow: Option<glow::UniformLocation>,
    pulse: Option<glow::UniformLocation>,
    alpha: Option<glow::UniformLocation>,
    strength: Option<glow::UniformLocation>,
    grey: Option<glow::UniformLocation>,
    clip: Option<glow::UniformLocation>,
    selected: Option<glow::UniformLocation>,
    fill: Option<glow::UniformLocation>,
    color: Option<glow::UniformLocation>,
}

pub struct Renderer {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    u: Uniforms,
    texts: HashMap<(String, u32), Option<Tex>>,
    /// Icon textures, and whether each is symbolic (drawn as a shape).
    icons: HashMap<&'static str, Option<(Tex, bool)>>,
    scale: f32,
}

/// The page behind everything: Safyre's near-white.
const PAGE: f32 = 0.97;
/// Icon textures are drawn at this many pixels.
const ICON_PX: u32 = 96;
const MAX_TEXTS: usize = 768;

/// The file for an icon name: Adwaita's or Breeze's symbolic one if there
/// is one, else a coloured one.
pub fn find_icon(name: &str) -> Option<(PathBuf, bool)> {
    let root = Path::new("/usr/share/icons");
    let sym = format!("{name}-symbolic.svg");
    let subdirs = |dir: PathBuf| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        v.sort();
        v
    };
    for d in subdirs(root.join("Adwaita/symbolic")) {
        let p = d.join(&sym);
        if p.is_file() {
            return Some((p, true));
        }
    }
    for d in subdirs(root.join("breeze")) {
        for size in ["24", "22", "32", "16"] {
            let p = d.join(size).join(&sym);
            if p.is_file() {
                return Some((p, true));
            }
        }
    }
    for d in subdirs(root.join("Adwaita/scalable")) {
        let p = d.join(format!("{name}.svg"));
        if p.is_file() {
            return Some((p, false));
        }
    }
    for d in subdirs(root.join("AdwaitaLegacy/48x48")) {
        let p = d.join(format!("{name}.png"));
        if p.is_file() {
            return Some((p, false));
        }
    }
    None
}

impl Renderer {
    pub fn new(gl: glow::Context) -> anyhow::Result<Renderer> {
        // SAFETY: the context is current on this thread (made so by `gpu`),
        // and every object created here is used only with it.
        unsafe {
            let program = gl.create_program().map_err(|e| anyhow!(e))?;
            let mut shaders = Vec::new();
            for (kind, src) in [
                (glow::VERTEX_SHADER, include_str!("shaders/quad.vert")),
                (glow::FRAGMENT_SHADER, include_str!("shaders/shape.frag")),
            ] {
                let s = gl.create_shader(kind).map_err(|e| anyhow!(e))?;
                gl.shader_source(s, src);
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    return Err(anyhow!("shader: {}", gl.get_shader_info_log(s)));
                }
                gl.attach_shader(program, s);
                shaders.push(s);
            }
            gl.bind_attrib_location(program, 0, "corner");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(anyhow!("link: {}", gl.get_program_info_log(program)));
            }
            for s in shaders {
                gl.detach_shader(program, s);
                gl.delete_shader(s);
            }
            let vao = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let corners: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
            let bytes: Vec<u8> = corners.iter().flat_map(|f| f.to_ne_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
            let loc = |n: &str| gl.get_uniform_location(program, n);
            let u = Uniforms {
                screen: loc("screen"),
                center: loc("center"),
                half_quad: loc("half_quad"),
                kind: loc("kind"),
                shape: loc("shape"),
                px: loc("px"),
                glow: loc("glow"),
                pulse: loc("pulse"),
                alpha: loc("alpha"),
                strength: loc("strength"),
                grey: loc("grey"),
                clip: loc("clip"),
                selected: loc("selected"),
                fill: loc("fill"),
                color: loc("color"),
            };
            gl.use_program(Some(program));
            gl.uniform_1_i32(loc("tex").as_ref(), 0);
            Ok::<_, anyhow::Error>(Renderer {
                gl,
                program,
                vao,
                u,
                texts: HashMap::new(),
                icons: HashMap::new(),
                scale: 1.0,
            })
        }
        .context("setting up drawing")
    }

    /// The screen's scale changed: text must be drawn again at the new size.
    pub fn set_scale(&mut self, scale: f32) {
        if scale != self.scale {
            self.scale = scale;
            self.clear_texts();
        }
    }

    fn clear_texts(&mut self) {
        for (_, t) in self.texts.drain() {
            if let Some(t) = t {
                // SAFETY: the texture belongs to this context.
                unsafe { self.gl.delete_texture(t.tex) }
            }
        }
    }

    /// Draw `scene` on a `w`×`h` logical window of `phys` pixels.
    pub fn draw(&mut self, scene: &Scene, w: f32, h: f32, phys: (u32, u32), pulse: f32) {
        // SAFETY: context current; uniforms and the VAO belong to it.
        unsafe {
            let gl = &self.gl;
            gl.viewport(0, 0, phys.0 as i32, phys.1 as i32);
            gl.clear_color(PAGE, PAGE, PAGE * 0.995, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_2_f32(self.u.screen.as_ref(), w, h);
            gl.uniform_1_f32(self.u.px.as_ref(), 1.0 / self.scale);
            gl.uniform_1_f32(self.u.pulse.as_ref(), pulse);
            gl.uniform_4_f32(self.u.clip.as_ref(), 0.0, 0.0, 0.0, 0.0);
        }
        for item in &scene.items {
            match item {
                Item::Clip(o) => {
                    let (cx, cy, rx, ry) =
                        o.map_or((0.0, 0.0, 0.0, 0.0), |o| (o.cx, o.cy, o.rx, o.ry));
                    // SAFETY: as above.
                    unsafe {
                        self.gl.uniform_4_f32(self.u.clip.as_ref(), cx, cy, rx, ry);
                    }
                }
                Item::Ring {
                    cx,
                    cy,
                    rx,
                    ry,
                    strength,
                    alpha,
                } => {
                    self.set(2, (*cx, *cy), (rx + 4.0, ry + 4.0), (*rx, *ry), 0.0, *alpha);
                    self.f(&self.u.strength, *strength);
                    self.quad();
                }
                Item::Drop {
                    x,
                    y,
                    w,
                    h,
                    glow,
                    alpha,
                } => {
                    let (hw, hh) = (w / 2.0, h / 2.0);
                    self.set(0, (*x, *y), (hw + 28.0, hh + 28.0), (hw, hh), *glow, *alpha);
                    self.quad();
                }
                Item::Bead { x, y, r, alpha } => {
                    self.set(1, (*x, *y), (r + 12.0, r + 12.0), (*r, *r), 0.0, *alpha);
                    self.quad();
                }
                Item::Icon {
                    x,
                    y,
                    size,
                    name,
                    grey,
                    alpha,
                } => {
                    if let Some((tex, symbolic)) = self.icon(name) {
                        let s = size / 2.0;
                        self.set(4, (*x, *y), (s, s), (s, s), 0.0, *alpha);
                        self.f(&self.u.grey, if symbolic { *grey } else { -1.0 });
                        self.texture(tex);
                        self.quad();
                    }
                }
                Item::Text {
                    x,
                    y,
                    text,
                    size,
                    grey,
                    alpha,
                } => {
                    let px = (size * self.scale).round().max(1.0);
                    let Some((tex, tw, th)) = self.text(text, px) else {
                        continue;
                    };
                    // Snap to whole pixels so text stays sharp.
                    let s = self.scale;
                    let left = ((x - 1.0 / s) * s).round() / s;
                    let mid = ((y - th / 2.0) * s).round() / s + th / 2.0;
                    self.set(
                        3,
                        (left + tw / 2.0, mid),
                        (tw / 2.0, th / 2.0),
                        (0.0, 0.0),
                        0.0,
                        *alpha,
                    );
                    self.f(&self.u.grey, *grey);
                    self.texture(tex);
                    self.quad();
                }
                Item::Pill {
                    x,
                    y,
                    w,
                    h,
                    tone,
                    glow,
                    focus,
                    alpha,
                } => {
                    let (hw, hh) = (w / 2.0, h / 2.0);
                    self.set(5, (*x, *y), (hw + 24.0, hh + 24.0), (hw, hh), *glow, *alpha);
                    self.f(&self.u.fill, *tone);
                    self.f(&self.u.selected, if *focus { 1.0 } else { 0.0 });
                    self.quad();
                }
                Item::Switch {
                    x,
                    y,
                    r,
                    fill,
                    alpha,
                } => {
                    self.set(8, (*x, *y), (r + 10.0, r + 10.0), (*r, *r), 0.0, *alpha);
                    self.f(&self.u.fill, *fill);
                    self.quad();
                }
                Item::Tube {
                    x,
                    y,
                    w,
                    h,
                    fill,
                    alpha,
                } => {
                    let (hw, hh) = (w / 2.0, h / 2.0);
                    self.set(9, (*x, *y), (hw + 10.0, hh + 10.0), (hw, hh), 0.0, *alpha);
                    self.f(&self.u.fill, *fill);
                    self.quad();
                }
                Item::Swatch {
                    x,
                    y,
                    r,
                    rgb,
                    chosen,
                    alpha,
                } => {
                    self.set(10, (*x, *y), (r + 10.0, r + 10.0), (*r, *r), 0.0, *alpha);
                    self.f(&self.u.selected, if *chosen { 1.0 } else { 0.0 });
                    // SAFETY: context current; location from this program.
                    unsafe {
                        self.gl
                            .uniform_3_f32(self.u.color.as_ref(), rgb[0], rgb[1], rgb[2]);
                    }
                    self.quad();
                }
                Item::Bar {
                    x,
                    y,
                    w,
                    h,
                    grey,
                    alpha,
                } => {
                    let half = (w / 2.0, h / 2.0);
                    self.set(
                        11,
                        (*x, *y),
                        (half.0 + 1.0, half.1 + 1.0),
                        half,
                        0.0,
                        *alpha,
                    );
                    self.f(&self.u.grey, *grey);
                    self.quad();
                }
            }
        }
    }

    fn set(
        &self,
        kind: i32,
        c: (f32, f32),
        half: (f32, f32),
        shape: (f32, f32),
        glow: f32,
        alpha: f32,
    ) {
        // SAFETY: context current; locations from this program.
        unsafe {
            let gl = &self.gl;
            gl.uniform_1_i32(self.u.kind.as_ref(), kind);
            gl.uniform_2_f32(self.u.center.as_ref(), c.0, c.1);
            gl.uniform_2_f32(self.u.half_quad.as_ref(), half.0, half.1);
            gl.uniform_2_f32(self.u.shape.as_ref(), shape.0, shape.1);
            gl.uniform_1_f32(self.u.glow.as_ref(), glow);
            gl.uniform_1_f32(self.u.alpha.as_ref(), alpha);
            gl.uniform_1_f32(self.u.selected.as_ref(), 0.0);
            gl.uniform_1_f32(self.u.fill.as_ref(), 0.0);
        }
    }

    fn f(&self, loc: &Option<glow::UniformLocation>, v: f32) {
        // SAFETY: context current; location from this program.
        unsafe { self.gl.uniform_1_f32(loc.as_ref(), v) }
    }

    fn texture(&self, tex: glow::Texture) {
        // SAFETY: the texture belongs to this context.
        unsafe {
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        }
    }

    fn quad(&self) {
        // SAFETY: the VAO bound in `draw` holds four corners.
        unsafe { self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4) }
    }

    fn upload(gl: &glow::Context, r: &Raster, scale: f32) -> Option<Tex> {
        // SAFETY: context current; the pixel slice is width*height*4 bytes.
        unsafe {
            let tex = gl.create_texture().ok()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            for (p, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, p, v as i32);
            }
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA as i32,
                r.width as i32,
                r.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&r.rgba)),
            );
            Some(Tex {
                tex,
                w: r.width as f32 / scale,
                h: r.height as f32 / scale,
            })
        }
    }

    fn text(&mut self, s: &str, px: f32) -> Option<(glow::Texture, f32, f32)> {
        let key = (s.to_string(), px as u32);
        if !self.texts.contains_key(&key) {
            if self.texts.len() >= MAX_TEXTS {
                self.clear_texts();
            }
            let t = text::raster(s, px).and_then(|r| Self::upload(&self.gl, &r, self.scale));
            self.texts.insert(key.clone(), t);
        }
        self.texts[&key].as_ref().map(|t| (t.tex, t.w, t.h))
    }

    fn icon(&mut self, name: &'static str) -> Option<(glow::Texture, bool)> {
        if !self.icons.contains_key(name) {
            let tex = find_icon(name).and_then(|(p, sym)| {
                icons::load(&p, ICON_PX)
                    .and_then(|r| Self::upload(&self.gl, &r, 1.0))
                    .map(|t| (t, sym))
            });
            if tex.is_none() {
                eprintln!("safyre-settings: no icon called {name}");
            }
            self.icons.insert(name, tex);
        }
        self.icons[name].as_ref().map(|(t, s)| (t.tex, *s))
    }
}
