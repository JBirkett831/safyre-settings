//! `safyre-install`: the "Install Safyre OS" drop of the live system.
//! Asks which disk, then has the root helper (through pkexec) install
//! there, showing how far it has got. Closing the drop doesn't stop an
//! install; opening it again shows it.
//!
//! `SAFYRE_INSTALL_HELPER` replaces the helper command
//! (`pkexec /usr/libexec/safyre-install-helper`), split on spaces: for
//! trying the drop by hand, e.g. the helper from `target/debug` with
//! `SAFYRE_INSTALL_ANACONDA=tests/fake-anaconda.sh`.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    time::{Duration, Instant},
};

use safyre_settings::{
    install::{
        Disk, Reply, Request,
        helper::{HELPER_PATH, LIVE_DIR, LOG_DIR, autoinstall_disk},
        proto::{decode, encode},
        view::{Action, InstallDrop, POLL, Phase, TITLE_TEXT},
    },
    render::{Renderer, gpu::Gpu},
    scene::{Scene, hit},
    state::Target,
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, NamedKey},
    platform::wayland::WindowAttributesExtWayland,
    window::{Window, WindowId},
};

const USAGE: &str = "usage: safyre-install

Installs Safyre OS from the live system to a disk you pick.";
const APP_ID: &str = "safyre-install";
const SIZE: f64 = 440.0;

#[derive(Debug)]
enum Ev {
    Reply(Reply),
    /// The helper ended (or never started: the password was refused).
    Gone,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    began: Instant,
}

struct App {
    drop: InstallDrop,
    proxy: EventLoopProxy<Ev>,
    helper: Option<Helper>,
    /// A helper may be started (again): not after one that ended at once,
    /// so a refused password isn't asked for again and again.
    can_spawn: bool,
    /// The kernel command line and whether this is the live system, for
    /// the autoinstall hook.
    cmdline: String,
    live: bool,
    next_poll: Option<Instant>,
    gpu: Option<(Gpu, Renderer)>,
    scene: Scene,
    cursor: (f32, f32),
}

fn main() {
    if let Some(a) = std::env::args().nth(1) {
        if a == "-h" || a == "--help" {
            println!("{USAGE}");
            return;
        }
        eprintln!("safyre-install: unknown option {a}\n{USAGE}");
        std::process::exit(2);
    }
    if let Err(e) = run() {
        eprintln!("safyre-install: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    // Written in Inter, like the setup drop it leads to.
    safyre_settings::text::prefer_inter();
    let el = EventLoop::<Ev>::with_user_event().build()?;
    let mut app = App {
        drop: InstallDrop::new(),
        proxy: el.create_proxy(),
        helper: None,
        can_spawn: true,
        cmdline: std::fs::read_to_string("/proc/cmdline").unwrap_or_default(),
        live: Path::new(LIVE_DIR).is_dir(),
        next_poll: None,
        gpu: None,
        scene: Scene::default(),
        cursor: (0.0, 0.0),
    };
    let first = app.drop.first();
    app.send(first);
    el.run_app(&mut app)?;
    Ok(())
}

fn helper_command() -> Vec<String> {
    match std::env::var("SAFYRE_INSTALL_HELPER") {
        Ok(v) if !v.trim().is_empty() => v.split_whitespace().map(str::to_string).collect(),
        _ => vec!["pkexec".into(), HELPER_PATH.into()],
    }
}

impl App {
    /// Start the helper and a thread passing its replies on.
    fn spawn(&mut self) -> Option<&mut Helper> {
        let argv = helper_command();
        let (program, args) = argv.split_first()?;
        let mut child = match Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                eprintln!("safyre-install: can't start {program}: {e}");
                let _ = self.proxy.send_event(Ev::Gone);
                return None;
            }
        };
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(r) = decode::<Reply>(&line)
                    && proxy.send_event(Ev::Reply(r)).is_err()
                {
                    return;
                }
            }
            let _ = proxy.send_event(Ev::Gone);
        });
        self.helper = Some(Helper {
            child,
            stdin,
            began: Instant::now(),
        });
        self.helper.as_mut()
    }

    fn send(&mut self, req: Request) {
        if self.helper.is_none() && (!self.can_spawn || self.spawn().is_none()) {
            return;
        }
        if let Some(h) = &mut self.helper {
            let line = encode(&req);
            if writeln!(h.stdin, "{line}")
                .and_then(|()| h.stdin.flush())
                .is_err()
            {
                eprintln!("safyre-install: the helper isn't listening");
            }
        }
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Send(req) => self.send(req),
            Action::OpenLogs => {
                if let Err(e) = Command::new("xdg-open")
                    .arg(format!("{LOG_DIR}/"))
                    .stdin(Stdio::null())
                    .spawn()
                {
                    eprintln!("safyre-install: can't open the logs: {e}");
                }
            }
        }
    }

    fn redraw(&self) {
        if let Some((gpu, _)) = &self.gpu {
            gpu.window.request_redraw();
        }
    }

    fn draw(&mut self) {
        let Some((gpu, renderer)) = &mut self.gpu else {
            return;
        };
        let scale = gpu.window.scale_factor() as f32;
        let size = gpu.window.inner_size();
        let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
        renderer.set_scale(scale);
        self.scene = self.drop.scene(w, h, Instant::now());
        renderer.draw(&self.scene, w, h, (size.width, size.height), 1.0);
        gpu.present();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Closing our end ends the helper; an install it started goes on.
        if let Some(mut h) = self.helper.take() {
            drop(h.stdin);
            let _ = h.child.wait();
        }
    }
}

impl ApplicationHandler<Ev> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(TITLE_TEXT)
            .with_name(APP_ID, APP_ID)
            .with_inner_size(LogicalSize::new(SIZE, SIZE));
        match Gpu::create(el, attrs).and_then(|(gpu, gl)| Ok((gpu, Renderer::new(gl)?))) {
            Ok(g) => {
                g.0.window.request_redraw();
                self.gpu = Some(g);
            }
            Err(e) => {
                eprintln!("safyre-install: no window: {e:#}");
                el.exit();
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: Ev) {
        match ev {
            Ev::Reply(r) => {
                let (cmdline, live) = (self.cmdline.clone(), self.live);
                let auto = move |d: &[Disk]| autoinstall_disk(&cmdline, live, d);
                if let Some(next) = self.drop.reply(r, auto) {
                    self.send(next);
                }
                self.next_poll = self.drop.polling().then(|| Instant::now() + POLL);
            }
            Ev::Gone => {
                let lived = self.helper.take().map(|mut h| {
                    let _ = h.child.wait();
                    h.began.elapsed()
                });
                let brief = lived.is_none_or(|t| t < Duration::from_secs(5));
                self.can_spawn = !brief;
                // Never got going (password refused or cancelled): nothing to show.
                if brief && self.drop.phase == Phase::Waiting {
                    el.exit();
                }
            }
        }
        self.redraw();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.gpu.as_ref().is_none_or(|(g, _)| g.window.id() != id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some((gpu, _)) = &self.gpu {
                    gpu.resize(size.width, size.height);
                }
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.redraw(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self
                    .gpu
                    .as_ref()
                    .map_or(1.0, |(g, _)| g.window.scale_factor());
                self.cursor = ((position.x / scale) as f32, (position.y / scale) as f32);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let t = hit(&self.scene, self.cursor.0, self.cursor.1);
                if t != Target::Outside
                    && t != Target::Empty
                    && let Some(a) = self.drop.click(t)
                {
                    self.act(a);
                }
                self.next_poll = self.drop.polling().then(|| Instant::now() + POLL);
                self.redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                el.exit();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(at) = self.next_poll
            && Instant::now() >= at
        {
            self.next_poll = Some(Instant::now() + POLL);
            // A helper that went away mid-install is started again (the
            // live system's polkit rule asks no password).
            let req = self.drop.poll_request();
            self.send(req);
        }
        if self.scene.animating {
            self.redraw();
            el.set_control_flow(ControlFlow::Poll);
        } else if let Some(at) = self.next_poll {
            el.set_control_flow(ControlFlow::WaitUntil(at));
        } else {
            el.set_control_flow(ControlFlow::Wait);
        }
    }
}
