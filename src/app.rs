//! The window's event loop: input → state, state → scene → screen; jobs
//! to the worker, its answers back to their pages.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    platform::wayland::WindowAttributesExtWayland,
    window::{UserAttentionType, Window, WindowId},
};

use crate::{
    pages,
    render::{Renderer, gpu::Gpu},
    scene::{self, Scene},
    single::{self, Ask, listen},
    state::{Jobs, State},
    sys::RealSys,
    worker::Worker,
};

/// What wakes the event loop.
#[derive(Debug, Clone, Copy)]
enum UserEvent {
    /// The worker has something to report.
    Wake,
    /// A second start asked for this window (and maybe a page).
    Open(Option<usize>),
    /// The local (hour, minute), read off the UI thread.
    Clock(Option<(u32, u32)>),
}

/// Frame interval while something glows gold (it breathes).
const PULSE_FRAME: Duration = Duration::from_millis(50);
/// One wheel notch scrolls this far.
const LINE: f32 = 40.0;

/// How to start (for screenshots and testing by hand).
#[derive(Debug, Default, Clone)]
pub struct Start {
    pub page: Option<usize>,
    pub search: Option<String>,
    pub scroll: f32,
}

pub fn run(start: Start) -> anyhow::Result<()> {
    let el = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = el.create_proxy();
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let proxy = el.create_proxy();
        let path = single::socket_path(Path::new(&dir));
        let heard = listen(&path, move |ask| {
            let page = match ask {
                Ask::Page(name) => pages::find(&name),
                Ask::Show => None,
            };
            let _ = proxy.send_event(UserEvent::Open(page));
        });
        if let Err(e) = heard {
            eprintln!("safyre-settings: not listening for a second start: {e}");
        }
    }
    let clock_proxy = el.create_proxy();
    let worker = Worker::start(Box::new(RealSys::from_env()), move || {
        let _ = proxy.send_event(UserEvent::Wake);
    });
    let mut app = App {
        state: State::default(),
        gpu: None,
        renderer: None,
        scene: Scene::default(),
        pointer: (0.0, 0.0),
        mods: ModifiersState::empty(),
        started: Instant::now(),
        error: None,
        worker,
        clock_proxy,
    };
    let now = Instant::now();
    if let Some(p) = start.page {
        let jobs = app.state.open(p, now);
        app.state.zoom = None;
        app.state.scroll = start.scroll;
        app.worker.send(jobs);
    }
    if let Some(s) = &start.search {
        app.state.type_text(s, now);
    }
    el.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App {
    state: State,
    gpu: Option<Gpu>,
    renderer: Option<Renderer>,
    scene: Scene,
    pointer: (f32, f32),
    mods: ModifiersState,
    started: Instant,
    error: Option<anyhow::Error>,
    worker: Worker,
    /// Hands the time read on its own thread back to the event loop.
    clock_proxy: EventLoopProxy<UserEvent>,
}

impl App {
    fn window(&self) -> Option<&Window> {
        self.gpu.as_ref().map(|g| &g.window)
    }

    fn redraw(&self) {
        if let Some(w) = self.window() {
            w.request_redraw();
        }
    }

    fn send(&mut self, jobs: Jobs) {
        self.worker.send(jobs);
        self.redraw();
    }

    fn key(&mut self, event: &winit::event::KeyEvent, el: &ActiveEventLoop) {
        let now = Instant::now();
        let ctrl = self.mods.control_key();
        match &event.logical_key {
            Key::Character(c) if ctrl && (c == "q" || c == "w") => el.exit(),
            Key::Named(NamedKey::Escape) => self.state.escape(now),
            Key::Named(NamedKey::Enter) => {
                let j = self.state.enter(now);
                self.send(j);
            }
            Key::Named(NamedKey::Backspace) => {
                let j = self.state.erase(now);
                self.send(j);
            }
            Key::Named(NamedKey::ArrowDown) if self.state.search.is_some() => {
                self.state.next(1, now)
            }
            Key::Named(NamedKey::ArrowUp) if self.state.search.is_some() => {
                self.state.next(-1, now)
            }
            Key::Named(NamedKey::ArrowDown) => {
                let j = self.state.wheel(crate::state::Target::Empty, LINE, now);
                self.send(j);
            }
            Key::Named(NamedKey::ArrowUp) => {
                let j = self.state.wheel(crate::state::Target::Empty, -LINE, now);
                self.send(j);
            }
            Key::Named(NamedKey::PageDown) => {
                let j = self.state.wheel(crate::state::Target::Empty, 400.0, now);
                self.send(j);
            }
            Key::Named(NamedKey::PageUp) => {
                let j = self.state.wheel(crate::state::Target::Empty, -400.0, now);
                self.send(j);
            }
            _ if !ctrl && !self.mods.alt_key() && !self.mods.super_key() => {
                if let Some(text) = &event.text
                    && !text.is_empty()
                    && !text.chars().any(char::is_control)
                {
                    let j = self.state.type_text(text, now);
                    self.send(j);
                }
            }
            _ => {}
        }
        self.redraw();
    }

    /// Whether anything glows gold (and so breathes).
    fn breathing(&self) -> bool {
        self.scene.items.iter().any(|i| match i {
            scene::Item::Pill { glow, .. } | scene::Item::Drop { glow, .. } => *glow > 0.5,
            _ => false,
        })
    }

    fn draw(&mut self) {
        let (Some(gpu), Some(renderer)) = (&self.gpu, &mut self.renderer) else {
            return;
        };
        let scale = gpu.window.scale_factor() as f32;
        let size = gpu.window.inner_size();
        let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
        renderer.set_scale(scale);
        if self.state.clock_wanted(Instant::now()) {
            // `date` is a process: never wait for it here.
            let (read, proxy) = (self.state.clock_source, self.clock_proxy.clone());
            std::thread::spawn(move || {
                let _ = proxy.send_event(UserEvent::Clock(read()));
            });
        }
        self.scene = scene::build(&mut self.state, w, h, Instant::now());
        let t = self.started.elapsed().as_secs_f32();
        let pulse = 1.0 + 0.2 * (t * std::f32::consts::TAU / 2.2).sin();
        renderer.draw(&self.scene, w, h, (size.width, size.height), pulse);
        gpu.present();
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        let now = Instant::now();
        if let UserEvent::Clock(hm) = ev {
            self.state.set_clock(hm);
        }
        if let UserEvent::Open(page) = ev {
            if let Some(i) = page {
                let jobs = self.state.open(i, now);
                self.send(jobs);
            }
            if let Some(w) = self.window() {
                w.request_user_attention(Some(UserAttentionType::Informational));
            }
        }
        while let Some((page, reply)) = self.worker.try_recv() {
            let jobs = self.state.reply(page, reply, now);
            self.worker.send(jobs);
        }
        self.redraw();
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Settings")
            .with_name("safyre-settings", "safyre-settings")
            .with_inner_size(LogicalSize::new(900.0, 700.0));
        let made = Gpu::create(el, attrs).and_then(|(gpu, gl)| Ok((gpu, Renderer::new(gl)?)));
        match made {
            Ok((gpu, renderer)) => {
                self.gpu = Some(gpu);
                self.renderer = Some(renderer);
                self.redraw();
            }
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            let jobs = self.state.tick(Instant::now());
            self.worker.send(jobs);
            self.redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let now = Instant::now();
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(g) = &self.gpu {
                    g.resize(size.width, size.height);
                }
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.redraw(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.window().map_or(1.0, |w| w.scale_factor()) as f32;
                self.pointer = (position.x as f32 / s, position.y as f32 / s);
                if self.state.dragging() {
                    let j = self.state.drag_to(self.pointer.0, now);
                    self.send(j);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let target = scene::hit(&self.scene, self.pointer.0, self.pointer.1);
                let j = self.state.click(target, self.pointer.0, now);
                self.send(j);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                let j = self.state.release(now);
                self.send(j);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * LINE,
                    MouseScrollDelta::PixelDelta(p) => {
                        -(p.y as f32) / self.window().map_or(1.0, |w| w.scale_factor()) as f32
                    }
                };
                let target = scene::hit(&self.scene, self.pointer.0, self.pointer.1);
                let j = self.state.wheel(target, dy, now);
                self.send(j);
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event, el);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.scene.animating {
            self.redraw();
            el.set_control_flow(ControlFlow::Poll);
            return;
        }
        let pulse = self.breathing().then(|| Instant::now() + PULSE_FRAME);
        let next = match (self.state.wake_at(), pulse) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        el.set_control_flow(match next {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}
