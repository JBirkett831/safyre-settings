//! The window and its OpenGL ES context (glutin on winit).

use std::num::NonZeroU32;

use anyhow::{Context as _, anyhow};
use glutin::{
    config::{ConfigTemplateBuilder, GlConfig},
    context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext, Version},
    display::{GetGlDisplay, GlDisplay},
    prelude::{NotCurrentGlContext, PossiblyCurrentGlContext},
    surface::{GlSurface, Surface, WindowSurface},
};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use winit::{event_loop::ActiveEventLoop, window::Window};

/// Fields drop in order: the surface and context go before the window
/// they draw into.
pub struct Gpu {
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    pub window: Window,
}

impl Gpu {
    /// Open the window and make a GL ES 3 context current for it.
    pub fn create(
        el: &ActiveEventLoop,
        attrs: winit::window::WindowAttributes,
    ) -> anyhow::Result<(Gpu, glow::Context)> {
        let template = ConfigTemplateBuilder::new().with_alpha_size(8);
        let (window, config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(el, template, |configs| {
                configs
                    .reduce(|a, b| {
                        if b.num_samples() > a.num_samples() {
                            b
                        } else {
                            a
                        }
                    })
                    .expect("at least one GL config")
            })
            .map_err(|e| anyhow!("no GL display: {e}"))?;
        let window = window.ok_or_else(|| anyhow!("no window"))?;
        let raw = window.window_handle().ok().map(|h| h.as_raw());
        let display = config.display();
        let attrs = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(Some(Version::new(3, 0))))
            .build(raw);
        let surface_attrs = window
            .build_surface_attributes(Default::default())
            .context("surface size")?;
        // SAFETY: the window outlives the surface and context (all three
        // live in `Gpu`, declared so the window drops last), and both are made for
        // this display and config.
        #[allow(unsafe_code)]
        let (context, surface) = unsafe {
            let context = display.create_context(&config, &attrs)?;
            let surface = display.create_window_surface(&config, &surface_attrs)?;
            (context, surface)
        };
        let context = context.make_current(&surface)?;
        // SAFETY: the context is current on this thread.
        #[allow(unsafe_code)]
        let gl =
            unsafe { glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s)) };
        Ok((
            Gpu {
                surface,
                context,
                window,
            },
            gl,
        ))
    }

    pub fn resize(&self, w: u32, h: u32) {
        if let (Some(w), Some(h)) = (NonZeroU32::new(w), NonZeroU32::new(h)) {
            self.surface.resize(&self.context, w, h);
        }
    }

    pub fn present(&self) {
        if !self.context.is_current() {
            return;
        }
        if let Err(e) = self.surface.swap_buffers(&self.context) {
            eprintln!("safyre-settings: swap failed: {e}");
        }
    }
}
